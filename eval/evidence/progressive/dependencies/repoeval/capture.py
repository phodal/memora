"""Capture paired Memora task pages or Auggie excerpts on frozen public source."""
import argparse
from collections import defaultdict
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
from time import perf_counter

HERE = Path(__file__).resolve().parent
CAPS = ((2048, None), (2048, 512), (4096, None), (4096, 1024))


class Memora:
    def __init__(self, binary, project, work, mode, position):
        env = {k: v for k, v in os.environ.items() if not k.startswith("MEMORA_")}
        env["MEMORA_CODE_DICTIONARY"] = "1"
        flag = "MEMORA_CALLSITE_PAIRING" if position else "MEMORA_EVAL_DIRECT_DEPENDENCY"
        env[flag] = mode
        self.proc = subprocess.Popen(
            [binary, "--project", project, "--db", work / f"{project.name}-{mode}.sqlite",
             "--home", work / "home", "mcp", "--code"],
            env=env, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        )
        self.seq = 0

    def __enter__(self):
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": {"name": "memora-repoeval", "version": "1"}})
        self.rpc("notifications/initialized", {}, notification=True)
        return self

    def __exit__(self, *exc):
        self.proc.stdin.close()
        self.proc.wait(timeout=30)

    def rpc(self, method, params, notification=False):
        self.seq += 1
        request = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notification:
            request["id"] = self.seq
        print(json.dumps(request), file=self.proc.stdin, flush=True)
        if not notification:
            reply = json.loads(self.proc.stdout.readline())
            assert reply.get("id") == self.seq and "error" not in reply, reply
            return reply["result"]
        return None

    def call(self, name, arguments):
        start = perf_counter()
        response = self.rpc("tools/call", {"name": name, "arguments": arguments})
        ms = (perf_counter() - start) * 1000
        assert not response.get("isError"), response
        wire = response["content"][0]["text"]
        return wire, ms

    def task(self, q, byte_cap, tokens):
        args = dict(query=q, lexical=True, intent="what", budget_bytes=byte_cap)
        if tokens is not None:
            args["budget_tokens"] = tokens
        wire, ms = self.call("code.task", args)
        page = json.loads(wire)
        assert page["used_bytes"] == len(wire.encode()) <= byte_cap
        assert page.get("limit_tokens") == tokens
        return {"page": page, "ms": ms}

    def search(self, q):
        wire, ms = self.call("code.search", dict(query=q, limit=12, full=True))
        result = json.loads(wire)
        assert not result["stale"] and not result["semantic"]
        return {"hits": result["hits"], "ms": ms}


def batches(project, cases, opts):
    modes = tuple(opts.modes.split(","))
    with ExitStack() as stack:
        engines = {
            mode: stack.enter_context(Memora(opts.binary, project, opts.work, mode, opts.position))
            for mode in modes
        }
        for engine in engines.values():
            engine.task("Describe the repository layout.", 2048, None)
        for i, case in enumerate(cases):
            for j, lang in enumerate(("en", "zh")):
                q = prompt(case, lang, opts.position)
                for k, (cap, tokens) in enumerate(CAPS):
                    order = modes if (i + j + k) % 2 == 0 else modes[::-1]
                    results = {mode: engines[mode].task(q, cap, tokens) for mode in order}
                    yield dict(id=case["id"], lang=lang, cap=cap, tokens=tokens, results=results)
                search = engines[modes[0]].search(q)
                yield dict(id=case["id"], lang=lang, search=search)


def prompt(case, lang, position):
    text = case[lang]
    return f"{text} `{case['caller'][0]}:{case['site'][0]}`" if position else text


def auggie(project, cases, opts):
    sys.path.insert(0, str(HERE.parents[3]))
    import compare

    queries = [(case, lang) for case in cases for lang in opts.auggie_languages.split(",")]
    compare.CASES = [{"query": prompt(case, lang, opts.position)} for case, lang in queries]

    def save(i, response, ms):
        assert not response.get("isError"), response
        body = "\n".join(block["text"] for block in response["content"] if block["type"] == "text")
        assert "Path: " in body, body[:200]
        case, lang = queries[i]
        yield dict(id=case["id"], lang=lang, body=body, ms=ms)

    yield from compare.augment(project, save, require_index=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshots", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--modes", default="0,1")
    parser.add_argument("--cases", type=Path, default=HERE / "cases.jsonl")
    parser.add_argument("--position", action="store_true",
                        help="Include the explicit file:line reference and compare the call-site packer.")
    parser.add_argument("--auggie", action="store_true")
    parser.add_argument("--auggie-languages", default="en")
    parser.add_argument("--only", nargs="*")
    opts = parser.parse_args()
    if not opts.auggie and not opts.binary:
        parser.error("--binary is required for Memora")
    opts.work.mkdir(exist_ok=True)
    groups = defaultdict(list)
    with opts.cases.open() as stream:
        for case in map(json.loads, stream):
            groups[case["repo"]].append(case)
    for repo, cases in groups.items():
        if opts.only and repo not in opts.only:
            continue
        project = (opts.snapshots / repo).resolve()

        def git(*args):
            return subprocess.check_output(["git", "-C", project, *args], text=True).strip()
        assert git("rev-parse", "HEAD^{tree}") == cases[0]["tree"] and not git("status", "--porcelain", "--ignored")
        capture = auggie if opts.auggie else batches
        print(f"Capturing {repo} with {len(cases)} cases", file=sys.stderr, flush=True)
        for row in capture(project, cases, opts):
            print(json.dumps(row, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
