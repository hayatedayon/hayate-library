//! キャッシュ用の SQLite データベース。
//!
//! このデータベースはライブラリを走査して作り直せる純粋なキャッシュなので、
//! スキーマが変わったときは移行せず作り直す。ただし、本のファイルを `book_files` に分けた
//! 版 (19) へは、全冊の読み直しを避けるため、18 から作り直さずに移す (`MIGRATED_FROM`)。
//! 0.3.0 の公開までに版 19 へ足す変更は、版を上げず、`SCHEMA_REVISION` の番号で 1 回ずつ当てる。

use std::path::Path;

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension};

use crate::series;

/// スキーマのバージョン。変えたら既存のキャッシュは作り直される (`MIGRATED_FROM` を除く)
const SCHEMA_VERSION: i64 = 19;

/// この版のキャッシュは、作り直さずに今の版へ移す。`books` の行は残し、`book_files` を足す
/// (`apply_revisions` を最初から当てる)。0.3.0 の公開までに足す列や表は、`SCHEMA_REVISION` を
/// 上げて足し、版は 19 のままにする
const MIGRATED_FROM: i64 = 18;

/// 改訂 1 の `book_files` の DDL。**書き換えない**。改訂 2 以降で列や索引を足すときは、新しい
/// 番号の `ALTER TABLE` などを `apply_revisions` に足す (この定数を最新の形に直すと、18 から
/// 移したキャッシュで、改訂 1 のあとの改訂が同じ列を二重に足して開けなくなる)。
///
/// 本のファイル。1 冊 (`books` の 1 行) が複数のファイルを持てる。`books.epub_path` とその形式・
/// 大きさ・更新時刻・指紋は、代表のファイルの値で、ここの同じファイルの行と同じ値を持つ
/// (`books.epub_path` は、同じ本の `book_files` に必ずある)。代表を選び直しても、一覧の問い合わせ
/// は `books` だけを読めばよい。
///
/// 行を書くのは `book_files.rs` の関数 (走査が呼ぶ `sync_files`、代表の選び直し、指紋を残す
/// `write_fingerprint`) だけで、SQL のトリガーは使わない。本を消すと、行も一緒に消える。
/// 同じファイルが 2 冊の本にあってもよい (どちらの本も行を持ち、片方が奪われない)
const REVISION_1_BOOK_FILES: &str = "
    CREATE TABLE IF NOT EXISTS book_files (
      book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
      path TEXT NOT NULL,
      -- 'epub'・'cbz'・'txt'・'mobi'・'kfx'・'pdf'・'cbt' (scanner::Format::as_str)
      format TEXT NOT NULL,
      file_size INTEGER NOT NULL DEFAULT 0,
      -- books.epub_mtime と同じ (ミリ秒)
      mtime INTEGER NOT NULL DEFAULT 0,
      fingerprint TEXT,
      PRIMARY KEY (book_id, path)
    ) WITHOUT ROWID;
";

/// 改訂 1 の `book_files` の索引。行を入れたあとに作る (入れる前に作ると、1 行ごとに索引も更新する)。
/// 書き換えない
const REVISION_1_BOOK_FILES_INDEXES: &str = "
    -- 記録のパスから本を引く (crate::moved_books)
    CREATE INDEX IF NOT EXISTS idx_book_files_path ON book_files(path);
    -- 同じ大きさのファイルだけを、指紋の候補にする
    CREATE INDEX IF NOT EXISTS idx_book_files_size ON book_files(file_size);
";

/// 版 19 の中の追加の番号。0.3.0 の公開までに版 19 へ足す変更は、この番号を 1 つ上げ、
/// `apply_revisions` にその番号の分を足す。すでに版 19 で開いた開発中のキャッシュには、
/// `meta` の `schema_revision` が前の番号であれば、足した分が 1 回ずつ当たる
const SCHEMA_REVISION: i64 = 1;

/// 番号 `from` より後の追加を、1 つずつ当てる
fn apply_revisions(tx: &Connection, from: i64) -> rusqlite::Result<()> {
    if from < 1 {
        // 1: book_files を、外部キーを持つ今の形で作り直し、books から 1 冊 1 ファイルで入れる。
        // 開発中に使っていたトリガーと古い表を捨てる。0.2.2 に戻したあとの上げ直しでも、0.2.2 は
        // book_files を知らず消さないので、前に作った古い行が残っている (別の本の番号の行が
        // 残る) ため、必ず作り直す
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS book_files_ai;
             DROP TRIGGER IF EXISTS book_files_ad;
             DROP TRIGGER IF EXISTS book_files_au_single;
             DROP TRIGGER IF EXISTS book_files_au_multi;
             DROP TABLE IF EXISTS book_files;",
        )?;
        tx.execute_batch(REVISION_1_BOOK_FILES)?;
        rebuild_book_files(tx)?;
        tx.execute_batch(REVISION_1_BOOK_FILES_INDEXES)?;
    }
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('schema_revision', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [SCHEMA_REVISION.to_string()],
    )?;
    Ok(())
}

/// `book_files` を、`books` の代表のファイルだけ (1 冊 1 ファイル) から作り直す
pub fn rebuild_book_files(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "DELETE FROM book_files;
         INSERT INTO book_files (book_id, path, format, file_size, mtime, fingerprint)
         SELECT id, epub_path, format, file_size, epub_mtime, fingerprint FROM books;",
    )
}

