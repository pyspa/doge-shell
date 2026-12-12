# Test Scope

検証コマンド選択の正典。router・Skill・task-map にある検証コマンドは候補で、範囲と完了条件はここで決める。

## 選び方

- 文書・Skill・routingだけの変更は「変更パスごとの必須checker」の該当行へ進む。Rustのビルドは不要。
- 編集中は必要に応じて `python3 scripts/agent-fast-check.py --path <path>` で対象の軽量チェックをまとめて実行できる（複数指定可、成功時は無出力）。hookで実行済みなら重ねて実行しない。完了時は下表の残りと挙動テストも確認する。
- 局所的なRust変更は関連する `--lib <filter>` または `--test <target>` から始める。完了時は変更した公開挙動を証明するテストと下表の該当checkerを通す。局所変更でそれが満たされればpackage全体への拡張は不要。状態共有・複数モジュールに影響する変更、影響範囲が絞れない変更はpackage全体を実行する。
- 構文・executionはcontract、PTYは実端末、OS分岐はLinux/macOSの確認も必要。unit testや静的checkerだけで代用しない。実行できなければ未検証範囲を報告する。
- 複数crateを触る場合もまず関係するpackageを選び、workspace全体は横断的な変更・最終設計検証・リリースに使う。成功済みの同じ検証を、変更や新しい懸念なしに繰り返さない。

## 実行と結果の読み方

- `python3 scripts/cargo-test-summary.py <cargo test の引数>` で実行する（例: `python3 scripts/cargo-test-summary.py -p doge-shell --lib completion::json_loader`）。全文ログは `target/agent-logs/` に残り、出力は件数・テストを実行したバイナリ・失敗の抜粋だけになる。0件実行は exit 3 で、検証済みにしない。既存ログは `--parse <log>` で要約できる。
- `cargo test` を直接使うときはログをファイルへ保存し、終了コードと `test result:` 行・失敗部分だけを読む。`head` や `tee` の成功をテスト成功と取り違えない。成功終了でも0件なら検証済みにしない（`-- --list` で名前を確認する）。
- 初回ビルドや `-p doge-shell` 全体は数分かかる。テストが必要なら直接実行し、ビルド中に同じコマンドを再実行しない。
- clippyはCIと同じく `--all-targets` を付け、`--message-format short` で1診断1行にする: `cargo clippy -p <package> --all-targets --message-format short -- -D warnings`。

## package

`dsh/` ディレクトリのCargo package名は `doge-shell`。Never use `cargo test -p dsh`（存在しないpackageを指す）。

- `doge-shell`: parser, repl, completion, prompt, shell behavior
  - 局所: `cargo test -p doge-shell --lib <filter>`
  - 構文・実行の契約（`dsh/tests/spec/*.toml`）を変えたら `--test shell_contract`
  - `completions/*.json` だけなら `--lib completion::json_loader`
- `dsh-builtin`: builtin, chat, MCP, runtime skill loading
  - `footprint`: prompt footprint profiler（`doctor ai --prompt-size`。`budget.json` の上限更新時は `prompt_footprint_report_canonical_values_for_baselining -- --nocapture` で再測定）
  - `doctor`: doctor text/JSON レポート
- `dsh-openai`: OpenAI-compatible client, config loading（`usage`: token usage と cache 計算）
- `dsh-types`: shared types, especially MCP/project/output data shapes and `DYNAMIC_COMPLETION_PROVIDERS`
- `dsh-frecency`: frecency scoring or store
- workspace: `cargo test` は横断的な変更だけ。広いコンパイル確認だけなら `cargo check --workspace`

## 変更パスごとの必須checker

