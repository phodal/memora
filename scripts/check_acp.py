"""Exercise Memora's ACP process transport without an external provider."""
import http.client
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
import time


def agent():
    def emit(**fields):
        print(json.dumps(dict(jsonrpc="2.0", **fields)), flush=True)

    def config(value):
        return [dict(id="model", type="select", category="model", name="Model",
                     currentValue=value, options=[dict(value=v, name=v) for v in ("small", "large")])]

    turns = 0
    for line in sys.stdin:
        message = json.loads(line)
        method = message.get("method")
        if method == "initialize":
            emit(id=message["id"], result=dict(protocolVersion=1, agentCapabilities={}))
        elif method == "session/new":
            assert Path(message["params"]["cwd"]).name == "demo"
            emit(id=message["id"], result=dict(sessionId="demo",configOptions=config("small"),
                 modes=dict(currentModeId="read", availableModes=[dict(id=i,name=i) for i in ("read","plan")])))
        elif method == "session/set_mode":
            assert message["params"]["modeId"]=="plan"
            emit(id=message["id"],result={})
        elif method == "session/set_config_option":
            assert message["params"]["configId"]=="model" and message["params"]["value"]=="large"
            emit(id=message["id"],result=dict(configOptions=config("large")))
        elif method == "session/prompt":
            turns += 1
            assert message["params"]["prompt"][0]["text"] == "hello"
            request = message["id"]
            emit(method="session/update", params=dict(sessionId="demo",update=dict(
                 sessionUpdate="tool_call",toolCallId="1",title="Test",status="in_progress")))
            emit(method="session/update", params=dict(sessionId="demo",update=dict(
                 sessionUpdate="tool_call_update",toolCallId="1",status="failed")))
            emit(id=400, method="session/request_permission", params=dict(
                sessionId="demo", toolCall=dict(toolCallId="1", title="Test"),
                options=[dict(optionId="yes", name="Allow", kind="allow_once")]))
        elif message.get("id") == 400:
            assert message["result"]["outcome"]["outcome"] == "cancelled"
            for part in ("received ", str(turns)):
                emit(method="session/update", params=dict(sessionId="demo", update=dict(
                    sessionUpdate="agent_message_chunk", content=dict(type="text", text=part))))
            emit(id=request, result=dict(stopReason="end_turn"))


def check(folder):
    project = folder / "demo"
    project.mkdir()
    (project / "AGENTS.md").write_text("This project uses a synthetic policy")
    cli = ["target/debug/memora", "--db", folder / "test.db",
           "--home", folder, "--project", project]
    subprocess.check_output([*cli, "scan"])
    assert not json.loads(subprocess.check_output([*cli, "inbox"]))
    memory = json.loads(subprocess.check_output([*cli, "search", "synthetic"]))[0]["id"]
    command = f'"{sys.executable}" "{Path(__file__).resolve()}" agent'
    server = subprocess.Popen([*cli, "web"], stdout=subprocess.PIPE, text=True,
                              env=dict(os.environ, MEMORA_ACP_AGENT=command))
    try:
        origin, key = server.stdout.readline().strip().split("/#")

        def chat(action="read", expected=200, **extra):
            conn = http.client.HTTPConnection("127.0.0.1", int(origin.split(":")[-1]), timeout=5)
            conn.request("POST", "/api", json.dumps(dict(op="chat", action=dict(type=action, **extra))),
                         {"Origin": origin, "X-Memora": key, "Content-Type": "application/json"})
            response = conn.getresponse()
            assert response.status == expected
            return json.loads(response.read()).get("chat")

        chat("ask", 422, question="hello", reference=memory)
        for scope in ("personal","recall","timeline","conflicts"):
            chat("ask",422,question="hello",scope=scope)
        for i in (1, 2):
            state = chat("ask", question="hello")
            deadline = time.monotonic() + 8
            while state["running"] and time.monotonic() < deadline:
                time.sleep(.05)
                state = chat()
            assert not state["running"] and not state["error"], state
            assert state["messages"][-1]["answer"] == f"received {i}"
            assert state["messages"][-1]["tools"]["1"]==["Test","failed"]
        chat("configure",422,model=True,value="invalid")
        for model,value in [(False,"plan"),(True,"large")]:
            state=chat("configure",model=model,value=value)
            deadline=time.monotonic()+5
            while state["configuring"] and time.monotonic()<deadline:
                time.sleep(.05)
                state=chat()
            assert not state["configuring"] and not state["error"]
            assert (state["model"]["currentValue"] if model else state["modes"]["currentModeId"])==value
        assert not chat("clear")["messages"]
    finally:
        server.terminate()
        server.wait(timeout=5)