fn schema_revision(conn: &Connection) -> rusqlite::Result<i64> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_revision'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.and_then(|v| v.parse().ok()).unwrap_or(0))
}

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS books (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      -- OPF の本のフォルダ。フォルダに置いただけの本 (metadata.opf の無いもの) は
      -- 本のファイルそのもの
      path TEXT NOT NULL UNIQUE,
      -- 本のファイル。EPUB・CBZ・青空文庫形式のテキストのどれか
      -- (列の名前は EPUB しか扱わなかった頃のまま。読書位置の照合もこの列で行う)
      epub_path TEXT NOT NULL,
      -- 本のファイルの形式。'epub'、'cbz' (コミック)、'txt' (青空文庫形式のテキスト)
      format TEXT NOT NULL DEFAULT 'epub',
      -- 表紙の画像。cover_entry があるときは、この ZIP (EPUB・CBZ) の中の cover_entry
      cover_path TEXT,
      cover_entry TEXT,
      title TEXT NOT NULL DEFAULT '',
      -- 著者の名前だけ (カンマと空白で区切る)。並べ替え・絞り込み・検索の鍵
      authors TEXT NOT NULL DEFAULT '',
      -- 著者と役割 (creators::to_column の JSON)。役割を持つ人がいなければ空。表示のためだけ
      creators TEXT NOT NULL DEFAULT '',
      publisher TEXT NOT NULL DEFAULT '',
      language TEXT NOT NULL DEFAULT '',
      -- 説明文は book_descriptions に分けてある
      published_date TEXT NOT NULL DEFAULT '',
      series TEXT NOT NULL DEFAULT '',
      series_index REAL,
      -- まとめて表示するときのシリーズ。スキャンの最後に update_series_groups で決める。
      -- group_key はまとまりを見分けるキー (series::assign_groups)、group_series は表示名。
      -- 小説と漫画のように、同じ表示名でもキーが違えば別のまとまりになる
      group_key TEXT NOT NULL DEFAULT '',
      group_series TEXT NOT NULL DEFAULT '',
      group_index REAL,
      -- まとめたときの名前。シリーズ名、シリーズに属さない本はタイトル
      group_name TEXT GENERATED ALWAYS AS
        (CASE WHEN group_series = '' THEN title ELSE group_series END) VIRTUAL,
      -- 並べ替え用のキー (natural_key)。並べ替えのたびに変換せず、索引で並べられるように持つ
      title_key TEXT GENERATED ALWAYS AS (natural_key(title)) STORED,
      group_series_key TEXT GENERATED ALWAYS AS (natural_key(group_series)) STORED,
      group_name_key TEXT GENERATED ALWAYS AS (natural_key(group_name)) STORED,
      tags TEXT NOT NULL DEFAULT '',
      file_size INTEGER NOT NULL DEFAULT 0,
      -- 本のファイルの指紋 (crate::fingerprint)。移動した本の記録を探すときに、要る本の分
      -- だけ作って残す (crate::moved_books)。ファイルが変わったら NULL に戻す
      fingerprint TEXT,
      last_modified TEXT NOT NULL DEFAULT '',
      -- 差分スキャン用。metadata.opf と epub の mtime(ms) を持ち、
      -- 変化していなければ再パースを丸ごと省略する
      opf_mtime INTEGER NOT NULL DEFAULT 0,
      epub_mtime INTEGER NOT NULL DEFAULT 0,
      -- 本のフォルダの表紙ファイル (cover.jpg など) の更新時刻と大きさから作る印
      -- (scanner::cover_stamp)。表紙だけを差し替えても metadata.opf と本のファイルは変わらない
      -- ので、これで気づく。縮小した表紙を残すときの鍵でもある。本のファイルの中の表紙は 0
      cover_stamp INTEGER NOT NULL DEFAULT 0,
      -- 表紙ファイルの無い本のフォルダの更新時刻から作る印 (scanner::dir_stamp)。表紙ファイルが
      -- 後から足されると、フォルダの更新時刻が変わるので、それで気づく (stat 1 回で足りる)。
      -- 表紙ファイルのある本と、印を信用できなかったときは 0
      dir_stamp INTEGER NOT NULL DEFAULT 0,
      scanned_at TEXT NOT NULL DEFAULT (datetime('now'))
    );

    CREATE INDEX IF NOT EXISTS idx_books_title ON books(title_key, title);
    -- 著者順と最近追加順は、並べ替えの条件 (library::ListQuery::book_order) と同じ並びの索引にして、
    -- 全冊を並べ替えずに先頭から読めるようにする。著者の降順でも同じ著者の本は巻数の昇順に
    -- 並べるので、逆向きに読むだけでは足りず、降順用の索引も持つ。最近追加は新しい順だけ
    CREATE INDEX IF NOT EXISTS idx_books_authors
      ON books(authors, group_series_key, group_series, group_key, group_index, title_key, title);
    CREATE INDEX IF NOT EXISTS idx_books_authors_desc
      ON books(authors DESC, group_series_key, group_series, group_key, group_index, title_key, title);
    CREATE INDEX IF NOT EXISTS idx_books_published ON books(published_date);
    -- 出版社での絞り込みと、絞り込みの候補 (library::list_filters) を数えるとき
    CREATE INDEX IF NOT EXISTS idx_books_publisher ON books(publisher);
    CREATE INDEX IF NOT EXISTS idx_books_scanned
      ON books(scanned_at DESC, group_series_key, group_series, group_key, group_index, title_key, title);
    CREATE INDEX IF NOT EXISTS idx_books_group_key ON books(group_key);
    -- 移動した本を指紋で探すとき、同じ大きさの本だけを候補にする
    CREATE INDEX IF NOT EXISTS idx_books_file_size ON books(file_size);
    -- 本のファイルから本を引く (詳細を開いたときの指紋、crate::moved_books)
    CREATE INDEX IF NOT EXISTS idx_books_epub_path ON books(epub_path);

    -- 説明文 (metadata.opf 由来の HTML)。1 冊で数 KB あり、使うのは詳細を開いたときだけ。
    -- books に入れておくと 1 ページに数冊しか入らず、並べ替えや絞り込みの候補のように
    -- 全冊をたどる問い合わせが、そのたびに説明文ごと読むことになる (2 万冊で 3 倍ほど遅い)。
    -- 説明文の無い本は行を持たない
    CREATE TABLE IF NOT EXISTS book_descriptions (
      book_id INTEGER PRIMARY KEY,
      description TEXT NOT NULL
    );

    -- タグ 1 つにつき 1 行。books.tags は表示用にそのまま残してある。
    -- 「このタグを持つ本」を索引で引くためと、タグの一覧を数えるために分けて持つ
    CREATE TABLE IF NOT EXISTS book_tags (
      book_id INTEGER NOT NULL,
      tag TEXT NOT NULL,
      PRIMARY KEY (book_id, tag)
    ) WITHOUT ROWID;

    CREATE INDEX IF NOT EXISTS idx_book_tags_tag ON book_tags(tag, book_id);

    -- シリーズでまとめた一覧。まとまりごとに1行を持ち、スキャンの最後に
    -- update_series_groups で作り直す。表示のたびに全冊をまとめ直さずに済むように
    CREATE TABLE IF NOT EXISTS book_groups (
      -- 代表の本。シリーズでは最初の巻、シリーズに属さない本はその本
      book_id INTEGER PRIMARY KEY,
      series_key TEXT NOT NULL,
      series TEXT NOT NULL,
      name TEXT NOT NULL,
      name_key TEXT NOT NULL,
      -- 代表の本の著者
      authors TEXT NOT NULL,
      book_count INTEGER NOT NULL,
      -- いちばん新しい巻のもの
      published_date TEXT NOT NULL,
      scanned_at TEXT NOT NULL
    );

    -- 並べ替えの条件 (library::ListQuery::group_order) と同じ並びの索引。著者の降順と
    -- 最近追加 (新しい順だけ) も、同じ名前のまとまりは名前の昇順に並べるので、向きを合わせて持つ
    CREATE INDEX IF NOT EXISTS idx_groups_name ON book_groups(name_key, name);
    CREATE INDEX IF NOT EXISTS idx_groups_authors ON book_groups(authors, name_key, name);
    CREATE INDEX IF NOT EXISTS idx_groups_authors_desc
      ON book_groups(authors DESC, name_key, name);
    CREATE INDEX IF NOT EXISTS idx_groups_published ON book_groups(published_date, name_key, name);
    CREATE INDEX IF NOT EXISTS idx_groups_scanned ON book_groups(scanned_at DESC, name_key, name);

    -- Hayate Reader が残した読書位置の取り込み先 (crate::reading_state)。
    -- 正は共有ファイルの方で、ここはそれを照合できる形にしただけのキャッシュ。
    -- 1 冊が 2 通りのパスで記録されることがあるので、本ではなくパスを主キーにする
    CREATE TABLE IF NOT EXISTS reading_state (
      epub_path TEXT PRIMARY KEY,
      progress REAL NOT NULL DEFAULT 0,
      finished INTEGER NOT NULL DEFAULT 0,
      last_read_at TEXT NOT NULL DEFAULT ''
    );
    -- 読書状態 (読書中・読了) での絞り込みや、最近読んだ順の抽出で全冊走査を避ける補助索引
    CREATE INDEX IF NOT EXISTS idx_reading_state_finished
      ON reading_state(finished, epub_path);
    CREATE INDEX IF NOT EXISTS idx_reading_state_last_read
      ON reading_state(last_read_at DESC, epub_path)
      WHERE last_read_at <> '';

    -- ほかの端末の Reader が書いた本ごとのファイル (同期のフォルダの reader/books/) から読んだ
    -- 読書位置の控え (crate::remote_reading)。正は同期のフォルダの方で、作り直せる。
    -- stamp (更新時刻と大きさ) が変わっていないファイルは読み直さない。source は '<端末>:<ファイル名>'、
    -- stamp が空なら次の取り込みで読み直す。fingerprint が空なら、読書位置を取り出せなかったファイル
    CREATE TABLE IF NOT EXISTS sync_reading (
      source TEXT PRIMARY KEY,
      stamp TEXT NOT NULL,
      fingerprint TEXT NOT NULL DEFAULT '',
      progress REAL NOT NULL DEFAULT 0,
      finished INTEGER NOT NULL DEFAULT 0,
      last_read_at TEXT NOT NULL DEFAULT ''
    ) WITHOUT ROWID;

    -- お気に入り・評価・コレクションの正は book-organization.json。
    CREATE TABLE IF NOT EXISTS book_organization (
      epub_path TEXT PRIMARY KEY,
      favorite INTEGER NOT NULL,
      rating INTEGER
    );
    -- お気に入り・評価での絞り込みは対象の本だけを部分索引から引く
    CREATE INDEX IF NOT EXISTS idx_book_org_favorite
      ON book_organization(epub_path)
      WHERE favorite = 1;
    CREATE INDEX IF NOT EXISTS idx_book_org_rating
      ON book_organization(rating, epub_path)
      WHERE rating IS NOT NULL;
    CREATE TABLE IF NOT EXISTS collections (
      id TEXT PRIMARY KEY,
      name TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS collection_books (
      collection_id TEXT NOT NULL,
      epub_path TEXT NOT NULL,
      PRIMARY KEY (collection_id, epub_path)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS idx_collection_books_path ON collection_books(epub_path);

    -- Hayate Reader のしおり・メモ・マーカーを、本をまたいで探すためのキャッシュ
    -- (crate::annotation_index)。正は共有フォルダの annotations/ と、同期のフォルダにあるほかの
    -- 端末の記録の方で、ここは作り直せる。
    -- 取り込み元のファイル 1 つ。stamp (更新時刻と大きさ) が変わったものだけ読み直す。
    -- source は、この端末のものが 'local:<ファイル名>'、ほかの端末のものが '<端末>:<ファイル名>'。
    -- record_path・fingerprint はファイルが記録している本のパスと指紋 (どの本のものかを、
    -- ファイルを読み直さずに結び直すため。ほかの端末のものは、パスを持たない)
    CREATE TABLE IF NOT EXISTS annotation_sources (
      source TEXT PRIMARY KEY,
      stamp TEXT NOT NULL,
      record_path TEXT NOT NULL DEFAULT '',
      fingerprint TEXT NOT NULL DEFAULT ''
    ) WITHOUT ROWID;
    -- ファイルがどの本 (books.epub_path) のものか。by_path は、記録しているパスで見つけたもの
    -- (そうでなければ指紋で見つけた。詳細と同じに、パスで見つけた方を先に使う)
    CREATE TABLE IF NOT EXISTS annotation_links (
      source TEXT NOT NULL,
      epub_path TEXT NOT NULL,
      by_path INTEGER NOT NULL,
      PRIMARY KEY (source, epub_path)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS idx_annotation_links_path ON annotation_links(epub_path);
    -- 注釈のある本 (books.epub_path) に付ける番号。注釈の 1 行ごとにパスの文字列を持つと、表とその
    -- 索引にパスが 2 重に入って大きいので、注釈は番号で本を指す
    CREATE TABLE IF NOT EXISTS annotation_books (
      id INTEGER PRIMARY KEY,
      epub_path TEXT NOT NULL UNIQUE
    );
    -- 本ごとに合わせた (端末をまたぎ、消したものを除いた) しおり・メモ・マーカー 1 件。
    -- kind は 0 がしおり、1 がマーカー。passage はしおりのページの書き出し、マーカーを引いた文字列
    CREATE TABLE IF NOT EXISTS annotations (
      id INTEGER PRIMARY KEY,
      book INTEGER NOT NULL,
      mark_id TEXT NOT NULL,
      kind INTEGER NOT NULL,
      color TEXT NOT NULL,
      label TEXT NOT NULL,
      passage TEXT NOT NULL,
      note TEXT NOT NULL,
      -- 検索の対象にする見出し (しおりの見出しだけ。マーカーのものは章の名前なので入れない)
      search_label TEXT NOT NULL,
      page INTEGER NOT NULL,
      progress REAL NOT NULL,
      created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_annotations_book ON annotations(book);
    -- 位置と欄の情報 (detail=none) と文字数の控え (columnsize=0) を持たない。どちらも使わず、
    -- 索引の大きさの半分ほどになる。位置を持たないので、4 文字以上の検索語はフレーズとして
    -- 引けない (crate::annotation_index が、3 文字ずつの語を AND で引いて、一致を確かめる)
    CREATE VIRTUAL TABLE IF NOT EXISTS annotations_fts USING fts5(
      passage, note, search_label,
      content='annotations',
      content_rowid='id',
      tokenize='trigram',
      detail=none,
      columnsize=0
    );

    -- キャッシュの付随情報。どのライブラリを走査した結果か (library_root) と、
    -- 読書位置をいつのファイルから取り込んだか (reading_state_mtime)
    CREATE TABLE IF NOT EXISTS meta (
      key TEXT PRIMARY KEY,
      value TEXT NOT NULL
    );

    -- trigram tokenizer: 日本語のように単語境界が無い言語でも部分一致が効く。
    -- content= で本体を二重に持たない
    CREATE VIRTUAL TABLE IF NOT EXISTS books_fts USING fts5(
      title, authors, tags, series,
      content='books',
      content_rowid='id',
      tokenize='trigram'
    );
";

/// 消えた本の説明文を片づけるトリガー
const DESCRIPTION_TRIGGER: &str = "
    CREATE TRIGGER IF NOT EXISTS books_descriptions_ad AFTER DELETE ON books BEGIN
      DELETE FROM book_descriptions WHERE book_id = old.id;
    END;
";

/// 全文検索インデックスを books テーブルに追従させるトリガー
const FTS_TRIGGERS: &str = "
    CREATE TRIGGER IF NOT EXISTS books_ai AFTER INSERT ON books BEGIN
      INSERT INTO books_fts(rowid, title, authors, tags, series)
      VALUES (new.id, new.title, new.authors, new.tags, new.series);
    END;
    CREATE TRIGGER IF NOT EXISTS books_ad AFTER DELETE ON books BEGIN
      INSERT INTO books_fts(books_fts, rowid, title, authors, tags, series)
      VALUES ('delete', old.id, old.title, old.authors, old.tags, old.series);
    END;
    -- 検索対象の列が変わったときだけ索引を作り直す (指紋の付け足しなどでは作り直さない)
    CREATE TRIGGER IF NOT EXISTS books_au AFTER UPDATE OF title, authors, tags, series ON books BEGIN
      INSERT INTO books_fts(books_fts, rowid, title, authors, tags, series)
      VALUES ('delete', old.id, old.title, old.authors, old.tags, old.series);
      INSERT INTO books_fts(rowid, title, authors, tags, series)
      VALUES (new.id, new.title, new.authors, new.tags, new.series);
    END;
";

/// メモ・マーカーの全文検索インデックスを annotations に追従させるトリガー。行は入れ直すだけで、
/// 書き換えない
pub(crate) const ANNOTATION_TRIGGERS: &str = "
    CREATE TRIGGER IF NOT EXISTS annotations_ai AFTER INSERT ON annotations BEGIN
      INSERT INTO annotations_fts(rowid, passage, note, search_label)
      VALUES (new.id, new.passage, new.note, new.search_label);
    END;
    CREATE TRIGGER IF NOT EXISTS annotations_ad AFTER DELETE ON annotations BEGIN
      INSERT INTO annotations_fts(annotations_fts, rowid, passage, note, search_label)
      VALUES ('delete', old.id, old.passage, old.note, old.search_label);
    END;
";

/// 既定のページキャッシュの大きさ (KiB)
const DEFAULT_CACHE_KB: u32 = 8192;

/// データベースを開き、設定とスキーマを整える
pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    open_with_cache_kb(path, DEFAULT_CACHE_KB)
}

/// ページキャッシュの大きさ (KiB) を指定してデータベースを開く。
/// 主キーで 1 件ずつ引くだけの接続 (`OpenLibrary::cover_db`) は小さいキャッシュで足りる
pub fn open_with_cache_kb(path: &Path, cache_kb: u32) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    restrict_permissions(path);
    // 生成列 (title_key など) の式で使うので、スキーマに触れる前に登録する
    conn.create_scalar_function(
        "natural_key",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        |ctx| {
            let text = ctx
                .get_raw(0)
                .as_str()
                .map_err(|err| rusqlite::Error::UserFunctionError(Box::new(err)))?;
            Ok(natural_key(text))
        },
    )?;
    crate::annotation_index::register(&conn)?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA cache_size = -{cache_kb};
         PRAGMA temp_store = MEMORY;
         PRAGMA busy_timeout = 5000;"
    ))?;
    init_schema(&conn)?;
    Ok(conn)
}