| 変更 | 実行するもの |
|---|---|
| `.rs` 全般 | `cargo fmt --all -- --check`、触ったpackageごとのclippy（上記）、`scripts/check-portability.py`、`scripts/check-runtime-authority.py`、`scripts/check-file-budget.py` |
| `target_os` arm、OS固有のソース（`/proc`、`/etc/passwd`、`sysctl`）、テスト内の絶対コマンドパス、`.cargo/config.toml` | `scripts/check-portability.py`（clippyはホストのarmしか見ない） |
| `dsh/src/process/`、`dsh/src/proxy/builtin/jobs/`、`dsh/src/shell/{job,job_exit}.rs`、`dsh/src/shell/process_substitution/` | `scripts/check-execution-authority.py`、`cargo test -p doge-shell --test shell_contract` と `--test resource_contract` |
| `ShellProxy` / capability trait | `scripts/check-shell-proxy-capabilities.py`、`cargo test -p dsh-builtin` |
| subprocessをspawnする変更 | `scripts/check-runtime-authority.py`（`dsh-types/src/process_runtime.rs` のsnapshot経由か、理由付きallowlist） |
| `AGENTS.md`、`CLAUDE.md`、`docs/ai/`、Skill、`.claude/`、runtime skill installer | `scripts/check-ai-guidance.sh`（routing evalを含む）、常設ガイド・公開Skill変更は `python3 scripts/check-agent-context-budget.py`、パス参照を変えたら `scripts/check-file-budget.py` |
| `docs/ai/agent-routing.json`、`docs/ai/evals/`、`scripts/agent_routing.py`、`scripts/agent-context.py`、routingに効くSkill metadata | 上に加えて `python3 scripts/check-agent-eval-fixtures.py`。mutation/task自体を変えたら `--case <case-id> --smoke` も。全guidance変更で毎回全smokeは要求しない |
| `scripts/cargo-test-summary.py` | `python3 scripts/test-cargo-test-summary.py` |
| Codex runtime profile | `scripts/install-runtime-skills.sh --dry-run --target codex --profile codex-core`、厳密なdrift検査は `--check-installed`（`--status` は表示だけで常に0終了） |
| workspace `Cargo.toml`、crate manifest、`README.md`、`LICENSE` | `scripts/check-project-consistency.py` |

`./target/release/dogesh -c "doctor validate --json"`（`doctor` はCLIサブコマンドではなくbuiltin。見るのは `git status --short` の未コミット分だけ）は、releaseバイナリがソースより新しいときだけ提案として使う。無い・古いときはこの表を正とする。段階的設計変更の最終確認・リリース前は `./scripts/check.sh`。

## CI layering

- PR/push CI (`.github/workflows/ci.yml`): deterministic workspace + execution contract tests only (`test`/`contract` on Linux+macOS; `lint`/`msrv` on Ubuntu). Do not move stress jobs back into `ci.yml`.
- develop push (`.github/workflows/stress.yml` `stress-develop`): lightweight Ubuntu execution stress (`--stress-count 2`). Not a PR merge gate.
- nightly/manual (same file: `stress-full`, `stress-resource-fd`, `stress-resource-repeated`): full Linux/macOS stress (fast x10, FD-budget x3, repeated substitution x5) against `develop`. Full stress is never a PR merge gate.

## 環境起因の失敗

- 権限・依存取得・端末制約による失敗は実装不具合と区別して報告する。テストを弱めて環境エラーを隠さない。
- 補完キャッシュやproject Skillのテストが一時ディレクトリで失敗したら、祖先の `.git` 等も確認する。`/tmp/.git` があるとproject rootの探索結果が変わる。変更前のHEADでも再現するか切り分け、共有の印は削除せず、project markerのない `TMPDIR`（例: `/var/tmp`）で再検証する。
- Terminal-touching code (`dsh/src/repl/`, `dsh/src/terminal/`, `dsh/src/process/job_pty.rs`, `dsh/src/process/job_wait.rs`, `dsh/src/shell/eval.rs`): see the "テストと実端末" section of `invariants/terminal.md` first. If a run leaves the terminal misbehaving, `cargo test < /dev/null` isolates fd 0, and `reset` clears a stale DECSTBM margin that `stty sane` cannot.
