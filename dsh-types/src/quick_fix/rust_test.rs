use super::QuickFix;
use crate::command_block::CommandBlock;
use std::{collections::BTreeSet, path::Path, sync::LazyLock};

/// Only single failures participate in the automatic Alt+F suggestion.
pub fn rust_test_fix(block: &CommandBlock, cwd: Option<&Path>) -> Option<QuickFix> {
    let mut tests = rust_test_failures(block, cwd).ok()?;
    (tests.len() == 1).then(|| tests.remove(0).fix)
}

#[derive(Debug)]
pub struct FailedTest {
    pub name: String,
    pub fix: QuickFix,
}

/// Accept color codes, but never infer test names from terminal rewrites.
pub fn rust_log(block: &CommandBlock) -> Result<String, &'static str> {
    let raw = format!("{}\n{}", block.stdout, block.stderr);
    if raw.trim().is_empty() {
        return Err("No captured output");
    }
    if raw.contains("... (truncated)") || raw.contains('\u{fffd}') {
        return Err("Incomplete output");
    }
    static COLOR: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\x1b(?:\[[0-9;]*m|\(B)").unwrap());
    // Cargo erases the build progress bar before printing the next line.
    // Keep a hard boundary so output fragments cannot form a test name.
    let plain = COLOR
        .replace_all(&raw, "")
        .replace("\r\x1b[K", "\n")
        .replace("\r\n", "\n");
    // Session capture can already have stripped the erase escape, leaving
    // only the carriage return after each Cargo build progress bar.
    let mut log = String::new();
    for line in plain.split_inclusive('\n') {
        let mut rest = line;
        while let Some((progress, next)) = rest.split_once('\r')
            && progress.trim_start().starts_with("Building [")
        {
            rest = next;
        }
        log.push_str(rest);
    }
    if log
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
    {
        return Err("Unsupported terminal controls");
    }
    Ok(log)
}

pub fn rust_test_failures(
    block: &CommandBlock,
    cwd: Option<&Path>,
) -> Result<Vec<FailedTest>, &'static str> {
    if block.exit_code != 101 || block.command.contains(['\n', '\r']) {
        return Err("Expected Cargo exit 101");
    }
    let words = block.command.split_ascii_whitespace().collect::<Vec<_>>();
    let ["cargo", "test", "-p", package, "--lib"] = words.as_slice() else {
        return Err("Expected cargo test -p PACKAGE --lib");
    };
    if package.starts_with('-')
        || !package
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("Unsupported package name");
    }
    let output = rust_log(block)?;
    let lines = output
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let rerun = format!("error: test failed, to rerun pass `-p {package} --lib`");
    if output.contains("could not compile")
        || lines.last() != Some(&rerun.as_str())
        || lines.iter().filter(|s| s.starts_with("error:")).count() != 1
    {
        return Err("Missing or ambiguous Cargo rerun target");
    }
    let names = verified_names(&lines).ok_or("Incomplete or inconsistent test results")?;
    let mut title = "Rerun the failed Rust test".to_string();
    if let Some(dir) = block.cwd.as_deref()
        && Some(Path::new(dir)) != cwd
    {
        title = format!("Different cwd (recorded in {:?}) — {title}", dir);
    }
    Ok(names
        .iter()
        .map(|name| FailedTest {
            name: name.to_string(),
            fix: QuickFix {
                id: "cargo-test-exact".into(),
                title: title.clone(),
                replacement: format!("cargo test -p {package} --lib '{name}' -- --exact"),
            },
        })
        .collect())
}

