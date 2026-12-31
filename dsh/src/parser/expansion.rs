//! Word-pattern helpers shared with runtime expansion.
//!
//! The parser itself performs no runtime expansion. These pure helpers
//! (brace expansion, glob walks, pattern escaping) are reused by
//! `shell::word_expand` at materialization time.

mod alias;
mod glob;
pub use alias::rewrite_aliases;
pub(crate) use alias::rewrite_aliases_from_pairs;
#[cfg(test)]
pub(crate) use glob::expand_braces;
pub(crate) use glob::{
    NonUtf8GlobMatch, escape_brace_metacharacters, escape_glob_metacharacters, expand_glob_pattern,
    first_brace_list, unescape_glob_metacharacters,
};
