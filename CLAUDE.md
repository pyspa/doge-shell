# CLAUDE.md

このファイルは Claude Code 用の薄いアダプタです。共通ルールは `AGENTS.md` を単一ソースとして import します。内容をここに複製しないこと。

@AGENTS.md

## Claude Code 固有の手順

- 非自明なリポジトリ作業では Skill `doge-shell-repo` から入り、AGENTS.md の router が返す domain Skill を canonical path（`docs/ai/skills/<name>/SKILL.md`）で直接読む。`.claude/skills` は core 3 件だけを公開しており、追加インストールは不要。
- rust-analyzer Code Intelligence が使える場合は definition/reference/symbol navigation を広いファイル読みより優先する。使えない場合は `rg` を使う。
- Bash の既定 timeout（120 秒）は初回ビルドや `-p doge-shell` 全体のテストに足りない。`timeout` を 600000 にするか `run_in_background` で実行し、完了を待つ間に同じコマンドを再実行しない。
- 編集のたびに PostToolUse hook（`scripts/claude-post-edit.sh`）が変更パスに応じた軽量 checker を実行する。失敗出力は修正対象として扱い、hook を無効化しない。
- コミットメッセージは英語の Conventional Commits（チャットは日本語）。
- 安全な read-only コマンドは `.claude/settings.json` で許可済み。破壊的操作・外部送信・commit/push はユーザーの明示指示があるまで行わない。
