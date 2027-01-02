//! Side-effect-free shell planning: pest pairs become an `ExecutionPlan`.
//!
//! The parser may read aliases for syntax rewriting, but it does not resolve
//! runtime variables, tilde, glob/brace patterns, or substitutions. One source
//! span becomes one [`PlannedWord`]; runtime values are left for the selected
//! job's materialization.
//!
//! Execution planning is strict: any non-whitespace unparsed tail is a syntax
//! error and no prefix is executed. `Rule::commands` remains intentionally
//! tolerant for REPL highlighting and completion; the strictness lives only in
//! this execution path, which validates raw input before alias rewriting and
//! validates alias-rewritten input again. Unsupported control keywords are
//! rejected throughout that syntax tree before any job is materialized.

use super::plan::{
    ExecutionPlan, ListExecutionMode, PlannedAndOrList, PlannedAssignment, PlannedCommand,
    PlannedJob, PlannedLiteral, PlannedSubstitution, PlannedSubstitutionKind, PlannedWord,
    ProcessSubstitutionDirection, QuoteMode, WordPart,
};
use super::struct_pipe;
use crate::environment::Environment;
use crate::parser::check::SHELL_WHITESPACE;
use crate::parser::{self, Rule, ShellParser};
use crate::process::{ListOp, SubshellType};
use anyhow::Result;
use parking_lot::RwLock;
use pest::Parser as _;
use pest::iterators::Pair;
use std::sync::Arc;
use tracing::{debug, warn};

mod arithmetic;
mod check;
pub(crate) use check::{accepts_argument, check_input, paste_advice};
mod control;
mod parameter;
mod redirect;

use redirect::parse_redirect;
pub(crate) use redirect::planned_to_concrete;

/// Pure parse context: nesting flags only, no shell handle.
///
/// Background state is not tracked here: `&` separates whole AND-OR lists
/// (see [`PlannedAndOrList`]), so nested substitutions never inherit a
/// background flag.
#[derive(Debug, Default)]
pub struct ParseContext {
    pub subshell: bool,
    pub proc_subst: bool,
}

impl ParseContext {
    pub fn new() -> Self {
        Self {
            subshell: false,
            proc_subst: false,
        }
    }
}

/// Parse `input` into a side-effect-free plan.
///
/// Only aliases are read (for syntax rewriting). No command is executed, no
/// variable or pattern is resolved, and no shell state is mutated.
///
/// Strict execution: the raw input is fully validated before rewriting (so an
/// unparsed suffix cannot be discarded), and a rewritten line is validated
/// again. Any non-whitespace leftover is a syntax error and no
/// `ExecutionPlan` is returned.
pub fn parse_execution_plan(
    input: &str,
    environment: Arc<RwLock<Environment>>,
) -> Result<ExecutionPlan> {
    parse_logical_input(&parser::check::join_continued_lines(input), environment)
}

pub(super) fn parse_logical_input(
    input: &str,
    environment: Arc<RwLock<Environment>>,
) -> Result<ExecutionPlan> {
    if input.trim_matches(SHELL_WHITESPACE).is_empty() {
        return Ok(ExecutionPlan::default());
    }
    // Validate before rewriting so an alias cannot hide an unparsed suffix.
    // Cloning the iterator shares pest's tokens and leaves the planner's
    // cursor untouched when no static command name needs rewriting.
    let original = parse_commands_strict(input)?;
    let rewritten =
        parser::expansion::rewrite_aliases_from_pairs(input, original.clone(), &environment);
    let joined;
    let mut pairs = if let Some(alias) = rewritten.as_deref() {
        // Release the original token buffer before allocating a new one.
        drop(original);
        joined = parser::check::join_continued_lines(alias);
        if joined.trim_matches(SHELL_WHITESPACE).is_empty() {
            return Ok(ExecutionPlan::default());
        }
        parse_commands_strict(&joined)?
    } else {
        original
    };

    let mut ctx = ParseContext::new();
    let Some(pair) = pairs.next() else {
        return Ok(ExecutionPlan::default());
    };

    build_commands(&mut ctx, pair)
}

