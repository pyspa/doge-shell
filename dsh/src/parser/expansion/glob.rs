//! Expand braces and walk pathname components while preserving quoted text.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use tracing::debug;

pub(crate) fn expand_braces(pattern: &str) -> Vec<String> {
    // Backslashes quote one another in pairs. Only an unmatched final
    // backslash protects a brace or a comma.
    fn escaped(chars: &[char], index: usize) -> bool {
        chars[..index]
            .iter()
            .rev()
            .take_while(|&&c| c == '\\')
            .count()
            % 2
            == 1
    }

    let mut result = Vec::new();
    let mut stack = Vec::new();
    let mut i = 0;
    let chars: Vec<char> = pattern.chars().collect();

    while i < chars.len() {
        if chars[i] == '{' && !escaped(&chars, i) {
            stack.push(i);
        } else if chars[i] == '}'
            && !escaped(&chars, i)
            && let Some(start) = stack.pop()
            && stack.is_empty()
        {
            // Found outermost brace pair
            let prefix: String = chars[0..start].iter().collect();
            let suffix: String = chars[i + 1..].iter().collect();
            // Split content by comma, respecting nested braces
            let mut parts = Vec::new();
            let mut current_part = String::new();
            let mut depth = 0;
            let content_slice = &chars[start + 1..i];
            let mut j = 0;
            while j < content_slice.len() {
                let c = content_slice[j];
                if c == '{' && !escaped(content_slice, j) {
                    depth += 1;
                    current_part.push(c);
                } else if c == '}' && !escaped(content_slice, j) {
                    depth -= 1;
                    current_part.push(c);
                } else if c == ',' && depth == 0 && !escaped(content_slice, j) {
                    parts.push(current_part.clone());
                    current_part.clear();
                } else {
                    current_part.push(c);
                }
                j += 1;
            }
            parts.push(current_part);

            if parts.len() < 2 {
                // Bash expands a brace pair only when it has a top-level
                // comma: `{}`, `{a}` and `HEAD@{1}` stay literal. Keep this
                // `{` as text and rescan after it, so a nested pair such as
                // `{a{b,c}}` still expands.
                i = start + 1;
                stack.clear();
                continue;
            }

            for part in parts {
                let new_pattern = format!("{}{}{}", prefix, part, suffix);
                result.extend(expand_braces(&new_pattern));
            }
            return result;
        }
        i += 1;
    }

    // No top-level braces found to expand
    vec![pattern.to_string()]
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

/// After a nested `[`, consume the same class syntax as globset. It consumes
/// the inner `:]` even for unknown names of up to eight lowercase letters.
/// Name lookup must not affect where the outer bracket expression ends.
fn take_posix_class(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut end = chars.clone();
    // Only an unquoted colon opens a POSIX class. Within it, quoting
    // letters or the terminating colon does not change the class name.
    end.next_if_eq(&':')?;
    let mut name = String::new();
    loop {
        end.next_if_eq(&'\\');
        if end.next_if_eq(&':').is_some() {
            break;
        }
        if name.len() == 8 {
            return None;
        }
        let ch = end.next_if(char::is_ascii_lowercase)?;
        name.push(ch);
    }
    end.next_if_eq(&']')?;
    *chars = end;
    Some(name)
}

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
                        // Callers unescape every result to turn a no-match
                        // pattern back into text; escape real names first so
                        // a file called `a\*b` survives that round trip.
                        out.push(escape_glob_metacharacters(&display_string));
                    }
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
    paths.sort();
    paths.dedup();
    Ok(paths)
}

enum ComponentMatcher<'a> {
    Glob(globmatch::Glob<'a>, Option<regex::Regex>),
    QuotedClass(regex::Regex, regex::bytes::Regex),
}

