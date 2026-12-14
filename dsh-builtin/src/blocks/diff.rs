use super::{
    BlocksMode, BlocksOptions, CommandBlock, Context, ExitStatus, OutputSelection,
    parse_positive_usize,
};
use crate::shell_capabilities::CommandBlockPairCapability;
use dsh_types::ansi::display_lines;
use std::fmt::Write;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Selection {
    Pair(usize, usize),
    Previous(usize),
}

pub(super) fn parse(args: &[String]) -> Result<BlocksOptions, String> {
    let mut previous = false;
    let mut indices = Vec::new();
    let mut output = None;
    for arg in args {
        let stream = match arg.as_str() {
            "--previous" if !previous && indices.is_empty() => {
                previous = true;
                continue;
            }
            "--previous" => return Err("use --previous once before the optional index".into()),
            "--stdout" => OutputSelection::Stdout,
            "--stderr" => OutputSelection::Stderr,
            "--all" => OutputSelection::All,
            value if value.starts_with('-') => return Err(format!("unknown diff option: {value}")),
            value => {
                indices.push(parse_positive_usize(value, "diff index")?);
                continue;
            }
        };
        if output.replace(stream).is_some() {
            return Err("diff accepts only one of --stdout, --stderr, --all".into());
        }
    }
    let selection = match (previous, indices.as_slice()) {
        (true, []) => Selection::Previous(1),
        (true, [a]) => Selection::Previous(*a),
        (true, _) => return Err("--previous accepts at most one display index".into()),
        (false, [a, b]) => Selection::Pair(*a, *b),
        (false, _) => return Err("diff requires two display indices A B".into()),
    };
    Ok(BlocksOptions {
        mode: BlocksMode::Diff {
            selection,
            output: output.unwrap_or(OutputSelection::All),
        },
    })
}

pub(super) fn compare(
    ctx: &Context,
    proxy: &dyn CommandBlockPairCapability,
    selection: Selection,
    output: OutputSelection,
) -> ExitStatus {
    let pair = match selection {
        Selection::Pair(a, b) => proxy
            .command_block_pair(a, b)
            .map(|blocks| (a, b, blocks))
            .map_err(|(index, count)| {
                format!("index {index} out of range ({count} session blocks)")
            }),
        Selection::Previous(base) => proxy
            .previous_command_block_pair(base)
            .map(|(older, blocks)| (older, base, blocks)),
    };
    let (a, b, [left, right]) = match pair {
        Ok(pair) => pair,
        Err(message) => {
            let _ = ctx.write_stderr(&format!("blocks: diff {message}"));
            return ExitStatus::ExitedWith(1);
        }
    };
    let mut report = String::new();
    header(&mut report, "A", a, &left);
    header(&mut report, "B", b, &right);
    if output != OutputSelection::Stderr {
        stream(&mut report, "stdout", &left.stdout, &right.stdout);
    }
    if output != OutputSelection::Stdout {
        stream(&mut report, "stderr", &left.stderr, &right.stderr);
    }
    let _ = ctx.write_stdout(report.trim_end_matches('\n'));
    ExitStatus::ExitedWith(0)
}

fn header(report: &mut String, label: &str, index: usize, block: &CommandBlock) {
    let end = block.command.floor_char_boundary(512);
    let name = display_lines(&block.command[..end])
        .join(" ")
        .replace('\t', " ");
    let suffix = if end < block.command.len() { "…" } else { "" };
    writeln!(
        report,
        "{label} [{index}] {name}{suffix} (exit {}, {} ms)",
        block.exit_code, block.duration_ms
    )
    .unwrap();
}

fn sample(report: &mut String, label: &str, name: &str, raw: &str) -> (Vec<String>, bool) {
    let end = raw.floor_char_boundary(65536);
    let prefix = &raw[..end];
    let mut lines = display_lines(prefix);
    let limited = end < raw.len() || lines.len() > 400;
    lines.truncate(400);
    // Joined output entries can also have a marker between two samples.
    let truncated = prefix.lines().any(|line| line == "... (truncated)");
    if raw.is_empty() {
        writeln!(report, "{label}: empty or not captured (partial)").unwrap();
        if name == "stderr" {
            report.push_str("PTY output may be merged into stdout.\n");
        }
    }
    if limited {
        writeln!(report, "{label}: comparison limit reached (partial)").unwrap();
    }
    if truncated {
        writeln!(report, "{label}: captured output truncated (partial)").unwrap();
    }
    (lines, limited || truncated || raw.is_empty())
}

