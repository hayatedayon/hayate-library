# AGENTS.md — Hayate Library

`metadata.opf` 付きの本のフォルダ（OPF の本のフォルダ）を並べたライブラリと、EPUB・コミック（CBZ）・青空文庫形式のテキスト・それらを入れた zip を置いただけのフォルダを走査して SQLite にキャッシュし、表紙グリッドと検索を提供する [Slint](https://slint.dev/) 製のデスクトップアプリ（Rust）。本文は表示せず、本は Hayate Reader（見つからなければ OS の既定のアプリ）で開く。

webview は使わない。画面は `ui/*.slint` に書き、Rust（`src/ui/`）が値を入れて操作を受ける。描くのは OpenGL（femtovg）で、使えない環境ではソフトウェアで描く。

このファイルはエージェント向けの要点だけをまとめたものです。利用者向けの説明は [README.md](README.md)、人向けの開発手順は [CONTRIBUTING.md](CONTRIBUTING.md) にあります。

## 構成

画面は 3 層に分かれている。**`ui/*.slint` は表示と操作の受け付けだけ**を持ち、値はすべて `ui/state.slint` の global（`Library`・`Detail`・`Prefs`）越しに Rust と受け渡す。**`src/ui/` がその間をつなぐ**（画面のスレッドにいる `Controller`）。本やファイルを扱う処理は **`src/` の各モジュール**にあり、`src/ui/` はそれを別のスレッドで呼ぶ（`background`）。

| 場所 | 役割 |
| --- | --- |
| `ui/app-window.slint` | ウィンドウ。部品の配置、Esc と Ctrl+F などのキーの振り分け、窓を閉じたときのフォーカスの戻し先。画面の標準フォント（読書 UDゴシック）を `import` で実行ファイルに埋め込み、`default-font-family` に決める（下の `ui/fonts/`） |
| `ui/state.slint` | Rust と受け渡す値と操作（global の `Library`・`Detail`・`Prefs` と、`Card`・`BookInfo` などの struct）。一覧の寸法（列の数・カードの幅・行の高さ）も `Library` が一覧の幅から計算する |
| `ui/messages.slint` | Rust が返すコード（`UserError` と知らせ）の文言。`Messages.error(code, detail)`・`Messages.status(status)`。Rust から呼ぶ文言（絞り込みの「すべての著者」、表示言語の「システムの設定に従う」、フォルダを選ぶダイアログの題名）もここ |
| `ui/header.slint` | ヘッダー（検索・並べ替え・表示・絞り込み・シリーズでまとめる・スキャン・読書の記録・設定・ライブラリの切り替え）、絞り込みパネル、統計（検索や絞り込みの間は合う数）、開いているシリーズの見出し、スキャンの知らせ（`ScanToast`。窓の下に一覧の上へ重ねる。出たり消えたりする行を部品の間に挟むと、そのたびに下の部品が動いて押そうとしたものが逃げるので、一時的な行は並べずに重ねるか、高さの決まった行の中の文字として出す。`StatsBar` の `open-status` が後者）。幅に合わせて、文字を隠すボタンを 1 つずつ増やす（ライブラリの切り替えは、閉じているときは利用者が付けた名前（`settings.json` の `name`。設定のライブラリの行で付け、`rename_library` で残す。無ければフォルダの名前で、同じ名前が並べば上のフォルダも。`list/libraries.rs` の `library_short_names`）、開いた一覧ではその下に場所をすべて出す（`AppSelect` の `details`）。`level`。決まったウィンドウの幅ではなく、ボタンの文字の実際の幅を足して決める。文字の大きさの設定・表示言語・絞り込みの数で幅が変わるため）。検索欄とほかの部品は GridLayout の 2 つの枠で、広いときは横に、狭いときは縦に並べ、ほかの部品はいつも右端に寄せる（FlexboxLayout の折り返しでは、折り返した段が左に寄る）。アイコンだけのボタンは、ポインタを乗せると名前を出し（`AppButton` の `tip`）、オンなら地を塗り、絞り込みの条件の数を印（`badge`）で出す。スキャンと設定は目立たせない（強調のボタンにしない） |
| `ui/shelf.slint` | 一覧の上の「読みかけの本」（`Library.shelf`。押す・Enter で詳細を経ずに前回の位置から開き（`Library.shelf-activated`。`shelf.rs` の `open_shelf_book`。Reader の有無で開き先を決める経路は詳細の「続きを読む」と同じ）、各本の右の「詳細」ボタンか I キーで詳細を開く（`Library.shelf-details`）。開いている間の知らせは統計の行に出す（`Library.open-status`））。狭いウィンドウでは低い 1 行にする（`ShelfSize`）。入りきらないときは左右の端にスクロールのボタンを出し、キーボードで移った本は見えるところまでスクロールする。検索・絞り込み・シリーズの中と、低いウィンドウでは出さない（`app-window.slint` の `shelf-shown`） |
| `ui/grid.slint` | 本の一覧と、本が無いときの案内（`EmptyState`。`Library.empty` が 3 なら検索や絞り込みに合う本が無く、**検索を消す**・**条件をすべて解除** を出す）。`ListView` の 1 行に `Library.columns` 枚のカードを並べる。`ListView` は見えている行だけを作り、見えている行（`visible-rows-changed`）と一覧の幅（`layout-changed`）を Rust に知らせる。矢印キー・Home / End・Enter・/・Backspace・PageUp / PageDown |
| `ui/card.slint` | 一覧のカード（表紙・読了の帯・読みかけのバー・シリーズの冊数と重なり・リストの 1 行）。一覧のカードの著者は 2 行まで（`Library.info-height` に 2 行ぶん入れてある。小は著者を出さない）。表紙の無い本には、題名から決まる色（`Card.tint`）の地に題名と著者を組んだ表紙を描く。帯はアクセントの青を使わない（ボタンやフォーカスと紛れる）。読み上げ用の名前（`accessible-label`）は「〇〇 の詳細 (読了)」の形で、動作確認と e2e もこれで探す。角の丸い枠で切り取らない（`clip` と `border-radius` を合わせると femtovg はカードごとに画面の外のテクスチャを作り、速いスクロールでコマが落ちる）。表紙がはみ出す角を下地の色で塗り（`CornerMask`）、枠線を上に描く |
| `ui/book-dialog.slint` | 本の詳細（書誌・読書状態・説明文・開くボタン・次の巻・Hayate Reader のしおり・メモ・マーカー）と原寸の表紙。表紙を左に、書誌・説明文・開くボタンを右の列に、しおり・メモ・マーカーをその下に横幅いっぱいに並べる（幅 600px 以下では表紙を上に）。表紙は一覧のカードに出ているものを開いた時点で出し、くっきりしたものを後から差し替える。× は設定・ライセンスと同じ固定の帯（`DialogBar`）に置き、題名の見出しがスクロールで帯の下に隠れたときだけ、帯に題名（1 行、長ければ …）を出す。詳細の「DRM 付きのため開けません」の行は、`BookInfo.drm` が真のときだけ出し（値は `book_files::Drm`、カードには出さない）、見分け方はまだ決まっていないので今はどの本にも付かない |
| `ui/organization.slint` | 本の詳細のお気に入り・評価・本棚への出し入れと、設定の本棚の改名・削除。Tab で見えない操作に移ったらスクロールして表示する |
| `ui/settings-dialog.slint` | 設定（幅 600px 以下ではウィンドウいっぱい。窓の高さは区分で変えない）。題名と × の帯の下に**区分のタブ**（`AppTabs`）を置き、区分ごとに中身を作る（`if root.tab == n`。別の区分の部品は、その区分を開くまで要素の一覧に無い）: 0 一般（表示言語・テーマ）・1 ライブラリ（ライブラリの一覧・場所と追加・縮小した表紙を残すか）・2 同期・3 データ（本棚の管理・書き出し・重複の候補）・4 情報（ライセンス）。開くたびに 0 から始める（前の区分は覚えない。たまにしか開かず、いつも同じ所から始まるほうが探しやすい。窓が開いている間は保つ）。初回は 1 から始め、「データ」のタブは出さない（中身が無い）。最初のフォーカスはタブ列（初回はライブラリの場所の欄で、1 の区分の `init` が取る）。ライセンス・重複を重ねて閉じたときもタブ列に戻す。ライセンスの条文は数百 KB あるので、かたまりに分けて `ListView` に並べる。Slint の表示（`AboutSlint`）もここ（条文が出ているときは、条文の先頭のかたまりに置いて一緒にスクロールする。大きさは変えない）。題名と × は、スクロールしない固定の帯（`DialogBar`）に置き、中身は帯の下だけでスクロールする（帯は中身より後ろに書いて座標で置く。Tab の順で × が最後になる）。中身がスクロールしている間だけ、帯の下に区切りの線を出す |
| `ui/stats-dialog.slint` | 読書の記録（統計）。`ui/header.slint` の「読書の記録」ボタンから `Stats.show` を呼んで開く。年ごと・月ごと（読み終えた冊数と読んだ時間。棒と数）、選んだ月に読み終えた本（押すと詳細へ）と日ごとの時間。棒は補助で、数はいつも文字でも出す。行はキーボードで選べる（Tab・Enter・Space）。`Duration`（秒を「2 時間 5 分」にする）は詳細も使う |
| `ui/widgets.slint`・`ui/theme.slint` | ボタン（アイコン・アイコンだけ・切り替え・取り消しにくい操作）・チップ・× ボタンと、× と題名の固定の帯（`DialogBar`）・窓の後ろの覆い・選択欄（`AppSelect`）・区分のタブ（`AppTabs`。Tab では 1 か所に止まり、← →・Home・End で選んで切り替える。タブは `accessible-role: tab` と `accessible-item-selected` で選んでいるものを伝え、e2e は `TabItem` で探す）・入力欄（`AppLineEdit`）・チェックボックス（`AppCheckbox`）・アイコンの形（`Icons`）と、色と大きさ。色と文字の大きさは `Theme` のものだけを使う（直書きしない）。キーボードのフォーカスは部品の外側の輪（`FocusRing`）で示し、オンの状態（枠と地の色）と見分けられるようにする。`Theme` は明るいテーマと暗いテーマを持ち（`Theme.mode`。0 はシステムに従う）、`app-window.slint` が std-widgets の `Palette.color-scheme` を合わせる（std-widgets のスタイルは `fluent`。`build.rs`）。アクセントの青は Hayate Reader と同じ色。選択欄は std-widgets の ComboBox を使わない（フォーカスがある間にホイールで選んだものが変わり、詳細をスクロールしただけで読書状態が変わる）。`AppSelect` は自分で `current-index` を書き換えず `selected` で知らせるので、使う側（Rust）が値を入れ直す。入力欄とチェックボックスも std-widgets を使わない（fluent のアクセントの色が決まっていて、アプリの青と合わない）。入力欄は std-widgets の LineEdit と同じく `TextInput` の上に作り、同じ読み上げの情報（`accessible-role: text-input` と値・値を入れる操作）を持つので、入力方式と読み上げに対応する |
| `ui/fonts/DokushoUD/` | 同梱のフォント（読書 UDゴシックの Regular と Bold の TTF と `OFL.txt`。[dokusho-ud-fonts](https://github.com/hayatedayon/dokusho-ud-fonts) のリリース）。`app-window.slint` の `import "fonts/….ttf";` が実行ファイルに埋め込み、ウィンドウを作るときに登録する（メモリから登録するので、どの OS・どのレンダラ（femtovg・software）でもシステムのフォントに頼らない）。家族名は `Dokusho UD Gothic`。太字は Bold の 1 つで `font-weight` の 600 と 700 が当たる。**ゴシックに無い字**（ハングル・簡体字・ベトナム語の一部・記号・アラビア文字など）は、Slint がシステムのフォントから字ごとに選ぶ（システムに無い文字は豆腐になる。同梱前と同じ）。等幅の所（`font-family: "monospace"`）は指定のまま。ほかの所で `font-family` を指定しない。版とファイルの SHA-256 は `scripts/fonts/dokusho-ud.json`、照合は `npm run fonts:check`（`npm run check` と CI の Third-party licenses のジョブが見る）。版を上げる手順は下の「同梱のフォント」 |
| `translations/<言語>/LC_MESSAGES/hayate-library.po` | 訳（今は日本語 `ja` だけ）。msgid は `@tr` に書いた英語の文言そのまま（`build.rs` が実行ファイルに埋め込む） |

| 場所 | 役割 |
| --- | --- |
| `src/ui/mod.rs` | 起動（単一インスタンス・ウィンドウの属性・`Controller` を作る）、`background`（決まった数（`COMMAND_WORKERS`）の画面の操作のスレッドで処理して、結果を画面のスレッドに戻す。操作ごとにスレッドを起こさない）、`background_long`（スキャンのような長い操作を別のスレッドで）、`with_controller`。ウィンドウにフォーカスが戻ったら読書状態を取り込む（`reading.rs`） |
| `src/ui/reading.rs` | 読書状態の取り込み（crate の `ingest_reading_state`）を、起動したとき（`settings.rs` の `start_loading` が、一覧の最初のページを出した後に呼ぶ。取り込みで一覧の表示を待たせない）・ウィンドウにフォーカスが戻ったとき・`INGEST_INTERVAL` ごとに行う（取り込み中なら終わってからもう一度。裏のスレッドでは読書状態、続けてメモ・マーカーの順に取り込み、読書状態は終わったらすぐ画面に映して、メモ・マーカーの取り込み（初めては十数秒）を待たない）。変わったら、一覧のカードを 1 枚ずつ差し替え（`list/cards.rs` の `refresh_readings`。スクロール位置と開いたシリーズはそのまま）、「読みかけの本」と開いている詳細を読み直す（`detail.rs` の `reload_detail`） |
| `src/ui/shelf.rs` | 一覧の上の「読みかけの本」。ライブラリ全体から読みかけの本を最近読んだ順に数冊引き、縮めた表紙を枠の大きさちょうどで展開して一緒に渡す。統計を読み直すとき（`load_stats`）と読み込み直すとき（`reload`）に読み直す |
| `src/ui/list/` | 本の一覧。`mod.rs` が状態（`ListState`・絞り込み・開いているシリーズ）と画面の部品との配線（`wire_list`）、`model.rs` が `GridModel` とカード 1 枚の中身（`card`・`tint_for`）、`load.rs` が読み込み（`load_books`・`reset_rows`・`replace_rows`）と一覧のまわりの表示、`covers.rs` が表紙の頼み方と手放し方、`controls.rs` が検索・並べ替え・見せ方・絞り込み、`series.rs` がシリーズの開閉、`libraries.rs` がヘッダーのライブラリの切り替え、`cards.rs` がキーボードでの移動と読書状態が変わったカードの差し替え。以下はそれらを通した決まり。`PAGE_SIZE` 件ずつ読み、見えている行が終わりに近づいたら続きを読む。表示を切り替えるたびに `seq` を増やし、古い結果は捨てる。`GridModel` が読み込んだ本から行ごとのカードを作る（Slint の `Model`）。行のカードの一覧（`VecModel`）は作ったら同じものを渡し続け、表紙が届いた・読書状態が変わったときはその 1 枚だけを差し替え（`card_changed`）、続きのページは末尾に足す（`appended`）。行を渡し直すたびに新しい一覧を作ると、画面は行のカードをすべて作り直す（押そうとしたカードが消え、マウスを乗せた強調も消える）。シリーズの開閉（開く前の一覧・スクロール位置・選んでいたカードを `parent` に取っておいて戻す）、一覧の入れ替え（`reset_rows`。ListView は前の一覧で並べ始めた行を覚えているので、新しい一覧の行数がそれに届かないときと、見せ方を替えて行の高さが変わったときは、行のモデルを作り直す `replace_rows`）、絞り込み、検索（止まってから 300ms）、並べ替え・見せ方の切り替え、キーボードでの移動（`nav.rs`）、読書状態が変わった本のカードの差し替え |
| `src/ui/images.rs` | 一覧のカードに描く表紙。**表紙の枠の大きさ（画面の画素）ちょうどで展開**して持ち（`cover_store::card_cover`）、画面はそれを拡大縮小せずに描く（描くときに拡大縮小すると表紙がにじむ）。見えている行と前後 `KEEP_ROWS` 行の分だけを残して、離れた行の分は手放す。表紙のスレッドは作る前に「まだ要るか」（`Wanted`）を見て、通り過ぎた行の表紙は作らない。見えている行の表紙を先に作る（`list/covers.rs` の `update_covers`）。ウィンドウの大きさを変えたときは、前の大きさの表紙を新しいものが届くまで出しておく。画素は RGBA で渡す（RGB は GPU に送るときにドライバが並べ替えるので遅い） |
| `src/ui/detail.rs` | 本の詳細（一覧に並べた本なら、その情報だけで待たずに開き、説明文・手で付けた読書状態・次の巻・しおりは読み込んでから埋める。`Detail.loaded`）、本を開く、読書状態を手で付ける、次の巻、原寸の表紙（画面の幅までで展開し、閉じたら手放す）、しおり・メモ・マーカー |
| `src/ui/settings.rs` | 設定・ライブラリの追加と切り替えと解除・同期のフォルダ・ライセンス・起動時の読み込み（初回起動の扱いを含む）。フォルダは OS のダイアログ（`rfd`。Linux は xdg-desktop-portal）で選ぶ |
| `src/ui/stats.rs` | 読書の記録（統計）の画面と、詳細の読んだ時間・読み終えた日。足し合わせは別のスレッドで行い、年・月を選ぶ操作は結果から画面の値を作り直すだけ（年と月の行は作り直さず、値だけを入れ替えて、押した行からフォーカスが離れないようにする）。統計の本を押すと、指紋で本棚から探して詳細を開く |
| `src/ui/scan.rs` | スキャンと進み具合（1 秒ごとに見る）、ヘッダーの統計 |
| `src/ui/i18n.rs` | 表示言語（`slint::select_bundled_translation`）と、日付の書き方・著者の役割の言葉（訳・絵・編、translator・illustrator・editor と、名前に添える形。Reader の `book.creatorRoles`・`withRole` と同じ）。表示できる言語の一覧（`LANGUAGES`。コード・その言語自身で書いた名前・日付の書き方）はここだけに持ち、設定の選択肢（`Prefs.language-choices`）と `preferences.json` の値はこれから作る。テストが、`@tr` の文言にどの言語の訳もあるか・`translations/` と `LANGUAGES` が合うか・Rust のエラーコードに文言があるかを確かめる |
| `src/ui/preferences.rs` | 並べ替え・見せ方・シリーズでまとめるか・表示言語・テーマ（`preferences.json`） |
| `src/ui/window_state.rs` | ウィンドウの大きさと位置（`window-state.json`）。winit のウィンドウを作るときの属性として渡し、作った後に位置が今ある画面の上かを確かめる。大きさは winit の拡大率で割って残す（Slint の拡大率には文字の大きさも掛けてある）。閉じるときに書くほか、動かす・大きさを変えるのが止まって 0.7 秒後に 1 度だけ書く（`Timer`。動いている間は待ちを延ばす。ファイルにあるものと変わったときだけ書く）ので、強制終了や OS の終了でも直前の位置が残る |
| `src/ui/text_scale.rs` | Linux で、デスクトップの文字の大きさ（XDG デスクトップポータルの `text-scaling-factor`）を読み、画面の拡大率に掛けたものを Slint の拡大率にする（GTK のアプリと同じ見え方）。環境変数 `HAYATE_TEXT_SCALE` で決められる（動作確認の道具は 1 にする） |
| `src/ui/single_instance.rs` | 2 つ目の起動は、1 つ目にローカルソケット（Windows は名前付きパイプ）で知らせてウィンドウを前に出し、終わる。名前はデータフォルダから決める（開発版は利用者のアプリと混ざらない） |
| `src/ui/html_text.rs` | 説明文の HTML から文字だけを取り出す（段落・改行・箇条書きの形だけを残し、スクリプトなどは中身ごと捨てる） |
| `src/ui/nav.rs` | 矢印キー・Home / End でのカードの移り先（純関数） |

| 場所 | 役割 |
| --- | --- |
| `src/lib.rs` | クレートの入り口（`run`）と、画面の操作が共有する状態 `AppState`。今のライブラリは `OpenLibrary`（場所・画面の読み取り用の接続・表紙の接続・取り込みの接続・ためた表紙）にまとめ、切り替えでは丸ごと差し替える（`use_library`）。操作は始めに 1 度 `state.library()` で受け取って最後まで使う（あるライブラリの場所と別のライブラリのキャッシュを組み合わせない）。画面から呼ぶ操作は下の 5 つのモジュールにあり、`lib.rs` が `pub(crate) use` で `crate::list_books` のように出す。ライブラリごとのキャッシュのファイル名（`db_file_name`・`thumbnails_dir_name`）もここ |
| `src/queries.rs` | 一覧・詳細・統計・絞り込みの候補・しおりなどの問い合わせ（`list_books`・`list_series_groups`・`get_book`・`get_marks`・`continue_series`・`readings`・`get_stats`）。画面の読み取り用の接続で読むだけ |
| `src/ingest.rs` | 読書状態の取り込み（`ingest_reading_state`。移動した本の結び直しと、ほかの端末の記録の取り込み・この端末の記録の書き出しもここ）と、読書状態を手で付ける操作（`set_reading_mark`）。取り込みは**一覧や詳細の問い合わせからは呼ばない**（共有ファイルと同期のフォルダを読み書きするので、問い合わせのたびに待つことになる）。画面が起動時（**一覧を出した後**。一覧は DB のキャッシュにある前回の読書状態で出し、変わったカードだけを後から差し替える。同期のフォルダが大きい・遅いと取り込みは数秒かかる）・フォーカスが戻ったとき・しばらくごとに呼び（`ui/reading.rs`）、スキャン・同期の設定・ライブラリの切り替え・手で状態を付けた後はここで呼んでから返す。ほかの端末の読書位置は `remote_reading::states` を通し、印（更新時刻と大きさ）が変わっていないファイルは読み直さない。取り込みは画面の読み取り用とは別の接続で書く。本棚の記録（手で付けた状態・読了の控え）を書き直す間と取り込む間は `records` の鍵を持つ |
| `src/book_organization.rs`・`src/organization.rs` | お気に入り・評価・本棚の正本（`book-organization.json`）と同期の合わせ方。操作は正本に保存してから、一致した本と本棚の一覧用キャッシュを作る（読書状態の取り込みと同じ鍵を持つ） |
| `src/scanning.rs` | スキャン（`scan_library`）と、その後の仕上げ。指紋の付け足し（`fill_fingerprints`）と、足された本の表紙の先作り（`warm_covers`。`MAX_WARMED_COVERS` 冊を超えたら作らない）、読書状態の結び直し |
| `src/app_settings.rs` | 設定（`get_settings`・`set_cache_thumbnails`）、ライブラリの登録・切り替え・名前・解除（スキャンや設定の保存と重ならないよう `with_settings_lock`）、同期のフォルダ（`set_sync_folder`）、ライセンス |
| `src/opening.rs` | 本を Hayate Reader か OS の既定のアプリで開く（`open_book`）。Reader で開くときは、シリーズの後ろの巻までのつながりを共有フォルダに書いておく（`remember_next_volume`） |
| `src/cover_store.rs` | 表紙を読んで縮めてためる（`grid_cover`・`card_cover`・`full_cover`。どれも `OpenLibrary` を受け取り、その表紙の接続・ためた表紙・場所を使う）。`card_cover` は画面に描く枠の大きさで作り、初めての表紙は元の画像を 1 度だけ展開して、画面に描くものを先に渡してから、ためておく縮めた表紙を作る。要求は決まった数のスレッドで、新しいものから処理する（`submit`。要求ごとにスレッドを起こすと、速いスクロールで数百本になりメモリが膨らむ）。表紙のファイルは読む前に大きさを申告して、読んだバイト列の合計が上限を超えるあいだは待つ（`READS`。読み終えて展開の順番を待つあいだに持つ分を、列や展開の上限の外に積まないため。待つあいだは何も持たない）。展開して縮めるのは CPU の数までで、画像のヘッダから見積もった展開後の大きさの合計にも上限がある（`SHRINKS`）。読む前の待ちも展開の待ちも、待つものは来た順に入れて、先頭が入れなくなるときは後から来たものが追い越さない。ためておく縮めた表紙を作る仕事は後回しの列に積み、画面に描く表紙の要求が無いときに作る（`submit_later`）。後回しの列には件数とバイト数の上限があり、超えるときは、積むスレッドが一番古い仕事を代わりに作って空ける（眠って待つと、列を空けるスレッドがいなくなる）。ただし、件数が多いだけで画面に描く表紙の待ちも溜まっているときは、画面の表紙を先にするため、古い仕事を作らずに捨てる（バイト数が多いときは捨てない）。Linux では表紙のスレッドの優先度を下げる（画面を描くスレッドを先に回す）。表紙のファイルはどれも `resolve_library_file` を通す。本のファイルの中の表紙を読むには、一覧の表紙なら `scanner::archive::read_entry_admitted`（読む前に大きさを申告する）を、原寸の表紙なら `scanner::archive::read_entry` を使う。 |
| `src/scanner/` | ライブラリの走査（2 回目以降は mtime による差分スキャン）。`walk.rs` が本を探す（OPF の本のフォルダと、`metadata.opf` の無いフォルダの `.epub`・`.cbz`・`.txt`・`.zip`。深さ 8 まで、シンボリックリンクは辿らない）、`opf.rs` が OPF の解析（`dc:creator` の役割は Reader と同じ規則で読み、`OpfMetadata.creators` に入れる。`calibre:series` と EPUB 3 のシリーズ、マニフェストの表紙）、`archive.rs` が EPUB・CBZ の中の書誌と表紙（`ComicInfo.xml`）、`aozora.rs` がフォルダに置いただけの `.txt` が青空文庫形式か（先頭の凡例か末尾の「底本：」）と見出しの表題・著者（先頭と末尾の少しだけ読む。符号化と見出しの読み方は Hayate Reader の `aozora/text.rs` とそろえる。青空文庫形式でない `.txt` は走査で `Ok(None)` にして並べない）、`zipbook.rs` が `.zip` を中身で青空文庫のテキストかコミックに見分ける（共通見本 `shared-format/vectors/zip-kind.json`（57 件）の `reader` と `library` が結果を分ける。隠し項目を除き単独の青空文庫 `.txt` は `txt`、複数 `.txt` に青空文庫が混ざれば並べない。それ以外は画像 10 枚以上（説明 `.txt` の数は問わない）、または `.txt` 無しで画像 1 枚以上なら `comic_inside` で `cbz`。非青空文庫の単独テキストと画像 9 枚以下は Reader では開けるが棚には並べない（置いただけの `.txt` と同じ）。残る複数テキストも並べない。各 `.txt` は先頭 16 KiB と末尾 8 KiB だけ覚え、展開は宣言を信じず 32 MiB まで。どれにも当たらない zip と ZIP として読めない `.zip` は `Ok(None)` で並べず、エラーに数えない。ライブラリのフォルダにほかの用途の `.zip` が置かれうるため。`zip` 形式の本は拡張子で見分け、`opener.rs` が OS の既定のアプリに渡さず Reader だけで開く）。フォルダに置いただけの MOBI 系・KFX 系・PDF・CBT は、`unread_inside` が `opener::has_signature` で先頭の印だけを確かめ、書誌は空（タイトルはファイル名）で表紙なしのまま並べる（印が合わないときも先頭を読めないときも `Err` で、並べずに読めなかった本として数え、前回の行を残す）。フォルダに置いただけの `.kepub`・`.ibooks` は `read_epub` で読み、EPUB として読めなければ、先頭が ZIP の印のときだけ `unread_inside` と同じ形で並べる。OPF の本のフォルダの本のファイルは EPUB → CBZ → 青空文庫形式のテキストの順（`Format`、`books.format`。列 `epub_path` は名前のまま本のファイルを指す）。差分スキャンは本のフォルダの表紙ファイルも 1 度 stat し、更新時刻と大きさ（`cover_stamp`）が変われば読み直す。表紙ファイルの無い本（表紙なし・本のファイルの中の表紙）は、代わりに本のフォルダの更新時刻（`dir_stamp`。stat 1 回。readdir はしない）を見て、変われば読み直すので、`cover.jpg` を後から足したことにも気づく（足した `cover.jpg` が本のファイルの中の表紙より優先。消せば戻る。表紙ファイルの名前は `cover.jpg`・`cover.jpeg`・`cover.png`・`cover.webp`・`cover.gif` で、複数あればこの順の先頭）。フォルダの更新時刻は粒度の粗いファイルシステムで同じに見えうるので、直近 3 秒以内に更新されたフォルダの印は 0（次の走査で必ず読み直す）にする。置いただけの本は対象外。読めなかった本とフォルダは消さずに残し、本を覚えているのにライブラリが空なら `LibraryLooksEmpty` で止める |
| `src/book_files.rs` | 同じ本の複数のファイル（`book_files`）から、優先の順で一覧に出す代表を選び直す。代表の選び直しは DB の中だけで済み、ファイルを読まず、共有の記録のファイルも書き換えない。本のどのファイルの記録も同じ本の記録として読み、お気に入り・評価・コレクション・読書状態は、日時がいちばん新しい記録を採る（`moved_books.rs` の `viewed_by_representative` と `organization.rs` の `visible_changes`）。代表は、まず項目の順で、同じ項目の中では拡張子の順で、それでも決まらなければパスの名前順で決める（`book_files.rs` の `choose`）。日時が同じ記録は、外した記録、値の大きい記録、パスの昇順で先の記録の順に採るので、どのファイルが代表になっても同じ記録が採られる。`book_files` の行を書くのは `book_files.rs` の関数だけで、SQL のトリガーは使わない。代表（同じ本の複数の形式から一覧に出す 1 つのファイル）を選び直す `apply_priority` は、走査の初めと設定を閉じたときに呼び、`meta` の `format_priority_applied` に残した優先と今の優先が違うときだけ、DB 内で選び直す。 |
| `src/db.rs` | SQLite キャッシュ（FTS5 + trigram、`SCHEMA_VERSION`）。説明文は `book_descriptions` に分けてある（`books` に入れると、全冊をたどる問い合わせが説明文ごと読むことになる）。並べ替えは索引で済むよう、並べ替えの条件と同じ並び・向きの索引を持つ。`books.fingerprint` は要る本の分だけ後から作る指紋（本のファイルが変われば NULL に戻す）。著者は、並べ替え・絞り込み・検索の鍵の `books.authors`（名前だけを `, ` で区切った文字列）と、表示のための `books.creators`（名前と役割の JSON。役割を持つ人がいるときだけ）に分けて持つ。ほかの端末の Reader の読書位置は、ファイルごとの印とともに `sync_reading` に控える（`remote_reading.rs`） |
| `src/creators.rs` | 著者・訳者など（`Creator { name, role }`）の読み方の道具と表示。`authors_text` が、一覧を `, ` で区切り、訳・絵・編の人に表示言語の役割の言葉を添える（`aut` と知らない役割・名前がその言葉で終わっているときは添えない）。読み方（`opf:role`・`refines` の `role`、空の名前、名前の中の空白）は `scanner/opf.rs`。どちらも `shared-format/vectors/creators.json`（Reader と共通）をテストで確かめる。`to_column`・`from_column` は `books.creators` の文字列 |
| `src/series/` | タイトルからのシリーズ名・巻数の推測とまとまりの決定（下の表） |
| `src/library/` | 一覧・詳細・統計・絞り込みの候補の問い合わせ。件数は最初のページでだけ数え（`count_first_page`）、読書状態で絞り込まないときは読書位置と結ばずに数える（`Filter::count_from`）。ページは、並べて読み飛ばすところまでを本の ID だけで済ませてから、そのページの本の列を読む（続きのページが深くなっても遅くならない）。`query.rs` が画面の条件を SQL にする（`QueryParams` → `ListQuery`）、`series.rs` が次の巻と「続きを読む」。`BookSummary.creators` は代表の本の `books.creators` で、画面は `creators::authors_text` で表示言語の言葉の著者の欄にする（鍵の `authors` は役割を含まない。検索は名前で探し、役割の言葉では探さない） |
| `src/files.rs` | ライブラリ内のファイルの検証（実体がライブラリの内側か、通常のファイルか、サイズ上限） |
| `src/covers.rs` | 表紙を縮める（`shrink`。JPEG は `jpeg-decoder` で幅が足りる範囲まで縮めながら展開し（`decode_jpeg`。それ以外は image で原寸。GIF はアニメーションでも最初のフレームだけで、小さくても JPEG に焼き直す）、面積平均の `area_resize` で縮めて（image の Triangle の 4 倍ほど速い）、`jpeg-encoder` で焼き直す）＋メモリキャッシュ（LRU）とディスクキャッシュ（設定で切り替え、鍵は本のフォルダの表紙ファイルの印 `cover_stamp`（更新時刻と大きさ。差分スキャンも同じ印で表紙の差し替えに気づく）、本のファイルの中の表紙は `epub_mtime`）。画面の枠にきっちり合わせた展開（`decode_to_fit`・`fit`。面積平均がにじまないよう、枠の 2 倍以上の大きさで展開してから縮める `decode_size_for_fit`） |
| `src/settings/` | 登録したライブラリ（`lib-<n>` と、利用者が付けた名前。名前は `normalize_library_name` で整え、40 文字まで）と、縮小した表紙を残すかの決定・保存（`settings.json`）。変えた設定は、ファイルに書けたときだけ今の設定にする（`update`）。起動したときに読めなかった `settings.json` は既定値で動いて上書きしない。優先の順のキー (`formatOrder`・`extensionOrder`) のように、既存のキーの意味を変えない追加では `settings.json` の `version` を上げない（上げると、古いバージョンのアプリは新しい設定を読まず、ライブラリが見えなくなる）。`path.rs` が場所の検証（`~`・`file://`・GVFS の共有、中の本を少し数える） |
| `src/memory.rs` | 使い終えたメモリを OS に返す（glibc の `malloc_trim`）。スキャンの後と、表紙のスレッドの手が空いたときに呼ぶ |
| `src/private_file.rs` | 小さな JSON ファイルの読み書き（シンボリックリンクを辿らない、大きさの上限、原子的な置き換え、本人だけの権限）。表示のために読む `read_json` は読めないものを「記録なし」とし、書き直すために読む `read_json_for_update` は今読めないものをエラーにし、壊れたものは `<名前>.<時刻>.broken.json` に移してから空で始める（Reader の `shared_file.rs` と同じ決まり）。**読んで書き戻す経路は必ず `read_json_for_update`（`reading_marks::load_for_update` など）を使う**（読めなかったファイルを空として上書きすると、記録がすべて消える） |
| `src/reading_state.rs` | Hayate Reader が残した読書位置の共有ファイルを**読む**（書かない） |
| `src/annotation_index.rs` | 本をまたいだメモ・マーカーの検索。しおり・メモ・マーカーを DB（`annotations`・`annotations_fts` (trigram)。注釈の本は `annotation_books` の番号で指す（行ごとにパスを持つと表と索引で 2 重になって大きい）。取り込み元は `annotation_sources`・`annotation_links`）に取り込み、3 文字以上は FTS、未満は LIKE で引く。FTS は `detail=none`・`columnsize=0` で位置を持たず（索引が半分ほど。2 万冊・10 万件で DB は 176MB → 128MB）、**フレーズを引けない**ので、4 文字以上の検索語は 3 文字ずつの語の AND で候補を絞り、SQL 関数 `annotation_contains`（`fold` で続いて現れるかを確かめる。`register` が全接続に登録）で確かめる（3 文字ちょうどは確認なし）。取り込み (`ingest`) はフォルダの更新時刻とファイルごとの印で、変わったファイルの本の分だけを入れ替える。合わせ方・読み方は `annotations.rs` と同じ関数。正は共有フォルダのファイルで、DB は作り直せる |
| `src/ui/mark_search.rs`・`ui/mark-results.slint` | 検索欄の対象が「メモ・マーカー」のときの結果（一致した所は `StyledText` の `Highlighted` で太字と色にする。本の文字をマークアップにしないよう、書式は固定の文字列で、Rust が分けた欠片（`annotation_index::highlight_parts`）を `\{…}` で差し込む。一致の判定は検索と同じ規則の `Matcher`）（本の一覧に重ねる。行は同じ高さで、矢印キーで移り、Enter でその位置から Reader で開く）。`Library.search-target` と `MarkSearch`（`ui/state.slint`）で受け渡す |
| `src/annotations.rs` | Hayate Reader のしおり・メモ・マーカーの共有フォルダ `annotations/`（本 1 冊につき 1 ファイル、名前はパスの FNV-1a 64 = `fingerprint::hash_hex`、指紋は `index.json`）を**読む**。詳細を開いたときにその本の分だけ、パス → 指紋の順で探す |
| `src/fingerprint.rs` | 本のファイルの指紋（長さと先頭・末尾 64 KiB の FNV-1a 64）と、しおりのファイルの名前（`hash_hex`）。Hayate Reader と同じ定義で、同じテストの値を持つ（`scripts/agent/fixtures.js` の `fingerprint` も同じ計算） |
| `src/moved_books.rs` | 移動した本の記録を、指紋で今の場所の本に結び直す。Reader の記録は取り込むたびに（書かない）、このアプリの記録（手で付けた状態・読了の控え）はキーを書き換える。指紋は `books.file_size` で候補を絞ってから作る。`Shelf` は、探す回数が少ない間は大きさごとに DB へ問い合わせ、多くなったら本棚の本を大きさごとに 1 度だけ読んで持つ（同期のフォルダの数千冊を結びつける取り込みで、探すたびに同じ大きさの本を読み直さないため。指紋を作るのは、見つけるまでに調べた本だけ） |
| `src/reading_history.rs` | 読み終えた本の控え（`reading-history.json`、このアプリのデータフォルダ）。Reader の記録から消えた本も読了のまま出す。取り込みのときに書き、Reader の記録 → 控え → 手で付けた状態の順に重ねる |
| `src/reading_log.rs` | Hayate Reader が記録した、読んだ時間と読み終えた日（`reading-log.json`。この端末の分は共有フォルダに、ほかの端末の分は同期のフォルダの `reader/reading-log.json`）を読み、足し合わせて統計にする（読むだけで書かない）。時間は端末をまたいで日ごと・本ごとに足す（端末は自分の分しか書かないので二重にならない）。読み終えた日は、別の出どころ（別の端末・手で付けた『読了』）の日時が 24 時間より近ければ同じ読み通しとして 1 回にする（`merge`。規則の見本は `shared-format/vectors/reading-log.json`）。手で付けた『読了』は付けた日のローカルの日付で、Reader の記録と重なれば数えない。年・月・日ごとの集計は `Summary`。新しい版・壊れたファイルは空として読む |
| `src/next_volume.rs` | Hayate Reader で開く本の次の巻を、共有フォルダの `library-next.json` に**書く**（Reader は読むだけ） |
| `src/reading_marks.rs` | 本棚で手で付けた読書状態（`reading-marks.json`、このアプリのデータフォルダ）。取り込むときに Reader の記録へ重ね、後からした方を採る。「自動」に戻したものも消さずに `status: null` と日時で残す（ほかの端末の記録と合わせるため）。付けた日時は、前の記録と Reader で最後に読んだ日時より後にする（`stamp_after`。時計の進んだ端末に負けないように） |
| `src/sync.rs`（先すぎる日時） | 日時が今 + 24 時間より後の記録は、ほかの端末のものなら合わせるとき無いものとして扱い、この端末のものなら消さずに今の日時に直して合わせる（`reading_marks::Limit`・`Limit::clamp`・`stamp_after`。値は `constants.json` の `limits.futureSeconds`）。ほかの端末の記録は 1 台ずつ読んで合わせ（`Elsewhere`・`annotations::Merger`・`reading_log::Merger`・`LatestStates`）、読む大きさの合計に上限がある（`Budget`。1 冊 128 MiB・取り込み 512 MiB）。取り込みの印の末尾の `!<日時>` は、使わなかった最も早い先すぎる日時 |
| `src/sync.rs` | 端末間の同期（Hayate Reader の `sync.rs` と同じ仕組みと形）。設定は共有フォルダの `sync.json`（両アプリが書く。使うたびに読み直す）。選ばれたフォルダの `hayate-sync/devices/<端末 ID>/` のうち、この端末の `library/marks.json`（手で付けた状態と読了の控え。鍵は指紋、パスは書かない）にだけ書く。ほかの端末の `reader/books/*.json`（読書位置・しおり。同じ本の読書位置は、最後に読んだ日時の新しい方、同じなら進んでいる方 `rank`。1 ファイルの読書位置が `reader_book_state`、本ごとに 1 つへ絞るのが `latest_states`、全ファイルを読んで絞るのが `reader_states`（取り込みは `remote_reading` の控えを通して同じ結果を得る））と `library/marks.json` は読むだけ。取り込み直すかは、ほかの端末のフォルダの更新時刻で決める（`stamp`）。どの本かは指紋で本棚から探す |
| `src/remote_reading.rs` | ほかの端末の Reader の読書位置の控え（DB の `sync_reading`。作り直せるキャッシュで、正は同期のフォルダ）。取り込みのたびに全ファイルを読み直さないよう、ファイルごとの印（更新時刻のナノ秒と大きさ。`Sync::reader_book_files`）が前と同じものは控えを使い、変わった・新しいファイルだけ読む（消えたファイルの控えは捨て、同期のフォルダを替えたら控えを使わない）。更新から 3 秒以内のファイルと、読めなかったファイル（`BookRead::Unreadable`。一時的に読めないだけかもしれない）は印を残さず次も読む（粒度の粗いファイルシステムで、同じ印のまま書き換えられるのを見逃さないため）。結果は全ファイルを読む `Sync::reader_states` と同じ（テストで確かめる） |
| `src/opener.rs` | 本（EPUB・コミック・青空文庫形式のテキスト。zip に入ったものは Reader でだけ）を OS の既定のアプリ（`open` クレート）か、Hayate Reader で開く（形式ごとの開く前の確認） |
| `src/reader_app.rs` | Hayate Reader の場所を探して起動する（Reader が共有フォルダに書く `reader-app.json` → インストール先の既定の場所。名前と実在を確かめる）。しおりの位置で開くときは `--bookmark=<id>` を渡す（`is_bookmark_id` を通ったものだけ） |
| `src/licenses.rs` | 設定の「ライセンス」に出す条文。`LICENSE` と `THIRD_PARTY_LICENSES.txt` を実行ファイルに埋め込む（`include_str!`。Portable 版でもファイルの場所に頼らない）。AppImage で動いているときだけ、中の `BUNDLED_LIBRARIES.txt` も読む |
| `src/error.rs` | 画面に返す `UserError`（文言ではなく、`ui/messages.slint` で引くコード） |

`series/` は段ごとに分けてある。上の段は下の段を知らない。

| 場所 | 役割 |
| --- | --- |
| `series/mod.rs` | 外に出すのは `assign_groups` だけ |
| `series/normalize.rs` | 名前を比べるためのキー（書き方の揺れを吸収する） |
| `series/title.rs` | タイトル 1 件からシリーズ名と巻数を推測する |
| `series/format.rs` | タイトルから小説か漫画かを判断する |
| `series/group.rs` | 本の一覧を、シリーズごとのまとまりに分ける |

| 場所 | 役割 |
| --- | --- |
| `shared-format/` | Hayate Reader と共有するファイルの見本（`README.md`）。**Reader のリポジトリの `shared-format/` と同じ中身にする**。各モジュールの `shared_format_tests` が、書く側として見本と同じ形で書くか・読む側として見本を読めるかを確かめる（`src/shared_format.rs`）。`npm run shared-format:check` が、隣に Reader のリポジトリがあれば食い違いを見つける（`scripts/shared-format/check.js`）。`vectors/` は 2 つのアプリで同じ結果を出さなければならない計算（指紋・ファイルの名前・記録の合わせ方・上限など）の「入力と期待する結果」の見本で、各モジュールの `shared_vectors_tests` が自分の実装を照らす |
| `e2e/` | 本物のアプリを起動して操作する通しのテスト（`npm run test:e2e`＝`node --test`。Linux・Windows・macOS。CI では Rust のジョブの中で、単体テストが通った後に Linux（Xvfb）・Windows（64 bit と 32 bit）・macOS で動かす。32 bit の版は `HAYATE_TARGET=i686-pc-windows-msvc` で作って動かす（`scripts/agent/app.js`）） |
| `scripts/agent/` | 開発版の起動と操作の道具（下の「動作確認」）。`app.js` が起動と CLI、`mcp.js` が Slint の MCP サーバーとの通信（要素の一覧・クリック・キー入力・スクリーンショット）、`fixtures.js` が動作確認用のライブラリ |
| `scripts/deps/` | 依存を手元で更新する道具（`update.js`。`npm run deps:update`） |
| `scripts/fonts/` | 同梱のフォントの版と SHA-256（`dokusho-ud.json`）と、照合・取り直しの道具（`dokusho-ud.js`。`npm run fonts:check`） |
| `scripts/licenses/` | 配布物に同梱するライセンスの表示。`generate.js` が `THIRD_PARTY_LICENSES.txt`（Rust のクレートと、クレートに同梱された C のライブラリなど）を、`appimage.sh` がリリースの AppImage に入るシステムのライブラリの表示とソースパッケージを作る（そのための deb-src は `deb-src.sh` が apt のソースに足す。1 行の形式・deb822、GitHub のランナーの `mirror+file:` のミラーの一覧に対応する。Reader と同じスクリプト）。`vendored/` はライセンスのファイルを含まずに公開されたクレートなどの条文 |
| `scripts/landing/`・`site/` | 紹介のページ（GitHub Pages。`site/index.html` が日本語、`site/en/index.html` が英語）。`build.py`（骨組み・CSS・スクリーンショットの WebP 化）と `content.py`（このアプリの文言）が `site/` を作る（`python3 scripts/landing/build.py`。ImageMagick が要るが、リポジトリの依存ではない）。**`site/` は生成物なので手で書き換えず、`content.py` か `build.py` を直して作り直してコミットする**。`build.py` は Reader・Library・Kumihan で同じ中身にし、シリーズの欄は `shared/`（hayate-shared の `landing/` の写し）が組み、`check.py` が写しと `site/` を検査する。外から読むのは読書 UD の字体の CSS だけで、リンクは相対（サブパスで動く）。色・文字組・部品の形は [dokusho-ud-fonts](https://github.com/hayatedayon/dokusho-ud-fonts) の紹介ページと同じ一家にする。配信は `.github/workflows/pages.yml`（`site/` をそのまま出す。**リポジトリが非公開の間は、どのジョブも `!github.event.repository.private` で飛ばされて何もしない**）。公開するときは Settings → Pages の Source を「GitHub Actions」にして、Pages を 1 度動かす（CONTRIBUTING.md の「紹介のページ」）。README に写る画面を撮り直したら `build.py` も動かす |

## コマンド

```sh
cargo run       # 開発版を起動 (npm run dev と同じ)
npm run check   # cargo fmt --check → clippy → cargo test → 同梱のフォントの照合 → 共有ファイルの見本の照合 → secrets → lint:workflows (CI と同じ。照合は隣に Reader があるときだけ。secrets と lint:workflows は道具が無ければ飛ばす)
```

- 変更したら `npm run check` を通すこと。個別には `npm run lint` / `npm test`（どちらも cargo を呼ぶ。npm の依存は無い）。
- `npm run build`（`cargo build --release` の後に `cargo packager --release`。deb・AppImage・NSIS・WiX・dmg。rpm は `cargo generate-rpm`）はインストーラの作成。UI の確認に使わない。
- 依存のライセンスと脆弱性は `cargo deny check`。
- 依存の更新は `npm run deps:update`（`scripts/deps/update.js`。`cargo update` → `npm run licenses` → `npm run check` の後に、範囲の外にある新しい版（Slint は `=` で固定してあるので、ここで見る）と `cargo deny check` を表示する。`--no-check` で最後の `npm run check` を飛ばす）。メジャー更新と Slint は 1 つずつ別のコミットで（CONTRIBUTING.md の「依存の更新」）。Dependabot は毎週で、minor と patch は CI が通ると自動でマージされる（コミットの決まりの例外は docs/RELEASING.md の「Dependabot の PR」）。メジャー更新と Slint の minor 以上の更新は `-review` で終わるグループの確認用の PR（自動ではマージされない。Slint の patch は自動でマージされる）として届くので、変更履歴を読んで手で 1 つずつ上げ、PR は閉じる。
- 依存（`Cargo.lock`）を変えたら `npm run licenses` で `THIRD_PARTY_LICENSES.txt` を作り直してコミットする（インストーラに同梱する。CI の `npm run licenses:check` が照合する）。ライセンスのファイルを含まないクレートは `scripts/licenses/vendored/` と `generate.js` の `VENDORED_CRATE_LICENSES` に足す。
- 初回起動の確認は `node scripts/agent/app.js start --first-run`（下の「動作確認」）。
- 生成物には触らない: `THIRD_PARTY_LICENSES.txt`（`npm run licenses` で作る）・`target/`・`site/`（`scripts/landing/build.py` で作る）・`.agent-run/`（動作確認の道具が使う）。同梱のフォント（`ui/fonts/DokushoUD/`）も手で書き換えない（`scripts/fonts/dokusho-ud.js` が取る）。
- `scripts/landing/shared/` は hayate-shared の `landing/` の写しなので、手で直さず、元で直して置き直す。
- 供給網の検査と SBOM（道具の版と SHA-256 は `scripts/tools/tools.json`。`node scripts/tools/install.js <道具>` が公式のリリースから取って照合し、`.tools/bin/` に置く。上げるときは版・資産の名前・SHA-256 を一緒に直す）:
  - `npm run secrets`: betterleaks で全履歴（すべてのブランチ・タグ・stash）とコミット前の変更を調べる（設定は `.betterleaks.toml`）。値は出さない。見つけたら、消したり履歴を書き換えたりする前に場所と種類を確かめ、本物なら失効させる。許可リストには、秘密情報ではないと確かめたものだけを、理由つきで足す。
  - `npm run lint:workflows`: actionlint（shellcheck つき）と zizmor。直さない検出は `.github/zizmor.yml` に理由を書いて除外する。`GH_TOKEN=$(gh auth token) npm run lint:workflows` なら、固定したコミットが本物か・版のコメントが合っているかも GitHub に問い合わせて調べる（CI はこちら）。GitHub Actions は commit SHA で固定する。`dtolnay/rust-toolchain` だけはタグが無く `@stable` のブランチは書き換えられるので、master のコミットで固定して `toolchain:` を入力で渡す（上げるときは master の先頭に）。
  - `npm run sbom`: プラットフォームごとの SBOM を `sbom/` に作る（`scripts/sbom/build.js`。cargo-cyclonedx → cyclonedx-cli の merge → validate → cargo tree との突き合わせ）。実際にビルドする依存（`cargo tree`）に絞る（cargo-cyclonedx は、ほかのターゲットのための宣言で有効になった任意の依存まで並べることがある）。同梱の読書 UDゴシック（`ui/fonts/DokushoUD/`）は `scripts/sbom/fonts.js` が部品にする（Reader の同名のファイルと同じ形。版と SHA-256 は `scripts/fonts/dokusho-ud.json` から、ライセンスは OFL-1.1。フォントを足したら `fonts.js` にも足す）。 `PLATFORMS` は `release.yml` の matrix と揃える（食い違うと失敗する）。リリースは `release.yml` の build ジョブが `<アプリ>-<版>-<platform>.cdx.json` を作って成果物に入れ、`attest-sbom` ジョブ（`id-token`・`attestations` の権限はこのジョブだけ）が `actions/attest` で証明する（まだ CI で動かしていない。最初のリリースで確かめる）。

## 動作確認（アプリを動かして確かめる）

単体テストのほかに、開発版のアプリを起動して外から操作できる。`scripts/agent/app.js` が開発版を `--features dev-tools` でビルドし、`SLINT_MCP_PORT` を渡して起動する。アプリの中で Slint の MCP サーバーが動き、要素の一覧（種類・ID・読み上げ用の名前・位置）・クリック・キー入力・スクリーンショットを中継する。画面も Rust も本物なので、単体テストでは分からない配線まで確かめられる。

```sh
npm run test:e2e                              # e2e/ の通しのテスト。起動から終了まで自動 (初回はビルドで数分)
node scripts/agent/app.js start --fixture     # 動作確認用のライブラリ (11 冊) を登録済みの状態で起動
node scripts/agent/app.js outline             # 押せる部品と、その読み上げ用の名前・位置の一覧
node scripts/agent/app.js texts               # 見えている文字をすべて
node scripts/agent/app.js click 'シリーズでまとめる'
node scripts/agent/app.js click '吾輩は猫である の詳細 (40% まで読みました)' --type BookCard
node scripts/agent/app.js fill search '猫'    # 検索欄 (ほかの入力欄は読み上げ用の名前で)
node scripts/agent/app.js pick 表示 リスト    # 選択欄を開いて項目を選ぶ
node scripts/agent/app.js press Escape
node scripts/agent/app.js screenshot          # PNG のパスを出す (Read で見る)
node scripts/agent/app.js logs                # アプリの出力 (eprintln! など)
node scripts/agent/app.js close               # ウィンドウを閉じるボタンと同じ要求を送る (X11。終了時の保存の確認)
node scripts/agent/app.js stop
```

- MCP のサーバーには、ほかの MCP クライアントからもつなげる（`status` の port、`http://127.0.0.1:<port>/mcp`）。要素を ID（`Header::search` のような `部品::id`）で探せるのは、dev-tools のビルドだけ（`build.rs` がデバッグ情報を埋め込む）。
- 画面（`ui/`）や Rust を変えたら `restart`。
- 部品は読み上げ用の名前で探す。部品を足したら `accessible-role` と `accessible-label` を付ける（読み上げのためにも、動作確認のためにも）。
- 画面の変更は `npm run check` に加えて、起動して確かめる。見た目の変更はスクリーンショットを撮って見る。画面の流れを足したら `e2e/` にもテストを足す。README に写る画面を変えたら `npm run screenshots` で `docs/` の画像を撮り直す（`scripts/agent/screenshots.js`。表紙を描く ImageMagick の `magick` と Noto Serif CJK JP が要る。画面の言語は `preferences.json` で日本語に決めるので、日本語のロケールの無い環境や、デスクトップの無い環境の Xvfb（`xvfb-run --auto-servernum --server-args="-screen 0 1920x1080x24" dbus-run-session -- npm run screenshots`）でも撮れる）。
- データは `.agent-run/` に分かれる。アプリには開発版だけが読む `HAYATE_DEV_DATA_DIR`（`lib.rs` の `local_data_dir`）を渡す。利用者の設定・キャッシュ・読書位置には触らない。単一インスタンスの確認もデータフォルダごとなので、利用者が Hayate Library を開いていても起動できる。既定では起動のたびに消す（`HAYATE_AGENT_RUN_DIR` で `.agent-run/` 以外の置き場所にできる。ほかの作業のデータを残したいとき）。`HAYATE_DEV_DATA_DIR` は開発版（debug ビルド）だけが読む。release ビルドを動かすときは `XDG_DATA_HOME` で置き場所を替えないと、利用者のデータフォルダを使う。`--keep-data` で前回のまま、`--first-run` で初回起動の画面から始める。表示言語は `preferences.json` で日本語に決めて起動する（部品を日本語の名前で探すので、英語の環境（CI のランナーなど）でも画面を日本語にする）。
- 動作確認用の本は `scripts/agent/fixtures.js`（表紙なし・シリーズ・読みかけと読了・危険な説明文・Reader のしおり・メモ・マーカー・青空文庫形式のテキストの本・フォルダに置いただけの EPUB とコミックと青空文庫のテキスト・本ではない `.txt` を含む。zip の本は `createZipLibrary` が別のライブラリに作る（青空文庫・画像のみ・説明 2 つと画像 10 枚、並べない単独の非青空文庫テキストを含む）（`FIXTURE_BOOKS` には入れず、別に試す。e2e は一覧が窓に収まらなくても通るが、冊数と題名の期待値を見直すことになる））。置いただけの MOBI・KFX・PDF・CBT・`.kepub` は、`createUnreadLibrary` が別のライブラリに先頭の印だけの見本と、並べない印のない `.pdf` を作る（`FIXTURE_BOOKS` には入れない）。一覧は見えている行のカードしか作らず、Slint の MCP の要素の一覧にも見えているものしか載らないので、e2e はカードを数える・探すときに一覧をスクロールする（`scripts/agent/mcp.js` の `collectInGrid` と、`find` が隠れたカードを探すところ）。設定などの窓が前にあるうちは、後ろの一覧をスクロールできないので、窓を閉じてから数える。窓（設定・詳細・読書の記録・重複している本）の中も同じで、収まらない分は要素の一覧に載らない（フォントの行の高さで変わる）ので、`find` は手前の窓をスクロールして探し、数える・文字を確かめるときは `collectInDialog`・`textsInDialog` を使う。共有フォルダには `reading-state.json` と、本ごとのしおりのファイル（`annotations/`）を、指紋つきで書く。本を足したら `e2e/` の期待値も見直す。
- Hyprland ではウィンドウを見えない special workspace に置き、利用者のフォーカスを奪わない（描画は `render_unfocused` で続けさせている）。`show` で出し入れできる。ほかの環境ではふつうに表示され、フォーカスも移るので、利用者の作業中なら先に断る。
- 「続きから読む」「アプリで開く」「ほかのアプリで開く」「ここから読む」は OS の既定のアプリか Hayate Reader で本を開くので押さない。ネイティブのダイアログ（フォルダを選択）は操作できないので、場所は「ライブラリの場所」の入力欄に入れる。

## 必ず守ること

1. **書籍のメタデータは信頼できないデータ。** タイトル・著者・説明文はすべて誰でも作れる `metadata.opf` 由来。画面には `Text` の文字として出すだけにし、マークアップとして解釈する要素（`StyledText` や `@markdown`）に渡さない。説明文の HTML は必ず `src/ui/html_text.rs` の `to_text` を通して文字にする。ただし、本の検索結果の強調 (`ui/mark-results.slint` の `Highlighted`) だけは、`@markdown` を使う。このときも、書式は定型の文字列に書き、本から読み取った文字は `\{…}` で差し込むだけにして、書式の文字列を本の文字から組み立てない。Slint 1.19.1 が差し込んだ文字をマークアップとして解釈しない挙動に頼っているので、Slint を上げるときは、`*`・`<font>`・`[x](y)` を含む欠片が文字のまま出ることを確かめ直す。使う場所や差し込む値が増えると `src/ui/markup_guard.rs` のテストが落ちるので、増やすときは、このテストと決まりを一緒に見直す。
2. **画面はファイルに触らない。** `.slint` はファイルやフォルダの場所を扱わず、本は ID で指す。場所を画面から受け取るのは、ライブラリの登録（`add_library`。`settings::validate_library_path` を通す）と、OS のダイアログで選んだフォルダだけ。
3. **ライブラリ外のファイルを返さない。** ファイルを読む・返す経路を足すときは `files::resolve_library_file()` を通し、シンボリックリンクでライブラリの外に出る経路を弾く（本のファイルの指紋を作るときも `moved_books` がこれを通す）。表紙にはサイズ上限（`MAX_COVER_BYTES`）がある。本のファイルの中は誰でも作れるので、中の XML・画像も上限まで読み、実体宣言のある XML は読まない（`scanner/archive.rs`）。
4. **エラーはコードで返す。** Rust は文言を持たず `UserError`（`error.rs`）のコードと埋め込む値だけを返し、画面が `ui/messages.slint` で文言にする。パスや SQL のエラーは `internal()` でログにだけ残す。コードを足したら `messages.slint` にも足す（`src/ui/i18n.rs` のテストが検出）。本やファイルを扱う処理は、画面のスレッドで直接呼ばず `background` で呼ぶ（画面を止めない）。
5. **キャッシュはライブラリごとに分ける。** ファイル名は `db_file_name` / `thumbnails_dir_name`（`lib.rs`）が決める（`library-<id>.db`・`thumbnails-<id>`）。id はファイル名に入るので、`settings::is_library_id` を通ったものだけを使う。
6. **DB は作り直せるキャッシュ。** 原則として移行処理は書かず、スキーマを変えたら `db.rs` の `SCHEMA_VERSION` を上げて、版が違うキャッシュは作り直す。読書位置 (`reading_state` テーブル) も、正は共有ファイルの方にある取り込み済みのキャッシュ。版が違えば（古くても新しくても）作り直すので、作り直しで消えて困るものを DB にだけ置かない（手で付けた状態は `reading-marks.json`、読了の控えは `reading-history.json` が正）。ただし版 18 のキャッシュだけは、全冊の読み直しを避けるため、作り直さずに版 19 へ移す（`db.rs` の `MIGRATED_FROM`）。0.3.0 を公開するまでに版 19 へ足す列や表は、版を増やさず、`db.rs` の `SCHEMA_REVISION` を 1 つ上げて、`apply_revisions` にその番号の分を足す。すでに版 19 になっている開発中のキャッシュには、`meta` の `schema_revision` が前の番号であれば、足した分が 1 回だけ当たる。改訂の DDL は番号ごとに固定して持ち、あとから最新の形に書き直さない。列や索引を足すときは、新しい番号の `ALTER TABLE` などを `apply_revisions` に足す。作り直したキャッシュも版 18 から移したキャッシュも、同じ改訂を同じ順に当てるので、表と索引の定義は同じになる（`db.rs` のテストで確かめる）。
7. **読書位置としおり・メモ・マーカーの共有ファイルは Hayate Reader と形式を共有し、こちらは読むだけ。** 書き込みを足さない（同時に書くと、どちらが勝つかを決める話が必要になる）。**読書の記録 `reading-log.json`（読んだ時間・読み終えた日）も同じで、Reader が端末ごとに自分の分だけを書き、こちらは足し合わせて読むだけ。**Reader が本ごとに書く表示用の著者の一覧 `authors` は、こちらは読まない（本の著者は自分で走査した書誌から出す。知らない欄として無視し、欄が無くても落ちない。`reading_state.rs` のテスト）。**ファイルの形を変えたら（欄を足すだけでも）`version` を上げる。自分の知る版より新しい `version` のファイルは、解釈せず（無いのと同じ）、書き直しは断り（`ErrorKind::Unsupported`）、ファイルは変えず、`.broken.json` にも退避しない。ほかの端末の新しい版の記録は取り込まない**（`private_file::read_versioned*`。対象は Reader の共有ファイル・同期のフォルダ・こちらが書く `settings.json`・`reading-marks.json`・`reading-history.json`・`library-next.json`。見本は `shared-format/vectors/newer-version.json`、理由は `shared-format/README.md`）。好みだけの `preferences.json`・`window-state.json` は版を持たない（落ちても困らない）。**保存した記録の意味になる計算（本の指紋・Reader の読書位置の数え方・青空文庫の識別子）は、公開後に変えると記録が別の場所を指す。変えたら版を上げて、移行を書く**（`shared-format/README.md` の「公開後に変えにくい計算」。Library が使うのは指紋だけで、位置と識別子は数えない・使わない）。指紋の定義（`fingerprint.rs`）は Reader と同じにし、変えるときは版（`v1`）を上げる。読む大きさの上限（`MAX_FILE_BYTES`）とマーカーの色は Reader と揃える。本棚で付ける状態は `reading_marks.rs`、読了の控えは `reading_history.rs` の別ファイルに書き、DB（キャッシュ）には正を持たせない。フィールド名を変えることは、Reader 側の `reading_state.rs`・`annotations.rs` を変えることでもある。**共有するファイルの形を変えたら、`shared-format/` の見本を両方のリポジトリで同じに直す**（`shared_format_tests` と `npm run shared-format:check` が食い違いを見つける。どちらのアプリも知らないフィールドは無視し、無いフィールドは既定の値で読むので、片方だけ名前を変えても読み込みは失敗せず、値が黙って消える）。**同じ結果を出さなければならない計算**（指紋・ファイルの名前・記録の合わせ方・読む上限・青空文庫の見出しの読み方・`stampAfter` / `stamp_after` など）を変えたら、`shared-format/vectors/` の見本も両方のリポジトリで直す（両方のテストが同じ見本を読む。一覧は `shared-format/README.md`）。共有フォルダでこちらが書くのは `library-next.json`（`next_volume.rs`。Reader は読むだけ）と、利用者が同期の設定を変えたときの `sync.json`（Reader も書く）だけで、パスは `files::resolve_library_file()` を通した実体のパスだけを書く。同期のフォルダの形・名前・合わせ方は Reader の `sync.rs` と揃える。**端末ごとのフォルダには、その端末だけが書く**。同期のフォルダにはパスを書かず、そこから読んだものをパスとして使わない（本は指紋で本棚から探す）。記録を合わせる規則は、どの順に合わせても同じ結果になるものにする（後からした方を採る・外した記録を残す。読書位置は最後に読んだ日時の新しい方、同じ日時なら本の中で進んでいる方（読了の記録、次に本全体の進み具合 `progress` が大きい方。この端末の記録かほかの端末の記録かは関係しない）。進み具合も同じならこの端末の記録、ほかの端末の間では端末の名前の小さい方（印は `updatedAt` の新しい方、同じ日時なら先の記録））。外したことを記録に残さずに一覧から除くと、ほかの端末から戻ってくる。
8. **文言は `@tr` で英語で書き、訳は `translations/<言語>/LC_MESSAGES/hayate-library.po` に置く。** 言語を足すときは、`.po` を作って `src/ui/i18n.rs` の `LANGUAGES` に 1 つ加えるだけにする（ほかに言語の一覧を持たない）。 Rust は文言を持たない（Rust から要る文言は `messages.slint` の関数を呼ぶ）。`@tr` の文言を足したり変えたりしたら `.po` も直す（`src/ui/i18n.rs` のテストが訳の無い文言を見つける）。数で形が変わる文言は `@tr("{n} book" | "{n} books" % count)` の形で書き、`.po` では `msgid_plural` と `msgstr[0]` にする。訳は文言だけで引く（`build.rs` で既定の文脈を外してある）ので、同じ英語には同じ訳が当たる。
9. **Slint の表示を消さない。** Slint は Royalty-free License 2.0 で使っていて、アプリの About の画面の `AboutSlint` か、配布物を置くページの「Made with Slint」のバッジで、Slint を使っていることを示す必要がある。README の両方のバッジと、設定 → ライセンスの `AboutSlint` を残す。
10. **同梱のフォントの OFL 条文を配布物に残す。** 読書 UDゴシックは SIL Open Font License 1.1 で、同梱して配るときは条文と著作権表示を添える。`ui/fonts/DokushoUD/OFL.txt` を `THIRD_PARTY_LICENSES.txt`（設定 → ライセンスにも出る）に載せているのは `scripts/licenses/generate.js` の `COMPONENTS` で、外さない。フォントを足す・替えるときは、同じ手順で条文を載せる。

## 同梱のフォント

画面の標準フォントは読書 UDゴシック（Regular と Bold）。実行ファイルに埋め込むので、リリースの実行ファイルは約 9.5MB 大きい（TTF 2 つの分）。版を上げる手順:

1. `node scripts/fonts/dokusho-ud.js <タグ>`（例 `v1.2.0`）。リリースが変えられない（immutable）ことと、ファイルの SHA-256 が GitHub の示すものと同じことを確かめてから、`ui/fonts/DokushoUD/` と `scripts/fonts/dokusho-ud.json` を書く（**ネットに接続する**。ここでは取れないので、`DokushoUDGothic-Regular.ttf`・`DokushoUDGothic-Bold.ttf`・`OFL.txt` をリリースから取り、SHA-256 を GitHub の digest と比べて置く手でもよい）。
2. `ui/app-window.slint` の `import` のファイル名と、`default-font-family`（家族名）が、新しいフォントと合っているか確かめる。
3. `npm run licenses`（OFL.txt が変わったとき）、`npm run check`。
4. 画面を確かめる: 日本語の太字（見出し・検索の一致の強調）が出ること、英語の字幅で、ボタン・選択欄の幅（`header.slint` の絞り込みの選択欄、`book-dialog.slint` の読書状態の選択欄）が足りること、ハングル・簡体字がシステムのフォントで出ること。動かして、`npm run test:e2e`。
5. 実行ファイルの大きさと、起動から一覧までの時間・RSS を測り、その結果をコミットのメッセージに残す。

## 書き方

- インデントは 2（Rust と `.slint` は 4）、UTF-8 / LF。`.editorconfig` に従う。
- コメントと doc コメントは**日本語**で、既存のスタイル（なぜそう書いたかを説明する短い段落）と書き出し（`//! …`、`// ===== …`）に合わせる。型の注釈・URL・識別子はそのまま書く。
- テストは Rust が各モジュールの `#[cfg(test)]`、画面の通しの確認が `e2e/`。変更に合わせて追加・更新する。
- `src/ui/` では、画面のスレッドの値（`RefCell`）を借りたまま Slint の値を触らない（`ListView` がモデルを読みに来て、二重に借りることになる）。借りる範囲をブロックで閉じてから `notify` や `set_*` を呼ぶ。
- Rust 1.96（`Cargo.toml` の `rust-version` と CI の msrv ジョブを揃える）。Node.js 26 以上（道具と e2e のため。`.node-version` も 26）。
- 日本語の文書（`README.md`・`CONTRIBUTING.md`・`docs/*.md`・紹介のページの文言など）を書く・直すときは [tsuzuri](https://github.com/MaryCache/tsuzuri)（スキル）で行う。新しく書く文章は「書く」、既存の文章の直しは「人の文を読む」の手順に従う。文をまとめて書いてから記録せず、一文ずつ執筆意図を先に決める。言い回しの硬さは読み手で決める（README のような利用者向けは「読める」「使える」のような平易な言い方、仕様や手順は正確さを優先。一律に「〜することができる」「使用できる」にそろえない）。言い回しの推敲（yomiyasu）は tsuzuri の手順の中で行い、yomiyasu だけで済ませない。tsuzuri の記録（`*.tsuzuri/`）はコミットしない。
- 英語の文書は日本語が固まってから書き、節・項目・条件をそろえ、両言語を同じ変更で更新する。突き合わせの手順は [リリースの手順](docs/RELEASING.md) の「英語の文書」に従う。
- 利用者に見える変更を含む PR では、`README.md` と `README.en.md` の両方を更新する。
- 開発の手順、アーキテクチャの図や表、CI のジョブの表は [CONTRIBUTING.md](CONTRIBUTING.md) に置く。
- 構成、開発コマンド、CI のジョブを変えたら、[CONTRIBUTING.md](CONTRIBUTING.md) を更新する。

## リリースとコミット

- リリース、コミットメッセージ、リリースノートの作業の前に [リリースの手順](docs/RELEASING.md) を読む。
- すべてのコミットメッセージを tsuzuri で書き、記録はリポジトリの外に残す（Dependabot のコミットと自動マージのコミットは、docs/RELEASING.md の「Dependabot の PR」の例外）。
- プレリリースのタグは `vX.Y.Z-rc.N` とし、MSI・NSIS・deb・rpm インストーラは作らない。
