//! Command suggestion module for typo correction
//!
//! Provides functionality to suggest similar commands when a typo is detected.
//! Uses Levenshtein distance algorithm to find commands with similar spelling.

use std::fs::read_dir;

/// Calculate Levenshtein distance between two strings
/// This is the minimum number of single-character edits (insertions, deletions, or substitutions)
/// required to change one string into the other.
pub fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let a_len = a_chars.len();
    let b_len = b_chars.len();

    if a_len == 0 {
        return b_len;
    }
    if b_len == 0 {
        return a_len;
    }

    // Use two rows instead of full matrix for space efficiency
    let mut prev_row: Vec<usize> = (0..=b_len).collect();
    let mut curr_row: Vec<usize> = vec![0; b_len + 1];

    for (i, a_char) in a_chars.iter().enumerate() {
        curr_row[0] = i + 1;

        for (j, b_char) in b_chars.iter().enumerate() {
            let cost = if a_char == b_char { 0 } else { 1 };
            curr_row[j + 1] = std::cmp::min(
                std::cmp::min(
                    prev_row[j + 1] + 1, // deletion
                    curr_row[j] + 1,     // insertion
                ),
                prev_row[j] + cost, // substitution
            );
        }

        std::mem::swap(&mut prev_row, &mut curr_row);
    }

    prev_row[b_len]
}

/// A suggested command with its distance from the input
#[derive(Debug, Clone)]
pub struct CommandSuggestion {
    pub command: String,
    pub distance: usize,
}

/// Find similar commands based on Levenshtein distance
///
/// # Arguments
/// * `typo` - The mistyped command
/// * `paths` - List of PATH directories to search for executables
/// * `builtins` - List of builtin command names
///
/// # Returns
/// A vector of suggestions sorted by distance (closest first), limited to 3 items
pub fn find_similar_commands(
    typo: &str,
    paths: &[String],
    builtins: &[String],
) -> Vec<CommandSuggestion> {
    let Some(mut matches) = Suggestions::new(typo) else {
        return Vec::new();
    };
    for builtin in builtins {
        matches.consider(builtin);
    }

    // Check commands in PATH
    for path in paths {
        if let Ok(entries) = read_dir(path) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };

                // Skip hidden files
                if name.starts_with('.') {
                    continue;
                }

                // Check if it's a file or symlink (potential executable)
                if let Ok(ft) = entry.file_type()
                    && !ft.is_file()
                    && !ft.is_symlink()
                {
                    continue;
                }

                matches.consider(name);
            }
        }
    }

    matches.best
}

pub fn find_similar_candidates(typo: &str, candidates: &[String]) -> Vec<CommandSuggestion> {
    let Some(mut matches) = Suggestions::new(typo) else {
        return Vec::new();
    };
    for candidate in candidates {
        matches.consider(candidate);
    }
    matches.best
}

const MAX_TYPO_BYTES: usize = 30;
const MAX_SUGGESTIONS: usize = 3;

struct Suggestions {
    needle: Vec<char>,
    limit: usize,
    best: Vec<CommandSuggestion>,
}

impl Suggestions {
    fn new(typo: &str) -> Option<Self> {
        // Keep the existing byte-based policy, including for Unicode input.
        (2..=MAX_TYPO_BYTES).contains(&typo.len()).then(|| Self {
            needle: typo.chars().collect(),
            limit: (typo.len() * 30 / 100).max(2),
            best: Vec::with_capacity(MAX_SUGGESTIONS),
        })
    }

    fn consider(&mut self, candidate: &str) {
        let Some(distance) = self.distance(candidate) else {
            return;
        };
        if distance == 0 {
            return;
        }
        // A discarded name cannot re-enter the top three: its score is
        // fixed and the worst retained score can only improve.
        let Err(index) = self.best.binary_search_by(|item| {
            (item.distance, item.command.as_str()).cmp(&(distance, candidate))
        }) else {
            return;
        };
        if index >= MAX_SUGGESTIONS {
            return;
        }
        if self.best.len() == MAX_SUGGESTIONS {
            self.best.pop();
        }
        self.best.insert(
            index,
            CommandSuggestion {
                command: candidate.to_owned(),
                distance,
            },
        );
        if self.best.len() == MAX_SUGGESTIONS {
            self.limit = self.best[MAX_SUGGESTIONS - 1].distance;
        }
    }

    fn distance(&self, candidate: &str) -> Option<usize> {
        let width = self.needle.len();
        if candidate.chars().count().abs_diff(width) > self.limit {
            return None;
        }
        // One column per Unicode scalar in the fixed, byte-limited typo.
        let mut row = [0; MAX_TYPO_BYTES + 1];
        for (index, cell) in row[..=width].iter_mut().enumerate() {
            *cell = index;
        }
        for ch in candidate.chars() {
            let mut diagonal = row[0];
            row[0] += 1;
            let mut minimum = row[0];
            for (j, &wanted) in self.needle.iter().enumerate() {
                let above = row[j + 1];
                row[j + 1] = (above.min(row[j]) + 1).min(diagonal + usize::from(ch != wanted));
                minimum = minimum.min(row[j + 1]);
                diagonal = above;
            }
            // Every remaining edit path must pass through this row.
            if minimum > self.limit {
                return None;
            }
        }
        (row[width] <= self.limit).then_some(row[width])
    }
}

