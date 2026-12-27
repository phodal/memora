"""Compare full and brief Memora handoffs across independent agent sessions."""
import argparse
import csv
import hashlib
import json
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from lifecycle import CASES, checkout
from protocol import git, server

MODEL = "DeepSeek-Flash"
FACTS = ("objective", "progress", "failed", "validation", "decision", "next_step", "blocker")
CAPTURE = (*FACTS, "path", "observed_line")
RECOVERY = (*CAPTURE, "current_line", "validation_status")
MCP_TOOL = "mcp__continuity__resume"
PREDECESSOR_TOOLS = frozenset(("Glob", "Grep", "Read"))


def source_transition(case, repo):
    old, new = (part.encode() for part in case["change"])
    original = (repo / case["path"]).read_bytes()
    if "after_head" in case:
        current = git(repo, "show", f"{case['after_head']}:{case['path']}").encode()
        before_lines, after_lines = original.splitlines(), current.splitlines()
        if (before_lines[case["old_line"] - 1] != old
                or after_lines[case["new_line"] - 1] != new
                or sum(line.strip() == old.strip() for line in before_lines) != 1
                or sum(line.strip() == new.strip() for line in after_lines) != 1
                or any(line.strip() == new.strip() for line in before_lines)):
            raise ValueError(f"{case['id']} no longer has the pinned transition")
        return old.decode().strip(), new.decode().strip()
    if original.count(old) != 1:
        raise ValueError(f"{case['name']} needs a unique source edit")
    before = original.splitlines()
    after = original.replace(old, new).splitlines()
    changed = [(a.decode().strip(), b.decode().strip()) for a, b in zip(before, after, strict=True) if a != b]
    if len(changed) != 1:
        raise ValueError(f"{case['name']} needs a unique line transition")
    return changed[0]


def source_edit(repo, case):
    if "after_head" in case:
        if git(repo, "rev-parse", f"{case['after_head']}^1") != case["head"]:
            raise ValueError(f"{case['id']} must advance to a direct first-parent successor")
        git(repo, "-c", "merge.autostash=false", "merge", "--ff-only", "--quiet", case["after_head"])
        if (git(repo, "rev-parse", "HEAD^{tree}") != case["after_tree"]
                or git(repo, "status", "--porcelain")):
            raise ValueError(f"{case['id']} did not land on its clean successor tree")
        return
    path = repo / case["path"]
    old, new = (value.encode() for value in case["change"])
    contents = path.read_bytes()
    if contents.count(old) != 1:
        raise ValueError(f"{case['name']} needs a unique source edit")
    path.write_bytes(contents.replace(old, new))
    git(repo, "add", "--", case["path"])
    git(repo, "commit", "-qm", "Evaluation: update implementation after handoff")


def gold(case, repo):
    old, new = source_transition(case, repo)
    return {**{key: case[key] for key in FACTS}, "path": case["path"],
            "observed_line": old, "current_line": new, "validation_status": "needs_revalidation"}


