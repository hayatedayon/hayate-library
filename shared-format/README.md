# 共有するファイルの見本

Hayate Library と Hayate Reader が読み書きし合うファイルの見本。**このフォルダは 2 つのリポジトリ
（`hayate-library/shared-format/` と `hayate-reader/shared-format/`）で同じ中身にする。**
どちらかで変えたら、もう片方にも同じものを置く（`npm run shared-format:check` が、隣に
もう片方のリポジトリがあれば食い違いを見つける）。

どちらのアプリも、ファイルを読むときは知らないフィールドを無視し、無いフィールドは既定の値で
読む（serde の `default`）。そのため片方だけがフィールドの名前を変えても、読み込みは失敗せず、
値は気づかないうちに既定の値になる。ここの見本はそれをテストで見つけるためのもの。

- **書く側**は、見本を自分の型で読み、書き直した JSON が見本と同じになることを確かめる
  （フィールドの名前を変えると、そのフィールドが落ちて食い違う）
- **読む側**は、見本を自分の型で読み、使う値が取れることを確かめる

値は形を確かめるためのもので、実際のファイルに同時に現れる組み合わせとは限らない（`skip_serializing_if` で
省かれるフィールドも確かめられるよう、空でない値を入れてある）。

| ファイル | 実際の場所 | 書く側 | 読む側 |
| --- | --- | --- | --- |
| `reading-state.json` | 共有フォルダの `reading-state.json` | Reader `reading_state.rs` | Library `reading_state.rs` |
| `reading-log.json` | 共有フォルダの `reading-log.json`、同期のフォルダの `devices/<端末>/reader/reading-log.json`（同じ中身） | Reader `reading_log.rs` | Library `reading_log.rs`（とほかの端末の Library） |
| `annotations-book.json` | 共有フォルダの `annotations/<名前>.json` | Reader `annotations.rs` | Library `annotations.rs` |
| `annotations-index.json` | 共有フォルダの `annotations/index.json` | Reader `annotations.rs` | Library `annotations.rs` |
| `sync.json` | 共有フォルダの `sync.json` | 両方の `sync.rs` | 両方の `sync.rs` |
| `sync-reader-book.json` | 同期のフォルダの `devices/<端末>/reader/books/<名前>.json` | Reader `sync.rs` | Library `sync.rs`（とほかの端末の Reader） |
| `book-organization.json` | Library のデータフォルダ | Library `book_organization.rs` | Library `book_organization.rs` |
| `sync-library-marks.json` | 同期のフォルダの `devices/<端末>/library/marks.json` | Library `sync.rs` | ほかの端末の Library `sync.rs` |
| `library-next.json` | 共有フォルダの `library-next.json` | Library `next_volume.rs` | Reader `next_volume.rs` |
| `reader-app.json` | 共有フォルダの `reader-app.json` | Reader `app_location.rs` | Library `reader_app.rs` |

## 本の著者の一覧 `authors`

本ごとに `author` (最初の 1 人の名前の文字列) を持つ記録 (`reading-state.json` の `books` の各項目、`annotations-book.json`、
`sync-reader-book.json` の最上位と、その中の `state`・`annotations`) には、表示用の著者の一覧 `authors` も書く。
`annotations-index.json`・`sync-library-marks.json` は著者を持たない。

- 形は `[{ "name": "神西清", "role": "trl" }, …]` (書かれた順。`role` は MARC の役割コード `aut`・`trl`・`ill`・`edt` …。
  小文字の英字 1〜8 文字で、書いていなければ空)。**書く側は、一覧が空なら欄ごと書かない** (`skip_serializing_if`)。
  `author` は今までどおり最初の 1 人の名前で、本の識別子 (青空文庫の `aozora:<題名>:<著者>`)・記録の結び付けが使うので、意味も値も変えない
- 名前と役割の組にしたのは、役割の言葉が表示言語で変わるため。「神西清（訳）」「神西清 (translator)」のように言葉まで書くと、
  日本語で書いた記録を英語の画面で読んだときに、役割の言葉だけが日本語のまま出る。コードなら、読んだアプリが
  自分の表示言語で `vectors/creators.json` の規則に従って出せる。名前だけの文字列の一覧にすると、役割が落ちる
