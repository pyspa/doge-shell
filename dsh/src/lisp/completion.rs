//! Complete a symbol in an unfinished expression without evaluating the draft.
use super::{LispEngine, Value, parser};
use crate::completion::{
    Candidate, command_segment::char_to_byte, integrated::CompletionReplacementRange,
};
use crate::parser::{Rule, ShellParser};
use pest::Parser;

mod scope;
use scope::Scope;

/// The ordinary prompt only accepts one leading list. The Lisp editor also
/// accepts bare symbols and multiple forms in the same submission.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Prompt,
    Lisp,
}

pub(crate) struct Request {
    pub items: Vec<Candidate>,
    pub query: String,
    pub range: CompletionReplacementRange,
}

// These forms are dispatched by eval_inner_unguarded, not stored in Env.
const SPECIAL_FORMS: &[&str] = &[
    "and",
    "autocomplete",
    "begin",
    "comma",
    "cond",
    "define",
    "defmacro",
    "defun",
    "fn",
    "if",
    "lambda",
    "let",
    "or",
    "quote",
    "set",
    "v-let",
    "value-let",
    "when",
];

fn symbol_char(c: char) -> bool {
    c != '"' && parser::is_symbolic(c)
}

#[derive(Clone, Copy)]
enum Position {
    Head,
    Argument,
    Literal,
}

/// Scan past the cursor too, so a group followed by shell syntax such as
/// `(echo hello); pref` retains ordinary shell completion throughout.
fn position(source: &str, start: usize, mode: Mode) -> Option<(Position, Scope<'_>)> {
    let mut scope = Scope::default();
    let mut depth = 0usize;
    let mut comment = false;
    let mut string = false;
    let mut head = false;
    let mut result = None;
    for (i, c) in source.char_indices().chain([(source.len(), '\0')]) {
        if i == start && (mode == Mode::Lisp || depth > 0) {
            result = Some(if string || comment {
                Position::Literal
            } else if head {
                Position::Head
            } else {
                Position::Argument
            });
        }
        if comment {
            comment = c != '\n';
        } else if string {
            string = c != '"';
        } else if c == ';' {
            // A lone semicolon is whitespace in the Lisp reader.
            comment = source[i..].starts_with(";;");
        } else if !c.is_whitespace() {
            if i < start {
                scope.observe(&source[..start], i, c);
            }
            head = c == '(';
            match c {
                '"' => string = true,
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 && mode == Mode::Prompt && !source[i + 1..].trim().is_empty() {
                        return None;
                    }
                }
                _ => {}
            }
        }
    }
    // A quoted or escaped '(' can leave the Lisp scan open after a complete
    // shell group. Only defer to the shell when an outer operator follows it.
    // A Lisp quote such as '(a b) alone is not evidence of shell syntax.
    if mode == Mode::Prompt && depth > 0 && source.contains(')') && source.contains(['\'', '\\']) {
        let input = source.trim_start();
        if let Ok(mut groups) = ShellParser::parse(Rule::scan_group, input)
            && let Some(group) = groups.next()
        {
            let tail = input[group.as_span().end()..].trim_start();
            if tail.starts_with([';', '|', '&', '>', '<']) && !tail.starts_with(";;") {
                return None;
            }
        }
    }
    result.map(|position| (position, scope))
}

