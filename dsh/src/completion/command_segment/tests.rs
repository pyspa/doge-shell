use super::*;

#[test]
fn plain_word_spans_match_the_completion_grammar_at_every_cursor() {
    for input in [
        "",
        "  ",
        " git  status -s  ",
        "cd ../a-b/c_2",
        "12\t3 ./a  0",
        "/bin/echo --",
    ] {
        assert!(plain_word_ranges(input).is_some());
        for cursor in 0..=input.len() {
            let (segment, spans) = segment_with_words(input, cursor);
            let expected = command_segment_at_cursor(input, cursor);
            assert_eq!(segment.range, expected.range);
            assert_eq!(segment.multiple, expected.multiple);
            assert_eq!(segment.suppressed, expected.suppressed);
            assert_eq!(spans, words(input));
        }
    }
    for input in [
        "echo $HOME",
        "x=y",
        "echo #x",
        "echo *",
        "a|b",
        "echo 'a'",
        "a\nb",
        "echo 日本語",
        "a\\ b",
        "2>f",
    ] {
        assert!(plain_word_ranges(input).is_none(), "{input:?}");
    }
}

#[test]
fn word_offsets_account_for_skipped_comments_and_multibyte_text() {
    let input = "echo 日本  # 説明\n  >出力";
    let spans = words(input);
    assert_eq!(spans.len(), 4);
    for span in spans {
        assert_eq!(span.raw, input[span.byte_start..span.byte_end]);
        assert_eq!(span.char_start, input[..span.byte_start].chars().count());
        assert_eq!(span.char_end, input[..span.byte_end].chars().count());
    }
}

#[test]
fn literal_operators_and_nested_bodies_are_not_boundaries() {
    for input in [
        r#"echo 'a && b'"#,
        r#"echo "a || b""#,
        r"echo a\&\&b",
        r"echo a\;b",
        r"echo a\|b",
        "echo ok\\\n tail",
        r"echo 'a\'&&b'",
        "echo ${X:-a&&b}",
        "echo $((1|2))",
        "echo $(a && b)",
        "echo <(a|b)",
        "echo (a;b)",
        "echo a\u{a0}b",
    ] {
        let site = command_segment_at_cursor(input, input.len());
        assert!(!site.multiple, "{input:?}");
        assert!(!site.suppressed, "{input:?}");
    }
}

#[test]
fn operators_and_comments_have_explicit_suppression() {
    for marked in [
        "a &§& b",
        "a |§| b",
        "a # b§",
        "a |: select p§",
        "a |>§",
        "a |& b§",
        "a &&& b§",
        "a ||| b§",
        "a & & b§",
    ] {
        let cursor = marked.find('§').unwrap();
        let input = marked.replace('§', "");
        assert!(
            command_segment_at_cursor(&input, cursor).suppressed,
            "{marked}"
        );
    }
}

#[test]
fn cursor_edges_select_left_right_and_empty_rhs() {
    for op in ["&&", "||", "|", ";", "\n", "\r\n", "&"] {
        let input = format!("left arg{op}right value");
        let left = command_segment_at_cursor(&input, 8);
        assert_eq!(&input[left.range], "left arg", "{op:?}");
        let right = command_segment_at_cursor(&input, 8 + op.len());
        assert_eq!(&input[right.range], "right value", "{op:?}");
        let empty = format!("left{op}  ");
        let site = command_segment_at_cursor(&empty, empty.len());
        assert!(!site.suppressed);
        assert_eq!(&empty[site.range], "  ");
    }
}

#[test]
fn malformed_later_command_does_not_suppress_the_current_word() {
    for suffix in [
        "; next |& broken",
        " && next ||| broken",
        "\nnext |> capture extra",
    ] {
        let input = format!("git --ver{suffix}");
        let site = command_segment_at_cursor(&input, "git --ver".len());
        assert!(!site.suppressed, "{input:?}");
        assert!(site.multiple);
        assert_eq!(input[site.range].trim_end(), "git --ver");
        assert!(command_segment_at_cursor(&input, input.len()).suppressed);
    }
}

#[test]
fn redirects_and_continuation_do_not_create_false_commands() {
    for input in ["echo 2>&1", "echo <&0", "echo &>out", "echo &>>out"] {
        assert!(
            !command_segment_at_cursor(input, input.len()).multiple,
            "{input}"
        );
    }
    let input = "echo &&\n\tbg %";
    let site = command_segment_at_cursor(input, input.len());
    assert!(!site.suppressed);
    assert_eq!(input[site.range].trim(), "bg %");
}

