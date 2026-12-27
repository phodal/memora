"""Check WorkItem validation receipts on frozen public Git transitions via stdio MCP."""

import argparse
import csv
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from protocol import git, server

MANIFEST = Path(__file__).with_name("workitem-validation-cases.json")
TOOLS = ("handoff.prepare", "handoff.context")
OPTIONS = [arg for tool in TOOLS for arg in ("--pin-tool", tool)]


def load_fixture(case, fixtures, fetch):
    repo = fixtures / case["name"]
    if fetch and not repo.exists():
        subprocess.run(
            ["git", "-c", "core.hooksPath=/dev/null", "clone", "--quiet", "--depth", "32",
             "--no-tags", "--single-branch", "--branch", case["tag"], "--",
             f"https://github.com/{case['upstream']}.git", repo],
            check=True,
        )
    before, after = case["before"], case["after"]
    assert git(repo, "rev-parse", "HEAD") == case["history_pin"], case["name"]
    assert git(repo, "rev-parse", f"{after}^1") == before, case["name"]
    for label, revision in (("before", before), ("after", after)):
        assert git(repo, "rev-parse", f"{revision}^{{tree}}") == case[f"{label}_tree"]
    # Check the labels with an independent committed diff. The fixture and
    # the after revision are never passed to the handoff capture step.
    changed = set(git(repo, "diff", "--name-only", "--no-renames", before, after).splitlines())
    assert case["changed"] in changed and case["unchanged"] not in changed
    for path in (case["changed"], case["unchanged"]):
        for revision in (before, after):
            assert git(repo, "ls-tree", revision, "--", path).startswith("100644 blob ")
    return repo


def measure(binary, fixture, case, root, newline_overlay=None):
    repo, db, home = root / "repo", root / "project.db", root / "home"
    git(root, "clone", "--quiet", "--shared", "--no-checkout", "--", fixture, repo)
    before, after = case["before"], case["after"]
    if newline_overlay:
        git(repo, "config", "--local", "core.autocrlf", "false")
    git(repo, "switch", "--quiet", "--detach", before)
    reports = [
        {"name": f"Previous source inspection for {path}", "reported_outcome": "passed",
         "execution_ref": f"inspection-{i}", "source_commit": before, "input_paths": [path]}
        for i, path in enumerate((case["changed"], case["unchanged"]), start=1)
    ]
    with server(binary, repo, db, home, *OPTIONS) as capture:
        prepared, _ = capture(
            "handoff.prepare", reason="agent_switch",
            work_item={"title": "Resume source inspection", "goal": "Recover prior check scope"},
            context_request={"include_memory": False}, historical_validation=reports,
        )
    immutable_content = [{"reported_at_handoff": row} for row in reports]
    handoff_id = prepared["handoff_id"]

    def resume(phase, expected):
        with server(binary, repo, db, home, *OPTIONS) as call:
            started = time.perf_counter()
            reply, size = call("handoff.context", handoff_id=handoff_id, section="verification")
            elapsed_ms = round(1000 * (time.perf_counter() - started), 2)
        assert reply["digest"] == prepared["context_pack"]["digest"], reply
        assert reply["content"] == immutable_content, reply
        states = reply.pop("validation_sources")
        assert len(states) == len(reports), states
        assert [row["index"] for row in states] == list(range(len(reports))), states
        assert [row["source_state"] for row in states] == expected, (states, expected)
        field_only = json.dumps(states, ensure_ascii=False, separators=(",", ":")).encode()
        return dict(repository=case["name"], language=case["language"], phase=phase,
                    changing_input=expected[0], stable_input=expected[1],
                    page_bytes=size, comparison_bytes=len(b',"validation_sources":') + len(field_only),
                    elapsed_ms=elapsed_ms)

    matching = "matching_committed_inputs"
    assert git(repo, "rev-parse", "HEAD") == before and not git(repo, "status", "--porcelain")
    yield resume("clean_original", [matching, matching])

    changed_path = repo / case["changed"]
    old = changed_path.read_bytes()
    if newline_overlay:
        normalized = old.replace(b"\n", b"\r\n")
        assert normalized != old and b"\r\n" not in old
        # Reproduce a local checkout preference without changing tracked
        # attributes or the pinned commits. Some fixtures specify eol=lf.
        local_attrs = repo / ".git" / "info" / "attributes"
        original_attrs = local_attrs.read_bytes() if local_attrs.exists() else None
        local_attrs.write_bytes(
            (original_attrs or b"") + f'\n"/{case["changed"]}" text eol=crlf\n'.encode()
        )
        try:
            changed_path.unlink()
            git(repo, "--literal-pathspecs", "checkout", "HEAD", "--", case["changed"])
            assert not git(repo, "status", "--porcelain"), case["name"]
            assert changed_path.read_bytes() == normalized, case["name"]
            expect = matching if newline_overlay == "legacy" else "working_tree_changed"
            yield resume("git_clean_newline_overlay", [expect, matching])
        finally:
            if original_attrs is None:
                local_attrs.unlink()
            else:
                local_attrs.write_bytes(original_attrs)
            changed_path.unlink(missing_ok=True)
            git(repo, "--literal-pathspecs", "checkout", "HEAD", "--", case["changed"])
            assert changed_path.read_bytes() == old
    later = subprocess.check_output(["git", "-C", repo, "show", f"{after}:{case['changed']}"])
    assert old != later
    changed_path.write_bytes(later)
    assert git(repo, "diff", "--name-only").splitlines() == [case["changed"]]
    yield resume("dirty_original", ["working_tree_changed", matching])
    changed_path.write_bytes(old)

    git(repo, "switch", "--quiet", "--detach", after)
    assert git(repo, "rev-parse", "HEAD^{tree}") == case["after_tree"]
    assert not git(repo, "status", "--porcelain")
    yield resume("clean_successor", ["committed_inputs_changed", matching])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default=Path("target/debug/memora"), type=Path)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--fetch", action="store_true")
    parser.add_argument("--newline-overlay", choices=("legacy", "raw"),
                        help="Exercise a Git-clean CRLF checkout and check the selected comparator")
    args = parser.parse_args()
    if args.fetch:
        args.fixtures.mkdir(parents=True, exist_ok=True)
    cases = json.loads(MANIFEST.read_text())
    assert len({case["upstream"] for case in cases}) >= 5
    assert len({case["language"] for case in cases}) >= 3
    results = []
    for case in cases:
        fixture = load_fixture(case, args.fixtures.resolve(), args.fetch)
        with tempfile.TemporaryDirectory(prefix=f"memora-workitem-{case['name']}-") as tmp:
            results.extend(measure(args.binary.resolve(), fixture, case, Path(tmp).resolve(),
                                   args.newline_overlay))
    writer = csv.DictWriter(sys.stdout, fieldnames=list(results[0]), delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(results)


if __name__ == "__main__":
    main()
