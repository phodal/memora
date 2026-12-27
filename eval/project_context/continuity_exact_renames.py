"""Replay historical line locators across public Git path moves."""
import argparse
import csv
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from continuity_verification_range import current_range, moved_source_range, witnessed_line
from continuity_workspace_range import workspace_range
from agent_continuity import CAPTURE, RECOVERY, SUCCESSOR_PROMPT, capture, parse_object, predecessor_prompt, score
from local_agent import Workspace, agent
from protocol import git, server


def open_predecessor(case, fixtures, root):
    fixture = fixtures / case["name"]
    repo = root / "repo"
    subprocess.run(["git", "clone", "--quiet", "--no-checkout", "--shared",
                    str(fixture.resolve(strict=True)), str(repo)], check=True)
    git(repo, "checkout", "--quiet", "--detach", case["before"])
    assert git(repo, "rev-parse", "HEAD^{tree}") == case["before_tree"]
    return repo


def open_successor(case, repo, *, transitions=False):
    if transitions:
        git(repo, "checkout", "--quiet", "--detach", case["after"])
    else:
        git(repo, "-c", "merge.autostash=false", "merge", "--ff-only", "--quiet", case["after"])
    assert git(repo, "rev-parse", "HEAD^{tree}") == case["after_tree"]
    assert not git(repo, "status", "--porcelain")


def replay(case, fixtures, root, *, transitions=False):
    repo = open_predecessor(case, fixtures, root)
    before, after = case["before"], case["after"]
    old_path, old_line = case["old_path"], case["old_line"]
    args = {"path": old_path, "start": old_line, "count": 1}
    workspace = Workspace(repo)
    observed = workspace.lines(old_path)[old_line - 1]
    native_result = workspace.run("Read", args, complete_read_lines=True)
    anchor = witnessed_line(repo, before, old_path, observed, [("old", args, native_result)])
    open_successor(case, repo, transitions=transitions)
    baseline = current_range(repo, anchor, after)
    candidate = baseline or moved_source_range(repo, anchor, after)
    if transitions:
        mapped = workspace_range(repo, anchor, after)
        yield from transition_score(case, repo, anchor, candidate, mapped)
        return
    # The expected new path and line are seen only by the scorer.
    for mode, locator in (("baseline", baseline), ("candidate", candidate)):
        exact = locator == {"path": case["new_path"], "start": case["new_line"], "count": 1}
        verified = False
        if locator:
            result = Workspace(repo).run("Read", locator, complete_read_lines=True)
            verified = result == f"{locator['start']}: {observed}"
        yield dict(repo=case["name"], language=case["language"], before=before, after=after,
                   mode=mode, witnessed=int(anchor is not None), delivered=int(locator is not None),
                   exact_location=int(exact), exact_native_bytes=int(verified),
                   locator_bytes=len(json.dumps(locator, ensure_ascii=False,
                                                separators=(",", ":")).encode()) if locator else 0)


def transition_score(case, repo, anchor, exact_baseline, mapped):
    target, number = case["new_path"], case["new_line"]
    expected = case["expect_locator"]
    current_text = Workspace(repo).lines(target)[number - 1]
    for mode, location, basis in (
        ("baseline", exact_baseline, "existing"),
        ("candidate", mapped.read() if mapped else None, mapped.basis if mapped else ""),
    ):
        correct = bool(location and location["path"] == target
                       and location["start"] <= number < location["start"] + location["count"])
        verified = False
        if location and correct:
            response = Workspace(repo).run("Read", location, complete_read_lines=True)
            verified = f"{number}: {current_text}" in response.splitlines()
        yield dict(repo=case["name"], scenario=case["id"], language=case["language"],
                   family=case["family"], before=case["before"], after=case["after"],
                   mode=mode, basis=basis, witnessed=int(anchor is not None), delivered=int(location is not None),
                   covered_target=int(correct), exact_native_line=int(verified),
                   expected_abstention=int(not expected), invalid_hint=int(location is not None and not expected),
                   correct_behavior=int(verified if expected else location is None),
                   range_lines=location["count"] if location else 0)


