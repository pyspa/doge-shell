# Completion JSON Schema

正典は `command-completion-schema.json`（全文は読まない）。ここは定義を書くための形と、実際に間違えた所だけを置く。JSON 定義と provider 登録のルールはここと [add-dynamic-provider.md](add-dynamic-provider.md) が正典で、補完エンジン側の不変条件は `invariants/completion.md` にある。

## 骨格

```json
{
  "command": "tool",
  "description": "One-line summary",
  "global_options": [
    {"short": "-h", "long": "--help", "description": "Show help"},
    {"short": "-o", "long": "--output", "description": "Output file",
     "takes_value": true, "value_type": {"type": "File", "data": {"extensions": null}}}
  ],
  "subcommands": [
    {"name": "switch", "aliases": ["sw"], "description": "Switch branch",
     "options": [{"long": "--color", "description": "When to color", "takes_value": true, "value_attached_only": true,
                  "value_type": {"type": "Choice", "data": ["auto", "always", "never"]}}],
     "arguments": [{"name": "branch", "type": {"type": "Dynamic", "data": {"provider": "git.branch"}}}],
     "subcommands": []}
  ],
  "arguments": [{"name": "path", "multiple": true, "type": {"type": "File", "data": {"extensions": null}}}]
}
```

- トップレベル: `command`（唯一の必須）/ `description` / `global_options` / `subcommands` / `arguments` / `short_option_clusters`。`options` は `global_options` の旧名で loader が merge する。新規は `global_options` を使う。
- subcommand: `name`（必須）/ `aliases` / `description` / `options` / `arguments` / `subcommands`（同じ形で再帰）。
- option: `short` / `long` / `description` / `takes_value` / `value_type` / `argument` / `value_attached_only` / `inherit` / `multiple` / `required`。
- argument: `name`（必須）/ `description` / `type` / `multiple` / `stop_after` / `required`。

## トップレベル
- `command` は**ファイル名の stem と一致**していなければテストが落ちる（`completions/git.json` なら `"command": "git"`）。
- 短いオプションをまとめられるコマンドでは `"short_option_clusters": true` を指定すると、入力中のフラグに次の一文字を追加する候補が出る。GNU 版と BSD 版で異なるフラグがある場合は、両方で使える文字を `"short_option_clusters": "bcdfns"` のように列挙する。既定値は false。

## option
- 宣言した階層だけで受け取るオプションには `inherit: false` を指定する。親サブコマンドから子にも候補を引き継ぐ場合は `inherit: true` を指定する。省略した既存定義ではトップレベルのオプションと選択中のサブコマンドのオプションを候補にする。
- `short` は `-` 1 個で始まる（`-v`, `-f <FILE>`）。`long` は `-` か `+` で始まる（`--verbose`, `-Xmx`, `+short`）。裸の `-` / `--` は不可。
- 値を取るなら `takes_value: true` と `value_type` をセットで書く。`takes_value` / `value_type` / `argument` のどれか 1 つでもあれば値を取る扱いになり、型は `argument.type` が `value_type` より優先される。
- `--color[=WHEN]` のように値を省略でき、次の単語を消費しないものは `value_attached_only: true` も指定する。
- 繰り返し指定できるoptionは `multiple: true`。省略時はfalseで、使用済みならshort/longの両表記を候補から除外する。ただしglobal/subcommand間で名前が衝突する場合は別名まで除外しない。argumentの `multiple` とは別の指定。

## argument
- `type` キーで型を書く（Rust 側のフィールド名は `arg_type` だが JSON では `type`）。
- `arguments[i]` は subcommand 解決後の i 番目の位置引数に対応する。ファイルなどを複数取る場合は最後の要素に `"multiple": true` を付けると、後続の位置でも同じ定義を使う。
- 位置引数の上限が確定している場合は、繰り返さない最後の引数に `"stop_after": true` を付ける（例は `cd`）。上限を超える位置でファイル補完などを抑制し、オプションやリダイレクト先の補完は維持する。部分的な定義では省略して既定の補完を残す。

## 型（ArgumentType）
`#[serde(tag = "type", content = "data")]` なので、`data` の形は variant ごとに違う。

- data 不要: `{"type":"String"}` / `Directory` / `Number` / `Command` / `Environment` / `Url` / `Regex` / `Process` / `CommandWithArgs` / `User` / `Group` / `Signal` / `Interface`
- `{"type":"File","data":{"extensions":[".rs",".toml"]}}`（`extensions` は null 可）
- `{"type":"Choice","data":["a","b"]}` — **data は文字列の配列**。`{"choices":[...]}` のようにオブジェクトで包むと `invalid type: map, expected a sequence` で定義ごと無効になる（実際に、今は削除済みの旧 `sched.json` で起きた）
- `{"type":"Dynamic","data":{"provider":"git.branch","scope":"project"}}` — `scope` は任意で、値は provider 固有の文字列（タスクランナー名や Kubernetes リソース名など）。同じ provider の既存定義に合わせる。
- `Script` は**組み込み定義では使用禁止**（テストが落ちる）。ユーザー生成の定義専用。

## provider
- `data.provider` は `dsh-types/src/completion.rs` の `DYNAMIC_COMPLETION_PROVIDERS` に載っている文字列だけ。一覧は `comp-gen --list-dynamic-providers` で出る。
- loader は `provider` をただの文字列として通すので、未知の名前は実行時にエラーにならず候補が静かに 0 件になる。`completion::json_loader` のテスト `embedded_completion_definitions_are_valid` が唯一の防波堤なので、このテストを弱めない。
- 新しい provider を足すときは [add-dynamic-provider.md](add-dynamic-provider.md) に従う。
