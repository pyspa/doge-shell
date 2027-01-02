//! Reading words out of the input line: the parser-backed lookups used by
//! completion (`get_cursor_word`/`get_words`), the shell-token fallback for
//! positions the parser cannot name, and the lexical scan abbreviation
//! expansion uses (`get_current_word_for_abbr`/`replace_current_word`).
use super::*;

impl Input {
    // The parser helpers compare the position against pest spans, which are
    // byte offsets, while `self.cursor` counts chars: pass `byte_index()`.
    pub fn get_cursor_word(&self) -> Result<Option<(Rule, Span<'_>)>> {
        parser::get_pos_word(self.input.as_str(), self.byte_index())
    }

    /// Fallback computation for completion word when parser cannot identify it (e.g. after redirects)
    pub fn get_completion_word_fallback(&self) -> Option<String> {
        if self.input.is_empty() || self.cursor == 0 {
            return None;
        }

        let token = shell_token::token_at_char_cursor(
            self.input.as_str(),
            self.cursor,
            SeparatorMode::CompletionRange,
        )?;
        if self.cursor <= token.char_start || token.raw.is_empty() {
            return None;
        }

        Some(token.raw)
    }

    /// Get the current word at cursor position for abbreviation expansion
    /// Returns the word that could be an abbreviation
    pub fn get_current_word_for_abbr(&self) -> Option<String> {
        crate::completion::parser::CommandLineParser::abbreviation_word(
            &self.input,
            self.byte_index(),
        )
        .map(|(word, _)| word.to_owned())
    }

    /// Replace a complete abbreviation at the cursor in one undo step.
    pub fn replace_current_word(&mut self, expansion: &str) -> bool {
        let Some(word) = self.get_current_word_for_abbr() else {
            return false;
        };
        self.replace_range_chars(self.cursor - word.chars().count(), self.cursor, expansion)
    }

    pub fn get_words(&self) -> Result<Vec<(Rule, Span<'_>, bool)>> {
        parser::get_words(self.input.as_str(), self.byte_index())
    }

    pub fn get_words_from_pairs<'a>(&self, pairs: Pairs<'a, Rule>) -> Vec<(Rule, Span<'a>, bool)> {
        parser::get_words_from_pairs(pairs, self.byte_index())
    }
}