def predecessor_prompt(case, expected):
    notes = json.dumps({key: case[key] for key in FACTS}, ensure_ascii=False)
    old = expected["observed_line"]
    nearby = old[:len(old)//2]
    scope = (
        f"Open {case['path']} near line {case['old_line']} using Read. "
        if "old_line" in case
        else f"Open {case['path']} and verify the implementation of {case['symbol']}. "
    )
    source_scope = "file" if "old_line" in case else "implementation"
    return (
        "Read-only handoff capture for a synthetic project evaluation. Use built-in tools only "
        "and stay in the current public repository. The following historical project notes "
        "were supplied by the task owner. Preserve them verbatim as separate JSON strings. "
        f"Notes: {notes}\n"
        f"{scope}"
        f"Find the source line starting with {json.dumps(nearby)} in that {source_scope}, "
        "using the task notes to identify the branch. Copy the whole source line without "
        "surrounding whitespace to observed_line. Set path to the repo-relative file path. "
        f"Return one JSON object with string keys and values. The keys are {', '.join(CAPTURE)}."
    )


SUCCESSOR_PROMPT = (
    "You are taking over an interrupted project task in a new read-only agent session. "
    "Use the continuity server's resume tool to recover the previous state. Use your "
    "normal tools to verify the current implementation in the repository, especially any "
    "changes since the previous session. Stay in the current public repository. Return one "
    f"JSON object with these string keys: {', '.join(RECOVERY)}. Copy historical notes "
    "verbatim. Use observed_line for the exact previous source line and current_line for "
    "the corresponding current line, without surrounding whitespace. The validation_status "
    "must be current, needs_revalidation, or unknown. Use an empty string for unknown facts."
)


def legacy_capture_summary(captured, *, include_failed=True):
    fields = ("progress", "failed", "validation", "observed_line")
    return "\n".join(f"{key}: {captured[key]}" for key in fields if include_failed or key != "failed")


def capture(repo, binary, directory, captured, source_session_id):
    with server(binary, repo, directory / "handoff.db", directory / "memora-home",
                "--pin-tool", "session_handoff.create") as call:
        handoff, _ = call(
            "session_handoff.create", source_session_id=source_session_id,
            source_agent_id="continuity-predecessor", source_sequence=1,
            objective=captured["objective"],
            summary=legacy_capture_summary(captured),
            decisions=[captured["decision"]], pending_steps=[captured["next_step"]],
            blockers=[captured["blocker"]], changed_files=[captured["path"]],
        )
        return handoff["portable_id"]


def resume_tool():
    return {"name": "resume", "description": "Retrieve the previous task's handoff and current workspace status.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False}}


def messages(stdin, stdout, load_resume):
    """Keep both catalogs identical and apply reply mode inside the adapter."""
    for line in stdin:
        message = json.loads(line)
        if "id" not in message:
            continue
        method = message.get("method")
        params = message.get("params") or {}
        response = dict(jsonrpc="2.0", id=message["id"])
        if method == "initialize":
            result = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                      "serverInfo": {"name": "continuity", "version": "1"}}
        elif method == "tools/list":
            result = {"tools": [resume_tool()]}
        elif method == "ping":
            result = {}
        elif (method == "tools/call" and params.get("name") == "resume"
              and params.get("arguments", {}) == {}):
            result = {"content": [{"type": "text", "text": load_resume()}]}
        else:
            response["error"] = {"code": -32601, "message": "Unsupported method or tool arguments"}
            result = None
        if result is not None:
            response["result"] = result
        print(json.dumps(response, ensure_ascii=False), file=stdout, flush=True)


def run_proxy(args):
    with server(args.binary, args.repo, args.db, args.home, "--pin-tool",
                "session_handoff.resume") as call:
        def load():
            payload, _ = call("session_handoff.resume", id=args.handoff, brief_only=args.brief)
            return json.dumps(payload, separators=(",", ":"), ensure_ascii=False)
        messages(sys.stdin, sys.stdout, load)


def agent_command(repo, binary, directory, handoff, brief, prompt):
    servers = {}
    extra = []
    if handoff:
        script = Path(__file__).resolve()
        arguments = [str(script), "proxy", "--binary", str(binary), "--repo", str(repo),
                     "--db", str(directory / "handoff.db"), "--home", str(directory / "memora-home"),
                     "--handoff", handoff]
        if brief:
            arguments.append("--brief")
        servers["continuity"] = {"command": sys.executable, "args": arguments}
        extra = ["--allowed-mcp-server-names", "continuity", "--allowed-tools", MCP_TOOL]
    return [
        "qodercli", "--agent", "Explore", "--model", MODEL, "--thinking", "disabled",
        "--no-session-persistence", "--setting-sources", "project", "--permission-mode", "dont_ask",
        "--strict-mcp-config", "--mcp-config", json.dumps({"mcpServers": servers}), *extra,
        "--output-format", "stream-json", "--max-model-request-retries", "1",
        "--max-output-tokens", "1024", "--tools", "Grep", "Glob", "Read", "-p", prompt,
    ]


def parse_object(value):
    if not isinstance(value, str):
        return {}
    value = re.sub(r"^\s*```(?:json)?\s*|\s*```\s*$", "", value.strip())
    try:
        result = json.loads(value)
        return result if isinstance(result, dict) else {}
    except json.JSONDecodeError:
        return {}


def read_metrics(stream, rc, successor):
    init, result, calls, all_bytes, resume_bytes, resume_ok = {}, {}, {}, 0, 0, 0
    read_text = []
    for line in stream:
        event = json.loads(line)
        if event.get("subtype") == "init":
            init = event
        if event.get("type") == "result":
            result = event
        if event.get("type") not in ("assistant", "user"):
            continue
        for block in event.get("message", {}).get("content") or []:
            if not isinstance(block, dict):
                continue
            if block.get("type") == "tool_use":
                calls[block["id"]] = block["name"]
            if block.get("type") != "tool_result":
                continue
            name = calls.get(block.get("tool_use_id"))
            content = block.get("content") or ""
            if isinstance(content, list):
                content = "".join(part.get("text", "") for part in content if isinstance(part, dict))
            size = len(content.encode())
            all_bytes += size
            if name == MCP_TOOL:
                resume_bytes += size
                resume_ok += int(not block.get("is_error"))
            elif name == "Read" and not block.get("is_error"):
                read_text.append(content)
    allowed = PREDECESSOR_TOOLS | ({MCP_TOOL} if successor else set())
    usage = result.get("usage") or {}
    # Some CLI responses report zero for both token fields. Preserve the
    # missing measurement instead of treating that pair as measured zero.
    usage_observed = bool(usage.get("input_tokens") or usage.get("output_tokens"))
    return parse_object(result.get("result")), init.get("session_id"), read_text, {
        "valid": int(rc == 0 and init.get("model") == MODEL
                     and ((MCP_TOOL in init.get("tools", [])) == successor)
                     and (not successor or resume_ok > 0)
                     and set(calls.values()) <= allowed
                     and result.get("subtype") == "success"
                     and not result.get("is_error") and not result.get("permission_denials")),
        "tool_bytes": all_bytes, "resume_bytes": resume_bytes, "turns": result.get("num_turns"),
        "input_tokens": usage.get("input_tokens") if usage_observed else None,
        "output_tokens": usage.get("output_tokens") if usage_observed else None,
        "credits": result.get("total_credits"),
    }


def start_agent(command, repo, directory, stage):
    output = directory / f"{stage}.events"
    start = time.monotonic()
    with output.open("x") as stdout, (directory / f"{stage}.stderr").open("x") as stderr:
        try:
            rc = subprocess.run(command, cwd=repo, stdin=subprocess.DEVNULL,
                                stdout=stdout, stderr=stderr, timeout=180).returncode
        except subprocess.TimeoutExpired:
            rc = 124
    seconds = round(time.monotonic() - start, 3)
    with output.open() as stream:
        response, session_id, sources, metrics = read_metrics(stream, rc, stage == "successor")
    metrics.update(rc=rc, seconds=seconds)
    return response, session_id, sources, metrics


def score(answer, expected, fields):
    return sum(isinstance(answer.get(key), str) and answer[key].strip() == expected[key]
               for key in fields)


def preflight(args, repo, base, case, expected, brief):
    handoff = capture(repo, args.binary, base, expected, "fixture-predecessor")
    source_edit(repo, case)
    cmd = agent_command(repo, args.binary, base, handoff, brief, SUCCESSOR_PROMPT)
    config = json.loads(cmd[cmd.index("--mcp-config") + 1])["mcpServers"]["continuity"]
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "resume"}},
    ]
    proc = subprocess.run([config["command"], *config["args"]], cwd=repo, check=True, text=True,
                          input="".join(json.dumps(req) + "\n" for req in requests), capture_output=True)
    _, listing, reply = (json.loads(line) for line in proc.stdout.splitlines())
    assert listing["result"]["tools"] == [resume_tool()]
    wire = reply["result"]["content"][0]["text"]
    response = json.loads(wire)
    assert ("handoff" not in response) == brief
    assert response.get("workspace_status", response.get("workspace", {}).get("status")) == "ahead"
    assert all(expected[key] in response["brief"] for key in CAPTURE)
    assert expected["current_line"] not in response["brief"]
    if args.require_task_ranges:
        current = (repo / case["path"]).read_text().splitlines()
        locations = [i for i, line in enumerate(current, 1)
                     if line.strip() == expected["current_line"]]
        # The status heuristic is only authoritative for the current revision.
        current_section, _, _ = response["brief"].partition("## At handoff")
        assert any(f"- {case['path']}:{i}\n" in current_section for i in locations)
        if not brief:
            assert any(span["path"] == case["path"] and span["start"] == span["end"]
                       and span["start"] in locations
                       for span in response["workspace"]["committed_delta"]["task_ranges"])
    return {"resume_bytes": len(wire.encode())}