/// Parse `Rule::commands` and fail when any non-whitespace input is left over.
///
/// `Rule::commands` itself stays tolerant (REPL highlighting and completion
/// rely on partial parses); only the execution path uses this helper.
fn parse_commands_strict(input: &str) -> Result<pest::iterators::Pairs<'_, Rule>> {
    // Scan before strict parsing: even a leading redirect can fail to
    // produce a commands pair. Quoted text, shifts and comments stay data.
    if input.contains("<<")
        && ShellParser::parse(Rule::comment_scan, input)
            .is_ok_and(|pairs| pairs.flatten().any(|p| p.as_rule() == Rule::scan_heredoc))
    {
        return Err(super::BatchInputError(
            "syntax error: unsupported here-document or here-string (<<)".into(),
        )
        .into());
    }
    let parsed = ShellParser::parse(Rule::commands, input);
    // A failed or partial parse must not hide a rejected construct from
    // the stdin reader.
    control::validate(input, parsed.as_ref().ok().cloned())?;
    let pairs = parsed.map_err(|e| anyhow::anyhow!("syntax error: {e}"))?;
    let consumed = pairs
        .clone()
        .next()
        .map(|pair| pair.as_span().end())
        .unwrap_or(0);

    if let Some(tail) = parser::unparsed_tail(input, consumed) {
        anyhow::bail!("syntax error: unexpected input {tail:?}");
    }

    Ok(pairs)
}

/// Parse one `NAME=value` into a planned assignment (pure, no resolution).
fn parse_assignment(pair: Pair<Rule>, ctx: &ParseContext) -> Result<(String, PlannedWord)> {
    let mut name = String::new();
    let mut value: Option<PlannedWord> = None;
    for part in pair.into_inner() {
        match part.as_rule() {
            Rule::assign_name => name = part.as_str().to_string(),
            Rule::span => value = Some(parse_word(part, ctx)?),
            _ => {}
        }
    }
    Ok((name, value.unwrap_or_else(PlannedWord::empty)))
}

/// Parse a complete assignment word without evaluating its value.
pub(crate) fn plan_assignment_word(input: &str) -> Option<PlannedWord> {
    plan_assignment(input).map(|(_, value)| value)
}

fn plan_assignment(input: &str) -> Option<(String, PlannedWord)> {
    let assignment = ShellParser::parse(Rule::assignment, input).ok()?.next()?;
    if assignment.as_span().end() != input.len() {
        return None;
    }
    parse_assignment(assignment, &ParseContext::new()).ok()
}

/// Recognize assignment syntax before expanding an export operand. A
/// variable that merely expands to `NAME=value` remains an ordinary argument.
pub(super) fn export_assignment(
    argv: &[String],
    word: &PlannedWord,
) -> Option<(String, PlannedWord)> {
    // assemble_job removes one leading nopty before builtin dispatch.
    let command_index = usize::from(argv.first().is_some_and(|cmd| cmd == "nopty"));
    let command_index = command_index + dsh_builtin::command_prefix_len(&argv[command_index..]);
    if argv.get(command_index).is_some_and(|cmd| cmd == "export") && word.source.contains('=') {
        plan_assignment(&word.source)
    } else {
        None
    }
}

/// Plan a single complete shell word without evaluating expansions.
pub(crate) fn plan_source_word(input: &str) -> Option<PlannedWord> {
    let word = ShellParser::parse(Rule::span, input).ok()?.next()?;
    if word.as_span().end() != input.len() {
        return None;
    }
    parse_word(word, &ParseContext::new()).ok()
}

fn empty_command() -> PlannedCommand {
    PlannedCommand {
        argv: Vec::new(),
        redirects: Vec::new(),
        env_overrides: Vec::new(),
    }
}

