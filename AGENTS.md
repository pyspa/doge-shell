# Agent Guide

日本語で応答する。既存のユーザー変更を保持し、Linux と macOS の両方をサポートする。

## 着手

- 変更箇所が明確な単純修正は対象へ直行。それ以外は `python3 scripts/agent-context.py --topic "<依頼>"` を使い、パスが分かれば `--path <path>`、再開時は `--changed` を加える。返された Skill と必要な節だけ読み、スコープや内容が変わるまで再利用する。`repo-general`・振り分け不能時は `docs/ai/skills/doge-shell-repo/references/task-map.md` を検索する。
- 編集前に完了条件・変更範囲・検証方法を決める。再開は目標が合う `.agent/TASK.md`、長期作業は `docs/ai/long-task-workflow.md` を使う。
- シンボル検索か `rg -l` で対象を絞り、`rg -n` で定義・利用者・テストを辿る。ルート README と1000行超のファイルは該当範囲だけ読む。crate 境界は `Cargo.toml`、ログは `DOGESH_LOG`。

## 実装と検証

- 不具合は最小再現で失敗を確認し、修正後に同じケースと隣接する正常系を検証する。構文・実行の仕様は `dsh/src/shell.pest` と `dsh/tests/spec/*.toml`。仕様変更は契約ケースから始める。
- 補完定義は completion-spec、job lifecycle は execution-semantics と該当 invariant に従う。製品 AI は `docs/design/ai/README.md`、OS 固有処理は `docs/ai/skills/doge-shell-repo/references/platform-support.md` を参照。AI・補完・環境・subprocess・wait・ShellProxy は既存の実装経路を使う。
- `docs/ai/skills/doge-shell-repo/references/test-scope.md` で挙動を通るテストと必須 checker を選ぶ。`python3 scripts/cargo-test-summary.py <cargo test の引数>` で実行し、件数・結果・未検証範囲を報告する（全文ログ不要、0件は失敗）。`dsh/` は `-p doge-shell`。段階的設計変更の最終確認・リリース前は `./scripts/check.sh`。
- 差分を見直し、生成・整形は必要箇所に限る。非テスト Rust は400行超で `//!` module doc、800行超で分割を検討する。
- 開発用 Skill の正本は `docs/ai/skills/`（常設は core 3件）。再発防止策は担当 Skill・invariant と routing 回帰ケースへ。ガイド・Skill・installer・アダプタ変更後は `scripts/check-ai-guidance.sh`。

## 独立レビューと完了条件

- 文書や軽微な修正を含むすべての変更で、検証後の独立レビューを必須とする。実装者の会話履歴を引き継がない新規セッションまたはサブエージェントに、元の依頼・対象差分全体・検証結果を渡し、`docs/ai/skills/doge-shell-review/SKILL.md` に沿ったレビューを依頼する。
- 実装者は指摘を一件ずつ精査し、妥当なものを修正する。対応しない指摘は理由を明示する。レビュー後に差分を更新するたびに、関連テストと必須 checker を再実行し、対応内容・最新の差分・検証結果を渡して再度独立レビューを受ける。
- 最新の差分が未レビュー、または重大な指摘（`critical`・`high`）が未解決なら完了扱いにしない。完了報告にはレビュー結果、指摘件数、対応内容、見送り理由、未解決事項を含める。

## コミットと PR

- author・committer・PR 作成者はすべて `mopemope`。コミット前にこの checkout の `.githooks/prepare-commit-msg` を有効にする（標準フック未使用なら `git config --local core.hooksPath .githooks`、既存フックがあればそこから呼ぶ）。
- PR は `scripts/agent-create-pr.sh BASE HEAD TITLE BODY_FILE [--draft]` で作る。名義を確認できなければ中止。別アカウント・コネクタ・Web UI での再試行やフック無効化は禁止。
