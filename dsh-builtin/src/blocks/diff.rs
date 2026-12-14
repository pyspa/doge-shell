use super::{
    BlocksMode, BlocksOptions, CommandBlock, Context, ExitStatus, OutputSelection, ShellProxy,
    parse_positive_usize,
};
use dsh_types::ansi::display_lines;
use std::fmt::Write;

pub(super) fn parse(args: &[String]) -> Result<BlocksOptions, String> {
    let mut indices = Vec::new();
    let mut output = None;
    for arg in args {
        let stream = match arg.as_str() {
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
    let [a, b] = indices[..] else {
        return Err("diff requires two display indices A B".into());
    };
    Ok(BlocksOptions {
        mode: BlocksMode::Diff {
            a,
            b,
            output: output.unwrap_or(OutputSelection::All),
        },
    })
}

pub(super) fn compare(
    ctx: &Context,
    proxy: &mut dyn ShellProxy,
    a: usize,
    b: usize,
    output: OutputSelection,
) -> ExitStatus {
    let blocks = proxy.get_command_blocks();
    for index in [a, b] {
        if index > blocks.len() {
            let _ = ctx.write_stderr(&format!(
                "blocks: diff index {index} out of range ({} session blocks)",
                blocks.len()
            ));
            return ExitStatus::ExitedWith(1);
        }
    }
    let (left, right) = (&blocks[a - 1], &blocks[b - 1]);
    let mut report = String::new();
    header(&mut report, "A", a, left);
    header(&mut report, "B", b, right);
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
    let (mut i, mut j, mut shown) = (0, 0, 0);
    let start = report.len();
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
        if shown == 100 || report.len() - start + line.len() + 3 > 16384 {
            report.push_str("Diff display limit reached (partial)\n");
            break;
        }
        writeln!(report, "{sign} {line}").unwrap();
        shown += 1;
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
