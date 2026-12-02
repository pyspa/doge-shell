use super::Repl;
use crate::completion::parser::CommandLineParser;
use std::collections::HashMap;

fn resolve<'a>(
    input: &str,
    cursor_byte: usize,
    global: &'a HashMap<String, String>,
    scoped: &'a HashMap<String, HashMap<String, String>>,
) -> Option<(usize, &'a str)> {
    let (word, command) = CommandLineParser::abbreviation_word(input, cursor_byte)?;
    let expansion = command
        .and_then(|name| scoped.get(name))
        .and_then(|entries| entries.get(word))
        .or_else(|| global.get(word))?;
    Some((word.chars().count(), expansion))
}

pub(super) fn expand(repl: &mut Repl<'_>, separator: &str) -> bool {
    let env = repl.shell.environment.read();
    let vars = &env.variable_state;
    if vars.abbreviations.is_empty() && vars.command_abbreviations.is_empty() {
        return false;
    }
    let input = repl.state.logical_input(repl.input.as_str());
    if crate::ai_task_input::classify(&input).is_some() {
        return false;
    }
    let cursor = repl.input.cursor();
    let cursor_byte = repl.state.multiline_buffer.len() + repl.input.byte_index();
    let Some((len, expansion)) = resolve(
        &input,
        cursor_byte,
        &vars.abbreviations,
        &vars.command_abbreviations,
    ) else {
        return false;
    };
    let Some(start) = cursor.checked_sub(len) else {
        return false;
    };
    repl.input
        .replace_range_chars(start, cursor, &format!("{expansion}{separator}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maps() -> (
        HashMap<String, String>,
        HashMap<String, HashMap<String, String>>,
    ) {
        let global = HashMap::from([("co".to_string(), "global-co".to_string())]);
        let scoped = HashMap::from([(
            "git".to_string(),
            HashMap::from([("co".to_string(), "checkout".to_string())]),
        )]);
        (global, scoped)
    }

    #[test]
    fn scoped_definition_wins_over_global() {
        let (global, scoped) = maps();
        assert_eq!(
            resolve("git co", 6, &global, &scoped).map(|(_, text)| text),
            Some("checkout")
        );
        assert_eq!(
            resolve("hg co", 5, &global, &scoped).map(|(_, text)| text),
            Some("global-co")
        );
    }

    #[test]
    fn pipeline_uses_its_current_direct_command() {
        let (global, scoped) = maps();
        assert_eq!(
            resolve("echo x | git co", 15, &global, &scoped).map(|(_, text)| text),
            Some("checkout")
        );
    }

    #[test]
    fn quoted_words_do_not_expand() {
        let (global, scoped) = maps();
        assert_eq!(resolve("git 'co'", 8, &global, &scoped), None);
        assert_eq!(resolve("echo \"x co", 10, &global, &scoped), None);
        assert_eq!(resolve("echo 'x co", 10, &global, &scoped), None);
    }

    #[test]
    fn redirect_targets_and_expansions_are_not_abbreviation_words() {
        for input in [
            "git >co",
            "git 2>> co",
            "git 2>&1",
            "git <&-",
            "git $(pwd)",
            "git ${HOME}",
            "git $HOME",
            "git *.rs",
            "git ~",
            "git ~/src",
        ] {
            assert_eq!(
                CommandLineParser::abbreviation_word(input, input.len()),
                None,
                "{input}"
            );
        }
        let (global, scoped) = maps();
        let input = "git >out co";
        assert_eq!(
            resolve(input, input.len(), &global, &scoped),
            Some((2, "checkout"))
        );
    }

    #[test]
    fn nested_substitution_uses_its_own_direct_command() {
        let (global, scoped) = maps();
        for (input, expected) in [
            ("echo $(git co)", Some("checkout")),
            ("git $(hg co)", Some("global-co")),
            ("echo $(hg $(git co))", Some("checkout")),
            ("echo '$(git co)'", None),
            ("echo $(git 'co')", None),
        ] {
            let cursor = input.find("co").unwrap() + 2;
            assert_eq!(
                resolve(input, cursor, &global, &scoped).map(|(_, text)| text),
                expected,
                "{input}"
            );
        }
    }
}
