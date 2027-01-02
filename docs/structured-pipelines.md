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

Column lookup tries exact spelling first, then ignores ASCII case.
A misspelling reports the available names.
Prefix a sort column with `-` for descending order.

| Operation | Pipeline syntax | Lisp functions |
| --- | --- | --- |
| View rows | `head`, `tail` | `table-display`, `table-head`, `table-tail` |
| Filter | `where` with `is`, `contains`, `>`, `>=`, `<`, `<=`, `==`, `!=` | `table-where-eq`, `table-where-ne`, `table-where-contains`, `table-where-cmp` |
| Arrange | `distinct`, `sort`, `select`, `rename` | `table-distinct`, `table-order-by`, `table-select`, `table-rename` |
| Count and group | `count`, `group-by`, `count-by` | `table-count`, `table-group-by`, `table-count-by` |
| Aggregate | `sum`, `avg`, `min`, `max` | `table-sum`, `table-avg`, `table-min`, `table-max` |

`group-by` lists groups in first-seen order. `count-by` orders them by
decreasing frequency and keeps first-seen order for ties. Both return the
key and an integer column named `count`. If the key is spelled exactly
`count`, the frequency column becomes `count_`.

Use `table-to-ai-context` to format a table for a language model.

## Pick values interactively

End a structured pipeline with `pick COLUMN [--query TEXT] [--multi]`.
Search across all fields of each row. Enter prints just the selected column,
one value per line. With `--multi`, press Tab to mark rows before Enter.
Esc or an empty result prints nothing.

```sh
ps aux |: pick pid --query cargo
docker ps |: pick names --multi
docker images |: pick image_id
ls -l |: sort -size | pick name
cat tasks.json |: from-json | pick title --query "release notes"
```

`pick` requires an interactive foreground shell. It skips missing or
non-scalar values and rows with control characters. Use `|>` after the
stage to save the selected values for `out`. To put a value directly in
a draft, see [Key Bindings](usage.md#key-bindings).

## Complete column names with Tab

Tab completes the left side of `where`, a `sort` column (including after `-`),
a column in `select`, or the first argument of `pick`, `rename`, `distinct`, `group-by`
and `count-by`. It uses cached text schemas without running the
command. Esc cancels the chooser without changing the input.

- `where`, `sort`, `head`, `tail` and `distinct` keep the available columns.
  A pipe inside a quoted value such as `where command contains "a|b"` stays in the value.
- `select` keeps the requested columns in order, including their type hints.
  In `ls -l |: select name size | sort -si`, Tab completes `-size`.
  In `ps aux |: select pid user | sort c`, Tab cannot suggest `cpu`.
- `rename` keeps the column type. In `ps aux |: rename cpu usage | sort -us`,
  Tab offers `user` and `usage`. Choose `usage` to insert `-usage`.
- After `group-by` or `count-by`, Tab offers just the key and the frequency
  column. Try `ps aux |: rename user count | count-by count | sort -count_`.

An empty, incomplete or unsupported earlier stage, a scalar result, or
ambiguous names such as `Count` and `count` stop completion.
Tab offers neither the original columns nor file paths in that case.

## Read JSON, CSV and JSON Lines

Use one reader immediately after the first `|:`. It reads the command's
stdout as UTF-8, skipping automatic output schemas and their extra arguments.
Tab never runs the command to discover column names.

```sh
cat data.json |: from-json | select name | to-json
cat users.csv |: from-csv | where age >= 18 | sort -age
go test -json ./... |: from-jsonl | where Action is fail | select Package Test | to-json
```

- `from-json` accepts the same shapes as `json-parse`, including a single
  object and arrays of objects or primitive values.
- `from-csv` uses the first record as headers and the same numeric conversion
  as `csv-parse`. Duplicate headers and inconsistent row lengths fail.
- `from-jsonl` skips blank lines and requires one JSON object per remaining
  line. Missing fields stay absent, as in a JSON array of objects.

Explicit readers require the foreground shell. Background jobs, subshells
and substitutions reject them before launching the producer.

Explicit readers accept up to 8 MiB of stdout. Invalid or oversized input
fails without printing the input or partial results. JSON Lines errors
report the physical line number. The producer's stderr stays separate.
If the producer exits nonzero with valid data, dogesh still prints the
transformed result and preserves that exit status. An empty JSON Lines
stream is an empty table, so `from-jsonl | count` prints `0`. A trailing
`|>` records only the successfully transformed output.

### Lisp equivalents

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
