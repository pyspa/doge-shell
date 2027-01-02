#!/usr/bin/env python3
"""Fixture tests for scripts/cargo-test-summary.py (no cargo invocation)."""

import importlib.util
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("summary", ROOT / "scripts/cargo-test-summary.py")
summary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(summary)

OK = """\
   Compiling dsh-frecency v0.1.0
    Finished `test` profile [unoptimized] target(s) in 7.44s
     Running unittests src/lib.rs (target/debug/deps/dsh_frecency-94f5)

running 4 tests
test a ... ok
test b ... ok
test c ... ok

test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 4 filtered out; finished in 0.00s

     Running tests/shell_contract.rs (target/debug/deps/shell_contract-1a2b)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.00s

   Doc-tests dsh_frecency

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"""

EMPTY = """\
     Running unittests src/lib.rs (target/debug/deps/doge_shell-1)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 2801 filtered out; finished in 0.01s
"""

FAILED = """\
     Running unittests src/lib.rs (target/debug/deps/doge_shell-1)

running 2 tests
test good ... ok
test bad ... FAILED

failures:

---- bad stdout ----

thread 'bad' panicked at src/lib.rs:10:5:
assertion `left == right` failed
  left: 1
 right: 2
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    bad

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

error: test failed, to rerun pass `-p doge-shell --lib`
"""

COMPILE = """\
   Compiling doge-shell v0.1.0
error[E0425]: cannot find value `x` in this scope
 --> dsh/src/lib.rs:3:5
  |
3 |     x
  |     ^ not found in this scope

error: could not compile `doge-shell` (lib test) due to 1 previous error
"""


CRASH = """\
     Running unittests src/lib.rs (target/debug/deps/dsh_types-1)

running 3 tests
test a ... ok
test b ... ok
test c ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running unittests src/lib.rs (target/debug/deps/doge_shell-2)

running 4 tests
test d ... ok

thread 'e' has overflowed its stack
fatal runtime error: stack overflow
error: test failed, to rerun pass `-p doge-shell --lib`

Caused by:
  process didn't exit successfully: `target/debug/deps/doge_shell-2` (signal: 6, SIGABRT: process abort signal)
"""

SHOW_OUTPUT = """\
     Running unittests src/lib.rs (target/debug/deps/doge_shell-1)

running 2 tests
test good ... ok
test bad ... FAILED

successes:

---- good stdout ----
printed by a passing test

successes:
    good

failures:

---- bad stdout ----
thread 'bad' panicked at src/lib.rs:4:5:
explicit panic

failures:
    bad

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"""

SHOW_OUTPUT_PASS = """\
     Running unittests src/lib.rs (target/debug/deps/doge_shell-1)

running 1 test
test good ... ok

successes:

---- good stdout ----
printed by a passing test

successes:
    good

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"""

