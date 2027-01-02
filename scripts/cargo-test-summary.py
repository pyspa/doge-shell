#!/usr/bin/env python3
"""Run `cargo test` with the full log on disk and print only a short summary.

Usage:

    python3 scripts/cargo-test-summary.py -p doge-shell --lib completion::json_loader
    python3 scripts/cargo-test-summary.py --log /tmp/x.log -- -p dsh-builtin -- --test-threads=1
    python3 scripts/cargo-test-summary.py --parse /tmp/existing-cargo-test.log

Everything after the first `--` (or from the first argument this script does
not know) is passed to `cargo test` unchanged. The summary reports the
passed/failed/ignored/filtered counts summed over every test binary, which
binaries actually ran tests, failing test output (trimmed), or the first
compiler errors. The exit status is cargo's; a successful run in which no
test executed exits 3, because a filter that matched nothing proves nothing
(`--allow-empty` accepts it, `--no-run` skips the check).
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RESULT = re.compile(
    r"^test result: (?P<status>\w+)\. (?P<passed>\d+) passed; (?P<failed>\d+) failed; "
    r"(?P<ignored>\d+) ignored; (?P<measured>\d+) measured; (?P<filtered>\d+) filtered out"
)
TARGET = re.compile(r"^\s+(?:Running (?P<run>.+?)(?: \(.*\))?|Doc-tests (?P<doc>\S+))\s*$")
RUNNING = re.compile(r"^running (\d+) tests?$")
FAILURE_HEADER = re.compile(r"^---- (?P<name>.+?) std(?:out|err) ----$")
# Lines that explain an abnormal end once tests have started running.
CARGO_ERROR = re.compile(
    r"^(?:error: |\s*process didn't exit successfully|fatal runtime error|thread '.*' has overflowed its stack)"
)
EMPTY_EXIT = 3
USAGE = "usage: cargo-test-summary.py [--log PATH] [--allow-empty] [--max-failures N] [--] <cargo test args>\n" \
        "       cargo-test-summary.py --parse LOG"


def summarize(text: str, max_failures: int = 5, failure_lines: int = 20) -> dict:
    """Pure parser over a captured `cargo test` log."""
    totals = {"passed": 0, "failed": 0, "ignored": 0, "filtered": 0}
    ran: list[str] = []
    incomplete: list[str] = []
    current = None
    expected = None
    matching_child = False
    captured_output = False
    last_result = None
    results = 0

    def finish_target() -> None:
        nonlocal results
        # Tests may spawn other test binaries whose output interleaves with
        # the parent. Only the final summary belongs to the Cargo target.
        if last_result is None:
            if expected is not None:
                incomplete.append(current or "?")
            return
        results += 1
        for key in totals:
            totals[key] += int(last_result.group(key))
        executed = int(last_result.group("passed")) + int(last_result.group("failed"))
        if executed:
            ran.append(f"{current or '?'} ({executed})")

    lines = text.splitlines()
    for line in lines:
        # libtest replays captured output between the per-test header
        # and the final list of successes/failures. It can itself contain
        # harness output from children, even ones that aborted.
        if line in ("successes:", "failures:"):
            captured_output = False
        elif FAILURE_HEADER.match(line):
            captured_output = True
        if captured_output:
            continue
        target = TARGET.match(line)
        if target:
            finish_target()
            current = target.group("run") or f"doc-tests {target.group('doc')}"
            expected = None
            matching_child = False
            last_result = None
        elif start := RUNNING.match(line):
            # --quiet omits Cargo's target headers. A new harness after a
            # completed suite then starts another top-level binary.
            if current is None and last_result is not None:
                finish_target()
                expected = None
                last_result = None
            if expected is None:
                expected = int(start[1])
            elif expected == int(start[1]):
                # With --nocapture a supervisor and its worker may both
                # start, but only the supervisor may actually finish.
                matching_child = True
        elif result := RESULT.match(line):
            count = sum(int(result[key]) for key in ("passed", "failed", "ignored", "measured"))
            if count == expected and matching_child:
                matching_child = False
            elif expected is None or count == expected:
                last_result = result
        elif line.lstrip().startswith("process didn't exit successfully:"):
            # A crashed parent may have printed only its child's summary.
            last_result = None
    finish_target()

    # Only `---- name stdout ----` blocks inside a `failures:` section are
    # failures; `--show-output` prints the same header for passing tests
    # under `successes:`.
    failures: list[str] = []
    section = None
    body: list[str] | None = None

    def close() -> None:
        nonlocal body
        if body is not None and len(failures) < max_failures:
            kept = body if len(body) <= failure_lines else \
                body[:failure_lines] + [f"    ... ({len(body) - failure_lines} more lines in the log)"]
            failures.append("\n".join(kept))
        body = None

    for line in lines:
        if line in ("failures:", "successes:") or RESULT.match(line) or TARGET.match(line) or RUNNING.match(line):
            close()
            section = line[:-1] if line in ("failures:", "successes:") else None
            continue
        if FAILURE_HEADER.match(line):
            close()
            if section == "failures":
                body = [line]
            continue
        if body is not None and line.strip():
            body.append(line)
    close()

    cargo_errors: list[str] = []
    if results or incomplete:
        for line in lines:
            if CARGO_ERROR.match(line) and line.strip() not in cargo_errors and len(cargo_errors) < 8:
                cargo_errors.append(line.strip())

    compile_errors: list[str] = []
    if not results and not incomplete:
        for position, line in enumerate(lines):
            if line.startswith("error") and len(compile_errors) < 8:
                block = [line]
                for follow in lines[position + 1 : position + 8]:
                    if not follow.strip() or follow.startswith(("error", "warning")):
                        break
                    block.append(follow)
                compile_errors.append("\n".join(block))
    return {"totals": totals, "ran": ran, "results": results, "failures": failures,
            "incomplete": incomplete, "cargo_errors": cargo_errors,
            "compile_errors": compile_errors, "tail": lines[-15:]}


def parse_failed(summary: dict) -> bool:
    """Failure as far as a log alone can tell (its exit status is not in it)."""
    return bool(summary["totals"]["failed"] or summary["failures"] or summary["incomplete"]
                or summary["cargo_errors"] or not summary["results"])


def render(summary: dict, label: str, exit_code: int, log: str, allow_empty: bool) -> tuple[str, int]:
    totals = summary["totals"]
    executed = totals["passed"] + totals["failed"]
    out = []
    if summary["results"]:
        state = "ok" if exit_code == 0 else f"FAILED (exit {exit_code})"
        out.append(f"{label}: {state} - {totals['passed']} passed, {totals['failed']} failed, "
                   f"{totals['ignored']} ignored, {totals['filtered']} filtered out")
        if summary["ran"]:
            shown = summary["ran"][:8]
            more = len(summary["ran"]) - len(shown)
            out.append("ran: " + "; ".join(shown) + (f"; +{more} more" if more > 0 else ""))
    else:
        out.append(f"{label}: no test results (exit {exit_code})")
    for failure in summary["failures"]:
        out.append(failure)
    for target in summary["incomplete"]:
        out.append(f"did not finish (crashed or aborted): {target}")
    if summary["cargo_errors"]:
        out.extend(summary["cargo_errors"])
    if summary["compile_errors"]:
        out.append("compiler errors:")
        out.extend(summary["compile_errors"])
    elif exit_code and not (summary["failures"] or summary["incomplete"] or summary["cargo_errors"]):
        out.append("log tail:")
        out.extend(summary["tail"])
    if exit_code == 0 and executed == 0 and not allow_empty:
        out.append("no test executed: the filter or target matched nothing; this is not a pass")
        exit_code = EMPTY_EXIT
    out.append(f"log: {log}")
    return "\n".join(out), exit_code


def parse_args(argv: list[str]) -> dict:
    options = {"log": None, "allow_empty": False, "max_failures": 5, "parse": None, "cargo": []}
    index = 0
    while index < len(argv):
        arg = argv[index]
        if arg == "--":
            options["cargo"] = argv[index + 1 :]
            return options
        if arg in ("--log", "--parse", "--max-failures"):
            if index + 1 >= len(argv):
                raise SystemExit(f"{arg} needs a value\n{USAGE}")
            key = arg[2:].replace("-", "_")
            options[key] = int(argv[index + 1]) if key == "max_failures" else argv[index + 1]
            index += 2
            continue
        if arg == "--allow-empty":
            options["allow_empty"] = True
            index += 1
            continue
        if arg in ("-h", "--help"):
            print(__doc__)
            raise SystemExit(0)
        options["cargo"] = argv[index:]
        return options
    return options


def main(argv: list[str] | None = None) -> int:
    options = parse_args(sys.argv[1:] if argv is None else argv)
    if options["parse"]:
        text = Path(options["parse"]).read_text(encoding="utf-8", errors="replace")
        summary = summarize(text, options["max_failures"])
        report, code = render(summary, options["parse"], 101 if parse_failed(summary) else 0,
                              options["parse"], options["allow_empty"])
        print(report)
        return code
    if not options["cargo"]:
        print(USAGE, file=sys.stderr)
        return 2
    log = Path(options["log"]) if options["log"] else \
        ROOT / "target" / "agent-logs" / f"cargo-test-{time.strftime('%Y%m%d-%H%M%S')}-{os.getpid()}.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, CARGO_TERM_COLOR="never")
    command = ["cargo", "test", *options["cargo"]]
    with open(log, "w", encoding="utf-8") as handle:
        exit_code = subprocess.run(command, cwd=ROOT, stdout=handle, stderr=subprocess.STDOUT, env=env).returncode
    text = log.read_text(encoding="utf-8", errors="replace")
    allow_empty = options["allow_empty"] or "--no-run" in options["cargo"]
    report, code = render(summarize(text, options["max_failures"]), " ".join(command), exit_code,
                          os.path.relpath(log, Path.cwd()), allow_empty)
    print(report)
    return code


if __name__ == "__main__":
    sys.exit(main())
