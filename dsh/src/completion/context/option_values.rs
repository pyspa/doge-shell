//! Deciding whether the token under the cursor is the *value* of an option
//! rather than a positional argument, and rebuilding the parsed line's argument
//! list once the option's own value has been accounted for.
use super::*;

/// The option that determines how an argv word ends. For a short-option
/// cluster this is the first value-taking flag, or the final boolean flag.
pub(crate) struct OptionWord<'opt, 'raw> {
    name: &'opt str,
    option: &'opt CommandOption,
    attached: Option<&'raw str>,
}

impl<'opt, 'raw> OptionWord<'opt, 'raw> {
    pub(super) fn parse(raw: &'raw str, options: &[&'opt CommandOption]) -> Option<Self> {
        Self::visit(raw, options, |_, _| {})
    }

    /// Visit each declared spelling up to the first flag that owns a value.
    pub(crate) fn visit(
        raw: &'raw str,
        options: &[&'opt CommandOption],
        mut record: impl FnMut(&'opt CommandOption, &'opt str),
    ) -> Option<Self> {
        let (name, attached) =
            split_inline_long_option(raw).map_or((raw, None), |(name, value)| (name, Some(value)));
        let name = super::super::shell_path::decode_literal_word(name);
        if !name.starts_with(['-', '+']) {
            return None;
        }
        let mut exact = None;
        for option in options {
            if let Some(spelling) = option
                .short
                .iter()
                .chain(&option.long)
                .find(|s| **s == name)
            {
                exact = Some(Self {
                    name: spelling,
                    option,
                    attached,
                });
                // A subcommand may add a value to a global flag spelling.
                // Preserve the first declared value type in the active scope.
                if option.expects_value() {
                    break;
                }
            }
        }
        if let Some(word) = exact {
            record(word.option, word.name);
            return Some(word);
        }

        // Exact names like ffmpeg's "-codec" win over "-c" with a value.
        // Read unquoted ASCII flags, keeping the value in raw source coordinates.
        let mut flags = raw.strip_prefix('-')?;
        if flags.starts_with('-') {
            return None;
        }
        while let Some((flag, rest)) = flags.split_at_checked(1) {
            let (option, name) = options.iter().find_map(|option| {
                let name = option.short.as_deref()?;
                (name.strip_prefix('-') == Some(flag)).then_some((*option, name))
            })?;
            record(option, name);
            if rest.is_empty() || option.expects_value() {
                // A completed short value can itself start with '=' (grep
                // -e=word). Handle the insertion boundary separately.
                return Some(Self {
                    name,
                    option,
                    attached: (!rest.is_empty()).then_some(rest),
                });
            }
            flags = rest;
        }
        None
    }

    pub(crate) fn takes_separate_value(&self) -> bool {
        self.attached.is_none() && self.option.takes_separate_value()
    }

    pub(crate) fn attached_value(&self) -> Option<&'raw str> {
        self.attached
    }

    pub(crate) fn can_extend_cluster(&self) -> bool {
        !self.option.expects_value() && self.attached.is_none() && self.name.len() == 2
    }

    // pacman's operation letter is a subcommand (e.g. -Q in -Qb), so
    // ordinary short-option lookup alone cannot recognize these path values.
    fn for_command(raw: &'raw str, options: &[&'opt CommandOption], command: &str) -> Option<Self> {
        Self::parse(raw, options).or_else(|| {
            if command != "pacman" {
                return None;
            }
            let (name, path) = pacman_short_path(raw)?;
            let option = options.iter().find(|opt| opt.matches_name(name))?;
            Some(Self {
                name,
                option,
                attached: (!path.is_empty()).then_some(path),
            })
        })
    }
}

/// Declared flag occurrences retain their owner when a child reuses a parent's spelling.
pub(crate) struct ScopedOptions<'a> {
    pub(crate) used: Vec<(usize, &'a CommandOption, &'a str)>,
    pub(crate) terminator: Option<usize>,
    cursor_path: Vec<String>,
    argument_word: usize,
}