- 読む側は、欄が無い・空の記録 (相手の古い書き方、`authors` を持たない本) は `author` の 1 人を出す。欄の中の空の名前の人は読み飛ばし、
  役割は短い小文字のコードだけを残す (そうでなければ空)。Reader は、共有ファイルに持つ人数を 20 人、名前を 200 文字までに抑える
  (本 1 冊の記録を小さく保つため。本を開いているときの表示 (`dc:creator` の 100 人まで) とは別)
- 表示の規則 (並べ方、役割の言葉、`aut` には添えない、名前がその言葉で終わっていれば重ねない) は `vectors/creators.json`
- Reader が書き、Library はこの欄を読まない (本の著者は Library が走査した書誌から出し、`author` も読まない)。Library が読み込むときは
  知らない欄として無視し、欄が無くても、型が違っても落ちない (Library の `reading_state.rs` のテスト)
- 公開前に足した欄なので `version` は上げていない。上の決まりが「欄を足すだけでも上げる」のは、`authors` を知らない古いビルドが
  書き戻すと欄が落ちるため。`authors` を持たないビルドはまだ配られておらず、このあと配るビルドはすべて `authors` を書くので、
  上げても守る相手がいない。**公開した後に欄を足すときは、上げる**
- 記録を合わせるときは `author` と同じ扱い (読書位置は勝った記録の、印は合わせた記録の `author`・`authors` を持つ)。
  `authors` は、その本をその端末で開くたびに、本の最新の書誌に書き直される

## 読んだ時間と読み終えた日 (`reading-log.json`)

本を読み終えた日と、読んでいた時間の記録。**書くのは Reader だけ**で、Library は読んで統計にする。

```
{ "version": 1,
  "books": { "<本の指紋>": {
      "identifier", "title", "author",
      "finishes": [ { "at": "<UTC の日時>", "day": "<端末のローカルの日付>" }, … ],   // 古い順。読み直したらそのたびに 1 つ
      "restarted": true,                       // 最後に読み終えた後で本の前半へ戻ったか (false なら欄ごと書かない)
      "days": { "2026-01-02": { "seconds": 600, "chars": 24000 }, … } } } }   // 日ごとの時間 (秒) と字数
```

- **保存先と形は、次の 3 案を比べて、別のファイル (この端末の分だけ) にした。** (1) `reading-state.json` の本の項目に足す案は、読書位置の保存 (ページをめくるたび、0.5 秒まとめ) のたびに、
  日ごとの記録もファイルごと書き直すことになる。さらに、このファイルは上限 (64 MiB) を超えると読んだのが古い本の項目から落とす (読んだ本の記録と一緒に、利用者が積んできた時間と日が消える)。
  合わせ方も「後に読んだ方が勝つ」で、**足す**記録には合わない。(2) 同期の本ごとのファイル (`sync-reader-book.json`) に足す案は、統計が全部の本を読むために、2 万冊の同期フォルダの本のファイル
  (1 冊で数十 MB になりうる、しおり・マーカー入り) を端末の数だけ開く。(3) 別のファイルに、端末ごとに 1 つ (採用)。**1 つのファイルに全部の本** (年表のように本をまたぐ統計が 1 回の読み込みで済む)、
  書くのは 1 分に 1 回ほど (本を替える・窓を閉じる・後ろへ回るときは待たずに)、何も落とさない。
- **大きさの見積もりと測定。** 1 日 1 冊の記録は 50 バイトほど (`"2026-01-02":{"seconds":1800,"chars":24000}`)、読み終えた 1 回は 70 バイトほど、1 冊の題名・識別子・著者に 120 バイトほど。
  合成の記録 (5 年、毎日 1〜3 冊で 4235 冊日、読んだ本 2000 冊、読み終えた回 2200) の**測った大きさ**は、1 端末にまとめて 423,181 バイト、3 端末に分けると 3 つの合計 645 KB (読書位置の `reading-state.json` は同じ 2000 冊で 1,049,250 バイト)。
  10 年・毎日 3 冊でも 1 MiB に届かない見込み。上限は読書位置のファイルと同じ 64 MiB。書くときに上限を超える保存は断り (`ErrorKind::StorageFull`)、何も落とさない。