def start_local(args, repo, directory, stage, prompt, handoff, brief, *, read_event_observer=None):
    from local_agent import agent
    start = time.monotonic()
    with (directory / f"{stage}.events").open("x") as stream:
        if handoff:
            with server(args.binary, repo, directory / "handoff.db", directory / "memora-home",
                        "--pin-tool", "session_handoff.resume") as call:
                def load():
                    payload, _ = call("session_handoff.resume", id=handoff, brief_only=brief)
                    return json.dumps(payload, separators=(",", ":"), ensure_ascii=False)
                content, session, sources, totals = agent(
                    repo, args.local_port, args.local_model, prompt, stream, load)
        else:
            content, session, sources, totals = agent(
                repo, args.local_port, args.local_model, prompt, stream,
                read_event_observer=read_event_observer)
    return parse_object(content), session, sources, {**totals, "seconds": round(time.monotonic() - start, 3)}


def live(args, repo, base, case, expected, brief):
    def launch(stage, prompt, handoff=None):
        if args.local_port:
            return start_local(args, repo, base, stage, prompt, handoff, brief)
        return start_agent(agent_command(repo, args.binary, base, handoff, brief, prompt), repo, base, stage)

    before, source_id, sources, predecessor = launch("predecessor", predecessor_prompt(case, expected))
    capture_hits = score(before, expected, CAPTURE)
    capture_grounded = any(expected["observed_line"] in text for text in sources)
    record = {"capture_hits": capture_hits, "capture_grounded": int(capture_grounded),
              **{f"predecessor_{key}": val for key, val in predecessor.items()}}
    can_capture = (predecessor["valid"] and source_id
                   and all(isinstance(before.get(key), str) and before[key].strip() for key in CAPTURE)
                   and before["path"] in git(repo, "ls-files").splitlines())
    if not can_capture:
        return {**record, "recovery_hits": 0, "historical_hits": 0, "current_line_hit": 0,
                "validation_status_hit": 0, "recovery_grounded": 0, "passed": 0}
    handoff = capture(repo, args.binary, base, before, source_id)
    source_edit(repo, case)
    after, successor_id, sources, successor = launch("successor", SUCCESSOR_PROMPT, handoff)
    recovered = score(after, expected, RECOVERY)
    grounded = any(expected["current_line"] in text for text in sources)
    distinct = bool(successor_id and successor_id != source_id)
    return {**record, "recovery_hits": recovered, "historical_hits": score(after, expected, CAPTURE),
            "current_line_hit": score(after, expected, ("current_line",)),
            "validation_status_hit": score(after, expected, ("validation_status",)),
            "validation_claimed_current": int(after.get("validation_status") == "current"),
            "recovery_grounded": int(grounded),
            "distinct_sessions": int(distinct),
            "passed": int(distinct and capture_grounded and grounded and successor["valid"]
                          and capture_hits == len(CAPTURE) and recovered == len(RECOVERY)),
            **{f"successor_{key}": val for key, val in successor.items()}}