fn empty_job(source: String, ctx: &ParseContext) -> PlannedJob {
    let subshell = if ctx.subshell {
        SubshellType::Subshell
    } else if ctx.proc_subst {
        SubshellType::ProcessSubstitution
    } else {
        SubshellType::None
    };
    PlannedJob {
        source,
        stages: Vec::new(),
        list_op: ListOp::None,
        capture_output: false,
        struct_pipe_input: None,
        pick: None,
        struct_pipe_exprs: Vec::new(),
        subshell,
        pipeline_source: None,
    }
}

/// Collect one `simple_command` into a pipeline stage (pure, no execution).
fn build_simple_command(ctx: &ParseContext, pair: Pair<Rule>) -> Result<PlannedCommand> {
    let mut stage = empty_command();
    build_argv(ctx, &mut stage, pair)?;
    Ok(stage)
}

fn make_substitution(
    kind: PlannedSubstitutionKind,
    commands_pair: Pair<Rule>,
    _ctx: &ParseContext,
) -> Result<Option<PlannedSubstitution>> {
    let cmd_str = commands_pair.as_str().to_string();
    let mut nested = ParseContext::new();
    match kind {
        PlannedSubstitutionKind::Command | PlannedSubstitutionKind::Subshell => {
            nested.subshell = true;
        }
        PlannedSubstitutionKind::Process(_) => nested.proc_subst = true,
    }
    let plan = build_commands(&mut nested, commands_pair)?;
    if plan.is_empty() {
        return Ok(None);
    }
    Ok(Some(PlannedSubstitution {
        source: cmd_str,
        kind,
        plan: Box::new(plan),
    }))
}

/// Grammar is the authority for `<(` vs `>(...)`: never sniff the string
/// prefix. Unknown rules fail closed.
fn parse_process_substitution_direction(pair: Pair<Rule>) -> Result<ProcessSubstitutionDirection> {
    match pair.as_rule() {
        Rule::proc_subst_direction_in => Ok(ProcessSubstitutionDirection::Read),
        Rule::proc_subst_direction_out => Ok(ProcessSubstitutionDirection::Write),
        Rule::proc_subst_direction => {
            // `proc_subst_direction` wraps one of the two concrete arms.
            let Some(inner) = pair.into_inner().next() else {
                anyhow::bail!("process substitution is missing a direction");
            };
            parse_process_substitution_direction(inner)
        }
        other => anyhow::bail!("unknown process substitution direction: {other:?}"),
    }
}

fn substitution_from_wrapper(
    wrapper: Pair<Rule>,
    kind: PlannedSubstitutionKind,
    ctx: &ParseContext,
) -> Result<Vec<PlannedSubstitution>> {
    let mut out = Vec::new();
    // `proc_subst` carries its direction inline; the caller passes a
    // placeholder that is replaced once the direction token is seen.
    let is_process = matches!(kind, PlannedSubstitutionKind::Process(_));
    let mut process_kind: Option<PlannedSubstitutionKind> =
        if is_process { Some(kind.clone()) } else { None };
    // Non-proc-subst wrappers (`$(...)`, `(...)`) keep `kind` as-is.
    let fixed_kind: Option<PlannedSubstitutionKind> = if is_process { None } else { Some(kind) };
    for inner in wrapper.into_inner() {
        match inner.as_rule() {
            Rule::proc_subst_direction => {
                let direction = parse_process_substitution_direction(inner)?;
                process_kind = Some(PlannedSubstitutionKind::Process(direction));
            }
            _ => {
                let active = match (&fixed_kind, &process_kind) {
                    (Some(fixed), _) => fixed.clone(),
                    (None, Some(process)) => process.clone(),
                    (None, None) => {
                        anyhow::bail!("process substitution is missing a direction");
                    }
                };
                if let Some(subst) = make_substitution(active, inner, ctx)? {
                    out.push(subst);
                }
            }
        }
    }
    Ok(out)
}

