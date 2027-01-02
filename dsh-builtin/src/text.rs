//! Shared helpers for builtin text output.
//!
//! `bookmark` and `snippet` each render a one-line table of saved commands
//! and each want the same "don't let one entry blow out the column width"
//! truncation. This is that one implementation.

use dsh_types::{Context, ExitStatus};

/// When stdout is the requested result, a failed write must also fail the
/// command so that a following `&&` cannot act on missing or partial output.
pub(crate) fn output_status(ctx: &Context, name: &str, result: anyhow::Result<()>) -> ExitStatus {
    match result {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("{name}: write error: {err}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

/// Truncates `text` to `max_chars` with a trailing `...` once it is over 50
/// characters; otherwise returns it unchanged.
pub(crate) fn truncate_preview(text: &str, max_chars: usize) -> String {
    if text.chars().count() > 50 {
        let prefix: String = text.chars().take(max_chars).collect();
        format!("{prefix}...")
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_preview_judges_multibyte_text_by_char_count() {
        // 30 multi-byte characters is under the 50-char threshold by count,
        // even though it is well over 50 bytes.
        let text = "あ".repeat(30);
        assert_eq!(truncate_preview(&text, 47), text);
    }

    #[test]
    fn truncate_preview_shortens_and_marks_truncation() {
        let text = "a".repeat(60);
        let result = truncate_preview(&text, 47);
        assert_eq!(result, format!("{}...", "a".repeat(47)));
    }
}
