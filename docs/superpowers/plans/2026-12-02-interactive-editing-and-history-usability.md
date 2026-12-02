# 日常の入力編集・履歴検索・キー操作案内の改善計画

2026-12-02 に `develop` の `2930aeed` を調査。**最初の変更は略語展開に絞る。** 行の途中で Enter を押すだけで、意図した単語と異なる引数が実際にコマンドへ渡った。次に、存在しない条件を指定した履歴検索が成功する問題を直す。以降の変更は個別に採用・検証できる。

対象は Rust の対話 REPL、`history` の引数解析、組み込みヘルプ。直近の #175〜#180 に含まれるディレクトリ移動、履歴下書きの復元、Tab とゴースト補完を確認したうえで、別の入力経路を選んだ。以下の優先度は実行結果への影響、誤りへの気付きやすさ、修正範囲で決めた。利用頻度の実測値はない。

## 反映した修正

| 対象 | 変更内容 |
|---|---|
| 略語 | `CommandLineParser::abbreviation_word` がコマンド区間と元の語末を調べ、REPL の `abbreviation::expand` が Space・Enter の両方から呼ぶ。展開と区切り空白を `Input::replace_range_chars` で一度に挿入する。継続行の確定時も文字単位のカーソル位置を引き継ぐ。 |
| 履歴 | `HistoryOptions::from_args` が clap で値・型・競合を検査してから検索する。`history alpha one` は1つのフレーズ、`history -- --status` はフラグ名のリテラル検索になる。不正な条件は終了値1で stderr に出す。 |
| スニペット | `handle_paste_event` が挿入前後のカーソル差を使って欄位置を一度だけ調整する。端末からの貼り付けと Ctrl+V が同じ処理を通る。 |
| Undo | `Input::move_to` に明示移動を集約し、移動した時点で連続入力のまとまりを閉じる。移動自体では Undo 履歴を増やさない。 |
| 外部エディタ | `open_command_editor` が論理入力全体をエディタに渡す。無変更は元の位置で再開し、変更時は `ReplaceLogicalInput` で先行行を統合してから置換する。共有のエディタ API では既存の末尾改行処理を維持する。 |
| ヘルプ | `help keys` に既定キーと再割り当てを確認する Lisp 式を掲載。`help` の一覧と `help --search shortcut` の検索結果から開ける。 |

**初回実装の検証**　Linux で `./scripts/check.sh` が終了値0。ワークスペースのテストは5,344件成功、失敗0件、ignored 12件。fmt・Clippy・リポジトリの checker も通過した。疑似端末では修正前に観測した26ケースを再実行し、外部エディタの終了経路5ケースと、継続行・日本語を含む略語の実行3ケースを追加した。CLI は履歴検索15ケース、キー照会4ケースを再確認した。このローカル検証では Linux の疑似端末を使用した。

### レビューで追加した回帰条件

- リダイレクト先のファイル名と FD 番号を略語の対象から外した。`echo ok >sc` が実際に `sc` に書き込み、`echo $(echo sc)` の内側では `echo` 用の略語が使われることを Linux の疑似端末で確認した。変数・glob・先頭チルダを含む展開式はシェルに渡す。
- 語の文字位置を直前の語から数えるようにした。Linux のデバッグビルドで、1文字の引数が5万個続く同じ入力に対して略語判定を1回ずつ計測し、修正前657 ms、修正後518 msだった。計測対象は略語判定のみ。
- 外部エディタを開く前に折り返しを含む旧プロンプトを消し、復帰時にはステータス行の表示領域を確保してから下書きを描く。スニペットの欄は無変更・失敗時に保持し、書き換えたときに解除する。これら3種類の終了後の Alt+n を Linux の疑似端末で照合した。

## 修正前の挙動と受け入れ条件

表の `¦` はカーソル、`⏎` は継続行への改行を表す。略語は `(abbr "co" "EXPANDED")` と `(abbr-command "echo" "sc" "SCOPED")` を設定した。

