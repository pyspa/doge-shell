//! Resolve the active command's assignments without executing shell syntax.

use super::command_segment::CommandSource;
use super::parser::assignment_words;
use crate::environment::Environment;
use crate::environment::variables::{canonical_shell_var_name, is_valid_shell_var_name};
use crate::parser::check::join_continued_lines;
use crate::shell::parse::plan_assignment_word;
use crate::shell::plan::{PlannedWord, WordPart};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(crate) enum CompletionSearchPath {
    Session,
    Override(Vec<PathBuf>),
    Unresolved,
}

pub(super) fn command_search_path(
    source: &CommandSource,
    environment: &Environment,
    cwd: &Path,
) -> CompletionSearchPath {
    if source.suppressed
        || source.cursor_word != source.command_word
        || !assignment_words(source).any(|(name, _)| join_continued_lines(name) == "PATH")
    {
        return CompletionSearchPath::Session;
    }

    let mut path_override = None;
    visit_assignments(source, environment, |name, value| {
        if name == "PATH" {
            path_override = value.map(str::to_owned);
        }
    });
    match path_override {
        Some(path) => {
            CompletionSearchPath::Override(path.split(':').map(|p| cwd.join(p)).collect())
        }
        None => CompletionSearchPath::Unresolved,
    }
}

/// Preserve explicit assignments in source order, even when a later
/// expansion makes the staging environment unknown.
pub(super) fn visit_assignments(
    source: &CommandSource,
    environment: &Environment,
    mut visit: impl FnMut(&str, Option<&str>),
) {
    let mut staged = HashMap::new();
    let mut environment_known = true;
    for (name, raw) in assignment_words(source) {
        let name = join_continued_lines(name).into_owned();
        let word = plan_assignment_word(&join_continued_lines(raw));
        if word.as_ref().is_none_or(|word| {
            word.parts.iter().any(|part| {
                matches!(
                    part,
                    WordPart::ArithmeticExpansion { .. } | WordPart::ParameterExpansion { .. }
                )
            })
        }) {
            // An unsupported expansion may assign a different variable.
            // Subsequent literal assignments can still establish new values.
            staged.clear();
            environment_known = false;
        }
        let value = word.and_then(|word| {
            assignment_value(&word, |name| match staged.get(name) {
                Some(value) => Option::<String>::clone(value).map(Some),
                None if environment_known => Some(environment.lookup_variable(name)),
                None => None,
            })
        });
        visit(&name, value.as_deref());
        staged.insert(name, value);
    }
}

fn assignment_value(
    word: &PlannedWord,
    lookup: impl Fn(&str) -> Option<Option<String>>,
) -> Option<String> {
    let mut value = String::new();
    for (index, part) in word.parts.iter().enumerate() {
        match part {
            WordPart::Literal(literal) if index == 0 && literal.tilde_candidate => {
                let text = &literal.text;
                if (text == "~" || text.starts_with("~/"))
                    && let Some(home) = lookup("HOME")?
                {
                    value.push_str(&home);
                    value.push_str(&text[1..]);
                    continue;
                }
                value.push_str(&shellexpand::tilde(text));
            }
            WordPart::Literal(literal) => value.push_str(&literal.text),
            WordPart::Variable { source, .. } => {
                let name = canonical_shell_var_name(source);
                if !is_valid_shell_var_name(name) {
                    return None;
                }
                if let Some(text) = lookup(name)? {
                    value.push_str(&text);
                }
            }
            _ => return None,
        }
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::completion::parser::CommandLineParser;

    #[test]
    fn scoped_path_reads_only_the_active_prefix_and_resolves_values_in_order() {
        use CompletionSearchPath::*;
        let environment = Environment::new_synthetic();
        let cwd = tempfile::tempdir().unwrap();
        let mut environment = environment.write();
        environment.set_shell_var("PATH".into(), "/session".into());
        environment.set_shell_var("HOME".into(), "/home-logical".into());
        let cases: &[(&str, Option<&[&str]>)] = &[
            ("PATH=one PATH=two zz§", Some(&["two"])),
            ("PATH= zz§", Some(&[""])),
            ("PATH=:bin: zz§", Some(&["", "bin", ""])),
            ("P=\"./space bin\" PATH=${P} zz§", Some(&["./space bin"])),
            (
                "PATH=./localbin:$PATH zz§",
                Some(&["./localbin", "/session"]),
            ),
            ("PATH='$P' zz§", Some(&["$P"])),
            (r"PATH=space\ bin zz§", Some(&["space bin"])),
            ("HOME=/overlaid PATH=~/bin zz§", Some(&["/overlaid/bin"])),
            (r#"PATH=~"/bin" zz§"#, Some(&["~/bin"])),
            (r"PATH=~\/bin zz§", Some(&["~/bin"])),
            (r#"PATH=~/"bin" zz§"#, Some(&["/home-logical/bin"])),
            ("PATH='~/bin' zz§", Some(&["~/bin"])),
            (">out PATH=bin zz§", Some(&["bin"])),
            ("PATH=bin >out zz§", Some(&["bin"])),
            ("> PATH=bin zz§", None),
            ("PATH=one tool | zz§", None),
            ("tool | PATH=two zz§", Some(&["two"])),
            ("tool && PATH=two zz§", Some(&["two"])),
            ("tool; PATH=two zz§", Some(&["two"])),
            (
                concat!("tool |", "\\", "\n", "PA", "\\", "\n", "TH=two zz§"),
                Some(&["two"]),
            ),
            ("zz§ arg PATH=one", None),
            ("PATH=two zz§wrong rest", Some(&["two"])),
            ("PATH=$(unused) PATH=two zz§", Some(&["two"])),
            ("X=${P:=bin} PATH=two zz§", Some(&["two"])),
            ("PATH=one X=${P:=bin} zz§", Some(&["one"])),
            ("PATH=one X=${PATH:=two} zz§", Some(&["one"])),
        ];
        for (marked, expected) in cases {
            let parsed =
                CommandLineParser::new().parse(&marked.replace('§', ""), marked.find('§').unwrap());
            let result =
                command_search_path(parsed.source.as_ref().unwrap(), &environment, cwd.path());
            match (result, expected) {
                (Override(paths), Some(expected)) => assert_eq!(
                    paths,
                    expected
                        .iter()
                        .map(|path| cwd.path().join(path))
                        .collect::<Vec<_>>(),
                    "{marked}"
                ),
                (Session, None) => {}
                _ => panic!("unexpected search path for {marked}"),
            }
        }
        for input in [
            "PATH=$(pick-bin) zz",
            "P=$(pick-bin) PATH=$P zz",
            "PATH=${P:=bin} zz",
            "X=${P:=bin} PATH=$P zz",
            "P=old X=$((P=1)) PATH=$P zz",
        ] {
            let parsed = CommandLineParser::new().parse(input, input.len());
            assert!(
                matches!(
                    command_search_path(parsed.source.as_ref().unwrap(), &environment, cwd.path()),
                    Unresolved
                ),
                "{input}"
            );
        }
        assert_eq!(
            environment.lookup_variable("PATH").as_deref(),
            Some("/session")
        );
        assert_eq!(environment.lookup_variable("P"), None);
        assert!(!cwd.path().join("out").exists());
    }
}
