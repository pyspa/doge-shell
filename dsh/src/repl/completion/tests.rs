use super::*;
use crate::environment::Environment;
use crate::input::{Input, InputConfig};
use std::fs;

fn completion_input(input: &str) -> Input {
    let mut state = Input::new(InputConfig::default());
    state.reset(input.to_string());
    state
}

fn file_context(input: &str, environment: &Arc<RwLock<Environment>>) -> FileSystemContext {
    let mut engine =
        crate::completion::integrated::IntegratedCompletionEngine::new(environment.clone());
    engine.initialize_command_completion().unwrap();
    engine
        .filesystem_context_for_input(
            input,
            input.chars().count(),
            &std::env::current_dir().unwrap(),
        )
        .unwrap()
        .0
}

fn fallback_suggestion(
    input_state: &Input,
    input: &str,
    environment: &Arc<RwLock<Environment>>,
) -> Option<SuggestionState> {
    let mut engine =
        crate::completion::integrated::IntegratedCompletionEngine::new(environment.clone());
    engine.initialize_command_completion().unwrap();
    let (filesystem, policy, token) = engine.filesystem_context_for_input(
        input,
        input.chars().count(),
        &std::env::current_dir().unwrap(),
    )?;
    completion_suggestion(input_state, input, token, &filesystem, &policy, |word| {
        path_command_suggestion(
            environment,
            input,
            word,
            filesystem.current_dir(),
            |_, _| true,
        )
    })
}

#[test]
fn git_path_ghost_uses_the_same_directory_as_tab() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("audit_ghost_target"), "").unwrap();
    let input = format!("git -C {} checkout audit_ghost_", dir.path().display());
    let state = completion_input(&input);
    let environment = Environment::new_isolated();
    let suggestion = fallback_suggestion(&state, &input, &environment);
    assert_eq!(suggestion.map(|s| s.full), Some(format!("{input}target")));
}

#[test]
fn path_ghost_completes_the_last_word_after_a_multibyte_word() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("audit_mb_target"), "").unwrap();
    // Long enough that the multibyte word's byte span reaches past the char
    // cursor at end of line; a char cursor would mark it current instead.
    let multibyte = "日本語".repeat(40);
    let input = format!("cat {multibyte} {}/audit_mb_", dir.path().display());
    let state = completion_input(&input);
    let environment = Environment::new_isolated();
    let suggestion = fallback_suggestion(&state, &input, &environment);
    assert_eq!(suggestion.map(|s| s.full), Some(format!("{input}target")));
}

#[test]
fn path_suggestion_follows_logical_home_changes() {
    let dir = tempfile::tempdir().unwrap();
    let environment = Environment::new_isolated();
    let input = "cat ~/audit_";
    let state = completion_input(input);
    for name in ["first", "second"] {
        let home = dir.path().join(name);
        fs::create_dir(&home).unwrap();
        fs::write(home.join(format!("audit_{name}.txt")), "").unwrap();
        environment
            .write()
            .set_shell_var("HOME".into(), home.display().to_string());
        let suggestion = fallback_suggestion(&state, input, &environment);
        assert_eq!(
            suggestion.map(|s| s.full),
            Some(format!("cat ~/audit_{name}.txt"))
        );
    }
}

#[test]
fn test_replace_range() {
    let input = "hello world";
    let result = replace_range(input, 0, 5, "hi");
    assert_eq!(result, "hi world");

    let result = replace_range(input, 6, 11, "universe");
    assert_eq!(result, "hello universe");
}

#[test]
fn test_trailing_symbol() {
    assert_eq!(trailing_symbol("ls -l"), "-l");
    assert_eq!(trailing_symbol("echo hello"), "hello");
    assert_eq!(trailing_symbol("mcp-add"), "mcp-add");
    assert_eq!(trailing_symbol("(mcp-add"), "mcp-add");
    assert_eq!(trailing_symbol(""), "");
    assert_eq!(trailing_symbol("  "), "");
}

