"""Exercise the experimental decision replacement wire over stdio."""
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from protocol import init_repo, server


def check(binary, root):
    repo, db, home = root / "repo", root / "index.sqlite", root / "home"
    prior = "docs/adr/001-cache.md"
    current = "docs/adr/002-policy.md"
    other = "docs/adr/002-second.md"
    retired = "Use a volatile cache with short timeouts."
    accepted = "# Event journal\n\nStatus: Accepted\n\n## Decision\n\nUse an append-only journal.\n"
    predecessor = f"# Volatile failover cache\n\nStatus: Superseded by [replacement](002-policy.md)\n\n## Decision\n\n{retired}\n"
    normal = "docs/adr/003-archive.md"
    init_repo(repo, {
        "README.md": "".join(f"## Reference entry {i}\n\nReference material.\n\n" for i in range(220)),
        prior: predecessor,
        current: accepted,
        normal: "# Durable metrics archive\n\nStatus: Accepted\n\n## Decision\n\nArchive daily metrics.\n",
        "docs/adr/004-external.md": "# Volatile failover cache\n\nStatus: Superseded by [external](../../../external.md)\n\n## Decision\n\nIgnored.\n",
    })
    (root / "external.md").write_text(accepted)
    with server(binary, repo, db, home, "--pin-tool", "knowledge.build", code=False) as build:
        build("knowledge.build")
        with server(binary, repo, db, home, "--memory-only", code=False) as call:
            def recall(query="volatile failover cache"):
                pack, _ = call("knowledge.recall", query=query, budget=8192, compact=True)
                assert retired not in str(pack)
                assert not any(ref["path"] == prior for f in pack["findings"]
                               for ref in f["source_refs"] if isinstance(ref, dict))
                return pack["findings"]

            findings = recall()
            routes = [f for f in findings if f.get("replaces")]
            assert len(routes) == 1, findings
            route = routes[0]
            assert route["source_refs"] == [{"path": current, "line": 7}, {"path": current, "line": 3}]
            assert route["replaces"] == {"path": prior, "line": 3}
            assert "append-only" in route["statement"]
            ordinary = recall("durable metrics archive")
            assert any(f["statement"] == "Archive daily metrics." for f in ordinary)

            # A changed source must not support an index-derived replacement.
            (repo / prior).write_text(predecessor.replace("short", "long"))
            assert all("replaces" not in f for f in recall())
            (repo / prior).write_text(predecessor)
            (repo / current).write_text(accepted.replace("Accepted", "Withdrawn"))
            assert all("replaces" not in f for f in recall())
            build("knowledge.build")
            assert all("replaces" not in f for f in recall())

            (repo / current).write_text(accepted)
            (repo / other).write_text(accepted.replace("Event journal", "Durable checklist"))
            (repo / prior).write_text(predecessor.replace("[replacement](002-policy.md)", "ADR 2"))
            build("knowledge.build")
            assert all("replaces" not in f for f in recall())
            (repo / other).unlink()
            build("knowledge.build")
            assert any("replaces" in f for f in recall())
            (repo / current).unlink()
            (repo / current).symlink_to(root / "external.md")
            assert all("replaces" not in f for f in recall())


if __name__ == "__main__":
    with TemporaryDirectory(prefix="memora-adr-replacement-protocol-") as directory:
        check(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    print("decision replacement checks passed")