NO_FAIL_FAST = FAILED + "\n" + CRASH


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def main() -> int:
    ok = summary.summarize(OK)
    check(ok["totals"] == {"passed": 3, "failed": 0, "ignored": 1, "filtered": 13}, ok["totals"])
    check(ok["ran"] == ["unittests src/lib.rs (3)"], ok["ran"])
    report, code = summary.render(ok, "cargo test", 0, "x.log", False)
    check(code == 0 and "3 passed, 0 failed, 1 ignored, 13 filtered out" in report, report)
    check(report.count("\n") <= 3, f"ok summary must stay short:\n{report}")

    empty = summary.summarize(EMPTY)
    report, code = summary.render(empty, "cargo test", 0, "x.log", False)
    check(code == summary.EMPTY_EXIT and "not a pass" in report, report)
    _, code = summary.render(empty, "cargo test", 0, "x.log", True)
    check(code == 0, "--allow-empty must accept an empty run")

    failed = summary.summarize(FAILED)
    report, code = summary.render(failed, "cargo test", 101, "x.log", False)
    check(code == 101 and failed["totals"]["failed"] == 1, report)
    check("---- bad stdout ----" in report and "right: 2" in report and "test good" not in report, report)

    compile_error = summary.summarize(COMPILE)
    report, code = summary.render(compile_error, "cargo test", 101, "x.log", False)
    check(code == 101 and "error[E0425]" in report and "dsh/src/lib.rs:3:5" in report, report)
    check("Compiling" not in report, report)

    # A binary that aborts prints no `test result:` line; an earlier passing
    # binary must not turn the run into a pass.
    crash = summary.summarize(CRASH)
    check(crash["incomplete"] == ["unittests src/lib.rs"], crash["incomplete"])
    check(summary.parse_failed(crash), "a crashed binary must fail --parse")
    report, code = summary.render(crash, "crash.log", 101, "x.log", False)
    check(code == 101 and "stack overflow" in report and "SIGABRT" in report, report)
    check("did not finish" in report, report)

    # A subprocess can invoke the same test binary with a narrower filter.
    child = ("running 1 test\ntest child ... ok\n"
             "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out\n")
    nested = summary.summarize(OK.replace("test b ... ok", child + "test b ... ok"))
    check(nested["totals"] == ok["totals"] and nested["ran"] == ok["ran"], nested)
    aborted = summary.summarize(CRASH.replace("test d ... ok", child + "test d ... ok"))
    check(aborted["incomplete"] == crash["incomplete"], aborted)
    check(aborted["totals"] == crash["totals"] and summary.parse_failed(aborted), aborted)
    truncated = summary.summarize(CRASH.split("test d ... ok")[0] + child)
    check(truncated["incomplete"] == crash["incomplete"] and summary.parse_failed(truncated), truncated)
    filtered = summary.summarize("running 1 test\n" + child)
    check(filtered["incomplete"] and not filtered["results"], filtered)
    quiet = summary.summarize(child + EMPTY[EMPTY.index("running 0 tests"):])
    check(quiet["results"] == 2 and quiet["totals"]["passed"] == 1, quiet)
    check(summary.render(quiet, "quiet", 0, "quiet.log", False)[1] == 0, quiet)

    # `--show-output` prints passing tests' output under `successes:`.
    shown = summary.summarize(SHOW_OUTPUT)
    check(len(shown["failures"]) == 1 and "---- bad stdout ----" in shown["failures"][0], shown["failures"])
    check("printed by a passing test" not in "\n".join(shown["failures"]), shown["failures"])
    passed = summary.summarize(SHOW_OUTPUT_PASS)
    check(passed["failures"] == [] and not summary.parse_failed(passed), passed)
    # A supervisor test deliberately aborts a worker. Both start a one-test
    # harness, but only the supervisor and the parent print a summary.
    supervisor = "running 1 test\n" + child
    for log in (
        SHOW_OUTPUT_PASS.replace("printed by a passing test", supervisor),
        SHOW_OUTPUT_PASS.replace("test good ... ok", supervisor + "test good ... ok"),
        SHOW_OUTPUT_PASS.replace("printed by a passing test", "running 1 test"),
    ):
        observed = summary.summarize(log)
        check(observed["totals"] == passed["totals"] and not summary.parse_failed(observed), observed)

    # With --no-fail-fast a later crash must still be shown next to failures.
    both = summary.summarize(NO_FAIL_FAST)
    report, code = summary.render(both, "cargo test", 101, "x.log", False)
    check("---- bad stdout ----" in report and "stack overflow" in report, report)
    check(not summary.parse_failed(ok), "a clean log must not fail --parse")

    options = summary.parse_args(["--log", "a.log", "--", "-p", "x", "--", "--test-threads=1"])
    check(options["log"] == "a.log" and options["cargo"] == ["-p", "x", "--", "--test-threads=1"], options)
    options = summary.parse_args(["-p", "doge-shell", "--lib", "filter"])
    check(options["cargo"] == ["-p", "doge-shell", "--lib", "filter"], options)
    print("ok cargo-test-summary fixtures")
    return 0


if __name__ == "__main__":
    sys.exit(main())
