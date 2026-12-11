# Invariants: Completion エンジン

[../invariants.md](../invariants.md) の索引から。補完エンジン・キャッシュ・ghost・provider 実行の短いが破りやすいルール。`completions/*.json` の書き方と dynamic provider の登録手順は [schema.md](../../../doge-shell-completion-spec/references/schema.md) と [add-dynamic-provider.md](../../../doge-shell-completion-spec/references/add-dynamic-provider.md) が正典で、ここには複製しない。

## 位置・キャッシュ・表示
- subcommand補正後の引数位置は既存の `positional_arguments_after_raw_index` で数える。`specified_arguments.len()` はcursor後方の引数も含むため、task_idの後にrequest_idがあると別引数の補完になる。
- ファイル補完は要求のcwdと論理HOMEを参照し、上位の結果キャッシュも両方を区別する。TABと入力中のパス候補で参照先を変えない。件数制限は名前・拡張子・種別の絞り込み後に行い、ディレクトリ列挙を先に打ち切らない。
- 入力ごとのゴースト補完は共有キャッシュを借用して最良候補だけを選ぶ。全件の複製・候補Vecの構築・再ソートを行わず、返す1件だけを文字列化する。全件キャッシュを維持する変更では、大規模ディレクトリのキャッシュヒット時も計測する。
- ファイル候補の先頭 `-` は挿入時に `./` で保護する。引用符だけではCLIのオプション解釈を防げない。表示名は保ち、通常のオプション候補には適用しない。単一引用符内の `$` と引用符内の `~` はファイル名として扱う。
- 統合結果キャッシュのhitで期限を延長しない。繰り返しTABを押しても、作成時点の期限後にはファイル等の変更を取得する。
- 旧方式のキャッシュもcwd・論理HOME・PATH値/世代を区別し、収集とキーに同じsnapshotを使う。hitで期限を延長しない。
- ゴースト候補は解析結果がNoneなら失効させ、履歴候補は今回取得したsuffixから再構築する。確定時も現在の入力の継続であることを確認する。
- 一覧のCancelledを候補なしへ変換しない。編集キー・Paste・Resizeは元のEventのままREPLへ返す。移動テストはmockへの呼出しだけでなく実表示クラスの選択位置を検証する。
- aliasの固定引数はparserのargv0書換authorityで内部sourceに反映する。解析/候補cacheはalias変更を区別し、公開置換範囲と外部provider入力は元の入力座標を保つ。
- 旧Lispのcommand補完も共有subprocess authorityで時間/出力を制限する。非同期待機の取消・drop時はworkerへ通知し、子process groupを終了/回収する。
- Gitの `-C` はcursorより前のglobal optionだけを順に解決し、TAB・cached ghost・ファイル候補で同じcwdを使う。リダイレクトと対象はargvから除外し、リダイレクト先の補完にはシェルのcwdを使う。入力をそのまま解釈する外部/Fish補完には元のcwdを渡し、二重適用を避ける。
- GitのNUL区切りパスは空白だけの名前も含めて保持する。porcelainのパスはリポジトリルート基準なので、cwd相対へ変換してから照合する。変換済み候補のキャッシュはcwd単位とし、削除済みファイルの変換にcanonicalizeを要求しない。

## JSON 宣言と Rust 分岐の二重化
- 動的補完には経路が 2 つあり、コマンド名直結の `DYNAMIC_PROVIDER_SPECS`（`dsh/src/completion/integrated/providers.rs`）の結果に宣言的 provider（JSON の `Dynamic`）の結果が `extend` される。
- `git` は畳み込み後の見本。`dynamic/git.rs::collect_git_candidates` は JSON で書けない 1 ケース（`git co<TAB>` のサブコマンド位置でのユーザー alias 補完。`argument_type_for_completion_context` は `CompletionContext::SubCommand` を解決しない設計）だけを直接処理し、他の位置は `completions/git.json` に委ねる。この 1 ケースのため `DYNAMIC_PROVIDER_SPECS` の `git` エントリは消さない。Rust 側に残っていた `git restore -s/--source` の特別扱いは JSON 宣言と重複していたので削除済み。
- 他コマンドの Rust 分岐を JSON に移す前に、`completion::integrated::tests::every_hand_dispatched_git_argument_case_matches_the_declared_json_provider` と同じ形のテスト（削除する分岐と JSON 側が同じ provider に解決することを、第 1 引数だけでなく複数の引数位置で確認）を先に書く。旧 Rust 側は `arg_index` を見ずに provider を返していたため、JSON の最後の引数に `"multiple": true` を付け忘れると 2 個目以降（`add`/`restore`/`log`/`diff` 等）の補完が消える。

## 埋め込み・パッケージ
- 埋め込み元は `completions/` ただ 1 つ（`dsh/src/completion/json_loader.rs` の `#[folder = "../completions/"]`）。以前は `dsh/completions/` との二重管理で、root にだけ足した 4 ファイルが出荷バイナリに載っていなかった。ディレクトリを増やさない。
- JSON を**新規追加**しただけでは release ビルドが再実行されない（rust-embed は `include_bytes!` でファイル単位に依存を張り、ディレクトリの変化を追わない）。出荷前に `touch dsh/src/completion/json_loader.rs`。`output-schemas/`（`dsh/src/output_schema/loader.rs`）も同じ仕組みなので、スキーマ追加時は同様に loader を touch する。
- `completions/` はクレートディレクトリの外なので `cargo package -p doge-shell` には入らない。path 依存があり現状 publish できないため実害は無いが、crates.io 公開が必要になったら `dsh/` 配下へ戻す。

## subprocess・非同期更新
- completion subprocess timeout and stdout-limit exhaustion are failure outcomes, never successful empty candidate sets.
- `MAX_STDOUT_BYTES` is an inclusive capture ceiling: exactly that many bytes may complete successfully; `OutputLimitExceeded` requires observing at least one byte beyond the ceiling.
- EOF at the exact limit must be established with a non-empty overflow probe; a zero-length `Read::read` result is not evidence of EOF.
- successful exit with empty stdout is a valid empty result.
- non-zero exit remains soft-empty for compatibility unless a provider explicitly defines stronger semantics.
- a canonical child that has already exited is not retroactively classified as timed out merely because a descendant keeps the stdout write end open during the post-exit drain grace period.
- dynamic command refresh errors populate command_errors, preserve any previous successful cache entry, clear pending state, and are governed by error_backoff.
- command refresh success and command refresh error both emit one settlement notification after cache state is committed.
- queue-rejection/external-refresh notification policy is separate; do not create notification retry loops.
- dynamic refresh tests synchronize on notifier events rather than arbitrary sleep-based polling where a notifier exists.
- A cold command-backed dynamic lookup must report pending separately from a settled empty result, scoped to the current synchronous collection (not other providers' pending work). Tab subscribes before collection, retries on settlement within a bounded wait, and preserves edit/paste/resize events or cancellation instead of opening filesystem fallback while pending. Test the actual first Tab with cold providers, including command wrappers.
