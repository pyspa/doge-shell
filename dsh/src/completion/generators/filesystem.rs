//! File and directory candidates retain shell spelling while resolving lookups
//! against the request's cwd and logical HOME before filtering and ranking.
use crate::completion::command::{CompletionCandidate, CompletionType};
use crate::completion::shell_path::normalize_path_token;
use crate::completion::{Candidate, fuzzy_rank, path_completion_path_sync_shared};
use anyhow::Result;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};

pub struct FileSystemGenerator;

/// Request-local filesystem state. Resolve lookup paths against this snapshot
/// while retaining the user's relative/tilde spelling in candidate text.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FileSystemContext {
    current_dir: PathBuf,
    home: Option<String>,
    literal_tilde: bool,
}

impl FileSystemContext {
    pub(crate) fn new(current_dir: &Path, home: Option<String>) -> Self {
        Self {
            current_dir: if current_dir.is_absolute() {
                current_dir.to_path_buf()
            } else {
                std::env::current_dir()
                    .unwrap_or_default()
                    .join(current_dir)
            },
            home,
            literal_tilde: false,
        }
    }

    /// Option parsing can cut a value out of a larger word. Shell tilde
    /// expansion only applies at the start of the original source word.
    pub(crate) fn for_cursor(
        mut self,
        parsed: &crate::completion::parser::ParsedCommandLine,
    ) -> Self {
        self.literal_tilde = matches!(
            parsed.completion_context,
            crate::completion::parser::CompletionContext::OptionValue { .. }
        ) && parsed.current_token.starts_with('~')
            && parsed.source.as_ref().is_some_and(|source| {
                source
                    .words
                    .get(source.cursor_word)
                    .is_some_and(|word| !word.raw.starts_with('~'))
            });
        self
    }

    pub(crate) fn current_dir(&self) -> &Path {
        &self.current_dir
    }

    pub(crate) fn set_current_dir(&mut self, path: PathBuf) {
        self.current_dir = path;
    }

    pub(crate) fn lookup_directory(&self, dir: &str, home_expansion: bool) -> PathBuf {
        let expanded = if home_expansion && !self.literal_tilde {
            match &self.home {
                Some(home) => format!("{home}/{}", dir.strip_prefix("~/").unwrap_or("")),
                None => shellexpand::tilde(dir).into_owned(),
            }
        } else {
            dir.to_string()
        };
        self.current_dir.join(expanded)
    }
}

impl FileSystemGenerator {
    /// Generate file completion candidates
    pub fn generate_file_candidates(current_token: &str) -> Result<Vec<CompletionCandidate>> {
        Self::generate_file_candidates_with_filter(current_token, None)
    }

    /// Generate file completion candidates with filter
    pub fn generate_file_candidates_with_filter(
        current_token: &str,
        extensions: Option<&Vec<String>>,
    ) -> Result<Vec<CompletionCandidate>> {
        Self::file_candidates(current_token, extensions, None)
    }

    pub(crate) fn file_candidates(
        current_token: &str,
        extensions: Option<&Vec<String>>,
        context: Option<&FileSystemContext>,
    ) -> Result<Vec<CompletionCandidate>> {
        let mut candidates = Vec::with_capacity(32);
        let normalized_extensions =
            extensions.map(|extensions| normalize_extension_filters(extensions));

        let normalized_token = normalize_path_token(current_token);
        let (dir_path, file_prefix) = Self::split_dir_and_prefix(&normalized_token);

        // Reuse legacy path listing cache for better performance.
        let home_expansion =
            current_token.starts_with("~/") && context.is_none_or(|ctx| !ctx.literal_tilde);
        let lookup_dir = context.map_or_else(
            || PathBuf::from(lookup_directory(&dir_path, home_expansion)),
            |context| context.lookup_directory(&dir_path, home_expansion),
        );
        let listing = path_completion_path_sync_shared(lookup_dir).unwrap_or_default();

        for cand in listing.iter() {
            let Candidate::Path(path_str) = cand else {
                continue;
            };

            let is_dir = path_str.ends_with(MAIN_SEPARATOR);

            let trimmed = path_str.trim_end_matches(MAIN_SEPARATOR);
            let Some(file_name) = Path::new(trimmed).file_name().and_then(|s| s.to_str()) else {
                continue;
            };

            let mut score_bonus = 0;
            if !file_prefix.is_empty() {
                if file_name.starts_with(&file_prefix) {
                    score_bonus = 1000;
                } else if let Some(rank) = fuzzy_rank(file_name, &file_prefix) {
                    score_bonus = rank.clamp(0, u32::MAX as i64) as u32;
                } else {
                    continue;
                }
            }

            if !is_dir
                && let Some(extensions) = normalized_extensions.as_deref()
                && !file_name_matches_extension_filters(file_name, extensions)
            {
                continue;
            }

            let full_path = Self::build_candidate_path(&dir_path, file_name);
            let mut cand = if is_dir {
                CompletionCandidate::directory(full_path)
            } else {
                CompletionCandidate::file(full_path)
            };
            if home_expansion {
                cand.completion_type = if is_dir {
                    CompletionType::HomeDirectory
                } else {
                    CompletionType::HomeFile
                };
            }
            cand.priority = cand.priority.saturating_add(score_bonus);
            candidates.push(cand);
        }

        Ok(candidates)
    }