/// The entire prefix up to the first unquoted slash (or end of word)
/// must be in the initial literal. A following quote or expansion cannot
/// complete it, even if that part evaluates to an empty string.
fn has_tilde_prefix(initial: &str, word: &str) -> bool {
    if !initial.starts_with('~') {
        return false;
    }
    let prefix = match initial.split_once('/') {
        Some((prefix, _)) => prefix,
        None if initial == word => initial,
        None => return false,
    };
    !prefix.contains('\\')
}

/// One `span` becomes one [`PlannedWord`]; runtime values are never resolved.
fn parse_word(span: Pair<Rule>, ctx: &ParseContext) -> Result<PlannedWord> {
    let source = span.as_str().to_string();
    let mut parts = Vec::new();
    for (index, part) in span.into_inner().enumerate() {
        let tilde_candidate = index == 0 && has_tilde_prefix(part.as_str(), &source);
        parse_word_part(part, ctx, &mut parts, tilde_candidate)?;
    }
    Ok(PlannedWord { source, parts })
}

/// One top-level `word_part` alternative becomes zero or more `WordPart`s.
///
/// Side-effect-free: only builds plan data, never reads variables or runs
/// substitutions.
fn parse_word_part(
    part: Pair<Rule>,
    ctx: &ParseContext,
    parts: &mut Vec<WordPart>,
    tilde_candidate: bool,
) -> Result<()> {
    match part.as_rule() {
        Rule::word | Rule::glob_word | Rule::brace_word => {
            let active = part.as_rule() != Rule::word;
            let raw = part.as_str().to_string();
            parts.push(WordPart::Literal(PlannedLiteral {
                text: parser::get_string(part).unwrap_or_default(),
                raw,
                quote: QuoteMode::Unquoted,
                pattern_active: active,
                brace_active: active,
                tilde_candidate,
            }));
        }
        Rule::arithmetic_expansion => {
            parts.push(arithmetic::parse_arithmetic_expansion(
                part,
                ctx,
                QuoteMode::Unquoted,
            )?);
        }
        Rule::invocation_parameter => parts.push(parse_invocation_parameter(
            part.as_str(),
            QuoteMode::Unquoted,
        )?),
        Rule::variable => parts.push(WordPart::Variable {
            source: part.as_str().to_string(),
            quote: QuoteMode::Unquoted,
        }),
        Rule::parameter_expansion => {
            parts.push(parameter::parse_parameter_expansion(
                part,
                ctx,
                QuoteMode::Unquoted,
            )?);
        }
        Rule::s_quoted => {
            let raw = part.as_str().to_string();
            let text = parser::get_string(part).unwrap_or_default();
            parts.push(WordPart::Literal(PlannedLiteral {
                text,
                raw,
                quote: QuoteMode::Single,
                pattern_active: false,
                brace_active: false,
                tilde_candidate: false,
            }));
        }
        Rule::d_quoted => {
            parts.extend(parse_double_quoted_parts(part, ctx)?);
        }
        Rule::command_subst => {
            for subst in substitution_from_wrapper(part, PlannedSubstitutionKind::Command, ctx)? {
                parts.push(WordPart::Substitution {
                    substitution: subst,
                    quote: QuoteMode::Unquoted,
                });
            }
        }
        Rule::proc_subst => {
            // Direction comes from the inline `proc_subst_direction`
            // token; the placeholder is replaced once it is seen.
            for subst in substitution_from_wrapper(
                part,
                PlannedSubstitutionKind::Process(ProcessSubstitutionDirection::Read),
                ctx,
            )? {
                parts.push(WordPart::Substitution {
                    substitution: subst,
                    quote: QuoteMode::Unquoted,
                });
            }
        }
        Rule::subshell => {
            for subst in substitution_from_wrapper(part, PlannedSubstitutionKind::Subshell, ctx)? {
                parts.push(WordPart::Substitution {
                    substitution: subst,
                    quote: QuoteMode::Unquoted,
                });
            }
        }
        _ => {
            let raw = part.as_str().to_string();
            if let Some(text) = parser::get_string(part) {
                parts.push(WordPart::Literal(PlannedLiteral {
                    raw,
                    text,
                    quote: QuoteMode::Unquoted,
                    pattern_active: false,
                    brace_active: false,
                    tilde_candidate: false,
                }));
            }
        }
    }
    Ok(())
}

