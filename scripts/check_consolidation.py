"""Local synthetic model. A review must not trigger another inference pass."""
from http.server import BaseHTTPRequestHandler
from socketserver import TCPServer
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, value):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/props":
            return self.reply(dict(model_alias="fixture", build_info="fixture", total_slots=1))
        assert self.path == "/v1/models"
        self.reply(dict(data=[dict(id="fixture", owned_by="llamacpp")]))

    def do_POST(self):
        self.server.requests += 1
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path == "/v1/embeddings":
            if self.server.offline:
                return self.send_error(503)
            def vector(text):
                relevant = "人工审核" in text or "human review" in text
                return ([1, 0] if relevant else [0, 1]) + [0] * 1022
            return self.reply(dict(model=payload["model"], data=[
                dict(index=i, embedding=vector(text)) for i, text in enumerate(payload["input"])]))
        assert self.path == "/v1/chat/completions"
        data = json.loads(payload["messages"][1]["content"])
        properties = payload["response_format"]["json_schema"]["schema"]["properties"]
        if "claims" in properties:
            result = dict(claims=[dict(title="数据库迁移", kind="constraint",
                                       content="数据库迁移必须可回滚", sources=[data[0]["id"]])])
        elif "groups" in properties:
            result = dict(groups=[dict(keep=1, same=[])], conflicts=[])
        else:
            result = dict(ids=[data["quotes"][0]["id"]], aliases="rollback", same=0, opposite=0)
        self.reply(dict(choices=[dict(finish_reason="stop", message=dict(content=json.dumps(result)))]))


def check(root, server):
    def run(*args):
        return json.loads(subprocess.check_output([
            "target/debug/memora", "--home", root, "--project", root, "--db", root / "local.db", *args],timeout=20))

    rules = root / "AGENTS.md"
    rules.write_text("数据库迁移必须可回滚。\n")
    # A partial pass may cache verified responses but never publish a partial brief.
    before = server.requests
    result = run("init", "--sources", "project", "--model-limit", "1",
                 "--project-chat-port", str(server.server_address[1]))["maintenance"]["result"]
    assert result["used"]["model_requests"] == 1 and "model_limit" in result["deferred"], result
    assert server.requests == before + 1 and not run("inbox")
    resumed = run("daemon", "once")["maintenance"]["result"]
    assert "daily_limit" in resumed["deferred"] and server.requests == before + 1
    run("scan")
    command = ("consolidate", "--port", str(server.server_address[1]))
    complete = run(*command)
    assert complete["suggestions"] == 1 and complete["cached"] >= 1
    first = run("inbox")[0]["id"]
    run("review", str(first), "approve")
    calls = server.requests
    assert run(*command)["unchanged"]
    assert not run("inbox") and server.requests == calls
    rules.write_text("数据库迁移必须可回滚。\n部署前运行集成测试。\n")
    run("scan")
    assert not run(*command)["unchanged"] and server.requests > calls
    assert not run("inbox")


def check_sessions(root, server):
    db = root / "history.db"

    def run(*args):
        return json.loads(subprocess.check_output([
            "target/debug/memora", "--home", root, "--project", root, "--db", db, *args], timeout=15))

    sessions = root / ".codex/sessions"
    sessions.mkdir(parents=True)
    rows = [dict(type="session_meta", payload=dict(cwd=str(root.resolve())))]
    for text in ["保留人工审核", "生成清单"]:
        rows.append(dict(type="response_item", payload=dict(type="message", role="user", content=text)))
    (sessions / "review.jsonl").write_text("".join(json.dumps(row) + "\n" for row in rows))
    run("scan")
    with sqlite3.connect(db) as conn:
        settings = dict(embedding=server.server_address[1], chat=18884, model="")
        conn.execute("INSERT INTO local_models VALUES(1,?)", (json.dumps(settings),))
    server.offline = False
    assert run("sessions", "human review")["total"] == 0
    assert run("embed", "--history")["indexed"] == 2
    matches = run("sessions", "human review", "--agent", "codex")
    assert matches["mode"] == "hybrid" and matches["total"] == 1
    hit = matches["items"][0]
    assert hit["content"] == "保留人工审核" and hit["state"] == "source"
    window = run("session", str(hit["occurrence"]), "--after", "0")
    assert window["closing"][0]["content"] == "生成清单"
    assert not run("recall", "人工审核", "--trace")["context"]["selected"]
    server.offline = True
    matches = run("sessions", "人工审核")
    assert matches["mode"] == "embedding_offline" and matches["total"] == 1


if __name__ == "__main__":
    with TCPServer(("127.0.0.1", 0), Fixture) as server, tempfile.TemporaryDirectory() as root:
        server.requests = 0
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            check(Path(root), server)
            check_sessions(Path(root) / "project", server)
        finally:
            server.shutdown()
            thread.join()
    print("Repeated review, evidence, hybrid session search and offline fallback passed")