impl<'a> ComponentMatcher<'a> {
    fn new(part: &'a str) -> Result<Self, String> {
        let mut characters = None;
        if part.contains(['?', '[']) {
            let (pattern, quoted_class) = character_pattern(part, false)?;
            if quoted_class {
                // globset treats a backslash inside a class as another
                // member. It can even reject a literal hyphen as a bad range.
                // Use the shell translation for ASCII names as well.
                let utf8 = regex::Regex::new(&pattern).map_err(|err| err.to_string())?;
                let bytes = regex::bytes::Regex::new(&character_pattern(part, true)?.0)
                    .map_err(|err| err.to_string())?;
                return Ok(Self::QuotedClass(utf8, bytes));
            }
            characters = regex::Regex::new(&pattern).ok();
        }
        Ok(Self::Glob(
            globmatch::Builder::new(part).build_glob()?,
            characters,
        ))
    }

    fn matches(&self, name: &OsStr) -> bool {
        match (self, name.to_str()) {
            (Self::QuotedClass(utf8, _), Some(text)) => utf8.is_match(text),
            (Self::QuotedClass(_, bytes), None) => bytes.is_match(name.as_encoded_bytes()),
            (Self::Glob(_, Some(pattern)), Some(text)) if !text.is_ascii() => {
                pattern.is_match(text)
            }
            (Self::Glob(bytes, _), _) => bytes.is_match(name),
        }
    }
}

/// Translate a single component so wildcards consume whole characters.
/// Track whether the class needs shell quoting even for ASCII filenames.
fn character_pattern(part: &str, bytes: bool) -> Result<(String, bool), String> {
    let mut pattern = String::from(r"(?s)\A");
    // For non-UTF-8 filenames keep byte-width wildcards, but compile
    // literal text and ranges as Unicode (e.g. [あ-お\]]) in both modes.
    let any = if bytes { "(?-u:.)" } else { "." };
    let mut quoted_class = false;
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
                let negated = chars.next_if(|c| matches!(c, '!' | '^')).is_some();
                if bytes && negated {
                    pattern.push_str(r"(?:(?-u:[\x80-\xFF])|");
                }
                pattern.push('[');
                if negated {
                    pattern.push('^');
                }
                // An initial ']' is a class member. Keep ranges and POSIX
                // classes, escaping regex set operators such as && and ~~.
                let mut first = true;
                let mut range_end = false;
                loop {
                    let member = chars.next().ok_or("unclosed bracket expression")?;
                    if !first && member == ']' {
                        pattern.push(']');
                        if bytes && negated {
                            pattern.push(')');
                        }
                        break;
                    }
                    if member == '\\' {
                        quoted_class = true;
                        let literal = chars.next().ok_or("missing class member")?;
                        pattern.push_str(&regex::escape(&literal.to_string()));
                        first = false;
                        range_end = false;
                        continue;
                    }
                    // In [--9] the first hyphen is the lower endpoint and
                    // the second is the operator. A trailing '-' is literal.
                    if member == '-' && !first && !range_end && chars.peek() != Some(&']') {
                        pattern.push('-');
                        range_end = true;
                        continue;
                    }
                    first = false;
                    if member == '['
                        && !range_end
                        && let Some(name) = take_posix_class(&mut chars)
                    {
                        // Unknown classes contribute a literal '[' in globset.
                        if matches!(
                            name.as_str(),
                            "alnum"
                                | "alpha"
                                | "blank"
                                | "cntrl"
                                | "digit"
                                | "graph"
                                | "lower"
                                | "print"
                                | "punct"
                                | "space"
                                | "upper"
                                | "xdigit"
                        ) {
                            pattern.push_str(&format!("[:{name}:]"));
                        } else {
                            pattern.push_str(r"\[");
                        }
                        continue;
                    }
                    pattern.push_str(&regex::escape(&member.to_string()));
                    range_end = false;
                }
            }
            _ => pattern.push_str(&regex::escape(&ch.to_string())),
        }
    }
    pattern.push_str(r"\z");
    Ok((pattern, quoted_class))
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
