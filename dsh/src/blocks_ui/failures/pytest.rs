//! Extract explicit pytest node IDs from the final short summary, never from
//! traceback text, progress output, or pytest's mutable last-failed cache.
use super::{CommandBlock, Entry, Path};
use dsh_types::text::quote_shell_word;
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

const INVALID: &str = "Incomplete or inconsistent pytest summary";
const COMMAND: &str = "Expected simple pytest invocation with optional local path";

fn invocation<'a>(command: &'a str, root: &Path) -> Option<(String, &'a Path)> {
    if command.chars().any(char::is_control) {
        return None;
    }
    let words: Vec<_> = command.split_ascii_whitespace().collect();
    let count = match words.as_slice() {
        ["pytest", ..] => 1,
        ["python" | "python3", "-m", "pytest", ..] | ["uv", "run", "pytest", ..] => 3,
        _ => return None,
    };
    let mut prefix = words[..count].to_vec();
    let mut path = None;
    for &word in &words[count..] {
        match word {
            "-q" | "-v" | "-vv" | "-x" | "--disable-warnings" | "--tb=short" | "--tb=long"
            | "--tb=no" | "--color=yes" | "--color=no" | "--color=auto" => prefix.push(word),
            _ if path.is_none()
                && !word.starts_with('-')
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b)) =>
            {
                let target = Path::new(word);
                if target.is_absolute() || !root.join(target).canonicalize().ok()?.starts_with(root)
                {
                    return None;
                }
                path = Some(target.strip_prefix(".").unwrap_or(target));
            }
            _ => return None,
        }
    }
    Some((prefix.join(" "), path.unwrap_or_else(|| Path::new(""))))
}

fn failed_count(summary: &str) -> Option<usize> {
    static TOTAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([1-9][0-9]*) failed(?:, [0-9]+ (?:passed|skipped|deselected|xfailed|xpassed|warnings?|rerun))* in [0-9]+(?:\.[0-9]+)?s(?: \([0-9:]+\))?$").unwrap()
    });
    let total = summary.trim_matches('=').trim();
    TOTAL.captures(total)?[1].parse().ok()
}

pub(super) fn entries(block: &CommandBlock, cwd: &Path) -> Result<Vec<Entry>, &'static str> {
    if block.exit_code != 1 {
        return Err("Expected pytest exit 1");
    }
    let root = cwd.canonicalize().map_err(|_| COMMAND)?;
    let (prefix, scope) = invocation(&block.command, &root).ok_or(COMMAND)?;
    // Do not splice stdout and stderr to assemble a valid-looking result.
    let raw = match (
        block.stdout.trim().is_empty(),
        block.stderr.trim().is_empty(),
    ) {
        (false, true) => &block.stdout,
        (true, false) => &block.stderr,
        _ => return Err("Expected one captured pytest stream"),
    };
    static COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*m").unwrap());
    let plain = COLOR.replace_all(raw, "").replace("\r\n", "\n");
    if plain.contains("... (truncated)")
        || plain.contains('\u{fffd}')
        || plain
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(INVALID);
    }
    let mut lines = plain.trim_end().lines().rev().peekable();
    let count = lines.next().and_then(failed_count).ok_or(INVALID)?;
    if prefix.split_ascii_whitespace().any(|flag| flag == "-x") {
        if count != 1 {
            return Err(INVALID);
        }
        lines.next_if(|s| {
            s.starts_with('!')
                && s.ends_with('!')
                && s.trim_matches('!').trim() == "stopping after 1 failures"
        });
    }
    if count > 512 {
        return Err("Too many failed tests to inspect");
    }
    static NODE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^((?:[a-zA-Z0-9_][a-zA-Z0-9_.-]*/)*[a-zA-Z0-9_][a-zA-Z0-9_.-]*\.py)(?:::[a-zA-Z_][a-zA-Z0-9_]*)+(?:\[[a-zA-Z0-9_.+,-]+\])?$").unwrap()
    });
    let mut names = HashSet::new();
    let mut entries = Vec::new();
    for _ in 0..count {
        let line = lines
            .next()
            .and_then(|s| s.strip_prefix("FAILED "))
            .ok_or(INVALID)?;
        // Parametrization IDs are free text. A delimiter inside an ID
        // such as "base] - alt" could silently select a different test.
        let name = match line.split_once(" - ") {
            Some((id, message)) if id.ends_with(']') && message.contains(']') => {
                return Err("Ambiguous pytest parameter ID");
            }
            Some((id, _)) => id,
            None => line,
        };
        if name.len() > 1024 || !names.insert(name) {
            return Err(INVALID);
        }
        let captures = NODE.captures(name).ok_or("Unsupported pytest node ID")?;
        let relative = Path::new(&captures[1]);
        let file = root.join(relative);
        if !relative.starts_with(scope)
            || !file.is_file()
            || !file.canonicalize().is_ok_and(|p| p.starts_with(&root))
        {
            return Err("Expected a local test within the original target");
        }
        entries.push(Entry {
            label: name.into(),
            source: None,
            command: Some(format!("{prefix} {}", quote_shell_word(name))),
        });
    }
    let header = |s: &str| {
        s.starts_with('=')
            && s.ends_with('=')
            && s.trim_matches('=').trim() == "short test summary info"
    };
    if !lines.next().is_some_and(header) || lines.any(header) {
        return Err(INVALID);
    }
    entries.reverse();
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_local_and_consistent_results() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path();
        std::fs::create_dir(cwd.join("tests")).unwrap();
        std::fs::write(cwd.join("tests/a.py"), "").unwrap();
        let mut block = CommandBlock::new(
            "uv run pytest tests -q".into(),
            Some(cwd.display().to_string()),
            1,
            0,
            &[],
            None,
        );
        let log = "==== short test summary info ====\r\n\x1b[31mFAILED\x1b[0m tests/a.py::test_p[one] - assert 1\r\n==== 1 failed, 2 passed in 0.02s ====";
        block.stdout = log.into();
        assert_eq!(
            entries(&block, cwd).unwrap()[0].command.as_deref(),
            Some("uv run pytest -q 'tests/a.py::test_p[one]'")
        );
        for target in ["pytest .", "python -m pytest ./tests", "pytest tests/a.py"] {
            block.command = target.into();
            assert!(entries(&block, cwd).is_ok(), "{target}");
        }
        block.command = "pytest -x".into();
        block.stdout = log.replace(
            "==== 1 failed",
            "!!!! stopping after 1 failures !!!!\r\n==== 1 failed",
        );
        assert!(entries(&block, cwd).is_ok());
        block.command = "pytest".into();
        assert!(entries(&block, cwd).is_err());
        for bad in [
            log.replace("1 failed", "2 failed"),
            log.replace("tests/a.py", "../a.py"),
            log.replace("one", "one] - alt"),
            log.replace("one", "$(bad)"),
            log.replace("one", "x';echo x"),
            format!("... (truncated)\n{log}"),
            format!("{log}\n{log}"),
            log.replace("a.py", "other.py"),
        ] {
            block.stdout = bad;
            assert!(entries(&block, cwd).is_err());
        }
        block.stdout = log.into();
        for bad in [
            "pytest && true",
            "pytest -k foo",
            "pytest\n-q",
            "pytest --rootdir=/tmp",
        ] {
            block.command = bad.into();
            assert!(entries(&block, cwd).is_err());
        }
        block.command = "pytest".into();
        block.stderr = "other".into();
        assert!(entries(&block, cwd).is_err());
        block.stderr.clear();
        block.exit_code = 2;
        assert!(entries(&block, cwd).is_err());
    }
}