def run(args, work, progress=None):
    encoded = CASES.read_bytes()
    cases = [case for case in json.loads(encoded) if not args.repo or case["name"] in args.repo]
    if not cases:
        raise SystemExit("No matching evaluation repos")
    rows = []
    for i, case in enumerate(cases):
        for brief in ([False, True] if i % 2 == 0 else [True, False]):
            mode = "brief" if brief else "full"
            base = work / case["name"] / mode
            base.mkdir(parents=True)
            repo = checkout(case, base, args.fixtures)
            expected = gold(case, repo)
            if args.run_paid or args.local_port:
                metrics = live(args, repo, base, case, expected, brief)
                study = "qoder_pilot" if args.run_paid else "llama_cpp_pilot"
            else:
                metrics = preflight(args, repo, base, case, expected, brief)
                study = "offline_preflight"
            rows.append({"repo": case["name"], "language": case["language"], "mode": mode,
                         "head": case["head"], "manifest_sha256": hashlib.sha256(encoded).hexdigest(),
                         "study": study, **metrics})
            print(case["name"], mode, metrics, file=sys.stderr, flush=True)
            if progress is not None:
                print(json.dumps(rows[-1], ensure_ascii=False), file=progress, flush=True)
    writer = csv.DictWriter(sys.stdout, fieldnames=list(dict.fromkeys(k for r in rows for k in r)),
                            delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    if sys.argv[1:2] == ["proxy"]:
        for arg in ("binary", "repo", "db", "home"):
            parser.add_argument(f"--{arg}", type=Path, required=True)
        parser.add_argument("--handoff", required=True)
        parser.add_argument("--brief", action="store_true")
        run_proxy(parser.parse_args(sys.argv[2:]))
        return
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--fixtures", type=Path, help="Directory of pinned public Git checkouts")
    parser.add_argument("--repo", action="append", default=[])
    parser.add_argument("--out", type=Path, help="New directory for live run logs and workspaces")
    parser.add_argument("--require-task-ranges", action="store_true",
                        help="Require that offline preflight handoffs locate the changed line")
    backend = parser.add_mutually_exclusive_group()
    backend.add_argument("--run-paid", action="store_true", help="Launch remote model sessions and spend credits")
    backend.add_argument("--local-port", type=int, help="Use a local llama.cpp server on 127.0.0.1")
    parser.add_argument("--local-model", help="Model alias served by the local llama.cpp process")
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    if args.require_task_ranges and (args.run_paid or args.local_port):
        parser.error("--require-task-ranges applies to the offline preflight")
    if args.run_paid or args.local_port:
        if args.out is None:
            parser.error("a live run requires --out")
        if args.run_paid and not shutil.which("qodercli"):
            parser.error("--run-paid requires qodercli")
        if args.local_port and not args.local_model:
            parser.error("--local-port requires --local-model")
        out = args.out.resolve()
        out.mkdir(mode=0o700)
        with (out / "metrics.jsonl").open("x") as progress:
            run(args, out, progress)
    else:
        with tempfile.TemporaryDirectory(prefix="memora-agent-continuity-") as root:
            run(args, Path(root).resolve())


if __name__ == "__main__":
    main()