#[test]
fn completed_simple_command_spans_match_execution_grammar() {
    for input in [
        "echo one&&git checkout ma",
        "echo one || git checkout ma",
        "echo one | git checkout ma",
        "echo one;git checkout ma",
        "echo one\ngit checkout ma",
        "echo one\r\ngit checkout ma",
        "echo one & git checkout ma",
        "echo 'a && b' && git checkout ma",
        "echo 2>&1 && git checkout ma",
        "echo ${X:-a&&b} && git checkout ma",
    ] {
        let pairs = ShellParser::parse(Rule::commands, input).unwrap();
        assert_eq!(pairs.clone().next().unwrap().as_span().end(), input.len());
        let expected: Vec<_> = pairs
            .flatten()
            .filter(|p| p.as_rule() == Rule::simple_command)
            .map(|p| p.as_str().trim().to_string())
            .collect();
        assert_eq!(expected.len(), 2);
        let left = command_segment_at_cursor(input, 4);
        let right = command_segment_at_cursor(input, input.len());
        assert!(!left.suppressed && !right.suppressed);
        assert_eq!(
            [input[left.range].trim(), input[right.range].trim()],
            [expected[0].as_str(), expected[1].as_str()],
            "{input:?}"
        );
    }
}

#[test]
fn completion_scope_selects_only_live_command_substitution_bodies() {
    for (marked, expected) in [
        ("echo 界$(rg --context-§)後", Some("rg --context-")),
        ("echo $(one)$(rg --context-§)", Some("rg --context-")),
        (
            "echo $(echo $(one); rg --context-§)",
            Some("echo $(one); rg --context-"),
        ),
        (
            r#"echo "$(one)"$(rg --context-§)"tail""#,
            Some("rg --context-"),
        ),
        (
            r#"echo "$(echo "$(rg --context-§)")""#,
            Some("rg --context-"),
        ),
        (r#"echo "$$(rg --context-§)""#, None),
        (r#"echo "$$$(rg --context-§)""#, Some("rg --context-")),
        ("echo $(echo $(rg --context-§))", Some("rg --context-")),
        ("echo \"$\\\n(rg --context-§)\"", Some("rg --context-")),
        ("echo '$(rg --context-§", None),
        (r"echo \$\(rg\ --context-§", None),
        ("echo $(one) file§", None),
        (r#"echo "${X:-<(rg --context-§)}""#, None),
        (r#"echo "${X§:-$(rg)}""#, None),
    ] {
        let cursor = marked.find('§').unwrap();
        let input = marked.replace('§', "");
        match (completion_scope(&input, cursor), expected) {
            (CompletionScope::Outer, None) => {}
            (CompletionScope::Substitution(range), Some(body)) => {
                assert_eq!(&input[range], body, "{marked}")
            }
            (actual, _) => panic!("{marked}: {actual:?}"),
        }
    }
    for marked in [
        "echo $§(rg)",
        "echo $(rg)§",
        r#"echo "$(rg)"tail§"#,
        "echo $((1+$(rg --context-§)))",
        "echo ${X:-$(rg --context-§)}",
        r#"echo "${X:-$(rg --context-§)}""#,
        "echo <(rg --context-§)",
        "echo (rg --context-§)",
        "echo $(rg --context-§(echo hi))",
        "(list $(rg --context-§))",
    ] {
        let cursor = marked.find('§').unwrap();
        assert_eq!(
            completion_scope(&marked.replace('§', ""), cursor),
            CompletionScope::Opaque,
            "{marked}",
        );
    }
}

#[test]
fn shared_scan_matches_tokenizing_only_the_active_segment() {
    for input in [
        "",
        "echo あ  >出力",
        "echo 'a|b' \"foo",
        "echo a\\\n b # comment",
        "echo $(a && b) | git --file=名",
        "a && b\r\nc || echo d",
        "| git status",
        " \\\n|\\\n git status",
        "echo x |: select field",
    ] {
        for cursor in 0..=input.len() {
            let (segment, spans) = segment_with_words(input, cursor);
            assert_eq!(spans, words(&input[segment.range]), "{input:?} at {cursor}");
        }
    }
}
