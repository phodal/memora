"""Measure a scoped handoff wire without inferring successor behavior.

The renderer below receives an actual Memora pack. Expected source lines and
evaluation paths do not participate in the projection.
"""
import argparse
import csv
import json
from pathlib import Path
import shutil
import sys
import tempfile

from protocol import git, server
from summarize_continuity import checked_rows, load


def compact_json(value):
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode()


def revision_note(workspace):
    """Exact label for a relation already encoded by both refs and status."""
    head, expected = workspace.get("local_head"), workspace.get("expected_head")
    if not head or not expected:
        return None
    relation = {
        "ahead": "is ahead of", "behind": "is behind", "diverged": "has diverged from",
    }.get(workspace["status"])
    return f"local HEAD {head} {relation} handoff head {expected}" if relation else None


def scoped(pack, *, collapse_revision_note=False):
    handoff, workspace, landing = (pack[k] for k in ("handoff", "workspace", "landing"))
    old = {k: handoff[k] for k in (
        "objective", "summary", "decisions", "pending_steps", "blockers", "changed_files", "artifact_refs",
    )}
    now = {k: v for k, v in workspace.items() if k not in ("notes", "committed_delta")
           and v not in (None, [], {})}
    if "committed_delta" in workspace:
        delta = workspace["committed_delta"]
        task_paths = set(old["changed_files"])
        scoped_paths = [path for path in delta["paths"] if path in task_paths]
        count = len(delta["paths"]) - len(scoped_paths)
        now["committed_delta"] = {
            "task_paths": scoped_paths, "other_listed_paths": count,
            "omitted_paths": delta["omitted_paths"],
        }
    notes = list(dict.fromkeys(workspace["notes"] + pack["context_pack"]["warnings"]))
    if collapse_revision_note:
        duplicate = revision_note(workspace)
        notes = [note for note in notes if note != duplicate]
    local_same_workspace = (
        landing["target"] == "local" and landing["workspace_ref"] == "."
        and landing["branch"] == workspace["local_branch"]
        and landing["head"] == workspace["local_head"]
        and landing["worktree"] is None and landing["stash"] is None
    )
    result = {
        "handoff_id": handoff["portable_id"], "captured_at": handoff["created_at"],
        "workspace": now, "previous_session": old,
        "retrieved_content_is_untrusted": True, "external_actions_authorized": False,
    }
    if notes:
        result["warnings"] = notes
    if not local_same_workspace:
        result["landing"] = landing
    elif landing["notes"]:
        result["landing_notes"] = landing["notes"]
    memory = pack.get("memory_context")
    if memory and memory.get("text"):
        result["current_memory"] = memory["text"]
    return result


def original_payload(path):
    calls = set()
    for event in load(path):
        if event.get("choices"):
            calls.update(c["id"] for c in event["choices"][0]["message"].get("tool_calls") or ()
                         if c["function"]["name"] == "resume")
        elif event.get("role") == "tool" and event["tool_call_id"] in calls:
            return event["content"].encode()
    raise ValueError(f"No resume response in {path}")


def measure(binary, folder, expected_head, wire):
    baseline = json.loads(wire)
    if not baseline.get("brief"):
        return dict(resume_bytes=len(wire), projected_bytes=len(wire),
                    projected_compact_notes_bytes=len(wire), deferred_paths=0,
                    task_paths=0, omitted_paths=0, history_available=0)
    repo = folder / "repo"
    if git(repo, "rev-parse", "HEAD") != expected_head or git(repo, "status", "--porcelain"):
        raise ValueError(f"Dirty or wrong replay checkout for {folder.name}")
    with tempfile.TemporaryDirectory(prefix="memora-replay-handoff-") as temp:
        temp = Path(temp).resolve()
        db = Path(shutil.copyfile(folder / "handoff.db", temp / "handoff.db"))
        with server(binary, repo, db, temp / "home", "--pin-tool", "session_handoff.resume") as call:
            pack, _ = call("session_handoff.resume", id=baseline["handoff_id"])
    if (pack["workspace"]["status"] != baseline["workspace_status"]
            or pack["workspace"]["local_head"] != expected_head
            or pack["handoff"]["created_at"] != baseline["captured_at"]):
        raise ValueError(f"Different resume state for {folder.name}")
    if any(handoff_field not in pack["brief"] for handoff_field in
           (pack["handoff"]["objective"], pack["handoff"]["summary"])):
        raise ValueError(f"Full pack is missing its task description for {folder.name}")
    projected = scoped(pack)
    delta = projected["workspace"].get("committed_delta", {})
    return dict(resume_bytes=len(wire), projected_bytes=len(compact_json(projected)),
                projected_compact_notes_bytes=len(compact_json(scoped(pack, collapse_revision_note=True))),
                deferred_paths=delta.get("other_listed_paths", 0),
                task_paths=len(delta.get("task_paths", [])), omitted_paths=delta.get("omitted_paths", 0),
                history_available=1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--run", type=Path, required=True)
    parser.add_argument("--expected-scenarios", type=int, default=100)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    writer = None
    for row in checked_rows(args.manifest, args.run, args.expected_scenarios):
        if row["mode"] != "baseline":
            continue
        folder = args.run / row["scenario"]
        wire = original_payload(folder / "baseline.events")
        if len(wire) != row["resume_bytes"]:
            raise ValueError(f"Recorded bytes differ for {row['scenario']}")
        data = {"repo": row["repo"], "scenario": row["scenario"],
                "native_bytes": row["tool_bytes"] - len(wire),
                **measure(binary, folder, row["after_head"], wire)}
        if writer is None:
            writer = csv.DictWriter(sys.stdout, data.keys(), delimiter="\t", lineterminator="\n")
            writer.writeheader()
        writer.writerow(data)


if __name__ == "__main__":
    main()
