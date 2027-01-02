//! Turning collected candidates into the answer: conversion to
//! `EnhancedCandidate` and back to display
//! `Candidate`s, the result cache, and the dedup/sort/truncate pass.
use super::*;

impl IntegratedCompletionEngine {
    /// Convert CompletionCandidate to EnhancedCandidate
    pub(super) fn convert_to_enhanced_candidate(
        &self,
        candidate: CompletionCandidate,
    ) -> EnhancedCandidate {
        EnhancedCandidate {
            text: candidate.text,
            description: candidate.description,
            candidate_type: match candidate.completion_type {
                crate::completion::command::CompletionType::SubCommand => CandidateType::SubCommand,
                crate::completion::command::CompletionType::ShortOption => {
                    CandidateType::ShortOption
                }
                crate::completion::command::CompletionType::LongOption => CandidateType::LongOption,
                crate::completion::command::CompletionType::Argument => CandidateType::Argument,
                crate::completion::command::CompletionType::File => CandidateType::File,
                crate::completion::command::CompletionType::HomeFile => CandidateType::HomeFile,
                crate::completion::command::CompletionType::HomeDirectory => {
                    CandidateType::HomeDirectory
                }
                crate::completion::command::CompletionType::Directory => CandidateType::Directory,
                crate::completion::command::CompletionType::Process => CandidateType::Process,
            },
            priority: candidate.priority,
        }
    }

    /// Convert EnhancedCandidate list to Candidate list for skim display
    pub fn to_candidates(&self, enhanced_candidates: Vec<EnhancedCandidate>) -> Vec<Candidate> {
        enhanced_candidates
            .into_iter()
            .map(|ec| ec.to_candidate())
            .collect()
    }

    pub(super) fn store_in_cache(
        &self,
        scope: u64,
        key: &str,
        candidates: &[EnhancedCandidate],
        framework: CompletionFrameworkKind,
    ) {
        if key.is_empty() || candidates.is_empty() {
            return;
        }
        debug!("scoped cache set for '{}'. len: {}", key, candidates.len());

        self.cache
            .set_scoped(scope, key.to_string(), candidates.to_vec());
        self.framework_cache
            .write()
            .insert((scope, key.to_string()), framework);
    }

    pub(super) fn lookup_cached_framework(
        &self,
        scope: u64,
        key: &str,
    ) -> Option<CompletionFrameworkKind> {
        self.framework_cache
            .read()
            .get(&(scope, key.to_string()))
            .copied()
    }

    /// Deduplication and sorting
    pub(super) fn deduplicate_and_sort(
        &self,
        candidates: Vec<EnhancedCandidate>,
        max_results: usize,
        history: Option<&Arc<parking_lot::Mutex<crate::history::History>>>,
        command_context: Option<&str>,
    ) -> Vec<EnhancedCandidate> {
        self.rank_for_query(candidates, max_results, history, command_context, "")
    }

    pub(super) fn rank_for_query(
        &self,
        mut candidates: Vec<EnhancedCandidate>,
        max_results: usize,
        history: Option<&Arc<parking_lot::Mutex<crate::history::History>>>,
        command_context: Option<&str>,
        query: &str,
    ) -> Vec<EnhancedCandidate> {
        if max_results == 0 {
            return Vec::new();
        }
        // Boost priority based on history
        if let Some(history_arc) = history
            && let Some(history) = history_arc.try_lock()
        {
            let boosts = history_boost_scores(&candidates, &history, command_context);
            for (candidate, score) in candidates.iter_mut().zip(boosts) {
                if score == 0 {
                    continue;
                }
                candidate.priority = candidate.priority.saturating_add(score);
            }
        }

        // Apply the same tiers before every limit, including the single
        // winner and partial-sort paths. History only breaks ties within a tier.
        // In a path listing prefer the shortest continuation over the directory
        // bonus, so a short file cannot fall behind hundreds of longer folders.
        let paths_only = !query.is_empty() && candidates.iter().all(|c| c.candidate_type.is_path());
        let quality = |candidate: &EnhancedCandidate| {
            let query = candidate.matching_query(query);
            let prefix = !query.is_empty() && candidate.text.starts_with(query);
            let length = if prefix && paths_only {
                candidate.text.chars().count()
            } else {
                0
            };
            (
                prefix && candidate.text == query,
                prefix,
                std::cmp::Reverse(length),
            )
        };
        let compare = |a: &EnhancedCandidate, b: &EnhancedCandidate| {
            quality(b)
                .cmp(&quality(a))
                .then_with(|| b.priority.cmp(&a.priority))
                .then_with(|| {
                    a.candidate_type
                        .sort_order()
                        .cmp(&b.candidate_type.sort_order())
                })
                .then_with(|| a.text.cmp(&b.text))
        };
        // Ghost text only needs the winner. Dedup never removes the first
        // sorted candidate, so a linear minimum gives the same result without
        // sorting or allocating a key for every candidate. min_by retains the
        // first equal item, matching the stable sort's source precedence.
        if max_results == 1 {
            return candidates.into_iter().min_by(compare).into_iter().collect();
        }

        // Normalize away a trailing path separator before deduping: different
        // candidate sources (e.g. the JSON/FileSystemGenerator stage vs. the
        // fish-fallback stage) disagree on whether a directory's text ends in
        // `/`, so comparing raw text would let the same directory survive twice.
        // The candidate_type is kept as part of the key so this normalization
        // can't accidentally merge an unrelated candidate (e.g. a git branch or
        // history entry) that happens to share text with a trimmed directory.
        // For large listings, rank indices so partitioning doesn't move strings.
        // Break ties by source index to match the stable sort below. Start with
        // room for two sources (e.g. files and fish) per result, but never
        // discard the tail: more duplicates may require lower-ranked matches.
        if candidates.len() > max_results.saturating_mul(4) {
            let mut order: Vec<_> = (0..candidates.len()).collect();
            let by_rank = |&a: &usize, &b: &usize| {
                compare(&candidates[a], &candidates[b]).then_with(|| a.cmp(&b))
            };
            let prefix = max_results * 2;
            order.select_nth_unstable_by(prefix, by_rank);
            let (first, remaining) = order.split_at_mut(prefix);
            let mut seen = HashSet::with_capacity(max_results);
            let mut results = Vec::with_capacity(max_results);
            for chunk in [first, remaining] {
                chunk.sort_unstable_by(by_rank);
                for &index in chunk.iter() {
                    let candidate = &candidates[index];
                    if seen.insert((
                        &candidate.candidate_type,
                        candidate.text.trim_end_matches('/'),
                    )) {
                        results.push(candidate.clone());
                        if results.len() == max_results {
                            return results;
                        }
                    }
                }
            }
            return results;
        }

        // Sorting before dedup keeps the best-ranked candidate for duplicate text.
        candidates.sort_by(compare);
        let mut seen = HashSet::with_capacity(candidates.len().min(max_results));
        candidates
            .into_iter()
            .filter(|candidate| {
                // Candidate text is raw: backslashes are not separators or escapes.
                let key = candidate.text.trim_end_matches('/');
                seen.insert((candidate.candidate_type.clone(), key.to_string()))
            })
            .take(max_results)
            .collect()
    }
}
