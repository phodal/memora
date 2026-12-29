"""Inspect actual OpenCode task lists, permissions and cold start in fresh stdio processes."""
import csv
import json
import os
import statistics
import sys
import time

from agent import HERE
sys.path.insert(0, str(HERE.parent))
from bench import client


def observe(binary, mode, flags=()):
    start = time.perf_counter_ns()
    with client(binary, mode, flags=flags) as send:
        tools = send("tools/list", {})["tools"]
        elapsed = (time.perf_counter_ns() - start) / 1e6
    return {t["name"]: t for t in tools}, elapsed


def main(previous, candidate):
    os.environ["MEMORA_TOOL_PRELOAD_ZH"] = "1"
    os.environ["MEMORA_TOOL_TASK_FOCUS"] = "1"
    initial = {}
    for mode in ("default", "code"):
        times = [[], []]
        for n in range(30):
            for i in ((0, 1) if n % 2 else (1, 0)):
                tools, ms = observe((previous, candidate)[i], mode)
                times[i].append(ms)
                assert tools == initial.setdefault(mode, tools)
        print(mode, "process launch → initial tools/list, milliseconds (median, P95)",
              [(round(statistics.median(g), 2), round(sorted(g)[28], 2)) for g in times], file=sys.stderr)
    reference = initial["code"]
    with (HERE / "agent-cases.tsv").open() as f:
        cases = list(csv.DictReader(f, delimiter="\t"))
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(["id", "language", "before", "after", "before_bytes", "after_bytes"])
    for i, case in enumerate(cases, 1):
        for lang in ["zh", "en"]:
            q = case[lang] + (" 仅答结果与文件名。" if lang == "zh" else " Reply with the answer and filename only.")
            flags = ["--tool-task", q]
            a, b = [observe(binary, "code", flags)[0] for binary in (previous, candidate)]
            for name in set(a) & set(b):
                assert a[name]["inputSchema"] == b[name]["inputSchema"]
            for name in set(b) - set(a):
                assert b[name]["annotations"]["readOnlyHint"] is True
            extra = [",".join(sorted(set(x) - set(reference))) for x in (a, b)]
            sizes = [len(json.dumps(list(x.values()), ensure_ascii=False, separators=(",", ":")).encode()) for x in (a, b)]
            writer.writerow([i, lang, *extra, *sizes])
    # Reconnect with zero budget, a disabled namespace, and a delegated
    # grant. Task visibility cannot satisfy discovery on that connection.
    flags = ["--tool-task", "函数定义"]
    limited = [*flags, "--tool-task-tokens", "0"]
    assert observe(candidate, "code", limited)[0].keys() == reference.keys()
    pinned = observe(candidate, "code", [*limited, "--pin-tool", "code.path"])[0]
    assert pinned.keys() == reference.keys() | {"code.path"}
    assert not any(name.startswith("code.") for name in observe(candidate, "default", flags)[0])
    with client(candidate, "code", grants=["code.def"], flags=flags) as send:
        assert "code.def" in {t["name"] for t in send("tools/list", {})["tools"]}
        args = dict(call="code.def", arguments={"symbol": "x"})
        denied = send("tools/call", dict(name="tool.search", arguments=args))
        assert denied["isError"] and "discover" in denied["content"][0]["text"]
    os.environ["MEMORA_TOOL_TASK_FOCUS"] = "0"
    assert observe(candidate, "code", flags)[0] == observe(previous, "code", flags)[0]
    os.environ["MEMORA_TOOL_PRELOAD_ZH"] = "0"
    os.environ["MEMORA_TOOL_TASK_FOCUS"] = "1"
    assert observe(candidate, "code", limited)[0] == reference


if __name__ == "__main__":
    main(*sys.argv[1:])
