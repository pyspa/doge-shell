//! Plan and validate a batch of glob-based renames before changing any files.

use super::ShellProxy;
use dsh_types::{Context, ExitStatus};
use getopts::Options;
use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

mod pattern;
use pattern::parse_pattern;

/// Built-in dmv command description
pub fn description() -> &'static str {
    "Batch rename files using glob captures"
}

/// Built-in dmv command implementation
/// Provides batch file renaming functionality similar to zsh's zmv
///
/// Usage: dmv [options] pattern replacement
/// Options:
///   -n, --dry-run    Show what would be renamed without actually doing it
///   -v, --verbose    Show detailed output
///   -f, --force      Overwrite existing files
///   -h, --help       Show help message
pub fn command(ctx: &Context, argv: Vec<String>, _proxy: &mut dyn ShellProxy) -> ExitStatus {
    let mut opts = Options::new();
    opts.optflag(
        "n",
        "dry-run",
        "Show what would be renamed without actually doing it",
    );
    opts.optflag("v", "verbose", "Show detailed output");
    opts.optflag("f", "force", "Overwrite existing files");
    opts.optflag("h", "help", "Show help message");

    let matches = match opts.parse(&argv[1..]) {
        Ok(m) => m,
        Err(e) => {
            ctx.write_stderr(&format!("dmv: {e}")).ok();
            return ExitStatus::ExitedWith(1);
        }
    };

    if matches.opt_present("h") {
        show_help(ctx);
        return ExitStatus::ExitedWith(0);
    }

    if matches.free.len() != 2 {
        ctx.write_stderr("dmv: exactly two arguments required: pattern and replacement")
            .ok();
        ctx.write_stderr("Usage: dmv [options] pattern replacement")
            .ok();
        return ExitStatus::ExitedWith(1);
    }

    let pattern = &matches.free[0];
    let replacement = &matches.free[1];
    let dry_run = matches.opt_present("n");
    let verbose = matches.opt_present("v") || dry_run;
    let force = matches.opt_present("f");

    match execute_dmv(ctx, pattern, replacement, dry_run, verbose, force) {
        Ok(count) => {
            if verbose {
                if dry_run {
                    ctx.write_stdout(&format!("Would rename {count} files"))
                        .ok();
                } else {
                    ctx.write_stdout(&format!("Renamed {count} files")).ok();
                }
            }
            ExitStatus::ExitedWith(0)
        }
        Err(e) => {
            ctx.write_stderr(&format!("dmv: {e}")).ok();
            ExitStatus::ExitedWith(1)
        }
    }
}

fn show_help(ctx: &Context) {
    let help_text = r#"dmv - batch file renaming utility

Usage: dmv [options] pattern replacement

Options:
  -n, --dry-run    Show what would be renamed without actually doing it
  -v, --verbose    Show detailed output
  -f, --force      Overwrite existing files except other sources in this batch
  -h, --help       Show this help message

Pattern Syntax:
  Use glob patterns with capture groups in parentheses
  * matches any characters except /
  ** matches any characters including /
  A leading **/ searches regular files here and below, without following links.
  Use (**/) to capture their relative directory (including its final slash).
  ? matches any single character
  [abc] matches any character in the set
  
Replacement Syntax:
  Use $1, $2, etc. to reference capture groups from the pattern
  Use $0 to reference the entire matched filename

Examples:
  dmv '(*).txt' '$1.bak'       # Rename all .txt files to .bak
  dmv '(*).txt' '$1.backup'     # Add .backup extension to .txt files
  dmv 'IMG_(*).jpg' 'photo_$1.jpg'  # Rename IMG_*.jpg to photo_*.jpg
  dmv -n '**/(*).log' 'old_$1.log'  # Preview changes in each original directory
  dmv '(**/)(*).jpg' '$1new-$2.jpg' # Captured paths are relative to the working directory

For safety, targets cannot be inside a source or another target.
Even with -f, a hard link to another source cannot be replaced. A directory
can only replace an empty directory or move to a new name.

Note: A replacement without a $N reference is a literal name, so every match
would rename to the same file. Use capture groups to keep names distinct.
"#;
    ctx.write_stdout(help_text).ok();
}

