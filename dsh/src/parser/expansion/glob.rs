//! Expand braces and walk pathname components while preserving quoted text.
use dsh_types::shell_glob::{push_bracket_expression, take_posix_class};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use tracing::debug;

/// Find the leftmost complete brace list. An unmatched opener is literal
/// text and must not hide a later list, e.g. "log-{date-{a,b}.txt".
/// Positions may be byte offsets or (segment, byte) pairs for argument words.
pub(crate) fn first_brace_list<I: Ord>(
    mut chars: impl Iterator<Item = (I, char)>,
) -> Option<(I, Vec<I>, I)> {
    let mut stack = Vec::new();
    let mut selected = None;
    while let Some((i, ch)) = chars.next() {
        match ch {
            '\\' => {
                // Skip the quoted character, including a second backslash.
                chars.next();
            }
            '{' => stack.push((i, Vec::new())),
            ',' => {
                if let Some((_, commas)) = stack.last_mut() {
                    commas.push(i);
                }
            }
            '}' => {
                let Some((start, commas)) = stack.pop() else {
                    continue;
                };
                // A complete outer list takes priority over its nested lists.
                // Without a comma at its own depth, keep the inner selection.
                if !commas.is_empty() && selected.as_ref().is_none_or(|(open, _, _)| start < *open)
                {
                    selected = Some((start, commas, i));
                }
                if stack.is_empty() && selected.is_some() {
                    break;
                }
            }
            _ => {}
        }
    }

    selected
}

pub(crate) fn expand_braces(pattern: &str) -> Vec<String> {
    let Some((start, commas, end)) = first_brace_list(pattern.char_indices()) else {
        return vec![pattern.to_owned()];
    };
    let prefix = &pattern[..start];
    let suffix = &pattern[end + 1..];
    let mut result = Vec::new();
    let mut left = start + 1;
    for right in commas.into_iter().chain([end]) {
        let part = &pattern[left..right];
        result.extend(expand_braces(&format!("{prefix}{part}{suffix}")));
        left = right + 1;
    }
    result
}

/// Shell arguments are UTF-8 strings. A lossy conversion can name a different file.
#[derive(Debug)]
pub(crate) struct NonUtf8GlobMatch;

impl std::fmt::Display for NonUtf8GlobMatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("glob matched a non-UTF-8 path")
    }
}

impl std::error::Error for NonUtf8GlobMatch {}

/// Shell brace expansion is complete. Protect any remaining literal braces
/// from globmatch's alternate syntax. Normalize quoted separators and dots
/// before walking components: "." and ".." are not directory entries.
fn normalize_glob_escapes(pattern: String) -> String {
    if !pattern.contains(['{', '}', '\\']) {
        return pattern;
    }
    let mut out = String::with_capacity(pattern.len());
    let mut in_class = false;
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    let class_only = matches!(next, '-' | '!' | '^' | ':');
                    if !matches!(next, '/' | '.' | ',') && (in_class || !class_only) {
                        out.push(ch);
                    }
                    out.push(next);
                    continue;
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push(ch);
                if let Some(negation) = chars.next_if(|c| matches!(c, '!' | '^')) {
                    out.push(negation);
                }
                if chars.next_if_eq(&']').is_some() {
                    out.push(']');
                }
                continue;
            }
            '[' => {
                if let Some(name) = take_posix_class(&mut chars) {
                    out.push_str(&format!("[:{name}:]"));
                    continue;
                }
            }
            ']' | '/' => in_class = false,
            '{' | '}' if !in_class => out.push('\\'),
            _ => {}
        }
        out.push(ch);
    }
    out
}

