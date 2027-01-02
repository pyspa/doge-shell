//! Names that the interactive shell resolves before searching PATH.

use super::Candidate;

/// Names resolved by this shell before searching PATH. They are captured
/// outside the filesystem cache because the session can redefine them.
pub(crate) fn session_command_names(
    shell: &crate::shell::Shell,
    allow_aliases: bool,
    env_prefix: bool,
    matches: impl Fn(&str) -> bool,
) -> Vec<Candidate> {
    let mut names = Vec::new();
    if allow_aliases {
        let env = shell.environment.read();
        names.extend(
            env.variable_state
                .alias
                .iter()
                .filter(|(name, _)| matches(name))
                .filter(|(_, replacement)| {
                    !env_prefix || alias_accepts_env_prefix(shell, replacement)
                })
                .map(|(name, _)| Candidate::Item(name.clone(), "(alias)".into())),
        );
    }
    if env_prefix {
        return names;
    }
    names.extend(
        BUILTIN_NAMES
            .iter()
            .filter(|(name, _)| matches(name))
            .map(|(name, description)| Candidate::Item((*name).into(), (*description).into())),
    );
    let lisp = shell.lisp_engine.borrow();
    names.extend(
        lisp.env
            .borrow()
            .exported_command_names()
            .filter(|name| matches(name))
            .map(|name| Candidate::Item(name.into(), "(Lisp command)".into())),
    );
    names
}

static BUILTIN_NAMES: std::sync::LazyLock<Vec<(&'static str, &'static str)>> =
    std::sync::LazyLock::new(dsh_builtin::get_all_commands);

fn alias_accepts_env_prefix(shell: &crate::shell::Shell, replacement: &str) -> bool {
    // Alias rewriting runs once. Inspect the first command actually produced
    // by the alias without resolving other aliases inside the replacement.
    let input = replacement.trim_start_matches(crate::parser::check::SHELL_WHITESPACE);
    let parsed = super::parser::CommandLineParser::new().parse(input, 0);
    let Some(source) = parsed.source else {
        return false;
    };
    let Some(word) = source.words.get(source.command_word) else {
        return false;
    };
    let Some(mut command) = static_command_name(&word.raw) else {
        return false;
    };
    if command == "nopty"
        && let Some((_, raw)) = source.argv().next()
    {
        let Some(inner) = static_command_name(raw) else {
            return false;
        };
        command = inner;
    }
    !rejects_env_prefix(shell, &command)
}

fn static_command_name(raw: &str) -> Option<String> {
    use crate::shell::plan::WordPart;
    let word = crate::shell::parse::plan_source_word(raw)?;
    let mut name = String::new();
    for part in word.parts {
        let WordPart::Literal(literal) = part else {
            return None;
        };
        if literal.tilde_candidate || literal.pattern_active || literal.brace_active {
            return None;
        }
        name.push_str(&literal.text);
    }
    (!name.is_empty()).then_some(name)
}

pub(crate) fn rejects_env_prefix(shell: &crate::shell::Shell, name: &str) -> bool {
    use crate::lisp::{Symbol, Value};
    dsh_builtin::is_builtin(name)
        || matches!(
            shell.lisp_engine.borrow().env.borrow().get(&Symbol::from(name)),
            Some(Value::Lambda(lambda)) if lambda.export
        )
}

/// A scoped external name would still be shadowed at execution time.
pub(crate) fn scoped_external_name(
    shell: &crate::shell::Shell,
    name: &str,
    allow_aliases: bool,
) -> bool {
    !(allow_aliases
        && shell
            .environment
            .read()
            .variable_state
            .alias
            .contains_key(name)
        || rejects_env_prefix(shell, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lisp::{Symbol, Value};
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn scoped_name_eligibility_does_not_evaluate_lisp_forms() {
        let shell = crate::shell::Shell::new(crate::environment::Environment::new_synthetic());
        let calls = Rc::new(RefCell::new(0));
        let watched = calls.clone();
        shell.lisp_engine.borrow().env.borrow_mut().define(
            Symbol::from("completion-probe"),
            Value::NativeClosure(Rc::new(RefCell::new(move |_, _| {
                *watched.borrow_mut() += 1;
                Ok(Value::NIL)
            }))),
        );
        assert!(scoped_external_name(&shell, "(completion-probe)", true));
        assert_eq!(*calls.borrow(), 0);
    }
}
