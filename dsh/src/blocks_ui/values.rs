//! Extract individual values from a captured stream. Never evaluate the producer.
use super::model::OutputStream;
use dsh_types::command_block::CommandBlock;
use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashSet};

const MAX_ITEMS: usize = 4096;
const MAX_VALUE: usize = 1024;

pub(super) struct Item {
    pub label: String,
    pub value: String,
}

pub(crate) struct Draft {
    text: String,
    byte: usize,
    aliases: HashSet<String>,
}

impl Draft {
    pub fn new(text: String, cursor: usize, aliases: HashSet<String>) -> Self {
        let byte = text
            .char_indices()
            .nth(cursor)
            .map_or(text.len(), |(i, _)| i);
        Self {
            text,
            byte,
            aliases,
        }
    }

    /// A sentinel must form a whole argument of a top-level command. In
    /// particular, never splice into a quote, redirect, comment or substitution.
    pub fn accepts_argument(&self) -> bool {
        let (before, after) = self.text.split_at(self.byte);
        if !before.ends_with([' ', '\t'])
            || !(after.is_empty() || after.starts_with([' ', '\t', '\n']))
            || !matches!(crate::repl::ai_watch::parse_ai_watch(&self.text), Ok(None))
        {
            return false;
        }
        crate::shell::parse::accepts_argument(before, after, &self.aliases)
    }

    pub fn preview(&self, word: &str, width: u16) -> (String, String) {
        let (before, after) = self.text.split_at(self.byte);
        // Leave room for the inserted argument even with a long draft.
        let limit = usize::from(width.saturating_sub(10)) / 4;
        let start = before
            .char_indices()
            .rev()
            .nth(limit)
            .map_or(0, |(i, c)| i + c.len_utf8());
        let prefix = if start > 0 { "…" } else { "" };
        let before = &before[start..];
        let single_line = |text: &str| {
            text.replace(['\r', '\n', '\t'], " ")
                .chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
        };
        let before = single_line(before);
        let after = single_line(after);
        (
            format!("Draft:   {prefix}{before}▏{after}"),
            format!("Preview: {prefix}{before}{word}▏{after}"),
        )
    }
}