/// Format suggestions for display
pub fn format_suggestions(suggestions: &[CommandSuggestion]) -> Option<String> {
    if suggestions.is_empty() {
        return None;
    }

    if suggestions.len() == 1 {
        Some(format!("\rDid you mean: {} ?\r\n", suggestions[0].command))
    } else {
        let commands: Vec<&str> = suggestions.iter().map(|s| s.command.as_str()).collect();
        Some(format!("\rDid you mean: {} ?\r\n", commands.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_levenshtein_distance_same() {
        assert_eq!(levenshtein_distance("hello", "hello"), 0);
    }

    #[test]
    fn test_levenshtein_distance_one_char_diff() {
        assert_eq!(levenshtein_distance("cat", "car"), 1);
        assert_eq!(levenshtein_distance("ls", "lss"), 1);
        assert_eq!(levenshtein_distance("cd", "cdd"), 1);
    }

    #[test]
    fn test_levenshtein_distance_swap() {
        // gti -> git requires 2 operations (swap = delete + insert)
        assert_eq!(levenshtein_distance("gti", "git"), 2);
    }

    #[test]
    fn test_levenshtein_distance_empty() {
        assert_eq!(levenshtein_distance("", "hello"), 5);
        assert_eq!(levenshtein_distance("hello", ""), 5);
        assert_eq!(levenshtein_distance("", ""), 0);
    }

    #[test]
    fn test_levenshtein_distance_completely_different() {
        assert_eq!(levenshtein_distance("abc", "xyz"), 3);
    }

    #[test]
    fn test_find_similar_commands_with_builtins() {
        let paths: Vec<String> = vec![];
        let builtins = vec!["cd".to_string(), "exit".to_string(), "help".to_string()];

        let suggestions = find_similar_commands("cdd", &paths, &builtins);
        assert!(!suggestions.is_empty());
        assert_eq!(suggestions[0].command, "cd");
        assert_eq!(suggestions[0].distance, 1);
    }

    #[test]
    fn test_find_similar_commands_no_match() {
        let paths: Vec<String> = vec![];
        let builtins = vec!["cd".to_string()];

        // Very different command should not match
        let suggestions = find_similar_commands("zzzzzzz", &paths, &builtins);
        assert!(suggestions.is_empty());
    }

    #[test]
    fn test_find_similar_commands_exact_match_excluded() {
        let paths: Vec<String> = vec![];
        let builtins = vec!["cd".to_string()];

        // Exact match (distance 0) should be excluded
        let suggestions = find_similar_commands("cd", &paths, &builtins);
        assert!(suggestions.is_empty());
    }

    #[test]
    fn test_format_suggestions_single() {
        let suggestions = vec![CommandSuggestion {
            command: "git".to_string(),
            distance: 2,
        }];
        assert_eq!(
            format_suggestions(&suggestions),
            Some("\rDid you mean: git ?\r\n".to_string())
        );
    }

    #[test]
    fn test_format_suggestions_multiple() {
        let suggestions = vec![
            CommandSuggestion {
                command: "git".to_string(),
                distance: 1,
            },
            CommandSuggestion {
                command: "gist".to_string(),
                distance: 2,
            },
        ];
        assert_eq!(
            format_suggestions(&suggestions),
            Some("\rDid you mean: git, gist ?\r\n".to_string())
        );
    }

    #[test]
    fn test_format_suggestions_empty() {
        let suggestions: Vec<CommandSuggestion> = vec![];
        assert_eq!(format_suggestions(&suggestions), None);
    }

    #[test]
    fn test_short_command_not_suggested() {
        let paths: Vec<String> = vec![];
        let builtins = vec!["cd".to_string()];

        // Too short input should not get suggestions
        let suggestions = find_similar_commands("a", &paths, &builtins);
        assert!(suggestions.is_empty());
    }

    #[test]
    fn test_find_similar_candidates_generic() {
        let candidates = vec!["build".to_string(), "test".to_string(), "check".to_string()];
        let suggestions = find_similar_candidates("buld", &candidates);
        assert_eq!(
            suggestions.first().map(|item| item.command.as_str()),
            Some("build")
        );
    }
    #[test]
    fn suggestions_match_full_distance_ordering_and_byte_limits() {
        let mut names: Vec<String> = [
            "",
            "go",
            "git",
            "git",
            "gitx",
            "gi",
            "a",
            "🦀",
            "🦀a",
            "日本語",
            "日本",
            "語",
            "日本語!",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for len in 0..=40 {
            names.push("x".repeat(len));
            names.push("語".repeat(len));
        }
        let reversed: Vec<_> = names.iter().rev().cloned().collect();
        for typo in [
            "",
            "x",
            "gt",
            "git",
            "🦀",
            "日本語",
            &"x".repeat(30),
            &"x".repeat(31),
            &"語".repeat(10),
            &"語".repeat(11),
        ] {
            let mut expected = Vec::new();
            if (2..=30).contains(&typo.len()) {
                for name in &names {
                    let distance = levenshtein_distance(typo, name);
                    if (1..=(typo.len() * 30 / 100).max(2)).contains(&distance) {
                        expected.push((distance, name.as_str()));
                    }
                }
            }
            expected.sort_unstable();
            expected.dedup();
            expected.truncate(3);
            for candidates in [&names, &reversed] {
                let actual = find_similar_candidates(typo, candidates);
                let keys: Vec<_> = actual
                    .iter()
                    .map(|s| (s.distance, s.command.as_str()))
                    .collect();
                assert_eq!(keys, expected, "{typo:?}");
            }
        }
    }

    #[test]
    fn path_and_builtins_share_three_distinct_winners() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["gix", "gia", ".gi", "gi", "giy"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        std::fs::create_dir(dir.path().join("gib")).unwrap();
        let path = dir.path().to_str().unwrap().to_owned();
        let suggestions = find_similar_commands(
            "git",
            &[path.clone(), path],
            &["giz".into(), "gix".into(), "git".into()],
        );
        let names: Vec<_> = suggestions.iter().map(|s| s.command.as_str()).collect();
        assert_eq!(names, ["gi", "gia", "gix"]);
    }
}