- **本の鍵は指紋** (パスは書かない。端末ごとに違い、本の場所を外へ出さないため)。指紋を作れなかった本は記録しない。本のファイルを編集して指紋が変われば、別の本の記録になる (今までの分は、題名つきで残る)。
- **同期。** 同期のフォルダには、この端末のファイルを**そのまま**置く (`devices/<端末>/reader/reading-log.json`)。**ほかの端末の記録は取り込んで書き直さない**ので、端末をまたいで同じ時間が二重に足されることはない
  (時間は端末ごとの合計で、読書位置の「後に読んだ方が勝つ」とは違い、足す)。足し合わせるのは読む側 (`vectors/reading-log.json` の `merge`)。この端末の分は共有フォルダのファイルを、ほかの端末の分は同期のフォルダのファイルを読む
  (この端末の同期のフォルダのコピーは読まない)。

### 時間の数え方 (Reader)

窓が前にあって見えていて、操作 (キー・クリック・ホイール・タッチ) が続いている間だけ数える。**操作と操作の間が 10 分以内なら、その間を読んでいたと数え、超えたらその間は数えない** (席を離れたとみなす)。
10 分は、読む速さを覚えるときの「10 分を超えて画面に残ったページは、ほかのことをしていた」と同じ値 (`readingPace.ts` の `IDLE_LIMIT_MS`)。先を見込んで数えないので、強制終了で失うのは最後の操作より後の分と、書き出す前の
最大 1 分ほど。窓が後ろへ回る・隠れる・閉じるときは、そこまでを同じ規則で数えて止め、戻ったときは戻った時刻から数え直す。日をまたぐ間の操作は、操作の時刻の日付に数える。`days` の 1 日 1 冊の時間は 86400 秒まで。
字数は、先のページへめくったときに、そのページを**読んだと言える**とき (画面に 2 秒〜10 分あり、60〜3000 字/分の範囲。読む速さを覚えるときと同じ判定) に、そのページの字数 (ルビの読みを除く) を足す。
字数とページ数を比べて、字数にした: ページ数は文字の大きさとウィンドウで変わり、期間をまたいで足せない。

### 読み終えた日 (Reader / Library)

- 「読み終えた」の判定は読書位置の `finished` (最後のページにいて、ページ数が確か) と同じだが、**最後のページと前のページを行き来するたびには数えない。** 同じ読み通しは 1 回で、**最後に読み終えた後に本の前半
  (進み具合 0.5 未満) へ戻った**ときだけ、次に最後へ着いたとき新しい 1 回に数える。この「戻った」は `restarted` に残す (閉じて開き直しても変わらない)。読み終えたことのない本は、最初に最後へ着いたときに数える。
  保存してある読書位置の `finished` は、一度立てたら下ろさない値なので使わず、画面が今測った値を使う。
- **日付 (`day`) はその端末のローカルの日付で、数えた時点のもの。** 日時 (`at`) は UTC。端末をまたぐときも、`day` は書かれたまま使い、日時から計算し直さない (時差のある土地に行った端末は、そこの日付で書く)。統計は `day` で年・月に分ける。
- **同じ日の重複と、別々の端末が同じ読み通しを二重に数えない規則** (`vectors/reading-log.json` の `merge`): まず端末ごとの記録で、同じ本・同じ日付 (`day`) の重複を最も古い 1 件だけへ整理する (Reader の保存時と同じ順)。そのうえで端末と手で付けた『読了』を合わせて日時の古い方から順に見て、**同じ本・同じ日付 (`day`) は最も古い 1 件だけを残す** (1 冊につき 1 日 1 回まで) とともに、**24 時間より近く (ちょうど 24 時間は近くない)、別の出どころの
  残した日時があれば落とす。** 同じ端末で別の日なら 24 時間以内でも残す。同じ日時なら端末の記録が先。端末が同期で遅れて、別の端末でも最後のページへ着いたときの重なりを 1 回にするため
  (同期が済んでいれば、後の端末は読み終えた位置から開くので、重ならない)。
- **Library の本棚で手で付けた『読了』は、付けた日時 (`set_at`) のその端末のローカルの日付を、読み終えた日に足す。** Reader の記録と 24 時間以内に重なれば、Reader の記録だけを数える。手で付けた状態は 1 冊に 1 つなので、
  1 冊につき 1 回まで。『読了』を外せば数えない。Library は自分のファイル (`reading-marks.json`) にだけ書き、`reading-log.json` には書かない。
- 公開前に足したファイルなので、読書の記録を持たない古い版の Reader が読み終えた本は、数えない (移行はしない)。

### 読み込みの決まり