pub(crate) fn clean(s: &str) -> bool {
    !s.chars().any(|c| {
        c.is_control()
            || matches!(c, '\u{fffd}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn add(items: &mut Vec<Item>, label: &str, text: &str) {
    if items.len() < MAX_ITEMS && text.len() <= MAX_VALUE && clean(text) {
        items.push(Item {
            label: label.into(),
            value: text.into(),
        });
    }
}

// A regular JSON map silently keeps only the last of two identical keys.
// Check the decoded keys before offering any field from the stream.
struct UniqueObject;

impl<'de> Visitor<'de> for UniqueObject {
    type Value = BTreeMap<String, &'de RawValue>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an object with unique keys")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut object = BTreeMap::new();
        while let Some((key, value)) = map.next_entry()? {
            if object.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate JSON key"));
            }
        }
        Ok(object)
    }
}

pub(super) fn object(raw: &str) -> serde_json::Result<BTreeMap<String, &RawValue>> {
    let mut parser = serde_json::Deserializer::from_str(raw);
    let map = parser.deserialize_map(UniqueObject)?;
    parser.end()?;
    Ok(map)
}

// Keep number tokens verbatim. Converting IDs through f64 can silently change
// the selected value, even for valid integer JSON.
fn fields(items: &mut Vec<Item>, path: &str, value: &RawValue) -> serde_json::Result<()> {
    // Limit insertion candidates in add(), but validate every object. If
    // nesting exceeds our traversal budget, decline the whole stream.
    if path.len() > 160 {
        return Err(de::Error::custom("JSON path too long"));
    }
    let raw = value.get();
    match raw.as_bytes()[0] {
        b'{' => {
            for (key, v) in object(raw)? {
                if key.len() > 100 || !clean(&key) {
                    return Err(de::Error::custom("unsupported JSON key"));
                }
                fields(items, &format!("{path}.{key}"), v)?;
            }
        }
        b'[' => {
            let rows: Vec<&RawValue> = serde_json::from_str(raw)?;
            for (i, v) in rows.into_iter().enumerate() {
                fields(items, &format!("{path}[{i}]"), v)?;
            }
        }
        b'"' => add(items, path, &serde_json::from_str::<String>(raw)?),
        b'n' => {}
        _ => add(items, path, raw),
    }
    Ok(())
}

fn collect_stream(items: &mut Vec<Item>, name: &str, raw: &str) {
    if raw.lines().any(|s| s == "... (truncated)") || raw.contains('\u{fffd}') {
        return;
    }
    if raw.trim_start().starts_with(['{', '[']) {
        // Validate the complete document or all JSONL rows before returning any values.
        if raw.len() > 256 * 1024 {
            return;
        }
        let start = items.len();
        if let Ok(value) = serde_json::from_str::<&RawValue>(raw) {
            if fields(items, name, value).is_err() {
                items.truncate(start);
            }
            return;
        }
        for (i, line) in raw
            .lines()
            .enumerate()
            .filter(|(_, s)| !s.trim().is_empty())
        {
            if !line.trim_start().starts_with('{')
                || serde_json::from_str::<&RawValue>(line)
                    .and_then(|v| fields(items, &format!("{name}:{}", i + 1), v))
                    .is_err()
            {
                items.truncate(start);
                return;
            }
        }
        return;
    }
    for (i, line) in raw.lines().enumerate() {
        if items.len() >= MAX_ITEMS {
            break;
        }
        if line.trim().is_empty() || line.len() > MAX_VALUE || !clean(line) {
            continue;
        }
        let label = format!("{name}:{}", i + 1);
        add(items, &label, line);
        if line.split_whitespace().nth(1).is_some() {
            for (n, word) in line.split_whitespace().enumerate() {
                add(items, &format!("{label} #{}", n + 1), word);
            }
        }
    }
}

pub(super) fn collect(block: &CommandBlock, stream: OutputStream) -> Vec<Item> {
    let mut items = Vec::new();
    if stream != OutputStream::Stderr {
        collect_stream(&mut items, "stdout", &block.stdout);
    }
    if stream != OutputStream::Stdout {
        collect_stream(&mut items, "stderr", &block.stderr);
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_empty_argument_slots_in_real_commands() {
        for text in ["echo ", "git log | grep ", "echo 名  後", "echo x; cat "] {
            let n = if text.contains("  ") {
                7
            } else {
                text.chars().count()
            };
            assert!(
                Draft::new(text.into(), n, HashSet::new()).accepts_argument(),
                "{text}"
            );
        }
        for text in [
            "",
            "   ",
            "echo",
            "echo \\ ",
            "echo ' ",
            "echo # ",
            "echo > ",
            "echo $(echo ",
            "echo | ",
            "! hi ",
            "a=1 ",
        ] {
            assert!(
                !Draft::new(text.into(), text.chars().count(), HashSet::new()).accepts_argument(),
                "{text}"
            );
        }
    }

    #[test]
    fn continued_commands_and_redirects_are_not_arguments() {
        for text in [
            "echo ok | \\\n ",
            "echo > \\\n ",
            "command -- ",
            "nopty ",
            "nopty command -- ",
            "$UNSET ",
            "ai-watch -- ",
        ] {
            assert!(
                !Draft::new(text.into(), text.chars().count(), HashSet::new()).accepts_argument(),
                "{text:?}"
            );
        }
        for text in [
            "echo \\\n ",
            "command -- printf ",
            "nopty command echo ",
            "echo $HOME ",
        ] {
            assert!(
                Draft::new(text.into(), text.chars().count(), HashSet::new()).accepts_argument(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn never_insert_inside_ai_queries() {
        for text in [
            "echo ok |! summarize ",
            "echo ok |? select ",
            "?? generate ",
        ] {
            assert!(
                !Draft::new(text.into(), text.chars().count(), HashSet::new()).accepts_argument(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn duplicate_keys_past_the_candidate_limit_still_disqualify_the_stream() {
        let rows = "{\"id\":1}\n".repeat(MAX_ITEMS) + r#"{"id":2,"id":3}"#;
        let deep = format!(r#"{{"id":1,"{}":{{"k":2,"k":3}}}}"#, "x".repeat(110));
        for raw in [rows, deep] {
            let mut items = Vec::new();
            collect_stream(&mut items, "stdout", &raw);
            assert!(items.is_empty());
        }
    }

    #[test]
    fn numeric_ids_never_round_trip_through_floats() {
        let mut items = Vec::new();
        collect_stream(
            &mut items,
            "stdout",
            r#"{"id":18446744073709551617,"price":1.2300}"#,
        );
        assert_eq!(items[0].value, "18446744073709551617");
        assert_eq!(items[1].value, "1.2300");
    }

    #[test]
    fn text_json_and_complete_jsonl_keep_values_literal() {
        let mut values = Vec::new();
        collect_stream(&mut values, "stdout", "ID doge\r\n日本 語");
        collect_stream(&mut values, "stdout", r#"[{"path":"a b","n":3}]"#);
        collect_stream(&mut values, "stdout", "{\"id\":\"a\"}\n{\"id\":\"b\"}\n");
        assert_eq!(
            values.iter().map(|v| v.value.as_str()).collect::<Vec<_>>(),
            [
                "ID doge",
                "ID",
                "doge",
                "日本 語",
                "日本",
                "語",
                "3",
                "a b",
                "a",
                "b"
            ]
        );
        for invalid in [
            "... (truncated)\ntext",
            "{\"id\":1}\n{",
            r#"{"id":"one","id":"two"}"#,
            "{\"id\":1}\n{\"id\":2,\"id\":3}",
            r#"{"a":{"id":"one","\u0069d":"two"},"b":1}"#,
            "x\x1b[2J",
            r#"{"x":"a\nb"}"#,
            "a\u{fffd}",
        ] {
            let mut items = Vec::new();
            collect_stream(&mut items, "stdout", invalid);
            assert!(items.is_empty(), "{invalid}");
        }
    }
}
