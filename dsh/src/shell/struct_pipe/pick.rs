//! Interactive terminal stage. Keep query text and selected values out of Lisp source.
use super::{stage_segments, tokenize};
use crate::lisp::Value;
use crate::utils::skim::{Choice, choose};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Pick {
    Column {
        column: String,
        query: String,
        multi: bool,
    },
    // Keep the stage on the job even on a usage error. This preserves the
    // reader, the producer's status and the guard in isolated evaluators.
    Invalid,
}

impl Pick {
    pub(crate) const FOREGROUND: &str = "pick requires an interactive foreground shell";

    /// Strip a final unquoted pick, leaving the original DSL prefix intact.
    pub(crate) fn split(expr: &str) -> (&str, Option<Self>) {
        let (stages, balanced) = stage_segments(expr);
        let mut offset = 0;
        for (i, stage) in stages.iter().enumerate() {
            if stage
                .split_whitespace()
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("pick"))
            {
                let pick = if balanced && i + 1 == stages.len() && (i == 0 || offset > 1) {
                    Self::parse(stage).unwrap_or(Self::Invalid)
                } else {
                    Self::Invalid
                };
                return (
                    expr[..offset].strip_suffix('|').unwrap_or(&expr[..offset]),
                    Some(pick),
                );
            }
            offset += stage.len() + 1;
        }
        (expr, None)
    }

    fn parse(stage: &str) -> Option<Self> {
        let mut args = tokenize(stage).ok()?.into_iter().skip(1);
        let column = args.next()?;
        if column.text.is_empty() || (!column.quoted && column.text.starts_with("--")) {
            return None;
        }
        let mut query = None;
        let mut multi = false;
        while let Some(arg) = args.next() {
            match arg.text.as_str() {
                "--multi" if !arg.quoted && !multi => multi = true,
                "--query" if !arg.quoted && query.is_none() => {
                    let value = args
                        .next()
                        .filter(|t| t.quoted || !t.text.starts_with("--"))?;
                    query = Some(value.text);
                }
                _ => return None,
            }
        }
        Some(Self::Column {
            column: column.text,
            query: query.unwrap_or_default(),
            multi,
        })
    }

    pub(crate) fn run(
        &self,
        value: Value,
        foreground: bool,
        schema: Option<&dsh_types::output_schema::OutputSpec>,
    ) -> Result<Value, String> {
        use std::io::IsTerminal;
        let Self::Column {
            column,
            query,
            multi,
        } = self
        else {
            return Err(
                "pick must be the last stage. Usage: pick COLUMN [--query TEXT] [--multi]".into(),
            );
        };
        if !foreground
            || !crate::terminal::terminal_control_enabled()
            || !std::io::stdin().is_terminal()
        {
            return Err(Self::FOREGROUND.into());
        }
        let Value::Table(table) = value else {
            return Err("pick requires a table (try from-json, from-jsonl or from-csv)".into());
        };
        let table = table.borrow();
        if table.rows.is_empty() && table.columns.is_empty() {
            return Ok(Value::NIL);
        }
        let column = table
            .resolve_column(column)
            // Docker JSON uses ID for both text-schema ID columns.
            .or_else(|| {
                let text = schema?.text.as_ref()?;
                let name = column.to_ascii_lowercase();
                if matches!(name.as_str(), "image_id" | "container_id")
                    && text.columns.iter().any(|c| c.name == name)
                {
                    table.resolve_column("ID")
                } else {
                    None
                }
            })
            .ok_or_else(|| format!("pick: unknown column '{}'", column.escape_debug()))?;
        let rows = table.rows.iter().filter_map(|row| {
            let value = row.get(column)?;
            match value {
                Value::String(_) | Value::Int(_) | Value::Float(_) | Value::True | Value::False => {
                    Some(Choice {
                        label: row.to_string(),
                        value: value.to_string(),
                    })
                }
                _ => None,
            }
        });
        let values = choose(rows, query, *multi).map_err(|e| e.to_string())?;
        Ok(if values.is_empty() {
            Value::NIL
        } else {
            Value::String(values.join("\n"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_only_splits_on_unquoted_stage_separators() {
        let (prefix, pick) = Pick::split("where name is 'a|b' | pick ID --multi --query 'c|d e'");
        assert_eq!(prefix.trim(), "where name is 'a|b'");
        assert_eq!(
            pick.unwrap(),
            Pick::Column {
                column: "ID".into(),
                query: "c|d e".into(),
                multi: true
            }
        );
        assert!(Pick::split("where name is 'pick pid'").1.is_none());
    }

    #[test]
    fn pick_rejects_invalid_options_and_nonterminal_use() {
        for input in [
            "pick",
            "pick --multi",
            "pick id --query",
            "pick id --query --multi",
            "pick id --multi --multi",
            "pick id --bad",
            "pick id | count",
            "pick id |",
            "pick id |pick id",
        ] {
            assert!(Pick::split(input).1 == Some(Pick::Invalid), "{input}");
        }
    }
}
