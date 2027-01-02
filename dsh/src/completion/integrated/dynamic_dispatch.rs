//! Handing a parsed command line to the dynamic providers: choosing which
//! command the providers key off (after unwrapping a wrapper), the declared
//! and cached-only variants, and the argument type the context implies.
use super::*;

/// Keep only the outer sources needed to interpret env's arguments. The
/// command boundary belongs to the same option scan used to unwrap it.
pub(super) struct EnvPrefix<'a> {
    pub(super) parsed: Cow<'a, ParsedCommandLine>,
    pub(super) end: usize,
}

impl IntegratedCompletionEngine {
    /// The command line the dynamic providers should be keyed off.
    ///
    /// `sudo pacman -R <TAB>` parses with `command == "sudo"`, and every
    /// dynamic provider lookup keys off the command name, so the pacman package
    /// provider never ran and the completion fell through to the fish fallback
    /// (which lists sync-repository packages only, dropping AUR packages).
    /// Unwrapping here makes the wrapped command reach its provider.
    pub(super) fn dynamic_provider_target<'a>(
        &self,
        parsed: &'a parser::ParsedCommandLine,
    ) -> Cow<'a, parser::ParsedCommandLine> {
        self.provider_target_with_env(parsed).0
    }

    pub(super) fn provider_target_with_env<'a>(
        &self,
        parsed: &'a ParsedCommandLine,
    ) -> (Cow<'a, ParsedCommandLine>, Vec<EnvPrefix<'a>>) {
        let mut current = Cow::Borrowed(parsed);
        let mut prefixes = Vec::new();

        for _ in 0..MAX_COMMAND_WRAPPER_DEPTH {
            let Some((inner, command_word)) = self.unwrap_command_with_args_once(&current) else {
                break;
            };
            if current.command == "env"
                && let Some(end) = command_word
            {
                prefixes.push(EnvPrefix {
                    parsed: current,
                    end,
                });
            }
            // unwrap_command_with_args_once checks source progress before
            // aliases can add the wrapped command's fixed arguments.
            current = Cow::Owned(inner);
        }

        (current, prefixes)
    }

    pub(super) fn collect_dynamic_candidates_for(
        &self,
        request: &CompletionRequest,
        parsed_command_line: &parser::ParsedCommandLine,
        cache_policy: CachePolicy,
    ) -> Vec<EnhancedCandidate> {
        // Command-specific providers own arguments of an invocation, while
        // argv0 is still being selected from the shell's command names.
        if parsed_command_line.completion_context == parser::CompletionContext::Command
            || parsed_command_line
                .source
                .as_ref()
                .is_some_and(|source| source.cursor_follows_redirect())
        {
            return Vec::new();
        }
        let mut candidates = DYNAMIC_PROVIDER_SPECS
            .iter()
            .find(|provider| provider.command == parsed_command_line.command)
            .map(|provider| (provider.collect)(self, request, parsed_command_line, cache_policy))
            .unwrap_or_default();
        candidates.extend(self.collect_declared_dynamic_candidates(
            request,
            parsed_command_line,
            cache_policy,
        ));
        candidates
    }

    pub(super) fn collect_dynamic_candidates_with_files(
        &self,
        request: &CompletionRequest,
        target: &parser::ParsedCommandLine,
        include_files: bool,
    ) -> CandidateBatch {
        let mut candidates =
            self.collect_dynamic_candidates_for(request, target, CachePolicy::RefreshInBackground);

        // Resolve prefixes across both sources before deciding that a
        // scattered match (e.g. ORIG_HEAD for RE) is the only useful result.
        if include_files && git_subcommand_accepts_paths(target) {
            candidates
                .extend(self.file_candidates_for_token(&target.current_token, request.current_dir));
            let query = target.completion_query();
            let is_prefix = |c: &EnhancedCandidate| c.text.starts_with(c.matching_query(&query));
            if candidates.iter().any(is_prefix) {
                candidates.retain(is_prefix);
            }
        }

        let task_id_argument = matches!(
            self.argument_type_for_completion_context(target),
            Some(ArgumentType::Dynamic { provider, .. }) if provider == "shell.chat_task"
        );
        if task_id_argument || dynamic_candidates_are_exclusive(target) {
            CandidateBatch::exclusive_with_framework(candidates, CompletionFrameworkKind::Skim)
        } else if candidates.is_empty() {
            CandidateBatch::empty()
        } else {
            CandidateBatch::inclusive_with_framework(candidates, CompletionFrameworkKind::Skim)
        }
    }

    /// File/directory candidates for the current token, converted to the
    /// engine's `EnhancedCandidate` form. Errors are swallowed (completion is
    /// best-effort) and yield an empty list.
    pub(super) fn file_candidates_for_token(
        &self,
        current_token: &str,
        current_dir: &Path,
    ) -> Vec<EnhancedCandidate> {
        match FileSystemGenerator::file_candidates(
            current_token,
            None,
            Some(&self.filesystem_context(current_dir)),
        ) {
            Ok(candidates) => candidates
                .into_iter()
                .map(|c| self.convert_to_enhanced_candidate(c))
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub(super) fn collect_declared_dynamic_candidates(
        &self,
        request: &CompletionRequest,
        parsed_command_line: &parser::ParsedCommandLine,
        cache_policy: CachePolicy,
    ) -> Vec<EnhancedCandidate> {
        let Some(ArgumentType::Dynamic { provider, scope }) =
            self.argument_type_for_completion_context(parsed_command_line)
        else {
            return Vec::new();
        };

        // The installed package cache describes only the default root.
        if provider == "cargo.installed_binary"
            && parsed_command_line.source.as_ref().is_some_and(|source| {
                source
                    .argv()
                    .map(|(_, raw)| crate::completion::shell_path::decode_literal_word(raw))
                    .take_while(|arg| arg != "--")
                    .any(|arg| arg == "--root" || arg.starts_with("--root="))
            })
        {
            return Vec::new();
        }
        if provider == "shell.job" {
            return self.collect_shell_job_candidates(&parsed_command_line.current_token);
        }
        if provider == "shell.chat_task" {
            // approve/deny take positional IDs; they do not accept options or
            // an option terminator that would shift the actual task argument.
            if parsed_command_line.command == "chat_task"
                && parsed_command_line
                    .raw_args
                    .first()
                    .is_some_and(|arg| arg.starts_with('-'))
            {
                return Vec::new();
            }
            let prefix = crate::completion::shell_path::normalize_path_token(
                &parsed_command_line.current_token,
            );
            return self
                .chat_task_id
                .read()
                .as_ref()
                .filter(|id| id.starts_with(&prefix))
                .map(|id| {
                    vec![EnhancedCandidate {
                        text: id.clone(),
                        description: Some("pending background AI task".into()),
                        candidate_type: CandidateType::Argument,
                        priority: 150,
                    }]
                })
                .unwrap_or_default();
        }

        self.dynamic.collect_declared_dynamic_candidates(
            &provider,
            scope.as_deref(),
            parsed_command_line,
            request.current_dir,
            cache_policy,
            request.git_target,
        )
    }

    pub(super) fn argument_type_for_completion_context(
        &self,
        parsed_command_line: &parser::ParsedCommandLine,
    ) -> Option<ArgumentType> {
        self.ensure_command_completion_loaded(&parsed_command_line.command);
        let db_lock = self.command_completion.lock();
        argument_type_for_completion_context(&db_lock, parsed_command_line)
    }
}