- 知らないフィールドは無視し、無いフィールドは既定の値で読む。`version` は 1 で、**自分の知る版より新しいファイルは読まず、書き直さない** (`vectors/newer-version.json` の `readingLog`)。壊れたファイルは `.broken.json` に退避して空から始める。
- 読む側 (Library) は、指紋の形をしていない鍵、暦にない日付、形の違う日時を捨て、1 日 1 冊の時間と字数・1 冊の読み終えた回の数の上限 (`constants.json` の `limits`) で押さえる。

## お気に入り・評価・本棚

- 正本は Library の `book-organization.json`（版 1、256 MiB まで）。本の鍵はパスで、指紋が取れれば `fingerprint` を添える。
- 同期の `library/marks.json`（版 2、64 MiB まで）には同じ項目を `organization` に入れ、本の鍵を指紋にする。
- `collections` は 32 桁の小文字の 16 進 ID ごとの名前。作成時に ID を付け、改名しても変えない。同名でも ID が違えば別の本棚になる。
- `books` に本ごとの `favorite`（true）、`rating`（1〜5）、`memberships`（本棚 ID ごとに true）を持つ。
  それぞれ `value` と UTC のミリ秒付き `updatedAt` を持ち、変更の無い項目は省く。外したり削除したりした項目は `value: null` を日時付きで残す。
- 同じ項目は新しい日時を採る。同じ日時なら null を採り、それ以外は大きい数または辞書順で後の名前を採る。
  同じ指紋の複数の記録も項目ごとにこの順で比べる。移動先の候補が複数なら、パスの昇順の先頭に結ぶ。
  削除された本棚の所属記録は残るが、表示・絞り込みには使わない。

## 新しい版のファイルの扱い (`vectors/newer-version.json`)

公開した後は、利用者が 2 台の端末で版の違うアプリを使ったり、Reader と Library の片方だけを更新したりする。
そのとき、古いアプリが新しい版のファイルを読んで、知らない欄を落として書き戻し、記録を失ってはいけない。
決まりは 1 つで、**両方のアプリの、版 (`version`) を持つすべてのファイルに当てはめる**。

- ファイルの形を変えたら、欄を足すだけでも `version` を上げる (古いビルドが書き戻すと、知らない欄が落ちるため)
- **自分の知る版より新しい `version` のファイルは、解釈しない** (無いファイルと同じに読む)。**書き直す操作は失敗させ**
  (読み込みの時点で断る。Rust では `ErrorKind::Unsupported`)、**ファイルは 1 バイトも変えず、`.broken.json` にも退避しない**。
  Reader は、断った保存を既存の「保存できなかった」の表示 (`stateNotSaved`・`annotationsNotSaved`) で利用者に知らせる
- 同じ版・古い版・`version` の無いファイルは今までどおり読む。解析できない・大きすぎるファイルは、今までどおり
  `<名前>.<時刻>.broken.json` に退避して空から始める (新しい版は壊れたファイルではない)。空・途中で切れた・BOM 付き・UTF-8 でない (Shift_JIS・UTF-16) ファイルも、解析できないものとして同じく退避する (BOM 付きは `read-limits.json` の見本。手で編集して BOM が付いたファイルも退避され、空から始まる。記録は `.broken.json` に残る)
- 同期のフォルダで、ほかの端末の新しい版のファイルは取り込まない (読むだけなので壊しはしないが、知らない形を誤って
  読まないため)。この端末のフォルダに新しい版のファイルがあれば、古いビルドの書き出しで置き換えない
- 版の判定は、最上位のオブジェクトの `version` だけを見る (`newer_version`。中身を貯めずに読み飛ばす)。型が合わない
  `version` は新しい版ではなく、解析できないファイルとして扱う

選ばなかった案: 知らない欄を保って書き戻す (serde の `flatten`) は、入れ子の型 (本ごとの記録・印) のすべてに要り、
2 つのアプリの実装を一致させにくい。新しい版を読めるだけ読む案は、意味が変わった欄を誤って使う。代わりに、更新する
までは古いアプリの機能が減る (読書位置が出ない、保存が断られる) ことを受け入れる。

版を検査しないのは、毎回作り直すだけで記録を持たない `reader-app.json` の Reader の書き込み (Library は読むときに版を見る) と、
`version` を持たない、好みだけの Library の `preferences.json`・`window-state.json`・Reader のウィンドウの大きさ (落ちても利用者は困らない)。

| `vectors/newer-version.json` | 内容 |
| --- | --- |
| `probe` | 中身と、知る版 `known` から、新しい版とみなすか (`newer`) |
| `files` | 種類ごとの、版 99 で形も変わったファイルの中身。どの種類も、読むと無いのと同じ、書き直しは断られてファイルは変わらない |