/// None delegates to shell completion. An empty list deliberately consumes
/// Tab, including inside strings, comments and unmatched symbol prefixes.
pub(crate) fn request(
    engine: &LispEngine,
    source: &str,
    cursor: usize,
    editable_start: usize,
    mode: Mode,
) -> Option<Request> {
    if mode == Mode::Prompt && !source.trim_start().starts_with('(') {
        return None;
    }
    let byte = char_to_byte(source, cursor);
    let before = source[..byte].trim_end_matches(symbol_char);
    let query = &source[before.len()..byte];
    let (position, scope) = position(source, before.len(), mode)?;
    let start = (cursor - query.chars().count()).checked_sub(editable_start)?;
    let end = cursor - editable_start
        + source[byte..]
            .chars()
            .take_while(|&c| symbol_char(c))
            .count();
    let mut items = Vec::new();
    if !matches!(position, Position::Literal) {
        let head = matches!(position, Position::Head);
        // Locals can hold callable values too. Stable sorting and deduplication
        // keep the innermost binding when it shadows another name.
        for name in scope.names().filter(|name| name.starts_with(query)) {
            items.push(Candidate::Item(name.to_owned(), "local".into()));
        }
        let env = engine.env.borrow();
        for (name, value) in env.bindings() {
            if !name.starts_with(query) {
                continue;
            }
            let kind = match value {
                Value::Lambda(_) | Value::NativeFunc(_) | Value::NativeClosure(_) => "function",
                Value::Macro(_) => "macro",
                _ if head => continue,
                _ => "variable",
            };
            items.push(Candidate::Item(name.to_owned(), kind.into()));
        }
        if head {
            for &name in SPECIAL_FORMS {
                if name.starts_with(query) {
                    items.push(Candidate::Item(name.into(), "special form".into()));
                }
            }
        }
        items.sort_by(|a, b| a.get_display_name().cmp(b.get_display_name()));
        items.dedup_by(|a, b| a.get_display_name() == b.get_display_name());
    }
    Some(Request {
        items,
        query: query.to_owned(),
        range: CompletionReplacementRange { start, end },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::Environment;

    #[test]
    fn draft_bindings_follow_the_cursor_and_lexical_scope() {
        let engine = LispEngine::new(Environment::new_synthetic());
        let engine = engine.borrow();
        let locals = |draft: &str| {
            let cursor = draft[..draft.find('§').unwrap()].chars().count();
            request(&engine, &draft.replace('§', ""), cursor, 0, Mode::Prompt)
                .unwrap()
                .items
                .into_iter()
                .filter_map(|item| match item {
                    Candidate::Item(name, kind) if kind == "local" => Some(name),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            locals("(let ((tmp-a 1) (tmp-b (+ tmp-§ 2)) (tmp-c 3)) tmp-b)"),
            ["tmp-a"]
        );
        assert_eq!(
            locals("(defun sum (tmp-x) (let ((tmp-y tmp-x)) (+ tmp-§)))"),
            ["tmp-x", "tmp-y"]
        );
        assert_eq!(
            locals("(defun sum (tmp-x) (let ((tmp-y 2)) tmp-y) (+ tmp-§))"),
            ["tmp-x"]
        );
        assert!(locals("(begin (defun sum (tmp-x) tmp-x) (+ tmp-§))").is_empty());
        assert!(locals("(defun sum (tmp-x tmp-§) tmp-x)").is_empty());
        assert!(locals("(let ((tmp-x (+ tmp-§ 1))) tmp-x)").is_empty());
        assert!(locals("(list '(let ((tmp-fake 1)) tmp-§))").is_empty());
        assert!(locals("(quote (defun foo (tmp-fake) tmp-§))").is_empty());
        assert!(locals("(if f (define tmp-a 1) tmp-§)").is_empty());
        assert_eq!(
            locals("(defun total (amount) (when t (define tmp-tax 2) (+ amount tmp-§)))"),
            ["tmp-tax"]
        );
        assert!(locals("(defun total (amount) (when amount (define tmp-tax 2)) tmp-§)").is_empty());
        assert_eq!(
            locals("(let () (begin (define tmp-fee 2)) (+ tmp-§))"),
            ["tmp-fee"]
        );
        assert_eq!(
            locals("(let ((tmp-a \"(tmp-fake 1)\")) ;; (let ((tmp-extra 9))\n (+ tmp-§"),
            ["tmp-a"]
        );
        assert_eq!(locals("(lambda (tmp-func) (tmp-fu§ 42))"), ["tmp-func"]);
        for input in [
            "(fn sample (tmp-a) tmp-§",
            "(defmacro sample (tmp-a) tmp-§",
            "(v-let ((tmp-a 4)) tmp-§",
            "(value-let ((tmp-a 4)) tmp-§",
        ] {
            assert_eq!(locals(input), ["tmp-a"], "{input}");
        }
    }

    #[test]
    fn local_names_shadow_live_bindings_without_running_initializers() {
        let engine = LispEngine::new(Environment::new_synthetic());
        let engine = engine.borrow();
        engine.run("(define tmp-global 1)").unwrap();
        let input = "(defun calc (tmp-global) (define tmp-fee 2) (let ((tmp-global (set tmp-global 99))) (+ tmp-";
        let result = request(&engine, input, input.chars().count(), 0, Mode::Lisp).unwrap();
        assert_eq!(
            result.items,
            [
                Candidate::Item("tmp-fee".into(), "local".into()),
                Candidate::Item("tmp-global".into(), "local".into()),
            ]
        );
        assert_eq!(engine.run("tmp-global").unwrap(), Value::Int(1));
        assert!(!engine.has("tmp-fee"));
    }

    #[test]
    fn only_live_lisp_bindings_are_suggested_without_evaluating_the_input() {
        let engine = LispEngine::new(Environment::new_synthetic());
        let engine = engine.borrow();
        let names = |input: &str| {
            request(&engine, input, input.chars().count(), 0, Mode::Prompt)
                .unwrap()
                .items
                .into_iter()
                .map(|c| c.get_display_name().to_owned())
                .collect::<Vec<_>>()
        };
        assert!(names("(+ sample-").is_empty());
        engine
            .run_program("(define sample-z 7) (defun sample-f (x) x) (defmacro sample-m (x) x)")
            .unwrap();
        assert_eq!(names("(sample-"), ["sample-f", "sample-m"]);
        assert_eq!(names("(list sample-"), ["sample-f", "sample-m", "sample-z"]);
        assert_eq!(
            names("(begin (set sample-z 99) (list 'sample-z"),
            ["sample-z"]
        );
        assert_eq!(engine.run("sample-z").unwrap(), Value::Int(7));
        assert!(names("(list \"sample-").is_empty());
        assert!(names("(list ;; sample-").is_empty());
        assert_eq!(names("(list \";; )\" ;; (\n sample-z"), ["sample-z"]);
        engine
            .env
            .borrow_mut()
            .undefine(&super::super::Symbol::from("sample-z"));
        assert!(names("(+ sample-z").is_empty());
    }

    #[test]
    fn list_head_survives_reader_whitespace_and_lisp_quotes() {
        let engine = LispEngine::new(Environment::new_synthetic());
        for input in [
            "(;defu",
            "(;; (comment)\n defu",
            "(;; )\n defu",
            "(list '(a b) (defu",
            "(list 'a (list 'b) (defu",
            "(list 'a (list 'b)\n (defu",
            "(list 'a (list 'b) ;; note\n (defu",
        ] {
            let request = request(
                &engine.borrow(),
                input,
                input.chars().count(),
                0,
                Mode::Prompt,
            )
            .unwrap();
            assert_eq!(
                request.items,
                [Candidate::Item("defun".into(), "special form".into())],
                "{input}"
            );
        }
    }

    #[test]
    fn surrounding_shell_commands_keep_shell_completion() {
        let engine = LispEngine::new(Environment::new_synthetic());
        for input in [
            "echo $(leng",
            "(leng);",
            "(leng) && (echo foo)",
            "(echo hi) | leng",
            "(echo hi) > leng",
            "(echo '('); echo leng",
            r"(echo \() && echo leng",
        ] {
            let cursor = input.find("leng").unwrap() + 4;
            assert!(
                request(&engine.borrow(), input, cursor, 0, Mode::Prompt).is_none(),
                "{input}"
            );
        }
    }
}
