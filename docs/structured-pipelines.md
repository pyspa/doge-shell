# Structured pipelines

[← README](../README.md) · [Lisp table functions](lisp-functions.md#table--structured-data-functions)

Use `|:` to work with the rows of a command's output. This example sorts by
file size before selecting the columns and limiting the number of rows.

```sh
ls -l |: sort -size | select name size | head 5
```

Inside the structured stage, `|` separates table operations. You can also pass
a Lisp expression to `|:`. Both forms use the same table functions and bind the
input to `$_`. These commands select the same processes.

```sh
ps aux |: where cpu > 50
ps aux |: (table-where-cmp $_ "cpu" ">" 50)
```

## Filter and summarize rows

```sh
ps aux |: where cpu > 5 | sort -cpu | select pid user command | head 10
ps aux |: count-by user | head 5
ps aux |: sum cpu
docker ps |: where status contains Up
```

Column names are case-insensitive. A misspelling reports the available names.
Prefix a sort column with `-` for descending order.

| Operation | Pipeline syntax | Lisp functions |
| --- | --- | --- |
| View rows | `head`, `tail` | `table-display`, `table-head`, `table-tail` |
| Filter | `where` with `is`, `contains`, `>`, `>=`, `<`, `<=`, `==`, `!=` | `table-where-eq`, `table-where-ne`, `table-where-contains`, `table-where-cmp` |
| Arrange | `distinct`, `sort`, `select`, `rename` | `table-distinct`, `table-order-by`, `table-select`, `table-rename` |
| Count and group | `count`, `group-by`, `count-by` | `table-count`, `table-group-by`, `table-count-by` |
| Aggregate | `sum`, `avg`, `min`, `max` | `table-sum`, `table-avg`, `table-min`, `table-max` |

Use `table-to-ai-context` to format a table for a language model.

## Complete column names with Tab

Tab completes the left side of `where`, a `sort` column (including after `-`),
or a column in `select`. It uses cached text schemas without running the
command. Esc cancels the chooser without changing the input.

- `where`, `sort`, `head` and `tail` keep the available columns. A pipe inside
  a quoted value such as `where command contains "a|b"` stays in the value.
- `select` keeps the requested columns in order, including their type hints.
  In `ls -l |: select name size | sort -si`, Tab completes `-size`.
  In `ps aux |: select pid user | sort c`, Tab cannot suggest `cpu`.

An empty, incomplete or unsupported earlier stage (including `rename`) or
an ambiguous column stops completion. Tab offers neither the original
columns nor file paths in that case.

## JSON and CSV

Parse text with `json-parse` or `csv-parse` and serialize it with
`json-stringify` or `csv-stringify`. With an `age` column in `users.csv`, the
second command lists adults from oldest to youngest. The last command prints
all rows as JSON.

```sh
cat data.json |: (table-display (json-parse $_))
cat users.csv |: (table-order-by (table-where-cmp (csv-parse $_) "age" ">=" 18) "age" :desc)
cat users.csv |: (json-stringify (csv-parse $_))
```

## Output schemas

[Embedded schemas](../output-schemas/) tell dogesh how to read `ps`, `ls -l`,
`df`, `free`, `docker ps`, `docker images`, `git log`, `git status`, and
`kubectl get`. For example, CPU percentages are numeric and human-readable
sizes become bytes. Unsuffixed `df` and `free` columns keep their original units
in names such as `avail_1k` and `total_kib`.

Some schemas request machine-readable output, such as `--format '{{json .}}'`
for `docker ps` or `-o json` for `kubectl get`. The original text is in `$RAW`.
When no schema matches or parsing fails, `$_` holds the text. To parse an
existing string explicitly, use `(output-parse "ps aux" text)`.

Place overrides in `~/.config/dogesh/output-schemas/` using the
[schema format](../command-output-schema.json). `output-gen` runs the
command, asks the configured AI provider for a schema based on the sample,
and verifies it against that sample before saving. Use `--check` to verify an
existing schema without an AI call, or `--audit` to check the schema files.

```sh
output-gen systemctl list-units
output-gen --check systemctl list-units
output-gen --audit
```