版の値は `vectors/constants.json` の `formatVersions` (`readingState`・`readingLog`・`annotations`・`sync`・`libraryNext`・`readerApp`) で両方のアプリが確かめる。
本ごとの注釈 `annotations/<名前>.json` にも `version` を持たせた (索引と同じ値)。

## 公開後に変えにくい計算 (変えたら版を上げて、移行を書く)

次の 3 つは、保存した記録の意味そのもの。公開した後に定義を変えると、利用者の読書位置・しおり・マーカーが別の場所を指す、
または本に結び付かなくなる。**変えるときは、記録の `version` (本の指紋は `v1` の部分) を上げ、古い定義で書いた記録を新しい
定義へ直す移行を書く** (移行できないなら、失われるものを決めて文書に書く)。

- **読書位置の数え方** (Reader の `src/reader/textPosition.ts`。しおりの `chapterTextOffset`、マーカーの `start`・`end`。
  Library は位置を数えず、使わない)。章の `#epub-content-wrapper` (無ければ `body`) の下の**すべてのテキストノードを文書の順につなげ、
  UTF-16 の単位で何文字目か**を数える。ただし `rt`・`rp`・`script`・`style`・`title` の中は数えない。要素の境界も段落の区切りも `<br>` も 0 文字。
  **要素の間の空白のテキストノード (章の HTML の整形の改行など) は 1 つずつ数える**ので、位置は章の HTML の空白に左右される
  (青空文庫の変換は要素の間に何も入れない。EPUB は本の書き方しだい)。CSS は見ない (`display:none` の文字も数え、`::before`・`::after`
  は DOM に無いので数えない)。そのため、Reader が章に足す要素 (`#epub-content-wrapper` の外側の包み、擬似要素) は位置を変えないが、
  **包みの中に文字や空白のテキストノードを足す**、章の HTML の空白を変える (青空文庫の変換が行の間に改行を入れる、など)、ルビ・見出しの
  要素を変えることは位置を動かす。固め方は Reader の単体テスト (`textPosition.test.ts` の "the definition of a text position")。共通の
  見本にはしない (Library は数えない)
- **青空文庫のテキストの本の識別子** (Reader の `aozora/mod.rs` の `identifier`。`aozora:<題名>:<著者>`、前後の空白を取る。題名が無ければ空)。
  題名・著者の読み方 (`vectors/aozora-header.json`) から決まり、見本の `identifier` で固めてある (Library は識別子を使わない。
  Library の `identifier` は EPUB の OPF の `dc:identifier` だけ)。記録の `identifier` は、本の記録を探す順 (`book_record.rs`) の 2 番目:
  パスで見つからず、ファイルの指紋でも見つからないとき、**ファイルがもう元の場所に無い記録**に限って識別子で結ぶ。そのため、識別子の作り方
  を変えて失われるのは、「テキストを編集して (指紋が変わり)、移動した」本の記録の引き継ぎだけで、パスと指紋で結ぶ通常の移動には影響しない。
  同期のフォルダの記録は指紋で結ぶので影響しない
- **本の指紋** (`fingerprint.rs`、両方のアプリで同じ。`v1:<長さ>:<FNV-1a 64>`。見本 `vectors/fingerprint.json`)。定義を変えるときは版 (`v1`)
  を上げる。両方の `fingerprint.rs` と `AGENTS.md` に書いてある。上げると、`v1` で書いた記録の指紋は形の判定 (`is_valid`) に合わなくなり、
  読むときに空として落とされる (パスの記録は残る)。そのため、指紋で本を結ぶ記録 (移動した本・同期のフォルダ) は、`v1` も受けて照合し直す
  移行がないと切れる

## 先すぎる日時の扱い

同期の合わせ方は日時の新しい方を採るので、遠い将来の日時の記録が、その後の変更も含めて勝ち続けないよう、日時が「今 + 24 時間」(`constants.json` の `limits.futureSeconds`) より後の項目を、次のように扱う (ちょうど 24 時間先は使う。日時は文字列として比べる)。狙いは「先すぎる日時でいつまでも勝ち続けない」ことで、利用者の記録を消すことではない。