/// 接続が使っていない SQLite のページキャッシュを解放する。取り込みやスキャンの後など、
/// 大きな読み書きを終えた接続がキャッシュを握り続けないように呼ぶ
pub fn shrink_memory(conn: &Connection) {
    let _ = conn.execute_batch("PRAGMA shrink_memory;");
}

/// 数字の並びを数値として比べるための並べ替えキー。キーを文字列として (BINARY で) 比べると
/// 「1, 2, 11, 12」の順になる。
///
/// 数字の並びは、先頭の 0 を除いた数字の前に桁数を付けて書き出す ("12" → "212")。
/// 9桁以上の桁数は '9' の繰り返しで表すので、桁数に上限は無い (10桁 → "91…")。
/// 書き出した先頭は必ず数字なので、数字と数字以外の文字の大小は元の文字列と変わらない。
/// 全角数字 (１２) も数字として扱う。
///
/// 数値として等しい ("01" と "1") ときはキーも等しくなるので、並べるときは
/// 元の文字列を次の条件にする (ORDER BY title_key, title)
pub fn natural_key(text: &str) -> String {
    let mut key = String::with_capacity(text.len() + 4);
    let mut iter = text.char_indices().peekable();
    while let Some((start, raw_ch)) = iter.next() {
        let ch = half_width_digit(raw_ch);
        if !ch.is_ascii_digit() {
            key.push(ch);
            continue;
        }
        // 数字の並びごとにヒープ確保せず、入力のスライスを 2 度たどって書き出す
        let mut sig_start = if ch == '0' { None } else { Some(start) };
        let mut sig_count: usize = usize::from(ch != '0');
        let mut run_end = start + raw_ch.len_utf8();
        while let Some(&(pos, next_raw)) = iter.peek() {
            let digit = half_width_digit(next_raw);
            if !digit.is_ascii_digit() {
                break;
            }
            iter.next();
            run_end = pos + next_raw.len_utf8();
            if sig_start.is_none() {
                if digit != '0' {
                    sig_start = Some(pos);
                    sig_count = 1;
                }
            } else {
                sig_count += 1;
            }
        }
        for _ in 0..(sig_count / 9) {
            key.push('9');
        }
        key.push(char::from(b'0' + (sig_count % 9) as u8));
        if let Some(from) = sig_start {
            for digit in text[from..run_end].chars() {
                key.push(half_width_digit(digit));
            }
        }
    }
    key
}

