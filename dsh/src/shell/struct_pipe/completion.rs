//! Infer the input columns of the stage at the cursor without evaluating the DSL.
use super::{is_numeric_literal, split_stages, tokenize};
use crate::lisp::Table;
use dsh_types::output_schema::{ColumnSpec, ColumnType};

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

pub(crate) fn column_context<'s>(
    prefix: &'s str,
    columns: &[ColumnSpec],
) -> Option<(&'s str, Vec<ColumnSpec>)> {
    let stages = split_stages(prefix).ok()?;
    let (&current, completed) = stages.split_last()?;
    let mut available = columns.to_vec();
    // Table lookup also accepts ASCII case variants. Never choose between them.
    if columns.iter().enumerate().any(|(i, col)| {
        columns[..i]
            .iter()
            .any(|other| other.name.eq_ignore_ascii_case(&col.name))
    }) {
        return None;
    }
    for stage in completed {
        let tokens = tokenize(stage).ok()?;
        let (keyword, args) = tokens.split_first()?;
        if keyword.quoted {
            return None;
        }
        let resolve = |name: &str| {
            available
                .iter()
                .position(|col| col.name.eq_ignore_ascii_case(name))
        };
        match (keyword.text.to_ascii_lowercase().as_str(), args) {
            ("where", [column, op, value]) if !column.quoted && !op.quoted => {
                resolve(&column.text)?;
                if value.text.contains('"') {
                    return None;
                }
                match op.text.to_ascii_lowercase().as_str() {
                    ">" | ">=" | "<" | "<=" if !value.quoted && is_numeric_literal(&value.text) => {
                    }
                    "=" | "==" | "!=" | "is" | "contains" => {}
                    _ => return None,
                }
            }
            ("sort", [column]) if !column.quoted => {
                resolve(column.text.strip_prefix('-').unwrap_or(&column.text))?;
            }
            ("distinct", [column]) if !column.quoted => {
                resolve(&column.text)?;
            }
            ("rename", [old, new]) if !old.quoted && !new.quoted && valid_name(&new.text) => {
                let index = resolve(&old.text)?;
                if resolve(&new.text).is_some_and(|other| other != index) {
                    return None;
                }
                available[index].name.clone_from(&new.text);
            }
            ("group-by" | "count-by", [column]) if !column.quoted => {
                let key = &available[resolve(&column.text)?];
                let name = Table::count_column_name(&key.name);
                // A key like "Count" produces ["Count", "count"] at runtime.
                if key.name.eq_ignore_ascii_case(name) {
                    return None;
                }
                available = vec![
                    key.clone(),
                    ColumnSpec {
                        name: name.into(),
                        header: None,
                        column_type: ColumnType::Int,
                        rest: false,
                    },
                ];
            }
            ("head" | "tail", []) => {}
            ("head" | "tail", [count]) if !count.quoted => {
                count.text.parse::<usize>().ok()?;
            }
            ("select", [_, ..]) => {
                let mut selected = Vec::new();
                for arg in args {
                    let col = &available[resolve(&arg.text)?];
                    if arg.quoted || selected.contains(col) {
                        return None;
                    }
                    selected.push(col.clone());
                }
                available = selected;
            }
            _ => return None,
        }
    }
    Some((current, available))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str) -> ColumnSpec {
        ColumnSpec {
            name: name.into(),
            header: None,
            column_type: Default::default(),
            rest: false,
        }
    }

    #[test]
    fn quoted_pipes_and_chained_projections() {
        let cols = [column("pid"), column("cpu"), column("user")];
        let (current, available) = column_context(
            r#"where user is "a|'b" | select user CPU | where cpu >= -0.5 | select cpu | sort "#,
            &cols,
        )
        .unwrap();
        assert_eq!(current, " sort ");
        assert_eq!(available, cols[1..2]);
    }

    #[test]
    fn uncertain_inputs_have_no_context() {
        for stage in [
            "",
            "head -1",
            "tail 1 2",
            "where cpu > '5'",
            "where cpu ?",
            "where cpu >",
            "where cpu is 'a|b",
            "where missing is x",
            "sort -",
            "sort cpu pid",
            "select",
            "select CPU cpu",
            "select pid | sort cpu",
            "rename cpu",
            "rename cpu pid",
            "rename cpu PID",
            "rename missing usage",
            "rename cpu usage extra",
            "distinct cpu pid",
            "group-by",
            "count-by missing",
            "sum cpu",
            "to-json",
            "count",
            "unknown",
        ] {
            assert!(
                column_context(
                    &format!("{stage} | sort cp"),
                    &[column("cpu"), column("pid")]
                )
                .is_none(),
                "{stage}"
            );
        }
        assert!(column_context("head | sort c", &[column("CPU"), column("cpu")]).is_none());
    }
}