| 順位 | 操作 | Linux で観測した結果 | 実装後の合格条件 |
|---|---|---|---|
| 1 | `echo co¦de` で Enter | 実際の出力は `EXPANDEDde`。同じ位置の Space は `echo EXPANDED de` に編集した | Enter の出力は `code`。Space はその位置に空白1個を挿入 |
| 1 | `echo "head⏎co` で Space を押し、引用符を閉じて実行 | 2行目の出力が `EXPANDED `。同じ物理行の未閉鎖引用内では展開されなかった | どちらの入力方法でも引用内の `co` を保持 |
| 1 | `echo work\ co` または `X=1 echo sc` の末尾で Space | 前者はエスケープされた空白の後だけを展開。後者は直接コマンド用の定義を見落とした | 前者の引数を保持。後者は `X=1 echo SCOPED ` |
| 2 | 3件の履歴で `history --scope cwdd --json` | 終了値0で3件すべて。正しい `cwd` は0件。`--status failuer`、`--slow xx`、`--limit xx`、末尾の `--author` も成功して3件 | 誤ったフラグまたは値を stderr に示し、終了値は非ゼロ、stdout は空。正しい0件は終了値0と `[]` |
| 3 | `echo {{one}} / {{two}} / {{three}}` を挿入。最初の欄に `abc` を入れ、Alt+n、`Z` | 手入力は `echo abc / Z / `。端末からの貼り付けは `echo abcZ /  / `。日本語3文字の貼り付けでも同じ位置ずれ | どちらも第2欄に `Z` が入る。第1欄の内容を保持 |
| 4 | `abc` を手入力し、左矢印、`X`、Ctrl+_ | 行全体が空になった。続けて `Y` を入力すると結果は `Y`。Redo 自体は `abXc` を復元できた | Undo は `ab¦c` に戻す。その後の `Y` は `abYc`。連続入力だけの `abc` は従来どおり1回で取り消せる |
| 5 | 1行目に `echo first \|`、継続行に `cat` と入力し、Ctrl+x Ctrl+e | 外部エディタのファイルには `cat` だけ。単一行 `ab¦c` でも、無変更で閉じて `X` を入力すると `abcX`。末尾の改行2個は無変更で閉じても消えた | エディタに両方の行を渡す。無変更なら元のカーソル、改行、Undo 履歴を保つ。変更した場合は全文が1回だけバッファに戻る |
| 6 | 初めての利用者が `help keys` または `help --search shortcut` を実行 | 両方とも該当なし。`list-bindings` はこの設定で外部エディタを開くキー割り当て1件、`list-bind-actions` は操作名を表示する | `help keys` で代表的な既定キーとカスタム設定の調べ方が分かる。キーワード検索からも到達できる |

## 変更箇所と回帰条件

以下は調査時に定めた実装手順と回帰条件。実装結果と実測範囲は上の記録に示す。

### 1. 略語は、入力中のコマンドの独立した語に適用する

- Space と Enter の両経路で上表のケースを先にテストにする。対照は通常の `echo co`、パイプ直後の `echo sc`、閉じた引用符付きの `'co'`、全角文字の後の略語。実行を伴うケースでは `echo` の出力も照合する。[REPL のテスト](../../../dsh/src/repl/tests.rs)・[既存の略語テスト](../../../dsh/src/repl/abbreviation.rs)
- 論理入力の全文とカーソル位置から、置換できる元の語の範囲・直接のコマンド名を一度だけ求める。既存の未完成入力用の字句解析から、引用、エスケープ、パイプ、代入接頭辞の扱いを共有する。カーソルが語末にあって、語全体が平文の登録名と一致することを条件にする。先行行にまたがる置換は現在行へ適用しない。略語が未登録なら通常のキー処理に直行する。[語範囲の現実装](../../../dsh/src/input/editor/words.rs)・[コマンド区間](../../../dsh/src/completion/command_segment.rs)・[直接コマンドの特定](../../../dsh/src/completion/parser/prefix.rs)・[論理入力](../../../dsh/src/repl/state.rs)
- Space と Enter が同じ判定を使うようにする。Space で成立した展開は語と区切り空白を一度の範囲置換にして、Undo 1回で元の略語とカーソルを復元する。現在は `echo co` の展開直後に Undo しても空白しか戻らない。グローバル略語の引数位置での展開、コマンド別定義の優先、AI 入力の既存の取り扱いを回帰ケースに含める。[Space](../../../dsh/src/repl/handler.rs)・[Enter](../../../dsh/src/repl/key_handlers/execution.rs)・[範囲置換](../../../dsh/src/input/editor.rs)