/// Double-quoted content shared by top-level words and parameter operands.
///
/// Every part carries `QuoteMode::Double`; nested `${...}` stays structured.
/// Empty quotes yield one empty literal so the word keeps its field.
pub(super) fn parse_double_quoted_parts(
    d_quoted: Pair<Rule>,
    ctx: &ParseContext,
) -> Result<Vec<WordPart>> {
    let mut parts = Vec::new();
    for inner in d_quoted.into_inner() {
        match inner.as_rule() {
            Rule::arithmetic_expansion => {
                parts.push(arithmetic::parse_arithmetic_expansion(
                    inner,
                    ctx,
                    QuoteMode::Double,
                )?);
            }
            Rule::invocation_parameter => parts.push(parse_invocation_parameter(
                inner.as_str(),
                QuoteMode::Double,
            )?),
            Rule::variable => parts.push(WordPart::Variable {
                source: inner.as_str().to_string(),
                quote: QuoteMode::Double,
            }),
            Rule::quoted_parameter_expansion => {
                parts.push(parameter::parse_parameter_expansion(
                    inner,
                    ctx,
                    QuoteMode::Double,
                )?);
            }
            Rule::command_subst => {
                for subst in
                    substitution_from_wrapper(inner, PlannedSubstitutionKind::Command, ctx)?
                {
                    parts.push(WordPart::Substitution {
                        substitution: subst,
                        quote: QuoteMode::Double,
                    });
                }
            }
            _ => {
                let raw = inner.as_str().to_string();
                let text = parser::get_string(inner).unwrap_or_default();
                parts.push(WordPart::Literal(PlannedLiteral {
                    text,
                    raw,
                    quote: QuoteMode::Double,
                    pattern_active: false,
                    brace_active: false,
                    tilde_candidate: false,
                }));
            }
        }
    }
    if parts.is_empty() {
        // `""` is an explicit empty field, not the absence of a word.
        parts.push(WordPart::Literal(PlannedLiteral {
            text: String::new(),
            raw: String::new(),
            quote: QuoteMode::Double,
            pattern_active: false,
            brace_active: false,
            tilde_candidate: false,
        }));
    }
    Ok(parts)
}

fn build_argv(ctx: &ParseContext, stage: &mut PlannedCommand, pair: Pair<Rule>) -> Result<()> {
    for inner_pair in pair.into_inner() {
        match inner_pair.as_rule() {
            Rule::argv0 => {
                for span in inner_pair.into_inner() {
                    stage.argv.push(parse_word(span, ctx)?);
                }
            }
            Rule::assignment => {
                let (name, value) = parse_assignment(inner_pair, ctx)?;
                stage.env_overrides.push(PlannedAssignment { name, value });
            }
            Rule::redirect => {
                stage.redirects.extend(parse_redirect(inner_pair, ctx)?);
            }
            Rule::args => {
                for item in inner_pair.into_inner() {
                    if let Rule::redirect = item.as_rule() {
                        stage.redirects.extend(parse_redirect(item, ctx)?);
                        continue;
                    }
                    stage.argv.push(parse_word(item, ctx)?);
                }
            }
            Rule::simple_command => {
                let mut nested = empty_command();
                build_argv(ctx, &mut nested, inner_pair)?;
                stage.argv.extend(nested.argv);
                stage.redirects.extend(nested.redirects);
                stage.env_overrides.extend(nested.env_overrides);
            }
            _ => {
                warn!("missing {:?}", inner_pair.as_rule());
            }
        }
    }
    Ok(())
}