- **ほかの端末の記録の先すぎる項目**は、合わせるとき無いものとして扱う。今回の取り込みで使わないだけで、捨てて書き直すことはしない。読み込みのたびに今の時刻で判定するので、時間が追いつけば、次の取り込みで普通に使われる。
- **この端末の記録の先すぎる項目**は、消さない。合わせるとき、日時を**今の時刻**に直して比べ、保存し直すときも今の時刻を書く (前に時計が進んでいた間に付けたしおり・メモ・マーカー・読書状態などが残る)。内容は残り、ほかの端末のこの後の変更 (今より後の使える日時) には負けられる。今の時刻と同じ日時なら、この端末の記録が勝つ (読書位置は、進んでいる方)。ほかの端末に使える記録が無くても、日時は今に直す。
- 対象: 読書位置 (`lastReadAt`)・一覧から外した日時・しおりとマーカーの `updatedAt`・外した印の `deletedAt`・手で付けた読書状態 (`setAt`)・読了の控え・本の整理 (お気に入り・評価・本棚・所属) の変更の `updatedAt`・読書の記録の読み終えた日時 (`finishes` の `at`・手で付けた『読了』)。日ごとの時間 (`days`) は日付で数えるので当てない。
- `stampAfter` / `stamp_after` は、前の日時が「`now` + 24 時間」より後なら無いものとして `now` を返す (この端末の記録を今に直すこととは別の決まり)。
- 共有ファイルの形は変えないので、`version` は上げない。

ほかの端末の記録は 1 台ずつ読んで合わせ、全部を集めない。1 冊の記録 (Reader の本のファイル) の合計は 128 MiB まで、Library が読む `marks.json` と読書の記録の合計は 1 回の取り込みで 512 MiB まで (`limits.syncBooksTotalBytes`・`syncLibraryTotalBytes`)。超えたら、端末の名前の順で残りの端末は今回は読まない。

## 計算の見本 (`vectors/`)

上の見本は JSON の**形**だけを守る。両方のアプリには、**同じ入力に同じ結果を出さなければならない計算**が
別々の実装で入っていて、片方だけが変わると、テストは両方とも通ったまま、移動した本の記録が結び付かない、
同期の結果が端末で食い違う、といった形で黙って壊れる。`vectors/` はその「入力と期待する結果」の見本で、
両方のリポジトリのテストが同じファイルを読み、自分の実装がその結果を出すことを確かめる (共通のクレートは
作らない)。失敗の表示には、見本のファイルと項目の名前が出る。

- 大きなバイト列は置かず、短い規則で表す。`fingerprint.json` の `bytes` は、`length` 個のバイトで `i` 番目
  (0 から) が `(i * mul + add) % mod`、`set` の `[位置, 値]` で上書きしたもの (`utf8` ならその文字列)
- 期待する結果は、片方の実装の出力を写したものではない。指紋・ハッシュ・ファイルの名前・`stampAfter` は、
  定義 (`AGENTS.md` と doc コメント) から別に計算した値 (使い捨ての Python) で、両方の実装と一致することを
  確かめてある。合わせ方の規則 (`merge-annotations.json`・`sync-state.json`) は、`sync.rs` と `annotations.rs`
  の文書に書かれた規則から手で決めた値
- 「どの順に合わせても同じ結果」の項目には `anyOrder: true` を付けてあり、テストは記録をすべての並べ方で
  合わせる。同じ時刻の読書位置の勝ち方は、進んでいる方 (読了、次に `progress` の大きい方。この端末の記録かほかの
  端末の記録かは関係しない) で、`anyOrder` の項目にもある。進み具合も同じときの、この端末 → 先に読む記録、
  ほかの端末の間では端末の名前の小さい方は、見本の記録では値が同じで見分けられないので、Reader のテストが
  決めている