/// Expand a pattern that may contain brace and glob metacharacters.
///
/// Returns raw, unquoted results; the caller decides how to escape them. A
/// pattern that matches nothing comes back as itself, which is what the shell
/// has always done here.
pub(crate) fn expand_glob_pattern(
    pattern: &str,
    current_dir: &Path,
) -> Result<Vec<String>, NonUtf8GlobMatch> {
    let mut out = Vec::new();
    for pat in expand_braces(pattern) {
        if !(pat.contains('*') || pat.contains('?') || pat.contains('[')) {
            out.push(pat);
            continue;
        }

        let pat = normalize_glob_escapes(pat);
        // Both "/" and "/." constrain the file type. Restore them verbatim
        // since Path::strip_prefix can turn "dir/." into "dir".
        let mut body = pat.trim_end_matches('/');
        while let Some(prefix) = body.strip_suffix("/.") {
            body = prefix.trim_end_matches('/');
        }
        let suffix = &pat[body.len()..];
        match glob_paths(body, current_dir) {
            Ok(mut paths) => {
                if !suffix.is_empty() {
                    paths.retain(|path| path.is_dir());
                }
                if paths.is_empty() {
                    debug!("dsh: no matches for wildcard '{}'", body);
                    out.push(pat);
                } else {
                    let mut names = Vec::with_capacity(paths.len());
                    for path in paths {
                        debug!("glob match {}", path.display());
                        // Relative patterns stay relative so the argv the user
                        // sees matches what they typed.
                        let display_path = if Path::new(body).is_relative() {
                            path.strip_prefix(current_dir)
                                .unwrap_or(&path)
                                .to_path_buf()
                        } else {
                            path
                        };
                        let mut display_string = display_path
                            .into_os_string()
                            .into_string()
                            .map_err(|_| NonUtf8GlobMatch)?;
                        // Relative paths can lose `./`. Put back the prefix
                        // the user typed so `./*.txt` expands like bash does.
                        if pat.starts_with("./") && !display_string.starts_with("./") {
                            display_string.insert_str(0, "./");
                        }
                        display_string.push_str(suffix);
                        names.push(display_string);
                    }
                    // Compare complete spellings, including a trailing slash.
                    // Path ordering compares components, putting src/a before
                    // src-test/a. Keep separate brace choices in source order.
                    names.sort_unstable();
                    names.dedup();
                    // Callers unescape even actual matches, so protect
                    // literal backslashes in names such as `a\*b`.
                    out.extend(names.iter().map(|name| escape_glob_metacharacters(name)));
                }
            }
            Err(err) => {
                debug!("dsh: failed resolve paths. {}. treating as literal.", err);
                out.push(pat);
            }
        }
    }
    Ok(out)
}

/// Walk one pathname component at a time. A filename such as "dir[1]" can
/// exist alongside "dir1", so existence cannot tell us where a glob begins.
fn glob_paths(body: &str, cwd: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = vec![if body.starts_with('/') {
        PathBuf::from("/")
    } else {
        cwd.to_owned()
    }];
    // Compile the entire pattern before walking. A malformed tail such as
    // `**/[` should fall back to literal text without scanning the tree.
    let mut parts = Vec::new();
    for part in body.split('/').filter(|s| !s.is_empty()) {
        let matcher = if part != "**" && part.contains(['*', '?', '[', '\\']) {
            Some(ComponentMatcher::new(part)?)
        } else {
            None
        };
        parts.push((part, matcher));
    }
    for (index, (part, matcher)) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        if *part == "**" {
            paths = globstar(paths, last);
        } else if let Some(matcher) = matcher {
            let allow_hidden = part.starts_with('.');
            let mut hits = Vec::new();
            for dir in paths {
                let Ok(entries) = dir.read_dir() else {
                    continue;
                };
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if !allow_hidden && is_hidden(&name) {
                        continue;
                    }
                    if matcher.matches(&name) {
                        hits.push(entry.path());
                    }
                }
            }
            paths = hits;
        } else {
            // Fixed names need no directory listing (including "." and "..").
            for path in &mut paths {
                path.push(part);
            }
            if last {
                paths.retain(|p| p.symlink_metadata().is_ok());
            }
        }
        if paths.is_empty() {
            break;
        }
    }
    Ok(paths)
}

enum ComponentMatcher<'a> {
    Glob(globmatch::Glob<'a>),
    Characters(regex::Regex, regex::bytes::Regex),
}

