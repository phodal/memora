"""Exercise the CLI outbox and verify the wire signature with an independent receiver."""
import hmac
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer


class Receiver(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        payload = self.rfile.read(int(self.headers["Content-Length"]))
        signed = self.headers["Memora-Timestamp"].encode() + b"." + payload
        expected = "sha256=" + hmac.digest(self.server.key.encode(), signed, "sha256").hex()
        assert hmac.compare_digest(self.headers["Memora-Signature"], expected)
        event = json.loads(payload)
        assert set(event) == {"memory_id", "id", "event", "created_at"}
        self.server.events.append(event)
        if len(self.server.events) == 1:
            self.send_response(307)
            self.send_header("Location", "/never-follow")
        else:
            self.send_response(204)
        self.end_headers()


def run(binary, root, server):
    def cli(*args, fail=False):
        proc = subprocess.run(
            [binary, "--db", root / "db", "--project", root, "--home", root, *map(str, args)],
            env=dict(os.environ, MEMORA_WEBHOOK_SECRET=server.key),
            text=True, capture_output=True, timeout=10)
        assert bool(proc.returncode) == fail, proc
        if not fail:
            return json.loads(proc.stdout)

    a = cli("store", "Preserve the idempotency key on payment retries.")
    cli("review", a, "approve")
    cli("lifecycle", "sweep")
    cli("webhook", "configure", "http://example.invalid/", fail=True)
    cli("webhook", "configure", "https://user:secret@example.invalid", fail=True)
    url = f"http://127.0.0.1:{server.server_port}/events"
    assert cli("webhook", "configure", url)["queued"] == 0
    b = cli("store", "Generate a new idempotency key on payment retries.")
    cli("review", b, "approve")
    cli("lifecycle", "sweep")
    cli("lifecycle", "sweep")
    cli("review", b, "revoke")
    assert cli("webhook", "status")["queued"] == 3
    assert not server.events
    cli("webhook", "configure", url + "/other", fail=True)
    cli("webhook", "flush", fail=True)
    assert cli("webhook", "status")["pending_attempts"] == 1
    assert cli("webhook", "flush")["sent"] == 3
    assert server.events[0] == server.events[1]
    assert [e["event"] for e in server.events[1:]] == ["recorded", "refreshed", "retracted"]
    assert cli("webhook", "flush")["sent"] == 0
    cli("review", a, "revoke")
    assert cli("webhook", "disable")["queued"] == 0
    assert cli("webhook", "configure", url)["queued"] == 0
    print("Signed metadata, redirect refusal, ordered retry and opt-out passed.")


if __name__ == "__main__":
    with HTTPServer(("127.0.0.1", 0), Receiver) as server, tempfile.TemporaryDirectory() as tmp:
        server.key = secrets.token_hex(32)
        server.events = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run(sys.argv[1] if len(sys.argv) > 1 else "target/debug/memora", Path(tmp), server)
        finally:
            server.shutdown()