fn execute_dmv(
    ctx: &Context,
    pattern: &str,
    replacement: &str,
    dry_run: bool,
    verbose: bool,
    force: bool,
) -> Result<usize, String> {
    // The scan visits each directory separately and matches basenames.
    let captured = pattern.strip_prefix("(**/)");
    let tail = captured.or_else(|| pattern.strip_prefix("**/"));
    let (mut glob_pattern, capture_regex) = parse_pattern(tail.unwrap_or(pattern))?;
    if tail.is_some() {
        glob_pattern.insert_str(0, "**/");
    }
    let path_capture = if captured.is_some() {
        let root =
            std::env::current_dir().map_err(|e| format!("Failed to get current directory: {e}"))?;
        Some((root, parse_pattern(pattern)?.1))
    } else {
        None
    };

    // Find all matching files
    let matches = find_matching_files(&capture_regex, glob_pattern.starts_with("**/"))?;

    if matches.is_empty() {
        if verbose {
            ctx.write_stdout("No files match the pattern").ok();
        }
        return Ok(0);
    }

    // Generate rename operations
    let mut rename_ops = Vec::new();
    for file_path in matches {
        // Moving a directory would invalidate subsequent operations below it.
        if tail.is_some()
            && !file_path
                .symlink_metadata()
                .map_err(|e| format!("Cannot inspect {}: {e}", file_path.display()))?
                .is_file()
        {
            continue;
        }
        let target = if let Some((root, matcher)) = &path_capture {
            let relative = file_path.strip_prefix(root).map_err(|e| e.to_string())?;
            replace_name(root, relative.as_os_str(), matcher, replacement)?
        } else {
            generate_replacement(&file_path, &capture_regex, replacement)?
        };
        if let Some(new_name) = target {
            rename_ops.push((file_path, new_name));
        }
    }

    // Check for conflicts
    let sources = check_rename_conflicts(&rename_ops, force)?;

    // Execute or preview renames
    let mut count = 0;
    for (old_path, new_path) in &rename_ops {
        if verbose {
            if dry_run {
                ctx.write_stdout(&format!(
                    "Would rename: {} -> {}",
                    old_path.display(),
                    new_path.display()
                ))
                .ok();
            } else {
                ctx.write_stdout(&format!(
                    "Renaming: {} -> {}",
                    old_path.display(),
                    new_path.display()
                ))
                .ok();
            }
        }

        if !dry_run {
            // Create parent directory if it doesn't exist
            if let Some(parent) = new_path.parent()
                && !parent.exists()
            {
                fs::create_dir_all(parent).map_err(|e| {
                    format!("Failed to create directory {}: {}", parent.display(), e)
                })?;
            }

            // An earlier move can change the resolution of a symlinked parent.
            check_target(&sources, old_path, new_path, force)?;
            fs::rename(old_path, new_path).map_err(|e| {
                format!(
                    "Failed to rename {} to {}: {}",
                    old_path.display(),
                    new_path.display(),
                    e
                )
            })?;
        }
        count += 1;
    }

    Ok(count)
}

fn glob_to_regex(glob: &str) -> Result<String, String> {
    let mut regex = String::new();
    let mut chars = glob.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next();
                    regex.push_str(".*");
                } else {
                    regex.push_str("[^/]*");
                }
            }
            '?' => regex.push_str("[^/]"),
            '[' => {
                regex.push('[');
                for class_ch in chars.by_ref() {
                    regex.push(class_ch);
                    if class_ch == ']' {
                        break;
                    }
                }
            }
            '.' | '^' | '$' | '+' | '{' | '}' | '|' | '\\' | '(' | ')' => {
                regex.push('\\');
                regex.push(ch);
            }
            _ => regex.push(ch),
        }
    }

    Ok(regex)
}

fn find_matching_files(matcher: &Regex, recursive: bool) -> Result<Vec<PathBuf>, String> {
    let current_dir =
        std::env::current_dir().map_err(|e| format!("Failed to get current directory: {e}"))?;
    let mut matches = Vec::new();
    find_matches_in_dir(&current_dir, matcher, recursive, &mut matches)?;
    Ok(matches)
}