fn build_commands(ctx: &mut ParseContext, pair: Pair<Rule>) -> Result<ExecutionPlan> {
    let mut plan = ExecutionPlan::default();
    if let Rule::commands = pair.as_rule() {
        for pair in pair.into_inner() {
            match pair.as_rule() {
                Rule::and_or_list => {
                    let mut list = PlannedAndOrList {
                        source: parser::source_without_comments(pair.clone())
                            .trim_matches(SHELL_WHITESPACE)
                            .to_string(),
                        jobs: Vec::new(),
                        execution: ListExecutionMode::Foreground,
                    };
                    build_and_or_list(ctx, pair, &mut list)?;
                    if !list.jobs.is_empty() {
                        plan.lists.push(list);
                    }
                }
                Rule::list_separator => {
                    // Both inter-list separators (`a & b`, `a; b`) and the
                    // trailing terminator (`sleep 1 &`, `echo hi;`) arrive
                    // here. A separator always follows a list: the grammar
                    // cannot start `commands` with one.
                    let Some(last) = plan.lists.last_mut() else {
                        anyhow::bail!("syntax error: unexpected list separator");
                    };
                    if let Some(sep) = pair.into_inner().next() {
                        debug!("last list {:?} sep {:?}", &last.source, sep.as_rule());
                        if sep.as_rule() == Rule::background_op {
                            last.execution = ListExecutionMode::Asynchronous;
                        }
                    }
                }
                _ => {
                    debug!("unknown {:?} {:?}", pair.as_rule(), pair.as_str());
                }
            }
        }
    }
    debug!("planned lists len: {}", plan.lists.len());
    Ok(plan)
}

/// Build one AND-OR list: `&&`/`||`-gated pipelines sharing one execution
/// environment. The gate resets per list — a `;`/`&` boundary never carries
/// the previous list's `ListOp` forward.
fn build_and_or_list(
    ctx: &mut ParseContext,
    pair: Pair<Rule>,
    list: &mut PlannedAndOrList,
) -> Result<()> {
    if let Rule::and_or_list = pair.as_rule() {
        for pair in pair.into_inner() {
            match pair.as_rule() {
                Rule::command => build_jobs(ctx, pair, &mut list.jobs)?,
                Rule::and_or_op => {
                    if let Some(sep) = pair.into_inner().next()
                        && let Some(last) = list.jobs.last_mut()
                    {
                        debug!("last job {:?}", &last.source);
                        match sep.as_rule() {
                            Rule::and_op => last.list_op = ListOp::And,
                            Rule::or_op => last.list_op = ListOp::Or,
                            _ => {}
                        }
                    }
                }
                _ => {
                    debug!("unknown {:?} {:?}", pair.as_rule(), pair.as_str());
                }
            }
        }
    }
    Ok(())
}

fn mark_nested_job(job: &mut PlannedJob, ctx: &ParseContext) {
    if ctx.subshell {
        job.subshell = SubshellType::Subshell;
    }
    if ctx.proc_subst {
        job.subshell = SubshellType::ProcessSubstitution;
    }
}