/// 全角数字を半角にする。それ以外の文字はそのまま
pub fn half_width_digit(ch: char) -> char {
    match ch {
        '０'..='９' => char::from_u32(ch as u32 - '０' as u32 + '0' as u32).unwrap_or(ch),
        _ => ch,
    }
}

/// 蔵書の一覧やファイルの場所を含むので、本人だけが読めるようにする。
/// WAL/SHM ファイルは SQLite が DB ファイルと同じ権限で作る
fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    // スキーマの構築と user_version の更新を 1 つのトランザクションにまとめてあるので、
    // 版が合っていれば表がすべて揃っている。版 19 の中の追加は、番号で 1 回ずつ当てる
    if current == SCHEMA_VERSION {
        let revision = schema_revision(conn)?;
        if revision >= SCHEMA_REVISION {
            return Ok(());
        }
        let tx = conn.unchecked_transaction()?;
        apply_revisions(&tx, revision)?;
        return tx.commit();
    }
    let tx = conn.unchecked_transaction()?;
    if current == MIGRATED_FROM {
        // 作り直さずに移す。books の行はそのまま残し、1 冊 1 ファイルとして book_files を作る。
        // 全冊を読み直さずに済む
        apply_revisions(&tx, 0)?;
        tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        return tx.commit();
    }
    tx.execute_batch(
        "DROP TABLE IF EXISTS book_files;
         DROP TABLE IF EXISTS annotations_fts;
         DROP TABLE IF EXISTS annotations;
         DROP TABLE IF EXISTS annotation_books;
         DROP TABLE IF EXISTS annotation_links;
         DROP TABLE IF EXISTS annotation_sources;
         DROP TABLE IF EXISTS books_fts;
         DROP TABLE IF EXISTS book_groups;
         DROP TABLE IF EXISTS book_descriptions;
         DROP TABLE IF EXISTS books;
         DROP TABLE IF EXISTS book_tags;
         DROP TABLE IF EXISTS reading_state;
         DROP TABLE IF EXISTS sync_reading;
         DROP TABLE IF EXISTS book_organization;
         DROP TABLE IF EXISTS collections;
         DROP TABLE IF EXISTS collection_books;
         DROP TABLE IF EXISTS meta;",
    )?;
    tx.execute_batch(SCHEMA)?;
    tx.execute_batch(DESCRIPTION_TRIGGER)?;
    tx.execute_batch(FTS_TRIGGERS)?;
    tx.execute_batch(ANNOTATION_TRIGGERS)?;
    // 作り直したキャッシュも、18 から移したキャッシュと同じ改訂を、同じ順に当てる
    apply_revisions(&tx, 0)?;
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
    tx.commit()
}

/// キャッシュが指定したライブラリのものか確かめ、違えば中身を消す。
///
/// 記録が無い (初回起動の) キャッシュは、今のライブラリのものとみなして消さない。
///
/// `root` はシンボリックリンクを解決したライブラリの実体のパス。
/// キャッシュを消した場合 true を返す。
pub fn ensure_cache_matches_library(conn: &Connection, root: &Path) -> rusqlite::Result<bool> {
    let root = root.to_string_lossy();
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'library_root'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if stored.as_deref() == Some(root.as_ref()) {
        return Ok(false);
    }

    let has_books: bool =
        conn.query_row("SELECT EXISTS (SELECT 1 FROM books)", [], |row| row.get(0))?;
    let should_clear = stored.is_some() && has_books;

    let tx = conn.unchecked_transaction()?;
    if should_clear {
        clear_books(&tx)?;
    }
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('library_root', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [root.as_ref()],
    )?;
    tx.commit()?;
    Ok(should_clear)
}

/// 書籍と全文検索インデックスを空にする
fn clear_books(conn: &Connection) -> rusqlite::Result<()> {
    // 1行ずつ削除トリガーを走らせず、インデックスはまとめて空にする
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS books_ad;
         DROP TRIGGER IF EXISTS books_descriptions_ad;
         DELETE FROM book_descriptions;
         DELETE FROM book_files;
         DELETE FROM books;
         DELETE FROM book_tags;
         DELETE FROM book_groups;
         INSERT INTO books_fts(books_fts) VALUES('delete-all');
         DROP TRIGGER IF EXISTS annotations_ad;
         DELETE FROM annotations;
         DELETE FROM annotation_books;
         DELETE FROM annotation_links;
         DELETE FROM annotation_sources;
         DELETE FROM meta WHERE key LIKE 'annotations_%';
         INSERT INTO annotations_fts(annotations_fts) VALUES('delete-all');",
    )?;
    conn.execute_batch(ANNOTATION_TRIGGERS)?;
    conn.execute_batch(DESCRIPTION_TRIGGER)?;
    conn.execute_batch(FTS_TRIGGERS)
}

/// 大量に書き込む間だけ全文検索のトリガーを外し、最後にまとめてインデックスを作る。
///
/// 1行ごとに trigram インデックスを更新するより、全部入れてから rebuild する方が速い。
/// 初回スキャンのように大半の行が新規になるときに使う。
pub fn with_fts_deferred<T>(conn: &Connection, work: impl FnOnce() -> T) -> rusqlite::Result<T> {
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS books_ai;
         DROP TRIGGER IF EXISTS books_ad;
         DROP TRIGGER IF EXISTS books_au;",
    )?;
    let result = work();
    // 途中で失敗して抜けた場合もトリガーとインデックスは必ず戻す
    conn.execute_batch(FTS_TRIGGERS)?;
    conn.execute_batch("INSERT INTO books_fts(books_fts) VALUES('rebuild')")?;
    Ok(result)
}

/// シリーズでまとめるときの単位。シリーズに属さない本は1冊で1つのまとまりにする
pub const GROUP_KEY: &str =
    "CASE WHEN books.group_key = '' THEN 'b:' || books.id ELSE 's:' || books.group_key END";

/// 1 冊ぶんのタグを入れ替える。本の upsert と同じトランザクションで呼ぶ
pub fn replace_book_tags(conn: &Connection, book_id: i64, tags: &[String]) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM book_tags WHERE book_id = ?1")?
        .execute([book_id])?;
    let mut insert =
        conn.prepare_cached("INSERT OR IGNORE INTO book_tags (book_id, tag) VALUES (?1, ?2)")?;
    for tag in tags {
        let tag = tag.trim();
        if !tag.is_empty() {
            insert.execute(rusqlite::params![book_id, tag])?;
        }
    }
    Ok(())
}

/// 1 冊ぶんの説明文を入れ替える。本の upsert と同じトランザクションで呼ぶ
pub fn replace_book_description(
    conn: &Connection,
    book_id: i64,
    description: &str,
) -> rusqlite::Result<()> {
    if description.is_empty() {
        conn.prepare_cached("DELETE FROM book_descriptions WHERE book_id = ?1")?
            .execute([book_id])?;
    } else {
        conn.prepare_cached(
            "INSERT INTO book_descriptions (book_id, description) VALUES (?1, ?2)
             ON CONFLICT(book_id) DO UPDATE SET description = excluded.description",
        )?
        .execute(rusqlite::params![book_id, description])?;
    }
    Ok(())
}