pub(crate) fn scan_scoped_options<'a>(
    definition: &'a CommandCompletion,
    source: &super::super::command_segment::CommandSource,
) -> ScopedOptions<'a> {
    let mut result = ScopedOptions {
        used: Vec::new(),
        terminator: None,
        cursor_path: Vec::new(),
        argument_word: source.command_word + 1,
    };
    let mut cursor_depth = 0;
    let mut path = Vec::new();
    let mut children = definition.subcommands.as_slice();
    let mut active = definition.options_for_path(&path);
    let mut argv = source.argv();
    while let Some((index, raw)) = argv.next() {
        let logical = super::super::shell_path::decode_literal_word(raw);
        if logical == "--" && index != source.cursor_word {
            result.terminator = Some(index);
            break;
        }
        if index != source.cursor_word
            && let Some(child) = children.iter().find(|s| s.matches(&logical))
        {
            path.push(child.name.clone());
            if index < source.cursor_word {
                cursor_depth = path.len();
                result.argument_word = index + 1;
            }
            children = &child.subcommands;
            active = definition.options_for_path(&path);
            continue;
        }
        if !logical.starts_with(['-', '+']) {
            children = &[];
        }
        let before = result.used.len();
        match OptionWord::visit(&logical, &active, |owner, name| {
            result.used.push((index, owner, name))
        }) {
            Some(word) if word.takes_separate_value() => {
                argv.next();
            }
            None => result.used.truncate(before),
            _ => {}
        }
    }
    path.truncate(cursor_depth);
    result.cursor_path = path;
    result
}

#[derive(Default)]
struct ArgumentScan<'a> {
    positionals: Vec<usize>,
    terminator: Option<usize>,
    cursor_value: Option<(&'a str, &'a CommandOption)>,
}

