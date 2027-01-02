---
name: doge-shell-completion-spec
description: Use when adding or editing doge-shell command completion JSON, a dynamic completion provider, comp-gen output, 補完定義, 補完 JSON, or provider 追加. Covers the completions/ schema, the provider registration path, and the smallest validation.
---

# Doge Shell Completion Spec

定義は `completions/<command>.json` の1か所。`dsh/src/completion/json_loader.rs` が埋め込む。

- [schema.md](references/schema.md) の該当節と近い定義1件を手本にする。コード検索では `rg --glob '!completions/**'` で定義群を除外する。
- JSON 編集中は `python3 scripts/agent-fast-check.py --path completions/<command>.json` で構造・ファイル名・未知の provider を確認できる。実行時は provider の誤字でも候補0件になり得る。
- JSON だけなら `python3 scripts/cargo-test-summary.py -p doge-shell --lib completion::json_loader`。provider 追加は [add-dynamic-provider.md](references/add-dynamic-provider.md) に従い、loader を含む `-p doge-shell --lib completion` と `-p dsh-types` を実行し、実際の候補も検証する。
- 端末で確かめるなら release を作り直す。JSON の**新規追加**だけでは rust-embed が再ビルドを検知しないので、先に `touch dsh/src/completion/json_loader.rs`。