fish でも Space・Enter は略語展開の契機で、コマンド限定の略語を定義できる。dogesh にはグローバル略語を引数でも使う既存設定があるため、今回は元の語とコマンドの判定精度を上げる。[fish の abbr](https://fishshell.com/docs/current/cmds/abbr.html)・[dogesh の設定例](../../configuration.md)

### 2. 履歴の検索条件を、検索前に検査する

- `HistoryOptions::parse` を失敗可能にし、scope と status の列挙値、数値の変換・オーバーフロー、値の欠落、未知のオプションを検査する。既知の次のフラグを値として飲み込む例も含める。`--status failed` の別名、任意の author 名、現行の `--limit 0` の最低1件扱いは維持して用法に記す。誤りは既存の builtin のエラー経路へ返し、DB を開く前に終了する。[引数解析と検索入口](../../../dsh/src/proxy/builtin/history.rs)・[終了値と stderr](../../../dsh-builtin/src/history.rs)
- 裸の検索語は空白で結合し、`history alpha one` を `history --query "alpha one"` と同じ部分文字列検索にする。現在は前者だけが `echo alpha two` も返す。`--` 以降は検索文字列として扱い、`history -- --status` のようにフラグ名自体を探せるようにする。`--query` と位置引数の併用は診断し、両方を黙って受理する曖昧さを解消する。[利用ガイド](../../usage.md#history-command)・[組み込みヘルプ](../../../dsh-builtin/src/help.rs)
- 3件の一時履歴で、対話時と `dogesh -c` の同じ入力が同じ結果・終了値になることを検査する。正常な空配列、読み取り専用の履歴、`history --help`、`history record --json`、集約履歴とイベント履歴の JSON 形式を回帰検証する。[CLI 統合テスト](../../../dsh/tests/usability_recovery.rs)・[イベント履歴テスト](../../../dsh/src/proxy/builtin/history/tests_author.rs)

### 3. スニペットに貼り付けても次の入力欄に移動できるようにする

- 上表のスニペットを `snippet add` で登録し、Alt+; で選ぶ。手入力、端末の bracketed paste、日本語、空の貼り付けを検査する。Alt+n と Alt+p の移動後に目印を1文字打ち、完成した文字列で挿入先を確認する。[スニペットの操作仕様](../../usage.md#snippets)・[選択と挿入](../../../dsh/src/repl/key_handlers/input_shortcuts.rs)
- 現在は通常キーの末尾で欄の位置を調整し、端末の Paste イベントはその処理を通らない。貼り付け時は元のカーソル位置と改行正規化後の**文字数**で既存の `PlaceholderState::adjust` を適用する。Ctrl+V も同じ貼り付け処理を呼ぶため、通常キー側との二重加算を防ぐ。[イベント分岐とキー後処理](../../../dsh/src/repl/handler.rs)・[貼り付け](../../../dsh/src/repl/key_handlers/editing.rs)・[欄の位置管理](../../../dsh/src/repl/placeholder.rs)
- 端末 Paste、Ctrl+V の共通挿入経路、候補選択後に再配送される Paste を検証する。CRLF、全角文字、2回続けた貼り付けで全欄を往復し、貼り付けだけでは実行されないことも確かめる。[イベント再配送の既存テスト](../../../dsh/src/repl/loop_handlers.rs)

### 4. カーソルを移した後の編集を、独立して Undo できるようにする

- `abc → 左 → X → Undo` の本文と文字単位のカーソルを検査する。Redo は `abX¦c`、Undo 後に新しく `Y` を打つと `abY¦c`。日本語、Home/End、単語移動、行端で動かない矢印も扱う。[エディタと Undo](../../../dsh/src/input/editor.rs)・[既存40テストのモジュール](../../../dsh/src/input/editor/tests.rs)
- 実際にカーソルが変わった明示移動で、連続入力を同じ Undo にまとめる状態を終了する。移動だけではスナップショットを追加せず、Redo も消費しない。文字の挿入に付随する内部移動とは呼び分け、マウスによる移動も同じ契約に揃える。連続入力・空白境界・新しい編集後の Redo 破棄を既存テストで確認する。[キー移動](../../../dsh/src/repl/key_handlers/navigation.rs)・[表示位置からの移動](../../../dsh/src/input/editor/metrics.rs)

### 5. 外部エディタで入力中のコマンド全体を編集する

- Ctrl+x Ctrl+e で `ReplState::logical_input` を一時ファイルに渡す。元テキストと編集後の生バイトに相当する UTF-8 文字列を比較できるようにする。同一内容、またはエディタが終端に通常の改行を1個だけ補った場合は元の入力・カーソル・Undo を維持する。元からある末尾改行は保存する。この正規化は REPL 呼び出しに限定し、共有 API を利用する `eview`、スニペット編集、コミットメッセージの返り値を回帰確認する。[エディタ起動](../../../dsh/src/repl/handler.rs)・[ファイル読み戻し](../../../dsh/src/utils/editor.rs)・[共有 API の呼び出し](../../../dsh/src/proxy/shell_proxy.rs)
- 内容が変わったときは、既存の `prepend_continuation` で先行行を編集バッファと Undo 履歴へ移し、継続状態を解除して全文を一度だけ置き換える。既存の複数行補完が行うプロンプト幅・表示の復元に揃える。エディタの失敗時は入力を保って理由を端末に表示する。[先行行を統合する既存例](../../../dsh/src/repl/key_handlers/completion.rs)・[再描画](../../../dsh/src/repl/render.rs)
- 一時的な `VISUAL` を使い、無変更、先頭行だけ編集、全削除、非ゼロ終了を試す。変更時は Enter まで実行されず、Undo 1回で旧全文へ戻ること、次の Enter で先頭行が重複しないことを確認する。Linux・macOS の scratch PTY で継続プロンプトと通常プロンプトの復帰も見る。[fish の外部エディタと複数行編集](https://fishshell.com/docs/current/interactive#command-line-editor)

### 6. シェル内で代表的なキー操作を引けるようにする

- `help keys` を独立したヘルプ項目として追加する。初版は履歴検索、Undo/Redo、スニペット挿入と欄移動、外部エディタの既定キーに絞る。カスタム設定を見る `lisp "(print (list-bindings))"` と割り当て可能な操作を見る `list-bind-actions` の違いも示す。[ヘルプの分岐](../../../dsh-builtin/src/help.rs)・[設定一覧の実装](../../../dsh/src/lisp/keybind.rs)・[既定の単一キーとユーザー設定の優先順位](../../../dsh/src/repl/keybind/mod.rs)
- `help` の末尾と `help --search shortcut` にこの項目への入口を置く。検索は現在、実在する builtin 名を列挙するため、説明トピックを検索結果にも含める。一覧上は `help keys` と表記する。キーを再割り当てした場合の表示は「既定」と明示し、既定キーの対応を REPL のテストと照合する。`help project` のカテゴリ検索と既存 builtin の完全一致も検査する。[キー判定](../../../dsh/src/repl/key_action.rs)・[キー設定のガイド](../../usage.md#custom-key-bindings)

## 比較した案と着手順

**最初の実装単位は1だけ**とする。実行する引数の誤りを小さな回帰ケースで示せる。2は CLI の入力契約で単独実装できる。3と4は対象となる操作が違うため個別に検証し、5は4の Undo 境界が固まった後に進める。6は利用者向けの入口を追加する小さな変更として独立している。

連続した Ctrl+W をまとめて Ctrl+Y で戻す案も試した。`echo one two` で2回削除すると、現在の1回の貼り戻しは `echo one ` になる。GNU Readline は連続削除を連結する。一方、dogesh の公開仕様は「最後の削除」を戻すと明記している。操作ミスからの復帰にはまず4を採用し、削除の連結を望む利用者向けには別の仕様提案として扱う。Tab の追加調整や新しいキー体系の導入は、今回再現した現象を解消しない。[GNU Bash の Readline Killing Commands](https://www.gnu.org/software/bash/manual/bash.html#Readline-Killing-Commands)・[dogesh のキー仕様](../../usage.md#key-bindings)

## 検証の記録と実装時の確認

- **修正前の実測**　`cargo build --locked -p doge-shell --bin dogesh` で基準版をビルド。Linux の scratch PTY 26ケース、`dogesh -c` の履歴検索15ケースとヘルプ・キー照会4ケースを実行した。対照と探索用の操作を含む。PTY は120列×32行の `xterm-256color` で、各ケースの HOME、XDG、cwd を隔離した。設定した略語と合成履歴だけを使用した。画面の表示に加え、Ctrl+x Ctrl+e の一時ファイルと、Enter で `echo` がファイルに書いた実出力を確認した。[PTY 起動と端末応答の参考実装](../../../scripts/verify-cold-tab-path.py)
- **修正前の回帰テスト**　`cargo test --locked -p doge-shell --lib` のフィルターで `repl::abbreviation::tests` 3件、`input::editor::tests` 40件、`repl::placeholder::tests` 15件、`proxy::builtin::history::tests` 9件を実行した。さらに `--test usability_recovery command_mode_queries_saved_history_without_recording_the_query` 1件。計68件が成功した。上表の問題は既存テストが成功する基準版で再現した。
- **実装時**　各段階で上表のケースを先に失敗させてから修正する。1・3〜5は REPL のキー入力と scratch PTY、1の Enter 経路は `cargo test --locked -p doge-shell --test shell_contract` でも検証する。2は `--test usability_recovery` と履歴の単体テスト、6は `cargo test --locked -p dsh-builtin --lib help::tests` と実際の `help` 出力を確認する。最後に変更した crate の fmt・Clippy・必須 checker を実行し、Linux と macOS の結果を分けて記録する。基準版の調査範囲と修正後の実績は上記に分けて記録した。[リポジトリの検証範囲](../../ai/skills/doge-shell-repo/references/test-scope.md)