    /// Generate directory completion candidates
    pub fn generate_directory_candidates(current_token: &str) -> Result<Vec<CompletionCandidate>> {
        Self::directory_candidates(current_token, None)
    }

    pub(crate) fn directory_candidates(
        current_token: &str,
        context: Option<&FileSystemContext>,
    ) -> Result<Vec<CompletionCandidate>> {
        let mut candidates = Vec::with_capacity(16);

        let normalized_token = normalize_path_token(current_token);
        let (dir_path, dir_prefix) = Self::split_dir_and_prefix(&normalized_token);

        let home_expansion =
            current_token.starts_with("~/") && context.is_none_or(|ctx| !ctx.literal_tilde);
        let lookup_dir = context.map_or_else(
            || PathBuf::from(lookup_directory(&dir_path, home_expansion)),
            |context| context.lookup_directory(&dir_path, home_expansion),
        );
        let listing = path_completion_path_sync_shared(lookup_dir).unwrap_or_default();

        for cand in listing.iter() {
            let Candidate::Path(path_str) = cand else {
                continue;
            };

            let is_dir = path_str.ends_with(MAIN_SEPARATOR);

            if !is_dir {
                continue;
            }

            let trimmed = path_str.trim_end_matches(MAIN_SEPARATOR);
            let Some(file_name) = Path::new(trimmed).file_name().and_then(|s| s.to_str()) else {
                continue;
            };

            let mut score_bonus = 0;
            if !dir_prefix.is_empty() {
                if file_name.starts_with(&dir_prefix) {
                    score_bonus = 1000;
                } else if let Some(rank) = fuzzy_rank(file_name, &dir_prefix) {
                    score_bonus = rank.clamp(0, u32::MAX as i64) as u32;
                } else {
                    continue;
                }
            }

            let full_path = Self::build_candidate_path(&dir_path, file_name);
            let mut cand = CompletionCandidate::directory(full_path);
            if home_expansion {
                cand.completion_type = CompletionType::HomeDirectory;
            }
            cand.priority = cand.priority.saturating_add(score_bonus);
            candidates.push(cand);
        }

        Ok(candidates)
    }

    // Helpers logic extracted from generator.rs
    pub fn split_dir_and_prefix(current_token: &str) -> (String, String) {
        if current_token.is_empty() {
            return (".".to_string(), String::new());
        }

        let path = Path::new(current_token);

        if Self::ends_with_path_separator(current_token) {
            let dir = Self::normalize_dir_path(path);
            return (dir, String::new());
        }

        if let Some(parent) = path.parent() {
            let dir = Self::normalize_dir_path(parent);
            let prefix = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            return (dir, prefix);
        }

        (".".to_string(), current_token.to_string())
    }

    pub fn ends_with_path_separator(token: &str) -> bool {
        token.ends_with(MAIN_SEPARATOR)
    }

    pub fn normalize_dir_path(path: &Path) -> String {
        if path.as_os_str().is_empty() {
            ".".to_string()
        } else {
            path.to_string_lossy().to_string()
        }
    }

    pub fn build_candidate_path(dir_path: &str, file_name: &str) -> String {
        if dir_path == "." || dir_path.is_empty() {
            return file_name.to_string();
        }

        Path::new(dir_path)
            .join(file_name)
            .to_string_lossy()
            .to_string()
    }
}

fn lookup_directory(dir: &str, home_expansion: bool) -> String {
    // Quoted/escaped tilde is literal: keep the cache scanner from expanding it.
    if !home_expansion && (dir == "~" || dir.starts_with("~/")) {
        format!("./{dir}")
    } else {
        dir.to_string()
    }
}

pub(crate) fn normalize_extension_filters(extensions: &[String]) -> Vec<String> {
    extensions
        .iter()
        .map(|extension| extension.trim())
        .filter(|extension| !extension.is_empty())
        .map(|extension| {
            if extension.starts_with('.') {
                extension.to_string()
            } else {
                format!(".{extension}")
            }
        })
        .collect()
}