#[test]
fn test_mcp_form_completion() {
    // Exact match
    assert_eq!(
        mcp_form_completion("mcp-add-stdio"),
        None // Already complete
    );

    // Prefix match
    assert_eq!(
        mcp_form_completion("mcp-add-s"),
        Some("mcp-add-stdio".to_string()) // First match in list
    );

    // Partial match
    assert_eq!(
        mcp_form_completion("(mcp-cle"),
        Some("(mcp-clear".to_string())
    );

    // No match
    assert_eq!(mcp_form_completion("mcp-xyz"), None);
    assert_eq!(mcp_form_completion("not-mcp"), None);
}

#[test]
fn test_next_word_chunk() {
    // Normal word
    assert_eq!(
        next_word_chunk("", "hello world"),
        Some("hello ".to_string())
    );

    // With whitespace
    assert_eq!(next_word_chunk("", "  hello"), Some("  hello".to_string()));

    // Trailing whitespace included if it's part of the first "chunk" logic?
    // Implementation: loop chars. if whitespace: if in_word break.
    // So "  hello world" ->
    // ' ' -> !in_word
    // ' ' -> !in_word
    // 'h' -> in_word=true
    // ...
    // 'o' -> in_word=true
    // ' ' -> in_word=true -> break.
    // So it grabs leading whitespace + word.

    assert_eq!(
        next_word_chunk("", "  hello world"),
        Some("  hello ".to_string())
    );

    // Single word
    assert_eq!(next_word_chunk("", "hello"), Some("hello".to_string()));

    // Empty
    assert_eq!(next_word_chunk("", ""), None);
}

#[test]
fn test_argument_path_completion_preserves_escaped_style() {
    let dir = tempfile::tempdir().unwrap();
    let spaced = dir.path().join("dir with space");
    fs::create_dir(&spaced).unwrap();
    fs::File::create(spaced.join("foo.txt")).unwrap();

    let raw_prefix = format!("{}/dir\\ with\\ space/fo", dir.path().display());
    let input = format!("ls {raw_prefix}");
    let expected = format!("ls {}/dir\\ with\\ space/foo.txt", dir.path().display());

    let completion = complete_path_for_span(
        &input,
        3,
        input.len(),
        false,
        &file_context(&input, &Environment::new_isolated()),
    )
    .unwrap();

    assert_eq!(completion.full, expected);
    assert_eq!(completion.full.strip_prefix(&input), Some("o.txt"));
}

#[test]
fn test_argument_path_completion_replaces_quoted_raw_token() {
    let dir = tempfile::tempdir().unwrap();
    let spaced = dir.path().join("dir with space");
    fs::create_dir(&spaced).unwrap();
    fs::File::create(spaced.join("foo.txt")).unwrap();

    let input = format!("ls \"{}/dir with space/fo", dir.path().display());
    let expected = format!("ls \"{}/dir with space/foo.txt", dir.path().display());

    let completion = complete_path_for_span(
        &input,
        4,
        input.len(),
        false,
        &file_context(&input, &Environment::new_isolated()),
    )
    .unwrap();

    assert_eq!(completion.full, expected);
    assert_eq!(completion.full.strip_prefix(&input), Some("o.txt"));
}

#[test]
fn test_argument_path_completion_directory_only() {
    let dir = tempfile::tempdir().unwrap();
    let spaced = dir.path().join("dir with space");
    fs::create_dir(&spaced).unwrap();
    fs::File::create(spaced.join("foo.txt")).unwrap();
    fs::create_dir(spaced.join("foodir")).unwrap();

    let raw_prefix = format!("{}/dir\\ with\\ space/fo", dir.path().display());
    let input = format!("cd {raw_prefix}");
    let expected = format!("cd {}/dir\\ with\\ space/foodir/", dir.path().display());

    let completion = complete_path_for_span(
        &input,
        3,
        input.len(),
        true,
        &file_context(&input, &Environment::new_isolated()),
    )
    .unwrap();

    assert_eq!(completion.full, expected);
    assert_eq!(completion.full.strip_prefix(&input), Some("odir/"));
}