/// Require one harness run and exact agreement of the per-test outcomes,
/// failure list and summary, independent of parallel completion order.
fn verified_names<'a>(lines: &[&'a str]) -> Option<Vec<&'a str>> {
    static RESULT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^test result: FAILED\. ([0-9]+) passed; ([0-9]+) failed; ([0-9]+) ignored; 0 measured; [0-9]+ filtered out; finished in [0-9]+(?:\.[0-9]+)?s$").unwrap()
    });
    let mut results = lines
        .iter()
        .enumerate()
        .filter(|(_, s)| s.starts_with("test result:"));
    let (end, summary) = results.next()?;
    let stats = RESULT.captures(summary)?;
    let passed = stats[1].parse::<usize>().ok()?;
    let failed = stats[2].parse::<usize>().ok()?;
    let ignored = stats[3].parse::<usize>().ok()?;
    let count = passed.checked_add(failed)?.checked_add(ignored)?;
    let start = end.checked_sub(failed)?;
    if failed == 0 || results.next().is_some() || *lines.get(start.checked_sub(1)?)? != "failures:"
    {
        return None;
    }
    let names = &lines[start..end];
    let mut wanted = BTreeSet::new();
    for &name in names {
        if !wanted.insert(name)
            || !name.split("::").all(|part| {
                !part.is_empty()
                    && !part.as_bytes()[0].is_ascii_digit()
                    && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
        {
            return None;
        }
    }
    let mut runs = lines
        .iter()
        .enumerate()
        .filter(|(_, s)| s.starts_with("running "));
    let (run, header) = runs.next()?;
    let plural = if count == 1 { "" } else { "s" };
    if runs.next().is_some() || **header != format!("running {count} test{plural}") || run >= start
    {
        return None;
    }
    let (mut ok, mut skipped) = (0, 0);
    let mut seen = BTreeSet::new();
    for (i, line) in lines.iter().enumerate() {
        let Some((name, status)) = line
            .strip_prefix("test ")
            .and_then(|s| s.split_once(" ... "))
        else {
            continue;
        };
        if i <= run || i >= start || !seen.insert(name) {
            return None;
        }
        match status {
            "ok" => ok += 1,
            "FAILED" if wanted.remove(name) => {}
            s if s == "ignored" || s.starts_with("ignored, ") => skipped += 1,
            _ => return None,
        }
    }
    (wanted.is_empty() && ok == passed && skipped == ignored).then(|| names.to_vec())
}

#[cfg(test)]
mod rust_test_cases {
    use super::*;
    use crate::command_block::CommandBlock;
    #[test]
    fn color_and_cargo_progress_keep_failure_boundaries() {
        let mut block =
            CommandBlock::new("cargo test -p demo --lib".into(), None, 101, 0, &[], None);
        block.stdout="    Building [   ] 0/1\rBuilding ...\r\x1b[KFinished\r\nrunning 2 tests\r\ntest b ... \x1b[31mFAILED\x1b(B\x1b[m\r\ntest a ... FAILED\r\nfailures:\r\n a\r\n b\r\ntest result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\r\nerror: test failed, to rerun pass `-p demo --lib`\r\n".into();
        assert_eq!(rust_test_failures(&block, None).unwrap().len(), 2);
        assert!(rust_test_fix(&block, None).is_none());
        for (from, to) in [
            (" a\r\n b", " a\r\n a"),
            ("2 failed", "1 failed"),
            ("test b", "test c"),
            ("test b", "test b\x1b[2J"),
            ("test a", "test a;bad"),
        ] {
            let mut bad = block.clone();
            bad.stdout = bad.stdout.replace(from, to);
            assert!(rust_test_failures(&bad, None).is_err(), "{to:?}");
        }
    }

    #[test]
    fn strict_rust_test_rerun() {
        let mut block = CommandBlock::new(
            "cargo test -p doge-shell --lib".into(),
            Some("old".into()),
            101,
            0,
            &[],
            None,
        );
        block.stdout="running 1 test\ntest foo::bar ... FAILED\nfailures:\nfailures:\n    foo::bar\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s".into();
        block.stderr = "    Finished test profile\n    Running unittests src/lib.rs (target/debug/deps/example)\nerror: test failed, to rerun pass `-p doge-shell --lib`".into();
        let fix = rust_test_fix(&block, Some(std::path::Path::new("new"))).unwrap();
        assert_eq!(
            fix.replacement,
            "cargo test -p doge-shell --lib 'foo::bar' -- --exact"
        );
        assert!(fix.title.contains("old"));
        let mut mixed = block.clone();
        mixed.stdout=block.stdout.replace("running 1 test","running 4 tests\ntest ui::content_is_truncated_to_the_terminal_width ... ok\ntest slow ... ignored\ntest manual ... ignored, requires a terminal")
          .replace("0 passed","1 passed").replace("0 ignored","2 ignored");
        assert!(rust_test_fix(&mixed, None).is_some());
        mixed.stdout = mixed.stdout.replace("test slow ... ignored\n", "");
        assert!(rust_test_fix(&mixed, None).is_none());
        let mut cut = block.clone();
        cut.stderr.insert_str(0, "... (truncated)\n");
        assert!(rust_test_fix(&cut, None).is_none());
        for (a, b) in [
            ("foo::bar", "foo;bad"),
            ("1 failed", "2 failed"),
            ("running 1 test", ""),
            ("foo::bar ...", "other ..."),
            ("failures:", "... (truncated)"),
        ] {
            let mut bad = block.clone();
            bad.stdout = bad.stdout.replace(a, b);
            assert!(rust_test_fix(&bad, None).is_none());
        }
        for cmd in [
            "cargo test",
            "cargo test -p doge-shell --lib; echo",
            "cargo test -p doge-shell --lib && false",
        ] {
            let mut bad = block.clone();
            bad.command = cmd.into();
            assert!(rust_test_fix(&bad, None).is_none());
        }
        block.exit_code = 0;
        assert!(rust_test_fix(&block, None).is_none());
        block.exit_code = 101;
        block.stderr = "error: could not compile".into();
        assert!(rust_test_fix(&block, None).is_none());
    }
}
