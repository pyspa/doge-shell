# Invariants: cron

[../invariants.md](../invariants.md) の索引から。開発側の不変条件だけを置く。利用者向けの挙動（スケジュール構文・`cron tick` の設定・トラブルシュート）は `docs/cron.md` が正典。

- `Shell` は `!Send`（`Rc<RefCell<LispEngine>>`）。spawn したタスクから `eval_str` は呼べない。各 run は `dogesh -c "cron run-job <uuid>"` という別プロセスで実行する（`dsh/src/cron/run_job.rs`）。子プロセスに渡すのは UUID だけで、コマンド・cwd・env は SQLite から読む。cron が走らせるのは shell ジョブだけ（AI ジョブは削除済み）。
- セッション内 runner と外部 tick は通常の実行予定を `tick::run_once` で取得する。`@reboot` は runner 開始時の対象 ID を固定し、各バッチの取得時にも有効状態・スケジュール・手動予約・実行中かどうかを再確認する。起動イベントを共有の `next_run_at` に書き込まない。どちらも `claim_slots` で実行権を取得し、`tick::start_claims` で子プロセスを起動する。
- 二重実行の防止は SQLite の `BEGIN IMMEDIATE` トランザクション + 条件付き `UPDATE`（`claimed_by`/`claimed_until`）で行う。in-process の `RwLock`/`AtomicBool` には依存しない — 複数セッション・外部 tick が同時に動く前提だから。
- claim は `next_run_at` を同じトランザクション内で前進させる。skip したときも必ず動かす。さもないと永久に due のままスピンする。
- `cron rm`・`pause`・`resume` の複数指定は同じ即時トランザクション内で全件を先に解決し、ID ごとに一度だけ変更する。数字の名前が消えると同じ指定が別の ID を指すため。メモ削除と成功の表示はコミット後に行う。
- 停止状態から再開するときだけ `next_run_at` を再計算する。すでに有効なジョブの再開や同一の `schedule_spec` の再指定では、既存の予定と手動予約を維持する。
- `cron tick` はジョブの失敗を tick 自体の失敗にしない。既定では無出力・exit 0 を返す。ストアが開けない・スキーマが新しすぎるなど tick 自体が壊れたときだけ非 0。system cron がメール地獄にならないための設計。
- `(cron-add ...)` は name で upsert する。CLI の `cron add` は同名でエラー（`--force` で上書き）。`config.lisp` は毎起動評価されるため、upsert でないと 2 回目の起動で `already exists` エラーになり、そのエラーで `config.lisp` の残り（alias・abbr・PATH 設定）が丸ごと止まる。
- status_line が読む `Environment.cron_health`（`CronHealth` のキャッシュ）は cron runner がスキャンのたびに更新する。`status_line::compose()` 自体は I/O をしない。
- `!` チャットからの cron 操作は chat tool `cron_manage`（`dsh-builtin/src/chatgpt/tool/cron.rs` + `dsh/src/cron/tool.rs`）一本。`execute` 経由の `dogesh -c "cron ..."` を許可リストに足して回避させない — builtin は `sh -c` の外なのでどのみち届かない。`cron_manage` の `create` は常に `--paused` を強制する。cron の argv 検証（`cli::parse_add`/`parse_edit`）を二重実装しない。
- `runs.stdout`/`stderr`（8KiB clamp、`cron logs` が読む）は `SELECT_RUN`（`store/rows.rs`）に**足さない**。この定数と `run_from_row` の `row.get(n)` は列順で結合しており、足すとコンパイルは通るが黙って別のフィールドを返す。本文は `run_output`（2 クエリ方式）が別途読む。
- `store::trigger()`（`cron run <job>` の非 `--now` 経路、`cron_manage(action=run)` も同じ）は paused/blocked を拒否する。`claim_due_jobs` が `enabled=1 AND blocked=0` を要求するため、拒否せず `next_run_at` だけ書くと一生発火しない予約が残り、「paused なら `next_run_at` は NULL」という他の書き込み経路（`set_paused`/`patch`）の不変条件も破る。`claim_one`（`cron run --now`）だけは両方を無視してよい — claim を直接取るのであってスキャン待ちではないため。
- `insert_job` の `preserve_run_state`（config.lisp 経由の upsert が渡す）は `cwd`/`env` も対象に含む。`cron_add`（`dsh/src/lisp/cron.rs`）は常にこのプロセスの現在の cwd/env を使う設計で、`config.lisp` は `dogesh -c "cron tick"`/`"cron run-job <uuid>"` の中でも評価されるため、対象に含めないと外部 tick（crontab の限定環境）が走るたびにジョブの実行環境が意図せず入れ替わる。