/// ライブラリから消えた本のタグを片づける
pub fn drop_orphan_tags(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM book_tags WHERE book_id NOT IN (SELECT id FROM books)",
        [],
    )
}

/// 前回取り込んだときの `stamp` (元にしたファイルの更新時刻)。まだ取り込んでいなければ None
pub fn reading_state_stamp(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM meta WHERE key = 'reading_state_mtime'",
        [],
        |row| row.get(0),
    )
    .optional()
}

/// 共有ファイルの読書位置を取り込み直す。`stamp` (元にしたファイルの更新時刻) が
/// 前回と同じなら何もしない。
///
/// 取り込んだかどうかを返す。正は共有ファイル (と手で付けた状態のファイル) なので、
/// 中身は毎回すべて入れ替える (差分を考えるより、数百行を入れ直す方が速くて間違いが無い)。
pub fn refresh_reading_state(
    conn: &Connection,
    stamp: &str,
    snapshot: &crate::reading_state::Snapshot,
) -> rusqlite::Result<bool> {
    let stored: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'reading_state_mtime'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if stored.as_deref() == Some(stamp) {
        return Ok(false);
    }

    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM reading_state", [])?;
    {
        let mut insert = tx.prepare(
            "INSERT OR REPLACE INTO reading_state (epub_path, progress, finished, last_read_at)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        // 複数の項目が同じパスを指すとき (同じ本を指す古いパスの記録が、同じ今のパスに結びついた
        // など) は、後に読んだ項目を採り、日時が同じなら本の中で進んでいる方 (読了が先、
        // 次に進み具合)。Reader が記録を合わせる規則と同じ。項目の並びには依らない
        let mut chosen: std::collections::BTreeMap<&str, &crate::reading_state::Entry> =
            std::collections::BTreeMap::new();
        for entry in &snapshot.entries {
            for path in &entry.paths {
                let better = chosen.get(path.as_str()).is_none_or(|held| {
                    (entry.last_read_at.as_str(), entry.finished, entry.progress)
                        > (held.last_read_at.as_str(), held.finished, held.progress)
                });
                if better {
                    chosen.insert(path, entry);
                }
            }
        }
        for (path, entry) in chosen {
            insert.execute(rusqlite::params![
                path,
                entry.progress,
                entry.finished,
                entry.last_read_at
            ])?;
        }
    }
    tx.execute(
        "INSERT INTO meta (key, value) VALUES ('reading_state_mtime', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [stamp],
    )?;
    tx.commit()?;
    Ok(true)
}

/// 次の取り込みで、メモ・マーカーの取り込み元のファイルを、今の本棚の本に結び直させる
/// (走査で本が増減・移動したとき。ファイルは読み直さない)
pub fn invalidate_annotation_links(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM meta WHERE key = 'annotations_resolved'", [])?;
    Ok(())
}

/// 取り込んだ読書状態で、その本を最後に読んだ (状態を付けた) 日時
pub fn last_read_at(conn: &Connection, epub_path: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT last_read_at FROM reading_state WHERE epub_path = ?1",
        [epub_path],
        |row| row.get(0),
    )
    .optional()
}

/// 次の問い合わせで読書位置を必ず取り込み直させる。手で状態を付けた直後に使う
/// (更新時刻の粒度より速く付け直されても、古い表示が残らないように)
pub fn invalidate_reading_state(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM meta WHERE key IN ('reading_state_mtime', 'organization_cache_stamp')",
        [],
    )?;
    Ok(())
}

/// 本をまとまりごとに1行にする SELECT。列は book_groups と同じ。
///
/// 代表の本はシリーズの最初の巻で、巻数の無い本は後ろに回す。
/// `from` と `where_clause` で、まとめる本を絞れる (検索に一致した本だけをまとめるとき)。
///
/// シリーズに属さない本は 1 冊で 1 つのまとまりなので、窓関数に通さずにそのまま足す。
/// [`GROUP_KEY`] で全冊を区切ると、1 冊ずつのまとまりのために全冊を文字列のキーで
/// 並べ替えることになり、2 万冊で 4 倍ほど遅い
pub fn group_rows_sql(from: &str, where_clause: &str) -> String {
    let standalone = and_where(where_clause, "books.group_key = ''");
    let in_series = and_where(where_clause, "books.group_key <> ''");
    format!(
        "SELECT books.id AS book_id, books.group_key AS series_key,
           books.group_series AS series, books.group_name AS name,
           books.group_name_key AS name_key, books.authors, 1 AS book_count,
           books.published_date, books.scanned_at
         FROM {from} {standalone}
         UNION ALL
         SELECT book_id, series_key, series, name, name_key, authors, book_count,
           published_date, scanned_at
         FROM (
           SELECT books.id AS book_id, books.group_key AS series_key, books.group_series AS series,
             books.group_name AS name, books.group_name_key AS name_key, books.authors,
             COUNT(*) OVER grp AS book_count,
             MAX(books.published_date) OVER grp AS published_date,
             MAX(books.scanned_at) OVER grp AS scanned_at,
             ROW_NUMBER() OVER (grp ORDER BY books.group_index IS NULL, books.group_index,
                                books.title_key, books.title, books.id) AS rank
           FROM {from} {in_series}
           WINDOW grp AS (PARTITION BY books.group_key)
         )
         WHERE rank = 1"
    )
}

/// `where_clause` (空か "WHERE …") に条件を 1 つ足した WHERE 句
fn and_where(where_clause: &str, condition: &str) -> String {
    match where_clause.strip_prefix("WHERE ") {
        Some(conditions) => format!("WHERE ({conditions}) AND {condition}"),
        None => format!("WHERE {condition}"),
    }
}

/// まとまりの数を数える式 ([`GROUP_KEY`] の数を数えるのと同じ)。シリーズに属さない本は
/// 1 冊ずつ、シリーズはキーごとに 1 つ。1 冊ずつキーの文字列を作らずに数える
pub const GROUP_COUNT: &str = "COALESCE(SUM(books.group_key = ''), 0) \
     + COUNT(DISTINCT NULLIF(books.group_key, ''))";

/// まとまり (book_groups) を決め直す必要があると印を付ける。本を書き込むのと同じ
/// トランザクションで付けるので、決め直す前にスキャンが止まっても、次のスキャンで決め直す
pub fn mark_groups_stale(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES ('groups_stale', '1')
         ON CONFLICT(key) DO NOTHING",
        [],
    )?;
    Ok(())
}

/// 本が書き込まれてから、まだまとまりを決め直していないか
pub fn groups_stale(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'groups_stale')",
        [],
        |row| row.get(0),
    )
}