pub(crate) fn file_name_matches_extension_filters(file_name: &str, extensions: &[String]) -> bool {
    extensions
        .iter()
        .any(|extension| file_name.ends_with(extension))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn file_candidates_support_fuzzy_match() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("apple.txt"), "").unwrap();
        std::fs::write(dir.path().join("application.rs"), "").unwrap();

        let token = dir.path().join("apl").to_string_lossy().to_string();
        let candidates =
            FileSystemGenerator::generate_file_candidates(&token).expect("file candidates");
        let texts: Vec<String> = candidates.into_iter().map(|c| c.text).collect();

        let expected = dir
            .path()
            .join("application.rs")
            .to_string_lossy()
            .to_string();
        assert!(
            texts.contains(&expected),
            "expected fuzzy matched file {:?} in {:?}",
            expected,
            texts
        );
    }

    #[test]
    fn file_candidates_prefix_priority_boost() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("apple.rs"), "").unwrap();
        std::fs::write(dir.path().join("aleph.txt"), "").unwrap();

        let token = dir.path().join("ap").to_string_lossy().to_string();
        let candidates =
            FileSystemGenerator::generate_file_candidates(&token).expect("file candidates");

        let apple = candidates
            .iter()
            .find(|c| c.text.ends_with("apple.rs"))
            .unwrap();
        let aleph = candidates
            .iter()
            .find(|c| c.text.ends_with("aleph.txt"))
            .unwrap();

        assert!(
            apple.priority > aleph.priority,
            "Exact prefix should have higher priority than fuzzy match"
        );
        assert!(
            apple.priority >= 1000,
            "Exact prefix should have at least +1000 bonus"
        );
    }

    #[test]
    fn file_candidates_filter_bare_and_dotted_extensions() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("compose.yml"), "").unwrap();
        std::fs::write(dir.path().join("compose.yaml"), "").unwrap();
        std::fs::write(dir.path().join("compose.txt"), "").unwrap();

        let token = dir.path().join("compose.").to_string_lossy().to_string();
        let extensions = vec!["yml".to_string(), ".yaml".to_string()];
        let candidates =
            FileSystemGenerator::generate_file_candidates_with_filter(&token, Some(&extensions))
                .expect("file candidates");
        let texts: Vec<String> = candidates.into_iter().map(|c| c.text).collect();

        assert!(texts.iter().any(|text| text.ends_with("compose.yml")));
        assert!(texts.iter().any(|text| text.ends_with("compose.yaml")));
        assert!(!texts.iter().any(|text| text.ends_with("compose.txt")));
    }

    #[test]
    fn file_candidates_filter_multi_dot_extensions() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("image.pkr.hcl"), "").unwrap();
        std::fs::write(dir.path().join("image.hcl"), "").unwrap();

        let token = dir.path().join("image").to_string_lossy().to_string();
        let extensions = vec!["pkr.hcl".to_string()];
        let candidates =
            FileSystemGenerator::generate_file_candidates_with_filter(&token, Some(&extensions))
                .expect("file candidates");
        let texts: Vec<String> = candidates.into_iter().map(|c| c.text).collect();

        assert!(texts.iter().any(|text| text.ends_with("image.pkr.hcl")));
        assert!(!texts.iter().any(|text| text.ends_with("image.hcl")));
    }

    #[test]
    fn file_candidates_decode_double_quoted_token() {
        let dir = tempdir().unwrap();
        let spaced_dir = dir.path().join("dir with space");
        std::fs::create_dir(&spaced_dir).unwrap();
        std::fs::write(spaced_dir.join("foo"), "").unwrap();

        let token = format!(r#""{}/fo"#, spaced_dir.display());
        let candidates =
            FileSystemGenerator::generate_file_candidates(&token).expect("file candidates");
        let texts: Vec<String> = candidates.into_iter().map(|c| c.text).collect();
        let expected = spaced_dir.join("foo").to_string_lossy().to_string();

        assert!(
            texts.contains(&expected),
            "expected decoded quoted path candidate {:?} in {:?}",
            expected,
            texts
        );
    }

    #[test]
    fn file_candidates_decode_backslash_escaped_token() {
        let dir = tempdir().unwrap();
        let spaced_dir = dir.path().join("dir with space");
        std::fs::create_dir(&spaced_dir).unwrap();
        std::fs::write(spaced_dir.join("foo"), "").unwrap();

        let token = spaced_dir
            .join("fo")
            .to_string_lossy()
            .replace(' ', r#"\ "#);
        let candidates =
            FileSystemGenerator::generate_file_candidates(&token).expect("file candidates");
        let texts: Vec<String> = candidates.into_iter().map(|c| c.text).collect();
        let expected = spaced_dir.join("foo").to_string_lossy().to_string();

        assert!(
            texts.contains(&expected),
            "expected decoded escaped path candidate {:?} in {:?}",
            expected,
            texts
        );
    }

    #[test]
    fn directory_candidates_decode_single_quoted_token() {
        let dir = tempdir().unwrap();
        let spaced_dir = dir.path().join("dir with space");
        let child_dir = spaced_dir.join("child dir");
        std::fs::create_dir(&spaced_dir).unwrap();
        std::fs::create_dir(&child_dir).unwrap();

        let token = format!(r#"'{}/"#, spaced_dir.display());
        let candidates =
            FileSystemGenerator::generate_directory_candidates(&token).expect("dir candidates");
        let texts: Vec<String> = candidates.into_iter().map(|c| c.text).collect();
        let expected = child_dir.to_string_lossy().to_string();

        assert!(
            texts.contains(&expected),
            "expected decoded single-quoted directory candidate {:?} in {:?}",
            expected,
            texts
        );
    }
}
