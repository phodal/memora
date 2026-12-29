"""Compare initial MCP tools, including all fields, for each English task."""

import csv
import hashlib
import json
import os
import sys
import tempfile
from pathlib import Path

from agent import HERE
from expanded import cases

sys.path.insert(0, str(HERE.parent))
from bench import client


def encode(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def identity(value):
    return hashlib.sha256(encode(value)).hexdigest()


def main(reference, guarded):
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(["id", "repo", "arm", "tools", "schema_hash", "catalog_hash", "bytes"])
    for i, case in enumerate(cases(), 1):
        prompt = case["query"] + " Reply with the answer and filename only."
        for arm in ("main", "default", "focus"):
            binary = reference if arm == "main" else guarded
            os.environ["MEMORA_TOOL_TASK_FOCUS"] = str(int(arm == "focus"))
            flags = ["--tool-task", prompt]
            with tempfile.TemporaryDirectory() as root, client(
                binary, "code", flags=flags, fixture=Path(root)
            ) as send:
                tools = send("tools/list", {})["tools"]
            inputs = {t["name"]: t["inputSchema"] for t in tools}
            writer.writerow(
                [
                    i,
                    case["repo"],
                    arm,
                    ",".join(inputs),
                    identity(inputs),
                    identity(tools),
                    len(encode(tools)),
                ]
            )


if __name__ == "__main__":
    main(*sys.argv[1:])