/// まとめて表示するときのシリーズ (group_key, group_series, group_index) を決め直し、
/// book_groups を作り直す。決め方は series::assign_groups。
///
/// 本の増減で結果が変わるので、スキャンのたびに全体を計算し、値が変わる行だけを書き換える。
/// 作り直している途中の book_groups を一覧に出さないよう、呼び出し側でトランザクションにまとめる
pub fn update_series_groups(conn: &Connection) -> rusqlite::Result<()> {
    // まとまりの計算に使う配列は book_groups の作り直し前に解放し、ピークメモリが重ならないようにする
    {
        let count: usize = conn
            .query_row("SELECT COUNT(*) FROM books", [], |row| row.get::<_, i64>(0))
            .ok()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        let mut books = Vec::with_capacity(count);
        let mut current = Vec::with_capacity(count);
        {
            let mut stmt = conn.prepare(
                "SELECT id, title, series, series_index, group_key, group_series, group_index
                 FROM books",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                books.push(series::BookInput {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    series: row.get(2)?,
                    series_index: row.get(3)?,
                });
                current.push(series::Assignment {
                    key: row.get(4)?,
                    name: row.get(5)?,
                    index: row.get(6)?,
                });
            }
        }

        let assignments = series::assign_groups(&books);
        let mut update = conn.prepare(
            "UPDATE books SET group_key = ?1, group_series = ?2, group_index = ?3 WHERE id = ?4",
        )?;
        for ((book, old), new) in books.iter().zip(&current).zip(&assignments) {
            if old != new {
                update.execute(rusqlite::params![new.key, new.name, new.index, book.id])?;
            }
        }
    }

    conn.execute_batch(&format!(
        "DELETE FROM book_groups;
         INSERT INTO book_groups
           (book_id, series_key, series, name, name_key, authors, book_count,
            published_date, scanned_at)
         {};
         DELETE FROM meta WHERE key = 'groups_stale';",
        group_rows_sql("books", "")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;
    use std::iter::Peekable;

    fn insert(conn: &Connection, path: &str, title: &str) {
        conn.execute(
            "INSERT INTO books (path, epub_path, title) VALUES (?1, ?2, ?3)",
            [path, &format!("{path}/book.epub"), title],
        )
        .unwrap();
    }

    fn fts_count(conn: &Connection, phrase: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM books_fts WHERE books_fts MATCH ?1",
            [format!("\"{phrase}\"")],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[test]
    fn japanese_substring_search_uses_trigram_index() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("t.db")).unwrap();
        insert(&conn, "/lib/a", "吾輩は猫である");
        assert_eq!(fts_count(&conn, "猫であ"), 1);
        assert_eq!(fts_count(&conn, "犬であ"), 0);
    }

    /// 並べ方の定義。数字の並びを数値として比べ、数値として等しければ元の文字列で比べる。
    /// キー (natural_key) で並べた結果がこれと一致することを確かめるために使う
    fn natural_cmp(a: &str, b: &str) -> Ordering {
        fn take_digits(chars: &mut Peekable<impl Iterator<Item = char>>) -> String {
            let mut digits = String::new();
            while let Some(ch) = chars.next_if(char::is_ascii_digit) {
                digits.push(ch);
            }
            digits
        }
        fn compare_numbers(a: &str, b: &str) -> Ordering {
            let a = a.trim_start_matches('0');
            let b = b.trim_start_matches('0');
            a.len().cmp(&b.len()).then_with(|| a.cmp(b))
        }

        let mut left = a.chars().map(half_width_digit).peekable();
        let mut right = b.chars().map(half_width_digit).peekable();
        loop {
            let (l, r) = match (left.peek(), right.peek()) {
                (None, None) => return a.cmp(b),
                (None, Some(_)) => return Ordering::Less,
                (Some(_), None) => return Ordering::Greater,
                (Some(&l), Some(&r)) => (l, r),
            };
            let ordering = if l.is_ascii_digit() && r.is_ascii_digit() {
                compare_numbers(&take_digits(&mut left), &take_digits(&mut right))
            } else {
                left.next();
                right.next();
                l.cmp(&r)
            };
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
    }

    /// ORDER BY title_key, title と同じ比べ方
    fn by_natural_key(a: &str, b: &str) -> Ordering {
        (natural_key(a), a).cmp(&(natural_key(b), b))
    }

    #[test]
    fn natural_key_agrees_with_comparing_numbers_by_value() {
        let samples = [
            "",
            "0",
            "00",
            "007",
            "1",
            "01",
            "9",
            "10",
            "99",
            "100",
            "123456789",
            "999999999",
            "0123456789",
            "1000000000",
            "9999999999",
            "99999999999999999999999",
            "a",
            "a1",
            "a-",
            "a/",
            "a:",
            "a01b",
            "a1b",
            "a1c",
            "a9z",
            "a10",
            "9a",
            "10a",
            "１２",
            "12",
            "1.5",
            "1.10",
            "Vol.01",
            "Vol.1",
            "巻",
            "巻 2",
            "巻 11",
            "巻 ２",
        ];
        for a in samples {
            for b in samples {
                assert_eq!(by_natural_key(a, b), natural_cmp(a, b), "{a:?} と {b:?}");
            }
        }
    }

    #[test]
    fn natural_key_orders_numbers_by_value() {
        let mut titles = vec![
            "はやて冒険譚 11",
            "はやて冒険譚 2",
            "はやて冒険譚",
            "はやて冒険譚 1",
            "はやて冒険譚 １２",
            "はやて冒険譚 010",
            "はやて冒険譚 1.5",
            "はやて冒険譚 99999999999999999999999",
        ];
        titles.sort_by(|a, b| by_natural_key(a, b));
        assert_eq!(
            titles,
            [
                "はやて冒険譚",
                "はやて冒険譚 1",
                "はやて冒険譚 1.5",
                "はやて冒険譚 2",
                "はやて冒険譚 010",
                "はやて冒険譚 11",
                "はやて冒険譚 １２",
                "はやて冒険譚 99999999999999999999999",
            ]
        );
        assert_eq!(by_natural_key("Vol.01", "Vol.1"), "Vol.01".cmp("Vol.1"));
        assert_eq!(by_natural_key("a1", "a-"), Ordering::Greater);
    }

    #[test]
    fn title_key_orders_titles_in_sql() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("t.db")).unwrap();
        for (i, title) in ["巻 1", "巻 11", "巻 12", "巻 2"].iter().enumerate() {
            insert(&conn, &format!("/lib/{i}"), title);
        }
        let mut stmt = conn
            .prepare("SELECT title FROM books ORDER BY title_key, title")
            .unwrap();
        let titles: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(titles, ["巻 1", "巻 2", "巻 11", "巻 12"]);
    }

    #[test]
    fn groups_by_metadata_series_or_title_series_shared_by_two_or_more_books() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("t.db")).unwrap();
        let add = |path: &str, title: &str, series: &str, index: Option<f64>| {
            conn.execute(
                "INSERT INTO books (path, epub_path, title, series, series_index)
                 VALUES (?1, ?1, ?2, ?3, ?4)",
                rusqlite::params![path, title, series, index],
            )
            .unwrap();
        };
        add("/a", "はやて図書室 1", "", None);
        add("/b", "はやて図書室 2", "", None);
        add("/c", "はやて冒険者 1", "", None);
        add("/d", "別の名前 9", "メタデータのシリーズ", Some(3.0));

        let groups = |conn: &Connection| -> Vec<(String, Option<f64>)> {
            conn.prepare("SELECT group_series, group_index FROM books ORDER BY path")
                .unwrap()
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        update_series_groups(&conn).unwrap();
        assert_eq!(
            groups(&conn),
            [
                ("はやて図書室".to_string(), Some(1.0)),
                ("はやて図書室".to_string(), Some(2.0)),
                (String::new(), None),
                ("メタデータのシリーズ".to_string(), Some(3.0)),
            ]
        );

        // 2冊目が消えたら、残った1冊はシリーズから外れる
        conn.execute("DELETE FROM books WHERE path = '/b'", [])
            .unwrap();
        update_series_groups(&conn).unwrap();
        assert_eq!(groups(&conn)[0], (String::new(), None));
    }

    /// 複数の項目が同じパスを指すときは、後に読んだ項目、同じ日時なら本の中で進んでいる方
    /// (読了が先、次に進み具合)。項目の並びには依らない
    #[test]
    fn entries_pointing_at_one_path_are_settled_by_the_rule_whatever_the_order() {
        use crate::reading_state::{Entry, Snapshot};

        let entry = |progress: f64, finished: bool, at: &str| Entry {
            paths: vec!["/b/a.epub".into()],
            fingerprint: String::new(),
            progress,
            finished,
            last_read_at: at.into(),
        };
        let (t1, t2) = ("2026-01-01T00:00:00Z", "2026-01-02T00:00:00Z");
        // (項目、採られる (進み具合, 読了, 日時))
        type Case = (Vec<(f64, bool, &'static str)>, (f64, bool, &'static str));
        let cases: Vec<Case> = vec![
            (vec![(0.9, false, t1), (0.1, false, t2)], (0.1, false, t2)),
            (vec![(0.3, true, t2), (0.9, false, t2)], (0.3, true, t2)),
            (vec![(0.3, false, t2), (0.6, false, t2)], (0.6, false, t2)),
            (vec![(0.3, false, t2), (0.3, false, t2)], (0.3, false, t2)),
        ];
        for (items, expected) in cases {
            for order in crate::shared_format::orders(items.len(), true) {
                let dir = tempfile::tempdir().unwrap();
                let conn = open(&dir.path().join("t.db")).unwrap();
                let snapshot = Snapshot {
                    entries: order
                        .iter()
                        .map(|&i| entry(items[i].0, items[i].1, items[i].2))
                        .collect(),
                };
                assert!(refresh_reading_state(&conn, "1:0", &snapshot).unwrap());
                let rows: Vec<(f64, bool, String)> = conn
                    .prepare("SELECT progress, finished, last_read_at FROM reading_state")
                    .unwrap()
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert_eq!(
                    rows,
                    [(expected.0, expected.1, expected.2.to_string())],
                    "order {order:?}"
                );
            }
        }
    }

    #[test]
    fn imports_the_reading_state_only_when_the_file_changed() {
        use crate::reading_state::{Entry, Snapshot};

        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("t.db")).unwrap();
        let snapshot = Snapshot {
            entries: vec![Entry {
                paths: vec!["/real/a.epub".into(), "/link/a.epub".into()],
                fingerprint: String::new(),
                progress: 0.5,
                finished: false,
                last_read_at: "2026-01-01T00:00:00Z".into(),
            }],
        };

        assert!(refresh_reading_state(&conn, "1000:0", &snapshot).unwrap());
        // 1 冊が 2 通りのパスで引けるように入る
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM reading_state", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 2);

        // 同じ更新時刻なら読み直さない
        assert!(!refresh_reading_state(&conn, "1000:0", &snapshot).unwrap());

        // 取り込み済みの印を消せば、同じ更新時刻でも読み直す
        invalidate_reading_state(&conn).unwrap();
        assert!(refresh_reading_state(&conn, "1000:0", &snapshot).unwrap());

        // ファイルが消えたら (更新時刻 0)、取り込んだ行も消す
        assert!(refresh_reading_state(&conn, "0:0", &Snapshot::default()).unwrap());
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM reading_state", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn switching_library_clears_the_cache_but_first_run_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("t.db")).unwrap();
        insert(&conn, "/lib/a", "吾輩は猫である");

        // 記録が無い初回は消さない
        assert!(!ensure_cache_matches_library(&conn, Path::new("/lib")).unwrap());
        assert!(!ensure_cache_matches_library(&conn, Path::new("/lib")).unwrap());
        assert_eq!(fts_count(&conn, "猫であ"), 1);

        // 別のライブラリに切り替えると、本も全文検索インデックスも消える
        assert!(ensure_cache_matches_library(&conn, Path::new("/other")).unwrap());
        let books: i64 = conn
            .query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))
            .unwrap();
        assert_eq!(books, 0);
        assert_eq!(fts_count(&conn, "猫であ"), 0);

        // トリガーが戻っているので、以後の追加も検索できる
        insert(&conn, "/other/b", "銀河鉄道の夜");
        assert_eq!(fts_count(&conn, "銀河鉄"), 1);
    }

    #[test]
    fn deferred_fts_rebuilds_the_index_afterwards() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("t.db")).unwrap();
        with_fts_deferred(&conn, || insert(&conn, "/lib/a", "羅生門の話")).unwrap();
        assert_eq!(fts_count(&conn, "羅生門"), 1);
    }

    #[cfg(unix)]
    #[test]
    fn database_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        open(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// DB は作り直せるキャッシュ (本の一覧は走査から、読書位置は Reader の共有ファイルから、
    /// 手で付けた状態は reading-marks.json から取り込む)。スキーマの版が違えば、古くても
    /// 新しくても作り直す。作り直しで消えるものが DB にだけあってはならない
    #[test]
    fn a_cache_of_another_schema_version_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        for other in [SCHEMA_VERSION - 2, SCHEMA_VERSION + 1] {
            let conn = open(&file).unwrap();
            insert(&conn, "/lib/a", "吾輩は猫である");
            conn.execute_batch(&format!("PRAGMA user_version = {other}"))
                .unwrap();
            drop(conn);

            let conn = open(&file).unwrap();
            let books: i64 = conn
                .query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))
                .unwrap();
            assert_eq!(books, 0, "user_version {other}");
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, SCHEMA_VERSION);
        }
    }

    /// 18 の形 (book_files が無い) のキャッシュを作る
    fn make_v18(file: &std::path::Path) -> Connection {
        let conn = open(file).unwrap();
        conn.execute_batch(
            "DROP TABLE book_files;
             DELETE FROM meta WHERE key = 'schema_revision';
             PRAGMA user_version = 18;",
        )
        .unwrap();
        conn
    }

    /// 18 のキャッシュは作り直さずに移す。本の行はそのまま残り、book_files ができる。
    /// 全冊を読み直さずに済ませるため
    #[test]
    fn a_version_18_cache_is_migrated_without_losing_books() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        let conn = make_v18(&file);
        conn.execute(
            "INSERT INTO books (path, epub_path, format, file_size, epub_mtime, fingerprint, title)
             VALUES ('/lib/a', '/lib/a/a.epub', 'epub', 11, 22, 'v1:fp', '吾輩は猫である'),
                    ('/lib/b.cbz', '/lib/b.cbz', 'cbz', 33, 44, NULL, 'B')",
            [],
        )
        .unwrap();
        drop(conn);

        let conn = open(&file).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let titles: i64 = conn
            .query_row("SELECT COUNT(*) FROM books WHERE title <> ''", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(titles, 2);
        let mut stmt = conn
            .prepare(
                "SELECT path, format, file_size, mtime, fingerprint FROM book_files ORDER BY path",
            )
            .unwrap();
        let rows: Vec<(String, String, i64, i64, Option<String>)> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "/lib/a/a.epub".into(),
                    "epub".into(),
                    11,
                    22,
                    Some("v1:fp".into())
                ),
                ("/lib/b.cbz".into(), "cbz".into(), 33, 44, None),
            ]
        );
        // 移したあとに本を消せば、ファイルの行も (外部キーの連鎖で) 消える
        conn.execute("DELETE FROM books WHERE path = '/lib/b.cbz'", [])
            .unwrap();
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM book_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 1);
    }

    /// 測定用 (`scripts/measure/` ではなく、`cargo test --release -- --ignored measure_` で使う)。
    /// `HAYATE_MEASURE_DB` の場所に、18 の形で 2 万冊ぶんの合成のキャッシュを作る。本のデータは
    /// リポジトリに入れず、題名・著者・パスは連番から作る
    #[test]
    #[ignore]
    fn measure_make_v18_cache() {
        let file = std::path::PathBuf::from(std::env::var("HAYATE_MEASURE_DB").unwrap());
        let _ = std::fs::remove_file(&file);
        let conn = make_v18(&file);
        let books: i64 = std::env::var("HAYATE_MEASURE_BOOKS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(20_000);
        let tx = conn.unchecked_transaction().unwrap();
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO books (path, epub_path, format, title, authors, publisher,
                                        file_size, epub_mtime, fingerprint, tags)
                     VALUES (?1, ?2, ?3, ?4, ?5, '出版社', ?6, ?7, ?8, 'タグ')",
                )
                .unwrap();
            for n in 0..books {
                let (dir, format, ext) = match n % 4 {
                    0 => (true, "epub", "epub"),
                    1 => (false, "cbz", "cbz"),
                    2 => (true, "epub", "epub"),
                    _ => (false, "txt", "txt"),
                };
                let folder = format!("/lib/{:03}/book-{n}", n % 500);
                let file_path = format!("{folder}/book-{n}.{ext}");
                let path = if dir { folder } else { file_path.clone() };
                stmt.execute(rusqlite::params![
                    path,
                    file_path,
                    format,
                    format!("題名 {n}"),
                    format!("著者 {}", n % 700),
                    1_000_000 + n,
                    1_700_000_000_000i64 + n,
                    if n % 3 == 0 {
                        Some(format!("v1:{n:016x}"))
                    } else {
                        None
                    },
                ])
                .unwrap();
            }
        }
        tx.commit().unwrap();
    }

    /// 測定用。作ってある 18 の形のキャッシュを開いて、19 への移行にかかる時間と、プロセスの
    /// 最大の RSS (VmHWM) を出す
    #[test]
    #[ignore]
    fn measure_migrate_v18_cache() {
        let file = std::path::PathBuf::from(std::env::var("HAYATE_MEASURE_DB").unwrap());
        let started = std::time::Instant::now();
        let conn = open(&file).unwrap();
        let elapsed = started.elapsed();
        let files: i64 = conn
            .query_row("SELECT COUNT(*) FROM book_files", [], |r| r.get(0))
            .unwrap();
        let size = |suffix: &str| {
            std::fs::metadata(format!("{}{suffix}", file.display())).map_or(0, |m| m.len())
        };
        println!("MEASURE db_bytes={} wal_bytes={}", size(""), size("-wal"));
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let hwm = status
            .lines()
            .find(|l| l.starts_with("VmHWM"))
            .unwrap_or("");
        println!(
            "MEASURE migrate_ms={} files={files} {hwm}",
            elapsed.as_millis()
        );
    }

    /// 移したあとに開き直しても、もう一度は移さない (行が増えない)
    #[test]
    fn the_migration_runs_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        let conn = make_v18(&file);
        insert(&conn, "/lib/a", "A");
        drop(conn);
        for _ in 0..2 {
            let conn = open(&file).unwrap();
            let files: i64 = conn
                .query_row("SELECT COUNT(*) FROM book_files", [], |r| r.get(0))
                .unwrap();
            assert_eq!(files, 1);
        }
    }

    fn files_of_cache(conn: &Connection) -> Vec<(i64, String)> {
        let mut stmt = conn
            .prepare("SELECT book_id, path FROM book_files ORDER BY book_id, path")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// 0.2.2 に戻して、また 0.3.0 に上げる。0.2.2 は `book_files` を知らないので、版 18 として作り
    /// 直すときに消さず、外部キーも効かせない。残った古い行を、上げるときに捨てて作り直す
    #[test]
    fn going_back_to_the_old_app_and_up_again_rebuilds_the_file_rows() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        {
            let conn = open(&file).unwrap();
            insert(&conn, "/lib/a", "A");
            rebuild_book_files(&conn).unwrap();
            assert_eq!(files_of_cache(&conn).len(), 1);
        }
        {
            // 0.2.2: 外部キーは効かず、books の行は作り直され、book_files は残る。meta は新しくなる
            let conn = open(&file).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = OFF; DELETE FROM books;")
                .unwrap();
            insert(&conn, "/lib/b", "B");
            conn.execute_batch(
                "DELETE FROM meta WHERE key = 'schema_revision'; PRAGMA user_version = 18;",
            )
            .unwrap();
            let stale: i64 = conn
                .query_row("SELECT COUNT(*) FROM book_files", [], |r| r.get(0))
                .unwrap();
            assert_eq!(stale, 1, "古い行が残っている");
        }
        let conn = open(&file).unwrap();
        let rows = files_of_cache(&conn);
        let expected: Vec<(i64, String)> = conn
            .prepare("SELECT id, epub_path FROM books")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows, expected);
        assert_eq!(rows.len(), 1);
    }

    /// 作り直したキャッシュと、18 から移したキャッシュは、表・索引・トリガーの定義まで同じ
    #[test]
    fn a_fresh_cache_and_a_migrated_one_have_the_same_schema() {
        let dir = tempfile::tempdir().unwrap();
        let schema = |conn: &Connection| -> Vec<(String, String, String, Option<String>)> {
            conn.prepare(
                "SELECT type, name, tbl_name, sql FROM sqlite_master
                 WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
        };
        let fresh = open(&dir.path().join("fresh.db")).unwrap();
        let migrated_file = dir.path().join("migrated.db");
        drop(make_v18(&migrated_file));
        let migrated = open(&migrated_file).unwrap();
        assert_eq!(schema(&fresh), schema(&migrated));
        assert_eq!(
            schema_revision(&fresh).unwrap(),
            schema_revision(&migrated).unwrap()
        );
    }

    /// 3ed24db の形 (主キーが path、トリガーあり、番号なし) の版 19 のキャッシュも、上げ直すと
    /// 今の形になる。トリガーは消え、行は books から作り直される
    #[test]
    fn a_cache_in_the_first_development_form_is_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        {
            let conn = make_v18(&file);
            conn.execute_batch(
                "CREATE TABLE book_files (
                   path TEXT PRIMARY KEY, book_id INTEGER NOT NULL, format TEXT NOT NULL,
                   file_size INTEGER NOT NULL DEFAULT 0, mtime INTEGER NOT NULL DEFAULT 0,
                   fingerprint TEXT) WITHOUT ROWID;
                 CREATE INDEX idx_book_files_book ON book_files(book_id);
                 CREATE TRIGGER book_files_ai AFTER INSERT ON books BEGIN
                   INSERT OR REPLACE INTO book_files (path, book_id, format, file_size, mtime, fingerprint)
                   VALUES (NEW.epub_path, NEW.id, NEW.format, NEW.file_size, NEW.epub_mtime, NEW.fingerprint);
                 END;
                 CREATE TRIGGER book_files_ad AFTER DELETE ON books BEGIN
                   DELETE FROM book_files WHERE book_id = OLD.id;
                 END;
                 PRAGMA user_version = 19;",
            )
            .unwrap();
            insert(&conn, "/lib/a", "A");
            conn.execute(
                "INSERT INTO book_files (path, book_id, format) VALUES ('/stale', 99, 'epub')",
                [],
            )
            .unwrap();
        }
        let conn = open(&file).unwrap();
        let triggers: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'book_files_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(triggers, 0);
        let rows = files_of_cache(&conn);
        let expected: Vec<(i64, String)> = conn
            .prepare("SELECT id, epub_path FROM books")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows, expected);
        assert_eq!(rows.len(), 1);
        assert_eq!(schema_revision(&conn).unwrap(), SCHEMA_REVISION);
    }

    /// 移行が途中で失敗したら、全部巻き戻る (版は 18 のまま、books は無傷、book_files は無い)
    #[test]
    fn a_failed_migration_is_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        {
            let conn = make_v18(&file);
            insert(&conn, "/lib/a", "A");
            // 改訂 1 の途中 (索引の作成) で失敗させる
            conn.execute_batch("CREATE TABLE idx_book_files_size (x)")
                .unwrap();
        }
        assert!(open(&file).is_err());
        let conn = Connection::open(&file).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 18);
        let books: i64 = conn
            .query_row("SELECT COUNT(*) FROM books", [], |r| r.get(0))
            .unwrap();
        assert_eq!(books, 1);
        let has_files: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'book_files'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_files, 0);
    }

    /// 0.3.0 を出す前に版 19 へ足した分は、すでに 19 になっている開発中のキャッシュにも 1 回だけ当たる
    #[test]
    fn an_addition_to_version_19_is_applied_once_to_a_cache_already_at_19() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        {
            let conn = open(&file).unwrap();
            insert(&conn, "/lib/a", "A");
            rebuild_book_files(&conn).unwrap();
            // 版 19 だが、足す前の番号 (0) で作られたキャッシュ。ファイルの行は食い違っている
            conn.execute_batch(
                "DELETE FROM book_files; DELETE FROM meta WHERE key = 'schema_revision';",
            )
            .unwrap();
        }
        let conn = open(&file).unwrap();
        assert_eq!(files_of_cache(&conn).len(), 1);
        assert_eq!(schema_revision(&conn).unwrap(), SCHEMA_REVISION);
        // 番号が合っていれば、もう当てない (消した行は戻らない)
        conn.execute("DELETE FROM book_files", []).unwrap();
        drop(conn);
        let conn = open(&file).unwrap();
        assert!(files_of_cache(&conn).is_empty());
    }

    #[test]
    fn auxiliary_indexes_are_used_for_reading_and_organization_filters() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("t.db")).unwrap();
        let plan = |sql: &str| -> String {
            conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map([], |row| row.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect::<Vec<_>>()
                .join("\n")
        };

        let reading_plan = plan(
            "SELECT books.id FROM books LEFT JOIN reading_state rs ON rs.epub_path = books.epub_path \
             WHERE rs.epub_path IS NOT NULL AND rs.finished = 0",
        );
        assert!(
            reading_plan.contains("idx_reading_state_finished"),
            "{reading_plan}"
        );

        let finished_plan = plan(
            "SELECT books.id FROM books LEFT JOIN reading_state rs ON rs.epub_path = books.epub_path \
             WHERE rs.finished = 1",
        );
        assert!(
            finished_plan.contains("idx_reading_state_finished"),
            "{finished_plan}"
        );

        let fav_plan = plan(
            "SELECT books.id FROM books JOIN book_organization bo ON bo.epub_path = books.epub_path \
             WHERE bo.favorite = 1",
        );
        assert!(fav_plan.contains("idx_book_org_favorite"), "{fav_plan}");

        let rating_plan = plan(
            "SELECT books.id FROM books JOIN book_organization bo ON bo.epub_path = books.epub_path \
             WHERE bo.rating >= 4",
        );
        assert!(rating_plan.contains("idx_book_org_rating"), "{rating_plan}");
    }
}
