"""Compare two local Memora binaries in independent synthetic projects, offline by default."""
import argparse
from contextlib import contextmanager
import http.client
import json
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import time


def git(root, *args):
    subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                    "-c", "commit.gpgsign=false", *args], cwd=root, check=True)


@contextmanager
def stdio(command, profile):
    process = subprocess.Popen([*command, "mcp", "--tool-profile", profile],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def send(method, **params):
        message = dict(jsonrpc="2.0", method=method, params=params)
        if not method.startswith("notifications"):
            message["id"] = 1
        process.stdin.write(json.dumps(message) + "\n")
        process.stdin.flush()
        while "id" in message:
            answer = json.loads(process.stdout.readline())
            if "id" in answer:
                return answer["result"]

    try:
        send("initialize", protocolVersion="2025-06-18", capabilities={},
             clientInfo={"name": "continuous-probe", "version": "1"})
        send("notifications/initialized")
        yield send
    finally:
        process.stdin.close()
        process.wait(timeout=5)


def recall(send, arguments):
    result = send("tools/call", name="memory.recall", arguments=arguments)
    assert not result.get("isError"), result
    return result["content"][0]["text"]


def local_agent(send, port, revoked):
    """Expose just one real MCP read, mapping its dotted name to a function name."""
    tool = next(t for t in send("tools/list")["tools"] if t["name"] == "memory.recall")
    tools = [dict(type="function", function=dict(name="memory_recall",
                  description=tool["description"], parameters=tool["inputSchema"]))]
    messages = [
        dict(role="system", content="Answer repository-specific questions from project evidence only. If unsupported answer UNKNOWN."),
        dict(role="user", content="Which exact gateway header is required for payment retries here? Cite the project record you used."),
    ]
    steps = []
    for turn in range(3):
        payload = dict(model="llama3.1:8b", stream=False, messages=messages,
                       tools=tools if turn < 2 else [],
                       options=dict(temperature=0, num_ctx=4096, num_predict=192))
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=90)
        try:
            conn.request("POST", "/api/chat", json.dumps(payload), {"Content-Type": "application/json"})
            reply = conn.getresponse()
            assert reply.status == 200, reply.status
            result = json.load(reply)
        finally:
            conn.close()
        message = result["message"]
        messages.append(message)
        steps.append([result.get("prompt_eval_count"), result.get("eval_count")])
        if not message.get("tool_calls"):
            break
        for call in message["tool_calls"]:
            function = call["function"]
            assert function["name"] == "memory_recall"
            wire = recall(send, function["arguments"])
            assert "X-Pearl" not in wire and ("X-Zircon" in wire) != revoked, wire
            messages.append(dict(role="tool", tool_name=function["name"], content=wire))
    text = message["content"]
    assert any(m["role"] == "tool" for m in messages), messages
    assert ("X-Zircon-419" in text) != revoked and "X-Pearl" not in text, text
    return dict(answer=text, tokens=steps)


def probe(base, binary, candidate, port):
    main, linked, other = (base / name for name in ["main", "linked", "other"])
    git(base, "init", "-q", "main")
    git(base, "init", "-q", "other")
    for repo in [main, other]:
        git(repo, "remote", "add", "origin", "https://example.invalid/api.git")
    (main / "payment.rs").write_text("fn pay() {}")
    git(main, "add", ".")
    git(main, "commit", "-qm", "pay")
    git(main, "worktree", "add", "-q", "--detach", linked, "HEAD")

    def cmd(repo):
        return [binary, "--db", base / "test.sqlite", "--home", base, "--project", repo]

    def cli(repo, *args):
        return json.loads(subprocess.check_output([*cmd(repo), *map(str, args)], timeout=15))

    rule = "For payment retries in payment.rs use X-Zircon-419."
    shared = cli(main, "store", rule, *(["--scope", "repository"] if candidate else []))
    private = cli(main, "store", "payment private rule payment.rs")
    cli(main, "review", private, "approve")
    report = {}

    with stdio(cmd(linked), "standard") as send:
        def mcp():
            return json.loads(recall(send, {"task": "payment"}))["text"]

        def check(stage):
            hook = subprocess.check_output([*cmd(linked), "hook", "pre-edit"], text=True,
                                           input='{"file":"payment.rs"}', timeout=15)
            texts = [cli(linked, "recall", "payment")["text"], mcp(), hook]
            report[stage] = [rule in t for t in texts]
            assert all("private" not in t for t in texts)
            assert report[stage] == [candidate and stage in ("approved", "restored")] * 3, report

        check("pending")
        cli(main, "review", shared, "approve")
        assert rule in cli(main, "recall", "payment")["text"]
        assert cli(other, "recall", "payment")["text"] == ""
        check("approved")
        times = []
        for _ in range(31):
            start = time.perf_counter()
            text = mcp()
            times.append((time.perf_counter() - start) * 1000)
        times = sorted(times[1:])
        report.update(p50_ms=round(median(times), 2), p95_ms=round(times[28], 2), context=text)
        cli(main, "locus", shared, "--path", "payment.rs")
        (linked / "payment.rs").write_text("fn refund() {}")
        check("drift")
        git(linked, "restore", "payment.rs")
        check("restored")
        cli(main, "review", shared, "revoke")
        check("revoked")

    if candidate and port:
        # Separate evidence and fresh messages on each side of the revocation.
        record = cli(main, "store", "For payment retries the mandatory gateway header is X-Zircon-419. Preserve its original value.",
                     "--scope", "repository")
        hidden = cli(main, "store", "For payment retries send private header X-Pearl-539.")
        for key in (record, hidden):
            cli(main, "review", key, "approve")
        with stdio(cmd(linked), "lean") as send:
            report["before_revoke"] = local_agent(send, port, False)
            cli(main, "review", record, "revoke")
            report["after_revoke"] = local_agent(send, port, True)

    for repo, second in [(linked, "Generate a new idempotency key on payment retries."),
                         (other, "Only generate a new idempotency key on payment retries if the order is closed.")]:
        for claim in ["Preserve the idempotency key on payment retries.", second]:
            cli(repo, "review", cli(repo, "store", claim), "approve")
        queued = cli(repo, "lifecycle", "sweep")["queued"]
        report[repo.name + "_queued"] = queued
        assert queued == (2 if candidate and repo == linked else 0), report
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--ollama-port", type=int, help="Explicitly test llama3.1:8b on loopback")
    args = parser.parse_args()
    for candidate, path in enumerate((args.before, args.after)):
        with tempfile.TemporaryDirectory() as folder:
            print(json.dumps(probe(Path(folder), path.resolve(), bool(candidate), args.ollama_port),
                             ensure_ascii=False, indent=2), flush=True)