const MAX_CHANGED_LINES: usize = 100;

fn stream(report: &mut String, name: &str, left: &str, right: &str) {
    writeln!(report, "{name}").unwrap();
    let (a, partial_a) = sample(report, "A", name, left);
    let (b, partial_b) = sample(report, "B", name, right);
    if a == b {
        if !partial_a && !partial_b {
            report.push_str("No display-line changes\n");
        }
        return;
    }
    // Suffix LCS lengths. At most 401 x 401 cells per stream.
    let mut lengths = vec![vec![0u16; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lengths[i][j] = if a[i] == b[j] {
                1 + lengths[i + 1][j + 1]
            } else {
                lengths[i + 1][j].max(lengths[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut changes = Vec::new();
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
            continue;
        }
        let (sign, line) =
            if j == b.len() || (i < a.len() && lengths[i + 1][j] >= lengths[i][j + 1]) {
                i += 1;
                ('-', &a[i - 1])
            } else {
                j += 1;
                ('+', &b[j - 1])
            };
        changes.push((sign, line.as_str()));
        if changes.len() > MAX_CHANGED_LINES {
            break;
        }
    }
    write_changes(report, &changes);
}

fn write_changes(report: &mut String, changes: &[(char, &str)]) {
    const LIMIT: usize = 16 * 1024;
    const NOTICE: &str = "Diff display limit reached (partial)\n";
    let shown = &changes[..changes.len().min(MAX_CHANGED_LINES)];
    // Each row needs a sign, a space and a newline. Short rows keep their
    // full text, leaving the rest of the budget for the longer rows.
    let mut lengths: Vec<_> = shown.iter().map(|(_, line)| line.len()).collect();
    let overhead = 3 * shown.len();
    let limited = shown.len() < changes.len() || overhead + lengths.iter().sum::<usize>() > LIMIT;
    let mut cap = LIMIT;
    if limited {
        let mut remaining = LIMIT - overhead - NOTICE.len();
        lengths.sort_unstable();
        for (i, &len) in lengths.iter().enumerate() {
            cap = remaining / (lengths.len() - i);
            if len > cap {
                break;
            }
            remaining -= len;
        }
    }
    for (sign, line) in shown {
        if line.len() > cap {
            let end = line.floor_char_boundary(cap - "…".len());
            writeln!(report, "{sign} {}…", &line[..end]).unwrap();
        } else {
            writeln!(report, "{sign} {line}").unwrap();
        }
    }
    if limited {
        report.push_str(NOTICE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_marker_lines_indicate_truncation() {
        for raw in [
            "x\n... (truncated)",
            "x\n... (truncated)\ny",
            "example: ... (truncated) text",
        ] {
            let mut result = String::new();
            stream(&mut result, "stdout", raw, raw);
            assert_eq!(
                result.contains("No display-line changes"),
                raw.starts_with("example")
            );
        }
    }

    #[test]
    fn display_limits_include_prefixes_and_only_mark_actual_omissions() {
        let mut report = String::new();
        let exact = "x".repeat(16384 - 3);
        write_changes(&mut report, &[('+', &exact)]);
        assert_eq!(report, format!("+ {exact}\n"));
        let rows = [('-', "old"); 101];
        report.clear();
        write_changes(&mut report, &rows[..100]);
        assert_eq!(report, "- old\n".repeat(100));
        report.clear();
        write_changes(&mut report, &rows);
        assert_eq!(report.matches("- old\n").count(), 100);
        assert!(report.contains("display limit"));
    }

    #[test]
    fn oversized_lines_keep_both_directions_and_later_changes() {
        let mut result = String::new();
        let left = format!("古{}\n共通\n前", "日".repeat(8000));
        let right = format!("新{}\n共通\n後", "本".repeat(8000));
        stream(&mut result, "stdout", &left, &right);
        assert!(result.contains("- 古日"));
        assert!(result.contains("+ 新本"));
        assert!(result.contains("- 前\n+ 後"));
        assert_eq!(result.matches("…").count(), 2);
        assert!(result.contains("display limit"));
        assert!(result.strip_prefix("stdout\n").unwrap().len() <= 16384);
    }

    #[test]
    fn large_logs_bound_input_and_report() {
        for raw in ["日".repeat(30000), "row\n".repeat(50000)] {
            let mut result = String::new();
            stream(&mut result, "stdout", &raw, "other");
            assert!(result.contains("comparison limit"));
            assert!(result.contains("display limit"));
            assert!(result.len() < 17000);
            assert!(!result.contains("No display-line changes"));
        }
    }
}
