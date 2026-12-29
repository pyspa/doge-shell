//! Compare two retained session blocks, without executing either command.
pub use super::Selector;
use super::{BlocksMode, BlocksOptions, CommandBlock, Context, ExitStatus, OutputSelection};
use crate::shell_capabilities::CommandBlockPairCapability;
use dsh_types::ansi::display_lines;
use std::fmt::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Pair(Selector, Selector),
    Previous(Selector),
    LastSuccess(Selector),
}

/// Display indices and owned blocks in diff order, older match first for searches.
pub type Pair = [(usize, CommandBlock); 2];

impl Selection {
    /// Borrow during lookup so only the selected blocks are copied under the history lock.
    pub fn resolve<'a>(
        self,
        count: usize,
        get: impl Fn(usize) -> Option<&'a CommandBlock>,
    ) -> Result<Pair, String> {
        let lookup = |selector| match selector {
            Selector::Position(n) => get(n)
                .map(|b| (n, b))
                .ok_or_else(|| format!("index {n} out of range ({count} session blocks)")),
            Selector::Id(id) => (1..=count)
                .find_map(|i| get(i).filter(|b| b.id == id).map(|b| (i, b)))
                .ok_or_else(|| format!("no session block @{id}")),
        };
        let blocks = match self {
            Self::Pair(a, b) => [lookup(a)?, lookup(b)?],
            Self::LastSuccess(target) | Self::Previous(target) => {
                let success = matches!(self, Self::LastSuccess(_));
                let (index, base) = lookup(target)?;
                let cwd = base
                    .cwd
                    .as_deref()
                    .filter(|cwd| !cwd.is_empty())
                    .ok_or_else(|| format!("unknown cwd for block {index}"))?;
                let older = (index + 1..=count)
                    .find_map(|i| {
                        let b = get(i)?;
                        ((!success || b.exit_code == 0)
                            && (!success || b.worktree == base.worktree)
                            && b.cwd.as_deref() == Some(cwd)
                            && b.command == base.command)
                            .then_some((i, b))
                    })
                    .ok_or_else(|| {
                        let kind = if success { "successful " } else { "" };
                        format!("no previous {kind}matching session block for {index}")
                    })?;
                [older, (index, base)]
            }
        };
        Ok(blocks.map(|(index, b)| (index, b.clone())))
    }
}

pub(super) fn parse(args: &[String]) -> Result<BlocksOptions, String> {
    let mut search = None;
    let mut indices = Vec::new();
    let mut output = None;
    let mut tail = false;
    for arg in args {
        let stream = match arg.as_str() {
            "--previous" | "--last-success" if search.is_none() && indices.is_empty() => {
                search = Some(arg.as_str());
                continue;
            }
            "--previous" | "--last-success" => {
                return Err("use one search option before the optional block".into());
            }
            "--tail" if !tail => {
                tail = true;
                continue;
            }
            "--stdout" => OutputSelection::Stdout,
            "--stderr" => OutputSelection::Stderr,
            "--all" => OutputSelection::All,
            value if value.starts_with('-') => return Err(format!("unknown diff option: {value}")),
            value => {
                indices.push(Selector::parse(value)?);
                continue;
            }
        };
        if output.replace(stream).is_some() {
            return Err("diff accepts only one of --stdout, --stderr, --all".into());
        }
    }
    let selection = match (search, indices.as_slice()) {
        (None, [a, b]) => Selection::Pair(*a, *b),
        (None, _) => return Err("diff requires two blocks A B".into()),
        (Some(flag), [] | [_]) => {
            let base = indices.first().copied().unwrap_or(Selector::Position(1));
            if flag == "--previous" {
                Selection::Previous(base)
            } else {
                Selection::LastSuccess(base)
            }
        }
        (Some(flag), _) => return Err(format!("{flag} accepts at most one block")),
    };
    Ok(BlocksOptions {
        mode: BlocksMode::Diff {
            selection,
            tail,
            output: output.unwrap_or(OutputSelection::All),
        },
    })
}