| ファイル | 何の計算か | Reader | Library |
| --- | --- | --- | --- |
| `vectors/fingerprint.json` | 本の指紋 (長さと先頭・末尾 64 KiB の FNV-1a 64。64 KiB と 128 KiB の前後、先頭と末尾が重なる大きさ、サンプルの外の 1 バイト)、指紋の形の判定 `is_valid`・`length_of` | `fingerprint.rs` の `of_reader`・`is_valid`・`length_of` | `fingerprint.rs` の同名の関数 |
| `vectors/names.json` | ファイルの名前: `hash_hex` (UTF-8 の FNV-1a 64。日本語・Windows の形・大文字小文字・NFC/NFD)、`annotations/` の本のファイルが取りうる名前 `file_names` と `is_book_file`、同期のフォルダの本のファイルの名前 | `fingerprint.rs` の `hash_hex`、`annotations.rs` の `file_names`・`is_book_file`、`sync.rs` の `file_name` | `fingerprint.rs` の `hash_hex`、`annotations.rs` の `file_names`・`is_book_file`、`sync.rs` の `book_file_name` |
| `vectors/constants.json` | 共有フォルダ・同期フォルダの名前、ファイルを読む大きさの上限、1 冊・1 回の取り込みで読む大きさの合計の上限 (`syncBooksTotalBytes`・`syncLibraryTotalBytes`)、許す先の時間 (`futureSeconds`)、zip の項目・`.txt`・展開量の上限 (`zipEntries`・`zipTextEntries`・`zipTextTotalBytes`)、しおり・マーカー・メモの上限、マーカーの色、端末の数の上限、同期の形式の版 | `reading_state.rs`・`annotations.rs`・`sync.rs`・`next_volume.rs`・`app_location.rs`・`lib.rs` の定数 | `reading_state.rs`・`annotations.rs`・`sync.rs`・`next_volume.rs`・`reader_app.rs` の定数 |
| `vectors/read-limits.json` | 共有ファイルの読み方: 上限ちょうどと 1 バイト超え、壊れたファイル、知らないフィールド・無いフィールド、しおり・マーカーの数・メモの長さの上限の前後、マーカーの色 | `shared_file::read_json`、`annotations::sanitize` | `private_file::read_json_checked`、`annotations.rs` の `marks` |
| `vectors/merge-annotations.json` | 同じ本の印 (しおり・メモ・マーカー) の記録を合わせる規則 (`updatedAt` の新しい方、同じ時刻は先の記録、`deleted` より後の変更だけ残す、3 台以上を違う順で、時計の進んだ端末。ほかの端末の `now` + 24 時間より先の日時は使わない・ちょうどは使う・時間が追いつけば使う。この端末 (`local`) の先すぎる印は消さず、日時を `now` に直して残す) | `annotations.rs` の `merge` (と `clamped`) | `annotations.rs` の `merge` |
| `vectors/merge-book-organization.json` | お気に入り・評価・本棚・所属を別々に合わせる規則 (`futureCases`: ほかの端末の `now` + 24 時間より先の変更は使わない・時間が追いつけば使う。この端末 (`local`) の先すぎる変更は消さず、日時を `now` に直して残す) | — | `book_organization.rs` のテスト |
| `vectors/sync-state.json` | 同期のフォルダのほかの端末の記録から、この端末の読書位置がどうなるか (後に読んだ方、同じ時刻なら進んでいる方 (読了、次に `progress` の大きい方。この端末の記録も同じ)、自分の端末の記録・名前の合わない記録・読書位置の無い記録は使わない、3 台以上を違う順で。ほかの端末の `now` + 24 時間より先の記録は使わない。この端末の先すぎる記録は消さず、日時を `now` に直して残す) | `sync.rs` の `pull` (と `reading_state::merge_remote`) | `sync.rs` の `reader_states` と `merge_states` |
| `vectors/sync-settings.json` | 同期の設定 `sync.json` の読み方 (フォルダと端末の名前として使える形)、ほかの端末のフォルダの選び方 (名前の昇順で 64 まで、この端末は除く) | `sync.rs` の `is_device_id`・`is_usable_folder`・`load_settings`・`other_devices` | `sync.rs` の同名の関数 |
| `vectors/stamp-after.json` | 変更の日時の付け方 `stampAfter` (時計の進んだ端末の日時の 1 ミリ秒後、月末・年末・閏日の繰り上がり。`now` + 24 時間より先の日時は無いものとして `now`) | `src/reader/timestamps.ts` の `stampAfter` (`timestamps.test.ts`) | `reading_marks.rs` の `stamp_after` |
| `vectors/reading-log.json` | 読書の記録の `days` の日付の形 (暦にある日付か) と、端末の記録の足し方 `merge` (時間は日ごとに足す、読み終えた日は 24 時間以内の別の出どころを 1 回にする、手で付けた『読了』、順に依らない。ほかの端末の `now` + 24 時間より先の読み終えた日時は外す。この端末 (device が `local`・手で付けた『読了』) のものは外さず、日時を `now` に直す) | `reading_log.rs` の日付の形 (`days`) | `reading_log.rs` の `merge` |
| `vectors/aozora-header.json` | 青空文庫のテキストの符号化 (UTF-8・UTF-8 と UTF-16 の BOM・Shift_JIS) と、見出しから題名と著者を読む規則 (罫線、空行、前後の空白、行の区切り、見出しの行数の上限、翻訳者の行。著者は Library が一覧 `authors`、Reader が先頭の 1 つ `author`) | `aozora/text.rs` の `decode`・`parse` | `scanner/aozora.rs` の `decode_head`・`parse_header` |
| `vectors/zip-kind.json` | `.zip` の 57 件の見本。`entries` からの期待値を `reader` と `library` に分ける (`kind`・断る理由 `error`・青空文庫の `title`)。Reader は青空文庫 / コミック / 単独のテキスト / 開かない、Library は青空文庫 / コミック / 並べない。複数の `.txt` に青空文庫形式が混ざれば、残りが説明か別作品かを決めず `manyTexts`。どれも青空文庫形式でなければ画像 10 枚以上でコミック、単独のテキストと画像 9 枚以下なら Reader だけテキストとして開く。隠しファイル・先頭と末尾の判定・説明 2/3 個と画像 9/10 枚・印の無い短い作品も含む | `zip_book.rs` の `open` と `aozora/text.rs` の `looks_like_aozora` | `scanner/zipbook.rs` の `read` と `scanner/aozora.rs` の `classify` |
| `vectors/newer-version.json` | 自分より新しい版のファイルの扱い (上の節) | `shared_file.rs` の `newer_version`・各モジュールの `shared_vectors_tests` | `private_file.rs` の `newer_version`・各モジュールの `newer_version_tests` |
| `vectors/creators.json` | 本の著者・訳者の読み方と表示。OPF の `dc:creator` と役割 (EPUB 2 の `opf:role`、EPUB 3 の `refines` の `role`。`refines` が優先、短い小文字のコードだけを役割とする、空の名前は数えない、重複は残す、名前の空白は詰める) から、`author`・`authors` (`{ name, role }`)・表示 (日本語・英語。訳・絵・編だけに役割を添える。名前がその言葉で終わっていれば重ねない) を決める 16 件。青空文庫の「〜訳」の行は `aozora-header.json` のまま (名前にそのまま入る) | `epub/opf.rs` の `creators_follow_the_shared_vectors` (`authors`・`author`)、`reader/authors.test.ts` (表示) | `scanner/opf.rs` の `creators_follow_the_shared_vectors` (`authors`・`author`)、`creators.rs` の `display_follows_the_shared_vectors` (表示) |
| `vectors/bookmark-id.json` | Library が `--bookmark=<id>` で Reader に頼むしおりの id (英数字・`-`・`_`、64 バイトまで) | `lib.rs` の `book_from_args` | `reader_app.rs` の `is_bookmark_id` |

