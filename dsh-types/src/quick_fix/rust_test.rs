use super::QuickFix;

/// Require agreement between Cargo's target, the harness result line and
/// the final failures list. Never replay arbitrary shell syntax from either.
pub fn rust_test_fix(
    block: &crate::command_block::CommandBlock,
    cwd: Option<&std::path::Path>,
) -> Option<QuickFix> {
    if block.exit_code != 101 || block.command.contains(['\n', '\r']) {
        return None;
    }
    let words = block.command.split_ascii_whitespace().collect::<Vec<_>>();
    let ["cargo", "test", "-p", package, "--lib"] = words.as_slice() else {
        return None;
    };
    if package.starts_with('-')
        || !package
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return None;
    }
    let output = format!("{}\n{}", block.stdout, block.stderr);
    if output.contains("... (truncated)")
        || output.contains("could not compile")
        || output.contains('\x1b')
    {
        return None;
    }
    let lines = output
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let rerun = format!("error: test failed, to rerun pass `-p {package} --lib`");
    if lines.last() != Some(&rerun.as_str())
        || lines.iter().filter(|s| s.starts_with("error:")).count() != 1
    {
        return None;
    }
    // Cargo writes progress to stderr before libtest writes stdout. When
    // stored separately it appears between the summary and the rerun hint.
    let result = lines.iter().position(|s| s.starts_with("test result:"))?;
    let [.., "failures:", name, summary] = &lines[..=result] else {
        return None;
    };
    if !name.split("::").all(|part| {
        !part.is_empty()
            && !part.as_bytes()[0].is_ascii_digit()
            && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }) {
        return None;
    }
    static RESULT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^test result: FAILED\. ([0-9]+) passed; 1 failed; ([0-9]+) ignored; 0 measured; [0-9]+ filtered out; finished in [0-9]+(?:\.[0-9]+)?s$").unwrap()
    });
    let stats = RESULT.captures(summary)?;
    let passed = stats[1].parse::<usize>().ok()?;
    let ignored = stats[2].parse::<usize>().ok()?;
    let failed = format!("test {name} ... FAILED");
    let mut failures = lines
        .iter()
        .filter(|s| s.starts_with("test ") && s.ends_with(" ... FAILED"));
    if failures.next() != Some(&failed.as_str())
        || failures.next().is_some()
        || lines
            .iter()
            .filter(|s| s.starts_with("test result:"))
            .count()
            != 1
    {
        return None;
    }
    let mut runs = lines.iter().filter_map(|s| s.strip_prefix("running "));
    let count = passed.checked_add(ignored)?.checked_add(1)?;
    let plural = if count == 1 { "" } else { "s" };
    if runs.next()? != format!("{count} test{plural}")
        || runs.next().is_some()
        || lines
            .iter()
            .filter(|s| s.starts_with("test ") && s.ends_with(" ... ok"))
            .count()
            != passed
        || lines
            .iter()
            .filter_map(|line| line.strip_prefix("test ")?.split_once(" ... "))
            .filter(|(_, status)| *status == "ignored" || status.starts_with("ignored, "))
            .count()
            != ignored
    {
        return None;
    }
    let mut title = String::from("Rerun the failed Rust test");
    if let Some(dir) = block.cwd.as_deref()
        && Some(std::path::Path::new(dir)) != cwd
    {
        title = format!("Different cwd (recorded in {:?}) — {title}", dir);
    }
    Some(QuickFix {
        id: "cargo-test-exact".into(),
        title,
        replacement: format!("cargo test -p {package} --lib '{name}' -- --exact"),
    })
}

#[cfg(test)]
mod rust_test_cases {
    use super::*;
    use crate::command_block::CommandBlock;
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