#[test]
fn test_command_path_completion_preserves_escaped_style() {
    let dir = tempfile::tempdir().unwrap();
    let spaced = dir.path().join("dir with space");
    fs::create_dir(&spaced).unwrap();
    fs::create_dir(spaced.join("foodir")).unwrap();

    let input = format!("{}/dir\\ with\\ space/fo", dir.path().display());
    let expected = format!("{}/dir\\ with\\ space/foodir/", dir.path().display());
    let input_state = completion_input(&input);
    let environment = Environment::new();

    let suggestion = fallback_suggestion(&input_state, &input, &environment).unwrap();

    assert_eq!(suggestion.full, expected);
    assert_eq!(suggestion.source, SuggestionSource::Completion);
}

#[test]
fn test_command_path_completion_replaces_quoted_raw_token() {
    let dir = tempfile::tempdir().unwrap();
    let spaced = dir.path().join("dir with space");
    fs::create_dir(&spaced).unwrap();
    fs::create_dir(spaced.join("foodir")).unwrap();

    let input = format!("\"{}/dir with space/fo", dir.path().display());
    let expected = format!("\"{}/dir with space/foodir/", dir.path().display());

    let completion = complete_path_for_span(
        &input,
        1,
        input.len(),
        true,
        &file_context(&input, &Environment::new_isolated()),
    )
    .unwrap();

    assert_eq!(completion.full, expected);
    assert_eq!(completion.full.strip_prefix(&input), Some("odir/"));
}

#[test]
fn test_command_path_completion_keeps_directory_only_policy() {
    let dir = tempfile::tempdir().unwrap();
    let spaced = dir.path().join("dir with space");
    fs::create_dir(&spaced).unwrap();
    fs::File::create(spaced.join("foo.txt")).unwrap();

    let input = format!("{}/dir\\ with\\ space/fo", dir.path().display());
    let input_state = completion_input(&input);
    let environment = Environment::new();

    assert_eq!(
        fallback_suggestion(&input_state, &input, &environment),
        None
    );
}

#[test]
fn test_command_prefix_completion_still_uses_environment_first() {
    let input = "zz-test";
    let input_state = completion_input(input);
    let environment = Environment::new();
    environment
        .write()
        .set_executable_names(vec!["zz-test-command".to_string()]);

    let suggestion = fallback_suggestion(&input_state, input, &environment).unwrap();

    assert_eq!(suggestion.full, "zz-test-command");
    assert_eq!(suggestion.source, SuggestionSource::Completion);
}

#[test]
fn fallback_completion_extends_only_a_literal_command_at_line_end() {
    let environment = Environment::new_synthetic();
    environment.write().set_executable_names(vec![
        "audit-esc\u{1b}ape".into(),
        "audit-space name".into(),
        "audit-space names".into(),
    ]);
    for (input, expected) in [
        (
            "echo 日本語 && audit-sp",
            Some("echo 日本語 && audit-space\\ name"),
        ),
        (
            "echo 日本語 | audit-sp",
            Some("echo 日本語 | audit-space\\ name"),
        ),
        ("echo audit-sp", None),
        (
            "echo a && audit-space\\ name",
            Some("echo a && audit-space\\ names"),
        ),
        ("echo a && audit-esc", None),
        ("echo a && $VAR'audit-sp'", None),
    ] {
        let state = completion_input(input);
        let suggestion = fallback_suggestion(&state, input, &environment);
        assert_eq!(
            suggestion.as_ref().map(|s| s.full.as_str()),
            expected,
            "{input}"
        );
    }
}

#[test]
fn audit_unicode_separator() {
    for sep in ['\u{3000}', '\u{a0}'] {
        assert_eq!(trailing_symbol(&format!("echo{sep}mcp-")), "mcp-");
    }
}