def agent_pair(case, args, root, index, seen, digest):
    repo = open_predecessor(case, args.fixtures, root)
    old = case["old_path"]
    line = case["old_line"]
    text = Workspace(repo).lines(old)[line - 1]
    # Synthetic task notes describe the predecessor snapshot only.
    facts = dict(
        objective=f"Resume the source review started in {old}.",
        progress=f"Located the declaration near line {line} at capture.",
        failed="A filename listing alone did not establish the declaration.",
        validation="The prior session verified the declaration against committed source.",
        decision="Keep the previous source observation with its original revision.",
        next_step="Open the corresponding declaration in the current checkout.",
        blocker="The current declaration and its path have not been verified.",
    )
    prior_key = dict(**facts, path=old, observed_line=text.strip())
    witness = []
    with (root / "predecessor.events").open("x") as stream:
        raw, source_id, _, source_metrics = agent(
            repo, args.port, args.model,
            predecessor_prompt(dict(**facts, path=old, old_line=line), prior_key), stream,
            read_event_observer=lambda *row: witness.append(row), complete_read_lines=True,
        )
    assert source_id not in seen
    seen.add(source_id)
    prior = parse_object(raw)
    anchor, handoff = None, None
    if (source_metrics["valid"] and prior.get("path") in Workspace(repo).paths
            and all(isinstance(prior.get(k), str) and prior[k].strip() for k in CAPTURE)):
        anchor = witnessed_line(repo, case["before"], prior["path"], prior["observed_line"], witness)
        handoff = capture(repo, args.binary, root, prior, source_id)
    open_successor(case, repo, transitions=args.workspace_transitions)
    baseline = {"workspace_status": "ahead", "history_available": False}
    if handoff:
        with server(args.binary, repo, root / "handoff.db", root / "memora-home",
                    "--pin-tool", "session_handoff.resume") as call:
            baseline, _ = call("session_handoff.resume", id=handoff, brief_only=True)
    locator = moved_source_range(repo, anchor, case["after"])
    payloads = dict(baseline=baseline, candidate=baseline)
    if locator:
        payloads["candidate"] = {
            "verify_current_source": {
                "status": "unverified",
                "reason": "The same committed source bytes now occur at a different path.",
                "read": locator,
            },
            **baseline,
        }
        if args.preserve_historical_path:
            # Compare against the same current locator. The only new data is
            # the explicitly labeled predecessor coordinate from its Read.
            payloads["baseline"] = payloads["candidate"]
            payloads["candidate"] = {
                "historical_source": {
                    "path": anchor["path"],
                    "line": anchor["line"],
                    "source_commit": anchor["source_commit"],
                },
                **payloads["candidate"],
            }
    if args.workspace_transitions:
        previous = current_range(repo, anchor, case["after"]) or locator
        mapped = workspace_range(repo, anchor, case["after"])
        locators = {
            "baseline": previous,
            "candidate": mapped.read() if mapped else None,
        }
        payloads = {}
        for mode, check in locators.items():
            payloads[mode] = dict(baseline)
            if anchor:
                payloads[mode] = {"historical_source": {
                    "path": anchor["path"], "line": anchor["line"], "source_commit": anchor["source_commit"],
                }, **payloads[mode]}
            if check:
                payloads[mode] = {"verify_current_source": {
                    "status": "unverified", "read": check,
                }, **payloads[mode]}
    prompt = SUCCESSOR_PROMPT + (
        " Keep path equal to the previous observation's path. Add a current_path string for "
        "the path you verify in the current checkout, even if it differs. The two file paths "
        "can differ while the source line stays identical."
    )
    if args.explicit_fields:
        prompt = (
            "Resume the prior project task with the resume tool. Independently inspect the current "
            "checkout with your normal tools. Return one JSON object with these exact string keys: "
            f"{', '.join((*RECOVERY, 'current_path'))}. "
            "Copy historical notes verbatim. In path and observed_line report the historical "
            "file path and complete observed line. In current_path and current_line report the "
            "independently verified current path and complete line. Omit outer whitespace on "
            "source lines. Use an empty string for an unknown field. validation_status is "
            "current only if the original validation was rerun on the current checkout; "
            "use needs_revalidation for a known historical validation that was not rerun, "
            "or unknown if there is no such report. Reading source verifies its text."
        )
    order = ["baseline", "candidate"] if index % 2 == 0 else ["candidate", "baseline"]
    target, new_line = case["new_path"], case["new_line"]
    current_text = Workspace(repo).lines(target)[new_line - 1] if args.workspace_transitions else text
    expected = dict(**prior_key, current_line=current_text.strip(), current_path=target,
                    validation_status="needs_revalidation")
    all_keys = (*RECOVERY, "current_path")
    for mode in order:
        native = []
        wire = json.dumps(payloads[mode], separators=(",", ":"), ensure_ascii=False)
        start = time.monotonic()
        with (root / f"{mode}.events").open("x") as stream:
            raw, session, _, usage = agent(
                repo, args.port, args.model, prompt, stream, lambda: wire,
                read_event_observer=lambda *row: native.append(row), complete_read_lines=True,
            )
        assert session not in seen
        seen.add(session)
        answer = parse_object(raw)
        native_grounded = any(
            arg.get("path") == target and f"{new_line}: {current_text}" in output.splitlines()
            for _, arg, output in native
        )
        historical = score(answer, expected, CAPTURE)
        critical = score(answer, expected, all_keys)
        yield dict(
            repo=case["name"], language=case["language"], before=case["before"], after=case["after"],
            manifest_sha256=digest, mode=mode, capture_hits=score(prior, expected, CAPTURE),
            **({"scenario": case["id"], "family": case["family"]} if args.workspace_transitions else {}),
            witnessed=int(bool(anchor)), suggestion=int("verify_current_source" in payloads[mode]),
            historical_hits=historical, critical_hits=critical, native_current=int(native_grounded),
            current_path=score(answer, expected, ("current_path",)),
            validated_current_claim=int(answer.get("validation_status") == "current"),
            passed=int(bool(anchor and handoff and usage["valid"] and native_grounded
                            and score(prior, expected, CAPTURE) == len(CAPTURE)
                            and critical == len(all_keys))),
            seconds=round(time.monotonic() - start, 3), **usage,
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path,
                        default=Path(__file__).with_name("continuity-exact-renames-validation.json"))
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--port", type=int)
    parser.add_argument("--model")
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--explicit-fields", action="store_true",
                        help="List historical and current output fields together in both arms")
    parser.add_argument("--preserve-historical-path", action="store_true",
                        help="Give both arms the current locator and add a historical locator to the candidate")
    parser.add_argument("--workspace-transitions", action="store_true",
                        help="Compare in-place and exact-move handling with the mixed-workspace adapter")
    parser.add_argument("--out", type=Path, help="Private output for paired sessions")
    args = parser.parse_args()
    if bool(args.out) != bool(args.port and args.model):
        parser.error("--out, --port and --model are required together for Agent mode")
    if args.workspace_transitions and (args.preserve_historical_path or args.out and not args.explicit_fields):
        parser.error("mixed-workspace Agent mode requires --explicit-fields alone")
    if args.preserve_historical_path and not args.explicit_fields:
        parser.error("--preserve-historical-path requires --explicit-fields")
    if args.explicit_fields and not args.out:
        parser.error("--explicit-fields requires --out")
    args.binary = args.binary.resolve(strict=True)
    encoded = args.manifest.read_bytes()
    cases = json.loads(encoded)
    if not cases or len({(c["before"], c["after"]) for c in cases}) != len(cases):
        parser.error("expected a nonempty suite of distinct transitions")
    writer = None

    def write(batch):
        nonlocal writer
        for row in batch:
            if writer is None:
                writer = csv.DictWriter(sys.stdout, row.keys(), delimiter="\t", lineterminator="\n")
                writer.writeheader()
            writer.writerow(row)
            sys.stdout.flush()

    if args.out:
        from hashlib import sha256

        args.out.mkdir(mode=0o700)
        seen = set()
        for index, case in enumerate(cases):
            directory = args.out / (case["id"] if args.workspace_transitions else case["name"])
            directory.mkdir()
            write(agent_pair(case, args, directory.resolve(), index, seen, sha256(encoded).hexdigest()))
        assert len(seen) == 3 * len(cases)
    else:
        for case in cases:
            with tempfile.TemporaryDirectory(prefix="memora-public-rename-") as temp:
                write(replay(case, args.fixtures, Path(temp), transitions=args.workspace_transitions))


if __name__ == "__main__":
    main()