fn build_jobs(ctx: &mut ParseContext, pair: Pair<Rule>, jobs: &mut Vec<PlannedJob>) -> Result<()> {
    // Pest spans may carry surrounding whitespace (e.g. the space before a
    // `&` separator); user-facing sources stay trimmed.
    // A continued pipeline can contain comments inside its source span. Keep
    // ignored quotes/operators out of the later raw-source safety check too.
    let job_str = parser::source_without_comments(pair.clone())
        .trim_matches(SHELL_WHITESPACE)
        .to_string();

    for inner_pair in pair.into_inner() {
        debug!(
            "find {:?}:'{:?}'",
            inner_pair.as_rule(),
            inner_pair.as_str()
        );
        match inner_pair.as_rule() {
            Rule::simple_command => {
                let mut job = empty_job(job_str.clone(), ctx);
                let stage = build_simple_command(ctx, inner_pair)?;
                job.stages.push(stage);
                mark_nested_job(&mut job, ctx);
                if !job.stages.iter().all(|stage| stage.is_empty()) {
                    jobs.push(job);
                }
            }
            Rule::pipe_command => {
                if jobs.is_empty() {
                    let mut job = empty_job(job_str.clone(), ctx);
                    mark_nested_job(&mut job, ctx);
                    jobs.push(job);
                }
                if let Some(job) = jobs.last_mut() {
                    for stage_pair in inner_pair.into_inner() {
                        if let Rule::simple_command = stage_pair.as_rule() {
                            let stage = build_simple_command(ctx, stage_pair)?;
                            job.stages.push(stage);
                        }
                    }
                }
            }
            Rule::capture_suffix => {
                if let Some(job) = jobs.last_mut() {
                    job.capture_output = true;
                }
            }
            Rule::struct_pipe_command => {
                if jobs.is_empty() {
                    let mut job = empty_job(job_str.clone(), ctx);
                    mark_nested_job(&mut job, ctx);
                    jobs.push(job);
                }
                let job = jobs.last_mut().expect("structured pipeline has a job");
                for expr_pair in inner_pair.into_inner() {
                    let expr = expr_pair.as_str();
                    if !matches!(expr_pair.as_rule(), Rule::struct_pipe_dsl | Rule::lisp_expr) {
                        continue;
                    }
                    // As with other DSL mistakes, fail only this job at runtime.
                    if job.pick.is_some() {
                        job.pick = Some(struct_pipe::Pick::Invalid);
                        continue;
                    }
                    let expr = if expr_pair.as_rule() == Rule::struct_pipe_dsl {
                        let (prefix, pick) = struct_pipe::Pick::split(expr);
                        job.pick = pick;
                        prefix
                    } else {
                        expr
                    };
                    let lisp_expr = match expr_pair.as_rule() {
                        Rule::struct_pipe_dsl if expr.is_empty() => "$_".to_owned(),
                        Rule::lisp_expr => expr.to_string(),
                        Rule::struct_pipe_dsl if job.struct_pipe_exprs.is_empty() => {
                            let (input, lisp) = struct_pipe::plan_first_dsl(expr);
                            job.struct_pipe_input = input;
                            lisp
                        }
                        Rule::struct_pipe_dsl => struct_pipe::desugar_or_error_call(expr),
                        _ => continue,
                    };
                    job.struct_pipe_exprs.push(lisp_expr);
                }
            }
            _ => {
                warn!(
                    "missing rule {:?} {:?}",
                    inner_pair.as_rule(),
                    inner_pair.as_str()
                );
            }
        }
    }
    // Validate here, including nested plans, before executing any prefix.
    if let Some(job) = jobs.last() {
        for stage in &job.stages {
            if stage.group().is_some()
                && (stage.argv.len() != 1
                    || !stage.redirects.is_empty()
                    || !stage.env_overrides.is_empty()
                    || job.stages.len() != 1
                    || job.capture_output
                    || !job.struct_pipe_exprs.is_empty())
            {
                anyhow::bail!(
                    "syntax error: only standalone (list) groups are supported; use $(...) for substitution"
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

fn parse_invocation_parameter(source: &str, quote: QuoteMode) -> Result<WordPart> {
    use super::plan::InvocationParameter;
    let name = source.strip_prefix('$').unwrap_or(source);
    let name = name
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(name);
    let parameter = match name {
        "#" => InvocationParameter::Count,
        "@" => InvocationParameter::At,
        "*" => InvocationParameter::Star,
        _ => match name.parse::<usize>()? {
            0 => InvocationParameter::Arg0,
            n => InvocationParameter::Positional(n),
        },
    };
    Ok(WordPart::InvocationParameter { parameter, quote })
}