fn find_matches_in_dir(
    dir: &Path,
    matcher: &Regex,
    recursive: bool,
    matches: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read directory {}: {}", dir.display(), e))?;

    for entry in entries {
        let entry = entry.map_err(|e| format!("Cannot read entry in {}: {e}", dir.display()))?;
        // Use the same compiled pattern for selection and capture extraction.
        if matcher.is_match(&entry.file_name().to_string_lossy()) {
            matches.push(entry.path());
        }
        if recursive
            && entry
                .file_type()
                .map_err(|e| format!("Cannot inspect {}: {e}", entry.path().display()))?
                .is_dir()
        {
            find_matches_in_dir(&entry.path(), matcher, true, matches)?;
        }
    }
    Ok(())
}

fn generate_replacement(
    file_path: &Path,
    capture_regex: &Regex,
    replacement: &str,
) -> Result<Option<PathBuf>, String> {
    let file_name = file_path.file_name().ok_or("Invalid file path")?;
    let parent = file_path.parent().unwrap_or_else(|| Path::new(""));
    replace_name(parent, file_name, capture_regex, replacement)
}

fn replace_name(
    parent: &Path,
    file_name: &std::ffi::OsStr,
    capture_regex: &Regex,
    replacement: &str,
) -> Result<Option<PathBuf>, String> {
    // Match the same text as the directory scan, but never construct a
    // destination from a lossy capture, even with --force.
    let text = file_name.to_string_lossy();
    let captures = match capture_regex.captures(&text) {
        Some(_) if file_name.to_str().is_none() => {
            return Err(format!("Cannot rename non-UTF-8 filename: {file_name:?}"));
        }
        Some(caps) => caps,
        None => return Ok(None), // No match
    };

    // Scan the template once. Dollar signs in captured filenames are data.
    static REFERENCE: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"\$[0-9]+").unwrap());
    let mut result = String::with_capacity(replacement.len());
    let mut start = 0;
    for token in REFERENCE.find_iter(replacement) {
        result.push_str(&replacement[start..token.start()]);
        let value = token.as_str()[1..]
            .parse()
            .ok()
            .and_then(|i| captures.get(i));
        result.push_str(value.map_or(token.as_str(), |m| m.as_str()));
        start = token.end();
    }
    result.push_str(&replacement[start..]);

    Ok(Some(parent.join(result)))
}

mod destinations;

type Sources<'a> = HashMap<(u64, u64), Option<&'a Path>>;

fn check_rename_conflicts(
    rename_ops: &[(PathBuf, PathBuf)],
    force: bool,
) -> Result<Sources<'_>, String> {
    let mut target_files: HashMap<PathBuf, PathBuf> = HashMap::new();
    // Compare directory entries without following the final symlink. The same
    // source may be reached through a different spelling of its parent.
    let mut sources = Sources::new();
    for (source, _) in rename_ops {
        let meta = fs::symlink_metadata(source)
            .map_err(|err| format!("Cannot inspect source {}: {err}", source.display()))?;
        sources
            .entry((meta.dev(), meta.ino()))
            .and_modify(|owner| *owner = None)
            .or_insert(Some(source));
    }

    for (source, target) in rename_ops {
        check_target(&sources, source, target, force)?;

        // Retain lexical parent checks even when a symlink is itself a target.
        let resolved = destinations::resolve_parent(target)?;
        for key in std::iter::once(target).chain(Some(&resolved).filter(|p| *p != target)) {
            if let Some(existing_source) = target_files.insert(key.clone(), source.clone()) {
                return Err(format!(
                    "Multiple files would be renamed to {}: {} and {}\nhint: reference a capture group ($1, ...) in the replacement to keep names distinct",
                    target.display(),
                    existing_source.display(),
                    source.display()
                ));
            }
        }
    }

    destinations::check_ancestors(&target_files, &sources)?;
    Ok(sources)
}