impl ContextCorrector<'_> {
    /// These operand grammars require `--` before a dash-prefixed literal
    /// (except the standalone `-`). A flag missing from a partial definition
    /// must not occupy a positional argument slot. Only a
    /// declared option may consume a separate value.
    fn is_implicit_flag(parsed: &ParsedCommandLine, word: &str) -> bool {
        word.starts_with('-')
            && word.len() > 1
            && matches!(
                (
                    parsed.command.as_str(),
                    parsed.subcommand_path.first().map(String::as_str)
                ),
                ("rg" | "grep", None)
                    | ("npm" | "pnpm", Some("run"))
                    | (
                        "docker",
                        Some("run" | "exec" | "push" | "tag" | "logs" | "attach" | "top")
                    )
                    | (
                        "git",
                        Some("clone" | "checkout" | "switch" | "diff" | "reset")
                    )
            )
    }

    /// Some options change the role of a positional argument. Use the same
    /// argv scan as option completion so values, clusters and redirections
    /// cannot masquerade as flags. Only the prefix can change the cursor role.
    pub(super) fn positional_override(
        parsed: &ParsedCommandLine,
        index: usize,
        definition: &CommandCompletion,
        options: &[&CommandOption],
    ) -> Option<CompletionContext> {
        let source = parsed.source.as_ref()?;
        let arg_type = match parsed.command.as_str() {
            "pacman" => Self::pacman_target_type(parsed, options, definition)?,
            "rg" | "grep" if index == 0 && parsed.subcommand_path.is_empty() => {
                let supplied =
                    scan_scoped_options(definition, source)
                        .used
                        .iter()
                        .any(|&(i, _, name)| {
                            i < source.cursor_word
                                && matches!(name, "-e" | "--regexp" | "-f" | "--file" | "--files")
                        });
                if !supplied || definition.arguments.first()?.arg_type != Some(ArgumentType::Regex)
                {
                    return None;
                }
                definition.arguments.get(1)?.arg_type.clone()?
            }
            "git"
                if matches!(
                    parsed.subcommand_path.first().map(String::as_str),
                    Some("checkout" | "switch")
                ) =>
            {
                let scoped = scan_scoped_options(definition, source);
                let switch = parsed.subcommand_path[0] == "switch";
                let flags = || {
                    scoped.used.iter().filter_map(|&(i, _, name)| {
                        (i >= scoped.argument_word && i < source.cursor_word).then_some(name)
                    })
                };
                let has = |names: &[&str]| flags().any(|name| names.contains(&name));
                // Unlike checkout --orphan, switch --orphan takes no start point.
                if switch && has(&["--orphan"]) {
                    return Some(CompletionContext::Exhausted);
                }
                if !switch && scoped.terminator.is_some_and(|i| i < source.cursor_word) {
                    ArgumentType::File { extensions: None }
                } else {
                    let create = has(&[
                        "-b",
                        "-B",
                        "--orphan",
                        "-c",
                        "-C",
                        "--create",
                        "--force-create",
                    ]);
                    let track = has(&["-t", "--track"]);
                    // A later --no-detach cancels -d/--detach without
                    // cancelling a separate branch creation or tracking mode.
                    let detach = flags()
                        .rev()
                        .find_map(|name| match name {
                            "-d" | "--detach" => Some(true),
                            "--no-detach" => Some(false),
                            _ => None,
                        })
                        .unwrap_or(false);
                    if !create && !track && !detach {
                        return None;
                    }
                    if index > 0 {
                        return Some(CompletionContext::Exhausted);
                    }
                    // Without an explicit branch name Git derives it from
                    // the remote-qualified tracking source.
                    let scope = if track && !create {
                        "tracking"
                    } else {
                        "project"
                    };
                    ArgumentType::Dynamic {
                        provider: "git.revision".into(),
                        scope: Some(scope.into()),
                    }
                }
            }
            "git"
                if matches!(
                    parsed.subcommand_path.first().map(String::as_str),
                    Some("diff" | "log" | "show" | "reset")
                ) =>
            {
                let scoped = scan_scoped_options(definition, source);
                let has = |names: &[&str]| {
                    scoped.used.iter().any(|&(i, _, name)| {
                        i >= scoped.argument_word && i < source.cursor_word && names.contains(&name)
                    })
                };
                let command = &parsed.subcommand_path[0];
                let no_index = command == "diff" && has(&["--no-index"]);
                let reset_mode = command == "reset"
                    && has(&["--soft", "--mixed", "--hard", "--merge", "--keep"]);
                let after_separator = scoped.terminator.is_some_and(|i| i < source.cursor_word);
                if (reset_mode && (index > 0 || after_separator)) || (no_index && index >= 2) {
                    return Some(CompletionContext::Exhausted);
                }
                if no_index || after_separator {
                    ArgumentType::File { extensions: None }
                } else if reset_mode || scoped.terminator.is_some() {
                    // A later path separator also makes this slot revision-only.
                    definition
                        .arguments_for_path(&parsed.subcommand_path)
                        .first()?
                        .arg_type
                        .clone()?
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        Some(CompletionContext::Argument {
            arg_index: index,
            arg_type: Some(arg_type),
        })
    }

    pub(super) fn positional_arguments_after_raw_index(
        parsed: &ParsedCommandLine,
        start_index: usize,
        options: &[&CommandOption],
    ) -> (Vec<String>, usize) {
        let current_index = Self::current_raw_index(parsed).unwrap_or(parsed.raw_args.len());
        let indices = Self::positional_raw_indices(parsed, start_index, options);
        let arg_index = indices
            .iter()
            .filter(|&&index| index < current_index)
            .count();
        (
            indices
                .into_iter()
                .map(|index| parsed.raw_args[index].clone())
                .collect(),
            arg_index,
        )
    }

    pub(super) fn positional_raw_indices(
        parsed: &ParsedCommandLine,
        start_index: usize,
        options: &[&CommandOption],
    ) -> Vec<usize> {
        Self::scan_arguments(parsed, start_index, options, None, |_| {}).positionals
    }

    /// Classify argv using declared option arity, keeping shell redirections out
    /// of both the positional list and the option names reported to callers.
    /// When stopping at the cursor, report the option that owns it without
    /// interpreting a partial word (or anything to its right) as a flag.
    fn scan_arguments<'a>(
        parsed: &ParsedCommandLine,
        start_index: usize,
        options: &[&'a CommandOption],
        cursor: Option<usize>,
        mut record_option: impl FnMut(&str),
    ) -> ArgumentScan<'a> {
        let mut scan = ArgumentScan::default();
        let mut index = start_index;
        while let Some(token) = parsed.raw_args.get(index) {
            if cursor.is_some_and(|end| index >= end) {
                break;
            }
            // Redirections belong to the shell, including after argv's `--`.
            if Self::is_redirect_operator(token) {
                index += 2;
                continue;
            }
            let logical = super::super::shell_path::decode_literal_word(token);
            if scan.terminator.is_none() && logical == "--" {
                scan.terminator = Some(index);
                if cursor.is_some() {
                    break;
                }
                index += 1;
                continue;
            }
            if scan.terminator.is_none() {
                if logical.starts_with('-') {
                    record_option(token);
                }
                if let Some(word) = OptionWord::for_command(&logical, options, &parsed.command) {
                    index += 1;
                    if word.takes_separate_value() {
                        index = Self::next_argv_index(&parsed.raw_args, index);
                        if cursor == Some(index) {
                            scan.cursor_value = Some((word.name, word.option));
                            break;
                        }
                        index += 1;
                    }
                    continue;
                }
                if Self::is_implicit_flag(parsed, &logical) {
                    index += 1;
                    continue;
                }
            }
            // env receives a single argv word even when the whole assignment
            // is quoted. Inspect only its name to locate the wrapped command.
            if parsed.command == "env"
                && scan.positionals.is_empty()
                && logical.split_once('=').is_some_and(|(name, _)| {
                    !name.is_empty()
                        && name.chars().enumerate().all(|(i, c)| {
                            c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                        })
                })
            {
                index += 1;
                continue;
            }
            if cursor.is_none() {
                scan.positionals.push(index);
            }
            index += 1;
        }
        scan
    }

    pub(super) fn correct_literal_option_terminator(&self, parsed: &mut ParsedCommandLine) {
        let Some(current) = Self::current_raw_index(parsed) else {
            return;
        };
        let Some(first_marker) = parsed.raw_args.iter().position(|raw| {
            raw == "--"
                || (raw.contains(['\'', '"', '\\'])
                    && super::super::shell_path::decode_literal_word(raw) == "--")
        }) else {
            return;
        };
        let Some(definition) = self.database.get_command(&parsed.command) else {
            return;
        };
        let options = self.collect_available_options(definition, &parsed.subcommand_path);
        let mut specified = Vec::new();
        let mut terminator = Self::scan_arguments(parsed, 0, &options, None, |raw| {
            let name = split_inline_long_option(raw).map_or(raw, |(name, _)| name);
            specified.push(super::super::shell_path::decode_literal_word(name));
        })
        .terminator;
        if let Some(source) = &parsed.source
            && definition.has_scoped_options_on_path(&parsed.subcommand_path)
        {
            let scoped = scan_scoped_options(definition, source);
            let raw_start = source.words.len().saturating_sub(parsed.raw_args.len());
            terminator = scoped
                .terminator
                .and_then(|index| index.checked_sub(raw_start));
            specified = scoped
                .used
                .into_iter()
                .map(|(_, _, name)| name.to_owned())
                .collect();
        }
        if terminator == Some(first_marker) {
            return;
        }
        // A value such as grep -e -- or the target in > -- is not the end
        // of options. Restore the option list as well as the cursor's role.
        if let CompletionContext::OptionValue { option_name, .. } = &parsed.completion_context
            && let Some(raw) = Self::current_raw_token(parsed)
            && raw != parsed.current_token
        {
            specified = normalize_specified_option(&specified, raw, option_name);
        }
        parsed.options = specified.clone();
        parsed.specified_options = specified;
        if first_marker < current
            && terminator.is_none_or(|end| current <= end)
            && matches!(
                parsed.completion_context,
                CompletionContext::Argument { .. }
            )
            && let Some((context, token)) =
                Self::current_raw_token(parsed).and_then(super::super::parser::option_context)
        {
            let token = token.to_owned();
            parsed.current_arg = Some(token.clone());
            parsed.current_token = token;
            parsed.completion_context = context;
        }
    }

    pub(super) fn correct_option_value_context(
        &self,
        parsed: &ParsedCommandLine,
        command_completion: &CommandCompletion,
    ) -> Option<ParsedCommandLine> {
        let options = self.collect_available_options(command_completion, &parsed.subcommand_path);
        let current = Self::current_raw_index(parsed).unwrap_or(parsed.raw_args.len());
        let mut start = 0;
        if let Some(source) = &parsed.source
            && command_completion.has_scoped_options_on_path(&parsed.subcommand_path)
        {
            let scoped = scan_scoped_options(command_completion, source);
            // Let subcommand recovery finish before consulting this level's option types.
            if scoped.cursor_path.len() != parsed.subcommand_path.len()
                || !command_completion
                    .subcommands_on_path(&scoped.cursor_path)
                    .zip(&parsed.subcommand_path)
                    .all(|(sub, name)| sub.matches(name))
            {
                return None;
            }
            let raw_start = source.words.len().saturating_sub(parsed.raw_args.len());
            start = scoped.argument_word.saturating_sub(raw_start);
        }
        let scan = Self::scan_arguments(parsed, start, &options, Some(current), |_| {});
        if scan.terminator.is_some() {
            return None;
        }
        if let Some((name, option)) = scan.cursor_value {
            let mut corrected = parsed.clone();
            if let Some(raw) = Self::current_raw_token(parsed) {
                corrected.current_token = raw.to_owned();
                corrected.current_arg = Some(raw.to_owned());
            }
            corrected.completion_context = CompletionContext::OptionValue {
                option_name: name.to_owned(),
                value_type: option.value_type().cloned(),
            };
            Self::remove_current_value_from_arguments(&mut corrected);
            return Some(corrected);
        }

        // A declared option consuming this word would have returned above.
        // The parser's guess may refer to a switch (grep -n), another option's
        // value (rg -g -f), or a redirection target. Leave inline values alone.
        if let CompletionContext::OptionValue {
            option_name,
            value_type: None,
        } = &parsed.completion_context
            && (options
                .iter()
                .any(|option| option.matches_name(option_name))
                || Self::is_implicit_flag(parsed, option_name))
            && Self::current_raw_token(parsed) == Some(parsed.current_token.as_str())
        {
            let mut corrected = parsed.clone();
            let (_, arg_index) =
                Self::positional_arguments_after_raw_index(parsed, start, &options);
            corrected.completion_context = CompletionContext::Argument {
                arg_index,
                arg_type: None,
            };
            return Some(corrected);
        }

        if let Some(raw) = Self::current_raw_token(parsed)
            && let Some(word) = OptionWord::for_command(raw, &options, &parsed.command)
            && let Some(value) = word.attached
        {
            // Short -x=y counts in argv, but has no portable insertion boundary.
            if !word.name.starts_with("--") && value.starts_with('=') {
                return None;
            }
            if !word.option.expects_value() {
                let mut corrected = parsed.clone();
                corrected.current_token = raw.to_owned();
                corrected.current_arg = Some(raw.to_owned());
                corrected.completion_context = CompletionContext::LongOption;
                return Some(corrected);
            }

            // While editing, "-ver" can still become ffmpeg's "-version".
            if !word.name.starts_with("--") {
                let prefix = super::super::shell_path::decode_literal_word(raw);
                if options.iter().any(|opt| {
                    opt.short
                        .iter()
                        .chain(&opt.long)
                        .any(|s| s.starts_with(&prefix))
                }) {
                    return None;
                }
            }
            let mut corrected = parsed.clone();
            corrected.current_token = value.to_owned();
            corrected.current_arg = Some(value.to_owned());
            corrected.completion_context = CompletionContext::OptionValue {
                option_name: word.name.to_owned(),
                value_type: word.option.value_type().cloned(),
            };
            corrected.specified_options =
                normalize_specified_option(&corrected.specified_options, raw, word.name);
            corrected.options = corrected.specified_options.clone();
            return Some(corrected);
        }

        None
    }

    pub(super) fn remove_known_option_values_from_arguments(
        &self,
        parsed: &mut ParsedCommandLine,
        command_completion: &CommandCompletion,
    ) {
        let options = self.collect_available_options(command_completion, &parsed.subcommand_path);
        let arguments = Self::specified_arguments_without_known_option_values(parsed, &options);

        if arguments == parsed.specified_arguments {
            return;
        }

        parsed.specified_arguments = arguments;
        parsed.args = parsed.specified_arguments.clone();
        Self::recalculate_argument_context(parsed);
    }

    fn specified_arguments_without_known_option_values(
        parsed: &ParsedCommandLine,
        options: &[&CommandOption],
    ) -> Vec<String> {
        if let Some(source) = &parsed.source {
            return Self::positional_raw_indices(parsed, source.argument_start, options)
                .into_iter()
                .map(|index| parsed.raw_args[index].clone())
                .collect();
        }
        let mut rebuilt = Vec::with_capacity(parsed.specified_arguments.len());
        let mut specified_index = 0;
        let mut raw_index = 0;
        let mut skip_next_redirect_target = false;
        let mut end_of_options = false;

        while raw_index < parsed.raw_args.len() {
            let token = parsed.raw_args[raw_index].as_str();

            if skip_next_redirect_target {
                skip_next_redirect_target = false;
                raw_index += 1;
                continue;
            }

            if !end_of_options && Self::is_redirect_operator(token) {
                skip_next_redirect_target = true;
                raw_index += 1;
                continue;
            }

            if !end_of_options && super::super::shell_path::decode_literal_word(token) == "--" {
                end_of_options = true;
                raw_index += 1;
                continue;
            }

            if !end_of_options && let Some(word) = OptionWord::parse(token, options) {
                raw_index += 1;
                if word.takes_separate_value()
                    && let Some(value) = parsed.raw_args.get(raw_index)
                    && OptionWord::parse(value, options).is_none()
                {
                    if parsed.specified_arguments.get(specified_index) == Some(value) {
                        specified_index += 1;
                    }
                    raw_index += 1;
                }
                continue;
            }

            if parsed
                .specified_arguments
                .get(specified_index)
                .is_some_and(|argument| argument == token)
            {
                rebuilt.push(token.to_string());
                specified_index += 1;
            }

            raw_index += 1;
        }

        rebuilt.extend(
            parsed
                .specified_arguments
                .iter()
                .skip(specified_index)
                .cloned(),
        );
        rebuilt
    }
}