impl<'a> ComponentMatcher<'a> {
    fn new(part: &'a str) -> Result<Self, String> {
        if part.contains(['?', '[']) {
            // Use the same shell syntax for all names. globset can extend
            // [0-9-_] to [0-_] or reject [a-z-A-Z] before matching begins.
            let utf8 = regex::Regex::new(&character_pattern(part, false)?)
                .map_err(|err| err.to_string())?;
            let bytes = regex::bytes::Regex::new(&character_pattern(part, true)?)
                .map_err(|err| err.to_string())?;
            return Ok(Self::Characters(utf8, bytes));
        }
        Ok(Self::Glob(globmatch::Builder::new(part).build_glob()?))
    }

    fn matches(&self, name: &OsStr) -> bool {
        match self {
            Self::Glob(glob) => glob.is_match(name),
            Self::Characters(utf8, bytes) => match name.to_str() {
                Some(text) => utf8.is_match(text),
                None => bytes.is_match(name.as_encoded_bytes()),
            },
        }
    }
}

/// Translate a single component so wildcards consume whole characters.
fn character_pattern(part: &str, bytes: bool) -> Result<String, String> {
    let mut pattern = String::from(r"(?s)\A");
    // For non-UTF-8 filenames keep byte-width wildcards, but compile
    // literal text and ranges as Unicode (e.g. [あ-お\]]) in both modes.
    let any = if bytes { "(?-u:.)" } else { "." };
    let mut chars = part.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => pattern.push_str(&regex::escape(
                &chars.next().ok_or("missing escaped character")?.to_string(),
            )),
            '*' => {
                pattern.push_str(any);
                pattern.push('*');
            }
            '?' => pattern.push_str(any),
            '[' => {
                push_bracket_expression(&mut chars, &mut pattern, bytes)?;
            }
            _ => pattern.push_str(&regex::escape(&ch.to_string())),
        }
    }
    pattern.push_str(r"\z");
    Ok(pattern)
}

fn is_hidden(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b".")
}

/// A non-final globstar includes its starting directories (zero levels).
/// Only real directories are recursively visited. An ordinary component
/// can still name a link explicitly, with the remaining depth bounded.
fn globstar(mut pending: Vec<PathBuf>, last: bool) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut visited = std::collections::HashSet::new();
    while let Some(dir) = pending.pop() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = dir.read_dir() else {
            continue;
        };
        if !last {
            hits.push(dir);
        }
        for entry in entries.flatten() {
            if is_hidden(&entry.file_name()) {
                continue;
            }
            if entry.file_type().is_ok_and(|ty| ty.is_dir()) {
                pending.push(entry.path());
            }
            if last {
                hits.push(entry.path());
            }
        }
    }
    hits
}

/// Escape the characters that would otherwise start matching files.
///
/// Applied to text that came from a quote or a protected expansion: those
/// are literals, even when another part of the same word is a real pattern.
/// Unquoted parameter and command-substitution results are *not* escaped
/// here; they stay eligible for pathname expansion (see
/// [`escape_brace_metacharacters`]).
pub(crate) fn escape_glob_metacharacters(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(
            c,
            '*' | '?' | '[' | ']' | '{' | '}' | ',' | '\\' | '-' | '!' | '^' | ':'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Escape brace metacharacters while leaving glob metacharacters active.
///
/// Applied to unquoted dynamic values (parameter expansion, command
/// substitution) after field splitting: `* ? [` stay live for pathname
/// expansion, but `{ , }` and `\` are escaped so a value like `{a,b}` never
/// retroactively activates brace expansion. Quoted values use
/// [`escape_glob_metacharacters`] instead and stay fully literal.
pub(crate) fn escape_brace_metacharacters(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | '{' | '}' | ',') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Undo [`escape_glob_metacharacters`].
pub(crate) fn unescape_glob_metacharacters(value: &str) -> String {
    if !value.contains('\\') {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next()
        {
            // Any backslash in unquoted source quotes the next character,
            // including a space in an unmatched glob. Protected inputs and
            // actual matches have already doubled their literal backslashes.
            out.push(next);
            continue;
        }
        out.push(c);
    }
    out
}