def rpc(proc, payload):
    proc.stdin.write(json.dumps(payload) + "\n")
    proc.stdin.flush()


def start_reader(proc):
    lines = queue.Queue()

    def pump():
        for line in proc.stdout:
            lines.put(line)
        lines.put(None)

    threading.Thread(target=pump, daemon=True).start()
    return lines


def read_until(proc, lines, predicate, timeout=8):
    deadline = time.monotonic() + timeout
    messages = []
    while time.monotonic() < deadline:
        remaining = deadline - time.monotonic()
        try:
            line = lines.get(timeout=max(remaining, 0.01))
        except queue.Empty:
            break
        if not line:
            break
        message = json.loads(line)
        messages.append(message)
        if predicate(message, messages):
            return messages
    proc.terminate()
    raise AssertionError(messages)


def check_server(folder):
    project = folder / "demo"
    project.mkdir()
    (project / "AGENTS.md").write_text("Keep ACP sessions bound to one project")
    cli = ["target/debug/memora", "--db", folder / "test.db",
           "--home", folder, "--project", project]
    subprocess.check_output([*cli, "scan"])
    assert not json.loads(subprocess.check_output([*cli, "inbox"]))
    source = json.loads(subprocess.check_output([*cli, "search", "ACP"]))[0]["id"]
    subprocess.check_output([*cli, "propose-source", str(source)])
    inbox = json.loads(subprocess.check_output([*cli, "inbox"]))
    assert inbox, inbox
    subprocess.check_output([*cli, "review", str(inbox[0]["id"]), "approve"])
    env = dict(os.environ, MEMORA_ACP_HOLD_MS="400")
    server = subprocess.Popen([*cli, "acp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True, env=env)
    lines = start_reader(server)
    try:
        rpc(server, dict(jsonrpc="2.0", id=1, method="initialize",
                         params=dict(protocolVersion=1, clientCapabilities={})))
        initialized = read_until(server, lines, lambda message, _: message.get("id") == 1)
        result = initialized[-1]["result"]
        assert result["protocolVersion"] == 1, result
        assert result["agentInfo"]["name"] == "memora", result

        rpc(server, dict(jsonrpc="2.0", id=2, method="session/new",
                         params=dict(cwd=str(project), mcpServers=[])))
        created = read_until(server, lines, lambda message, _: message.get("id") == 2)
        session = created[-1]["result"]["sessionId"]
        assert session, created

        rpc(server, dict(jsonrpc="2.0", id=3, method="session/prompt",
                         params=dict(sessionId=session, prompt=[dict(type="text", text="ACP sessions")])))
        prompted = read_until(
            server,
            lines,
            lambda message, _: message.get("id") == 3,
        )
        updates = [message for message in prompted if message.get("method") == "session/update"]
        assert updates, prompted
        assert prompted[-1]["result"]["stopReason"] == "end_turn", prompted
        answer = "".join(
            update["params"]["update"].get("content", {}).get("text", "")
            for update in updates
            if update["params"]["update"].get("sessionUpdate") == "agent_message_chunk"
        )
        assert "Keep ACP sessions bound to one project" in answer, answer

        rpc(server, dict(jsonrpc="2.0", id=4, method="session/prompt",
                         params=dict(sessionId=session, prompt=[dict(type="text", text="ACP sessions")])))
        read_until(server, lines, lambda message, _: message.get("method") == "session/update")
        rpc(server, dict(jsonrpc="2.0", method="session/cancel", params=dict(sessionId=session)))
        cancelled = read_until(server, lines, lambda message, _: message.get("id") == 4)
        assert cancelled[-1]["result"]["stopReason"] == "cancelled", cancelled
    finally:
        if server.stdin:
            server.stdin.close()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait(timeout=5)
            raise
        assert server.returncode == 0, server.returncode


if __name__ == "__main__":
    if sys.argv[1:] == ["agent"]:
        agent()
    else:
        with tempfile.TemporaryDirectory() as root:
            check(Path(root))
        with tempfile.TemporaryDirectory() as root:
            check_server(Path(root))
        print("ACP session, streamed messages, permission denial, attachment isolation and memora acp server passed")