pub(super) fn compare(
    ctx: &Context,
    proxy: &dyn CommandBlockPairCapability,
    selection: Selection,
    output: OutputSelection,
    tail: bool,
) -> ExitStatus {
    match proxy.command_block_pair(selection) {
        Ok(pair) => super::write_output(ctx, report(&pair, output, tail).trim_end_matches('\n')),
        Err(message) => {
            let _ = ctx.write_stderr(&format!("blocks: diff {message}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

/// The browser holds its own snapshot, so toggling the window never changes the pair.
pub fn browser_report(pair: &Pair, tail: bool) -> String {
    report(pair, OutputSelection::All, tail)
}

fn report([(a, left), (b, right)]: &Pair, output: OutputSelection, tail: bool) -> String {
    let mut report = String::new();
    header(&mut report, "A", *a, left);
    header(&mut report, "B", *b, right);
    if tail {
        report.push_str("Comparing captured tails (last 64 KiB / 400 display lines per stream)\n");
    }
    if output != OutputSelection::Stderr {
        stream(&mut report, "stdout", &left.stdout, &right.stdout, tail);
    }
    if output != OutputSelection::Stdout {
        stream(&mut report, "stderr", &left.stderr, &right.stderr, tail);
    }
    report
}

fn header(report: &mut String, label: &str, index: usize, block: &CommandBlock) {
    let end = block.command.floor_char_boundary(512);
    let name = display_lines(&block.command[..end])
        .join(" ")
        .replace('\t', " ");
    let suffix = if end < block.command.len() { "…" } else { "" };
    writeln!(
        report,
        "{label} [{index}] {name}{suffix} (exit {}, {} ms) @{} {}",
        block.exit_code,
        block.duration_ms,
        block.id,
        chrono::DateTime::<chrono::Utc>::from(block.timestamp).format("%Y-%m-%d %H:%M:%S UTC")
    )
    .unwrap();
}

fn sample(
    report: &mut String,
    label: &str,
    name: &str,
    raw: &str,
    tail: bool,
) -> (Vec<String>, bool) {
    let part = if tail {
        &raw[raw.ceil_char_boundary(raw.len().saturating_sub(65536))..]
    } else {
        &raw[..raw.floor_char_boundary(65536)]
    };
    let mut lines = display_lines(part);
    let limited = part.len() < raw.len() || lines.len() > 400;
    if tail {
        lines.drain(..lines.len().saturating_sub(400));
    } else {
        lines.truncate(400);
    }
    // Capture limits can leave a marker outside the comparison window.
    let truncated = raw.lines().any(|line| line == "... (truncated)");
    if raw.is_empty() {
        writeln!(report, "{label}: empty or not captured (partial)").unwrap();
        if name == "stderr" {
            report.push_str("PTY output may be merged into stdout.\n");
        }
    }
    if limited {
        writeln!(
            report,
            "{label}: comparison limit reached (partial) — {}",
            if tail {
                "showing end"
            } else {
                "use --tail to compare ends"
            }
        )
        .unwrap();
    }
    if truncated {
        writeln!(report, "{label}: captured output truncated (partial)").unwrap();
    }
    (lines, limited || truncated || raw.is_empty())
}

const MAX_CHANGED_LINES: usize = 100;

fn stream(report: &mut String, name: &str, left: &str, right: &str, tail: bool) {
    writeln!(report, "{name}").unwrap();
    let (a, partial_a) = sample(report, "A", name, left, tail);
    let (b, partial_b) = sample(report, "B", name, right, tail);
    if a == b {
        if !partial_a && !partial_b {
            report.push_str("No display-line changes\n");
        }
        return;
    }
    let changes = changed_lines(&a, &b)
        .into_iter()
        .map(|(sign, index)| {
            let lines = if sign == '-' { &a } else { &b };
            (sign, lines[index].as_str())
        })
        .collect::<Vec<_>>();
    write_changes(report, &changes, tail);
}

/// Counts describe the same bounded display lines as the comparison, even
/// when the rendered diff itself hit the 100-row display limit.
pub struct ReviewChanges {
    pub removed: usize,
    pub added: usize,
    pub partial: bool,
    pub lines: Vec<(char, String)>,
}

fn masked_window(raw: &str, sample: &[String], tail: bool) -> Vec<String> {
    let mut full = display_lines(raw);
    dsh_types::safety_policy::mask_sensitive_lines(&mut full);
    let start = if tail {
        full.len().saturating_sub(sample.len())
    } else {
        0
    };
    // A byte limit can bisect a line or an ANSI sequence. If a row cannot be
    // mapped back to its complete, safe display line, withhold the excerpt.
    sample
        .iter()
        .enumerate()
        .map(|(i, line)| {
            if full.get(start + i) == Some(line) {
                line.clone()
            } else {
                "***".into()
            }
        })
        .collect()
}

pub fn review_changes([(_, left), (_, right)]: &Pair, tail: bool) -> ReviewChanges {
    let mut result = ReviewChanges {
        removed: 0,
        added: 0,
        partial: false,
        lines: Vec::new(),
    };
    for (name, old, new) in [
        ("stdout", &left.stdout, &right.stdout),
        ("stderr", &left.stderr, &right.stderr),
    ] {
        let mut notes = String::new();
        let (a, partial_a) = sample(&mut notes, "A", name, old, tail);
        let (b, partial_b) = sample(&mut notes, "B", name, new, tail);
        result.partial |= partial_a || partial_b;
        let changes = changed_lines(&a, &b);
        if changes.is_empty() {
            continue;
        }
        let before = masked_window(old, &a, tail);
        let after = masked_window(new, &b, tail);
        for (sign, index) in changes {
            let line = if sign == '-' {
                result.removed += 1;
                &before[index]
            } else {
                result.added += 1;
                &after[index]
            };
            result.lines.push((sign, format!("{name} {sign} {line}")));
        }
    }
    result
}

fn changed_lines(a: &[String], b: &[String]) -> Vec<(char, usize)> {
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
                ('-', i - 1)
            } else {
                j += 1;
                ('+', j - 1)
            };
        changes.push((sign, line));
    }
    changes
}

fn write_changes(report: &mut String, changes: &[(char, &str)], tail: bool) {
    const LIMIT: usize = 16 * 1024;
    const NOTICE: &str = "Diff display limit reached (partial)\n";
    let shown = if tail {
        &changes[changes.len().saturating_sub(MAX_CHANGED_LINES)..]
    } else {
        &changes[..changes.len().min(MAX_CHANGED_LINES)]
    };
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
        if tail && line.len() > cap {
            let start = line.ceil_char_boundary(line.len() - cap + "…".len());
            writeln!(report, "{sign} …{}", &line[start..]).unwrap();
        } else if line.len() > cap {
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
            stream(&mut result, "stdout", raw, raw, false);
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
        write_changes(&mut report, &[('+', &exact)], false);
        assert_eq!(report, format!("+ {exact}\n"));
        let rows = [('-', "old"); 101];
        report.clear();
        write_changes(&mut report, &rows[..100], false);
        assert_eq!(report, "- old\n".repeat(100));
        report.clear();
        write_changes(&mut report, &rows, false);
        assert_eq!(report.matches("- old\n").count(), 100);
        assert!(report.contains("display limit"));
    }

    #[test]
    fn oversized_lines_keep_both_directions_and_later_changes() {
        let mut result = String::new();
        let left = format!("古{}\n共通\n前", "日".repeat(8000));
        let right = format!("新{}\n共通\n後", "本".repeat(8000));
        stream(&mut result, "stdout", &left, &right, false);
        assert!(result.contains("- 古日"));
        assert!(result.contains("+ 新本"));
        assert!(result.contains("- 前\n+ 後"));
        assert_eq!(result.matches("…").count(), 2);
        assert!(result.contains("display limit"));
        assert!(result.strip_prefix("stdout\n").unwrap().len() <= 16384);
    }

    #[test]
    fn tail_keeps_utf8_and_last_lines_even_when_display_is_limited() {
        let mut report = String::new();
        let log = format!("... (truncated)\n{}", "日".repeat(24000));
        stream(
            &mut report,
            "stdout",
            &format!("{log}LEFT"),
            &format!("{log}RIGHT"),
            true,
        );
        assert!(report.contains("LEFT") && report.contains("RIGHT"));
        assert!(report.contains("captured output truncated"));
        assert!(report.len() < 17000);
        let mut many = String::new();
        stream(&mut many, "stderr", "", "row\n".repeat(500).as_str(), true);
        assert_eq!(many.matches("+ row\n").count(), 100);
    }

    #[test]
    fn large_logs_bound_input_and_report() {
        for raw in ["日".repeat(30000), "row\n".repeat(50000)] {
            let mut result = String::new();
            stream(&mut result, "stdout", &raw, "other", false);
            assert!(result.contains("comparison limit"));
            assert!(result.contains("display limit"));
            assert!(result.len() < 17000);
            assert!(!result.contains("No display-line changes"));
        }
    }
}