テストは Rust の各モジュールの `shared_vectors_tests` (`stampAfter` だけ `timestamps.test.ts`、`zip-kind.json` は `zip_book.rs` と `scanner/zipbook.rs` の `tests`) にある。
見本を読む道具は `shared_format.rs` (`vectors`・`bytes_of` など)。

**見本に入れていない違い** (今の実装が食い違うか、片方にしかない。どちらを正とするかが決まったら見本に足す):
青空文庫のテキストは、Library は先頭の 16 KiB だけを読むので、見出しがそれより長いテキストは Reader と違う (見本には入れない)。
`updatedAt` の形が `YYYY-MM-DDTHH:MM:SS.sssZ` でない日時 (`+09:00` など) は、`stampAfter` と `stamp_after` で
結果が違う (どちらのアプリもこの形では書かない)。同じ id の印を 1 つの記録に 2 回書いた手書きの記録は、2 つ目以降の
記録では選ばれる印が違うことがある。`end <= start` のマーカーは Reader だけが落とす。著者の一覧の人数と名前の長さの上限は Reader だけが持つ (本を開くとき 100 人・200 文字、共有ファイルに書くとき 20 人。Library は走査した書誌の全員を、名前を切らずに出す)。「一覧から外した」(`forgotten`)
は Reader だけが持つ。
`zip-kind.json` の画像は Reader がページにする 4 つの形式 (JPEG・PNG・WebP・GIF) を数える。Library が表紙にできるのは JPEG・PNG・WebP だけ (`files::image_content_type`) なので、GIF だけの zip は本として並ぶが表紙は無い (見本は表紙を見ない)。
