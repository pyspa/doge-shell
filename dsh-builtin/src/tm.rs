use crate::ShellProxy;
use dsh_types::output_history::OutputEntry;
use dsh_types::{Context, ExitStatus};
use skim::prelude::*;
use std::borrow::Cow;
use std::sync::Arc;

pub fn description() -> &'static str {
    "Search and retrieve past command outputs"
}

struct HistoryItem {
    entry: OutputEntry,
}

impl SkimItem for HistoryItem {
    fn text(&self) -> Cow<'_, str> {
        let dt: chrono::DateTime<chrono::Local> = self.entry.timestamp.into();
        Cow::Owned(format!(
            "[{}] {} (Exit: {})",
            dt.format("%H:%M:%S"),
            self.entry.command,
            self.entry.exit_code
        ))
    }

    fn preview(&self, _context: PreviewContext) -> ItemPreview {
        let mut content = String::new();
        if !self.entry.stdout.is_empty() {
            content.push_str("--- STDOUT ---\n");
            content.push_str(&self.entry.stdout);
            content.push('\n');
        }
        if !self.entry.stderr.is_empty() {
            content.push_str("--- STDERR ---\n");
            content.push_str(&self.entry.stderr);
            content.push('\n');
        }
        if content.is_empty() {
            content.push_str("(No Output)");
        }
        ItemPreview::Text(content)
    }
}

pub fn command(ctx: &Context, _argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let history = proxy.get_full_output_history();

    if history.is_empty() {
        let _ = ctx.write_stderr("tm: no output history available");
        return ExitStatus::ExitedWith(1);
    }

    let options = SkimOptionsBuilder::default()
        .height("50%".to_string())
        .multi(false)
        .preview("".to_string()) // Default preview enabled
        .build()
        .or_else(|err| {
            let _ = ctx.write_stderr(&format!(
                "tm: failed to build skim options, retrying with defaults: {err}"
            ));
            SkimOptionsBuilder::default().build()
        });
    let options = match options {
        Ok(options) => options,
        Err(err) => {
            let _ = ctx.write_stderr(&format!("tm: failed to initialize skim options: {err}"));
            return ExitStatus::ExitedWith(1);
        }
    };

    let (tx_item, rx_item): (SkimItemSender, SkimItemReceiver) = unbounded();
    for entry in history {
        let item = HistoryItem { entry };
        let _ = tx_item.send(vec![Arc::new(item)]);
    }
    drop(tx_item);

    let selected = crate::skim_runner::run_skim_with(options, Some(rx_item))
        .map(|out| {
            if out.is_abort {
                Vec::new()
            } else {
                out.selected_items
            }
        })
        .unwrap_or_default();

    for item in &selected {
        if let Err(err) = replay(ctx, item) {
            let _ = ctx.write_stderr(&format!("tm: {err}"));
            return ExitStatus::ExitedWith(1);
        }
    }
    ExitStatus::ExitedWith(0)
}

fn replay(ctx: &Context, item: &skim::item::MatchedItem) -> anyhow::Result<()> {
    let history = item
        .downcast_item::<HistoryItem>()
        .ok_or_else(|| anyhow::anyhow!("invalid history selection"))?;
    let OutputEntry { stdout, stderr, .. } = &history.entry;
    // Context adds one newline. Keep any additional blank lines in the entry.
    if !stdout.is_empty() {
        ctx.write_stdout(stdout.strip_suffix('\n').unwrap_or(stdout))?;
    }
    if !stderr.is_empty() {
        ctx.write_stderr(stderr.strip_suffix('\n').unwrap_or(stderr))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_types::observed_output::ObservedOutput;
    use std::os::fd::AsRawFd;

    #[test]
    fn selected_history_preserves_streams_and_line_breaks() {
        let pid = nix::unistd::getpid();
        let sink = std::fs::File::create("/dev/null").unwrap();
        let large = "x".repeat(8192) + "\n";
        for (out, err) in [
            ("line\n\n", "error\n"),
            ("", ""),
            ("", "error\n"),
            (&large, ""),
        ] {
            let mut ctx = Context::new_safe(pid, pid, false);
            let observer = ObservedOutput::shared(16384);
            ctx.output_observer = Some(observer.clone());
            ctx.outfile = sink.as_raw_fd();
            ctx.errfile = sink.as_raw_fd();
            let item = HistoryItem {
                entry: OutputEntry::new("command".into(), out.into(), err.into(), 1),
            };
            let matched = skim::item::MatchedItem::new(
                Arc::new(item),
                Default::default(),
                None,
                &Default::default(),
            );
            replay(&ctx, &matched).unwrap();
            let observed = observer.lock().unwrap().snapshot();
            assert_eq!(observed.stdout, out);
            assert_eq!(observed.stderr, err);
        }
    }
}