fn check_target(
    sources: &Sources<'_>,
    source: &Path,
    target: &Path,
    force: bool,
) -> Result<(), String> {
    // Path components normalize away trailing slashes and "/.", but rename
    // sees the original spelling. Reject invalid plans before any mkdir or move.
    let bytes = target.as_os_str().as_encoded_bytes();
    let last = bytes.rsplit(|&b| b == b'/').find(|part| !part.is_empty());
    if matches!(last, None | Some(b"." | b"..")) {
        return Err(format!("Invalid rename destination: {}", target.display()));
    }
    if bytes.ends_with(b"/")
        && !source
            .symlink_metadata()
            .map_err(|e| format!("Cannot inspect source {}: {e}", source.display()))?
            .is_dir()
    {
        return Err(format!(
            "Trailing slash requires a directory source: {}",
            target.display()
        ));
    }

    match fs::symlink_metadata(target) {
        Ok(meta)
            if sources
                .get(&(meta.dev(), meta.ino()))
                .is_some_and(|owner| *owner != Some(source)) =>
        {
            return Err(format!(
                "Target is another source in this batch: {}",
                target.display()
            ));
        }
        Ok(_) if !force => {
            return Err(format!(
                "Target file already exists: {} (use -f to force)",
                target.display()
            ));
        }
        Ok(meta) => {
            let source_meta = fs::symlink_metadata(source)
                .map_err(|e| format!("Cannot inspect source {}: {e}", source.display()))?;
            if source_meta.is_dir() != meta.is_dir() {
                return Err(format!(
                    "Cannot rename between directory and non-directory: {}",
                    target.display()
                ));
            }
            // A case-only rename can refer to the same directory on macOS.
            if meta.is_dir()
                && (meta.dev(), meta.ino()) != (source_meta.dev(), source_meta.ino())
                && fs::read_dir(target)
                    .map_err(|e| format!("Cannot read {}: {e}", target.display()))?
                    .next()
                    .transpose()
                    .map_err(|e| format!("Cannot inspect {}: {e}", target.display()))?
                    .is_some()
            {
                return Err(format!(
                    "Target directory is not empty: {}",
                    target.display()
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Creating a missing parent can make a later ".." resolve to a source.
            if target.ancestors().any(|p| {
                matches!(
                    p.components().next_back(),
                    Some(std::path::Component::ParentDir)
                ) && !p.is_dir()
            }) {
                return Err(format!(
                    "Cannot resolve target before renaming: {}",
                    target.display()
                ));
            }
        }
        Err(err) => return Err(format!("Cannot inspect target {}: {err}", target.display())),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_pattern() {
        let (glob, regex) = parse_pattern("(*).txt").unwrap();
        assert_eq!(glob, "*.txt");
        assert!(regex.is_match("test.txt"));
        assert!(!regex.is_match("test.doc"));

        let captures = regex.captures("hello.txt").unwrap();
        assert_eq!(&captures[1], "hello");
    }

    fn pattern_match(text: &str, pattern: &str) -> bool {
        parse_pattern(pattern).unwrap().1.is_match(text)
    }

    #[test]
    fn double_star_matches_newlines_in_filenames() {
        let name = "first\nsecond.txt";
        assert!(pattern_match(name, "**.txt"));
        let (_, matcher) = parse_pattern("(**).txt").unwrap();
        assert_eq!(&matcher.captures(name).unwrap()[1], "first\nsecond");
    }

    #[test]
    fn test_pattern_match() {
        assert!(pattern_match("test.txt", "*.txt"));
        assert!(pattern_match("hello", "*"));
        assert!(pattern_match("a", "?"));
        assert!(!pattern_match("ab", "?"));
        assert!(pattern_match("test", "t*t"));
    }

    #[test]
    fn invalid_utf8_match_never_becomes_a_different_filename() {
        use std::os::unix::ffi::OsStrExt;
        let source = Path::new(std::ffi::OsStr::from_bytes(b"odd\xff.txt"));
        let (_, pattern) = parse_pattern("(*).txt").unwrap();
        let error = generate_replacement(source, &pattern, "$1.bak").unwrap_err();
        assert!(error.contains("UTF-8"), "{error}");
        let valid = Path::new("odd�.txt");
        assert_eq!(
            generate_replacement(valid, &pattern, "$1.bak").unwrap(),
            Some(PathBuf::from("odd�.bak"))
        );
        let (_, other) = parse_pattern("(valid).txt").unwrap();
        assert_eq!(
            generate_replacement(source, &other, "$1.bak").unwrap(),
            None
        );
    }

    #[test]
    fn test_generate_replacement() {
        let regex = Regex::new(r"^(.*)\.txt$").unwrap();
        let path = PathBuf::from("test.txt");

        let result = generate_replacement(&path, &regex, "$1.bak").unwrap();
        assert_eq!(result, Some(PathBuf::from("test.bak")));
    }

    #[test]
    fn test_parse_pattern_complex() {
        // Test recursive pattern
        let (glob, regex) = parse_pattern("(**/)(*).jpg").unwrap();
        assert_eq!(glob, "**.jpg");
        assert!(regex.is_match("dir/subdir/photo.jpg"));

        let captures = regex.captures("path/to/image.jpg").unwrap();
        assert_eq!(&captures[1], "path/to/");
        assert_eq!(&captures[2], "image");
    }

    #[test]
    fn test_parse_pattern_errors() {
        // Test unmatched parentheses
        assert!(parse_pattern("(*.txt").is_err());
        assert!(parse_pattern("*.txt)").is_err());
    }

    #[test]
    fn test_pattern_match_advanced() {
        assert!(pattern_match("test1.txt", "test[0-9].txt"));
        assert!(!pattern_match("testa.txt", "test[0-9].txt"));
        assert!(pattern_match("test1.txt", "test?.txt"));
        assert!(!pattern_match("test.txt", "test?.txt"));

        // Test multiple wildcards
        assert!(pattern_match(
            "prefix_middle_suffix",
            "prefix*middle*suffix"
        ));
        assert!(!pattern_match("prefix_suffix", "prefix*middle*suffix"));
    }

    #[test]
    fn test_pattern_match_multibyte_after_wildcard() {
        assert!(pattern_match("IMG_日本語.jpg", "IMG_*.jpg"));
        assert!(!pattern_match("IMG_日本語.jpg", "IMG_*.png"));
        assert!(pattern_match("日本語.md", "*.md"));
    }

    #[test]
    fn replacements_do_not_reinterpret_dollars_in_source_names() {
        let (_, regex) = parse_pattern("(*)-(*).txt").unwrap();
        let path = Path::new("a$2-b.txt");
        let result = generate_replacement(path, &regex, "$1.$2-$0").unwrap();
        assert_eq!(result, Some(PathBuf::from("a$2.b-a$2-b.txt")));
    }

    #[test]
    fn replacement_uses_the_entire_capture_number() {
        let (_, regex) = parse_pattern("(?)(?)(?)(?)(?)(?)(?)(?)(?)(?)").unwrap();
        let path = Path::new("abcdefghij");
        let result = generate_replacement(path, &regex, "$10_$1-$11").unwrap();
        assert_eq!(result, Some(PathBuf::from("j_a-$11")));
    }

    #[test]
    fn test_generate_replacement_multiple_captures() {
        let regex = Regex::new(r"^(.*)_(.*)\.txt$").unwrap();
        let path = PathBuf::from("prefix_suffix.txt");

        let result = generate_replacement(&path, &regex, "$2_$1.bak").unwrap();
        assert_eq!(result, Some(PathBuf::from("suffix_prefix.bak")));
    }

    #[test]
    fn test_generate_replacement_no_match() {
        let regex = Regex::new(r"^(.*)\.txt$").unwrap();
        let path = PathBuf::from("test.doc");

        let result = generate_replacement(&path, &regex, "$1.bak").unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn test_check_rename_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let operations = vec![
            (dir.path().join("file1.txt"), dir.path().join("file1.bak")),
            (dir.path().join("file2.txt"), dir.path().join("file2.bak")),
        ];
        for (file, _) in &operations {
            fs::write(file, "").unwrap();
        }

        // Should pass without conflicts
        assert!(check_rename_conflicts(&operations, false).is_ok());
    }

    #[test]
    fn rejects_targets_that_would_become_parents_in_the_same_batch() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::os::unix::fs::symlink(".", at(".-a")).unwrap();
        fs::write(at("a-b-x"), "left").unwrap();
        fs::write(at("b-x"), "right").unwrap();
        let plan = [
            (at(".-a"), at("./a")),
            (at("a-b-x"), at("a/b-x")),
            (at("b-x"), at("b/x")),
        ];
        assert!(check_rename_conflicts(&plan, true).is_err());
    }

    #[test]
    fn reject_invalid_destinations_before_creating_parents() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("x-.txt");
        fs::write(&source, "data").unwrap();
        let (_, matcher) = parse_pattern("x-(*).txt").unwrap();
        for replacement in ["out/sub/$1", "out/sub/.", "out/sub/..", "out/sub/./"] {
            let target = generate_replacement(&source, &matcher, replacement)
                .unwrap()
                .unwrap();
            for force in [false, true] {
                let plan = [(source.clone(), target.clone())];
                assert!(
                    check_rename_conflicts(&plan, force).is_err(),
                    "{replacement}"
                );
            }
        }
    }

    #[test]
    fn directory_source_allows_trailing_slash() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("folder");
        fs::create_dir(&source).unwrap();
        let plan = [(source, dir.path().join("new/"))];
        assert!(check_rename_conflicts(&plan, false).is_ok());
    }

    #[test]
    fn force_never_overwrites_another_source() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a-b.txt");
        let b = dir.path().join("b-a.txt");
        let other = dir.path().join("other.txt");
        fs::write(&a, "left").unwrap();
        fs::write(&b, "right").unwrap();
        fs::write(&other, "replaceable").unwrap();
        for next in [&a, &other] {
            let plan = [(a.clone(), b.clone()), (b.clone(), next.clone())];
            for force in [false, true] {
                let error = check_rename_conflicts(&plan, force).unwrap_err();
                assert!(error.contains("another source"), "{error}");
            }
        }
        let alias = dir.path().join("alias");
        let via_missing = dir.path().join("missing/../b-a.txt");
        let plan = [(a.clone(), via_missing), (b.clone(), other.clone())];
        assert!(check_rename_conflicts(&plan, true).is_err());
        fs::create_dir(dir.path().join("exists")).unwrap();
        let fresh = dir.path().join("exists/../new/target");
        assert!(check_rename_conflicts(&[(a.clone(), fresh)], false).is_ok());
        std::os::unix::fs::symlink(dir.path(), &alias).unwrap();
        let plan = [(a.clone(), alias.join("b-a.txt")), (b, other.clone())];
        assert!(check_rename_conflicts(&plan, true).is_err());
        let overwrite = [(a, other)];
        assert!(check_rename_conflicts(&overwrite, false).is_err());
        assert!(check_rename_conflicts(&overwrite, true).is_ok());
        let (a, other) = &overwrite[0];
        let link = dir.path().join("hardlink");
        fs::hard_link(a, &link).unwrap();
        let plan = [(a.clone(), other.clone()), (link, a.clone())];
        assert!(check_rename_conflicts(&plan, true).is_err());
    }

    #[test]
    fn test_check_rename_conflicts_duplicate_targets() {
        let dir = tempfile::tempdir().unwrap();
        let operations = vec![
            (dir.path().join("file1.txt"), dir.path().join("same.bak")),
            (dir.path().join("file2.txt"), dir.path().join("same.bak")),
        ];
        for (file, _) in &operations {
            fs::write(file, "").unwrap();
        }

        // Should fail due to duplicate targets
        assert!(
            check_rename_conflicts(&operations, false)
                .unwrap_err()
                .contains("Multiple files")
        );
    }

    #[test]
    fn test_glob_to_regex() {
        assert_eq!(glob_to_regex("*.txt").unwrap(), "[^/]*\\.txt");
        assert_eq!(glob_to_regex("test?.log").unwrap(), "test[^/]\\.log");
        assert_eq!(glob_to_regex("**/*.jpg").unwrap(), ".*/[^/]*\\.jpg");
        assert_eq!(glob_to_regex("[abc].txt").unwrap(), "[abc]\\.txt");
    }
}
