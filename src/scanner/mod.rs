//! ライブラリの走査。
//!
//! 本は 2 通りの形で置かれている (探し方は [`walk`])。
//!
//!   Library/
//!     Author Name/
//!       Book Title (ID)/        OPF の本のフォルダ
//!         book.epub             本のファイル (同じ本の別の形式もここに置ける。代表は優先で選ぶ)
//!         metadata.opf          書誌 ([`opf`])
//!         cover.jpg             表紙 (無ければ本のファイルの中の表紙)
//!     Comics/
//!       はやて図書室 01.cbz      フォルダに置いただけの本。書誌と表紙は中から読む ([`archive`])
//!     Aozora/
//!       kokoro.txt              青空文庫形式のテキスト。表題と著者は見出しから読む ([`aozora`])
//!     Kindle/
//!       novel.azw3              MOBI 系・KFX 系・PDF・CBT は、先頭の印だけを確かめて並べる。
//!                               題名はファイルの名前、表紙は代わりの表紙 (本は開かない)
//!
//! フォルダに置いただけの `.kepub`・`.ibooks` は、中身が EPUB なので `.epub` と同じに読む。
//! 読めなくても ZIP であれば、読まずに並べる。
//!
//! OPF の本のフォルダには、EPUB・コミック (.cbz・.cbt)・MOBI 系・KFX 系・PDF・青空文庫形式の
//! テキスト (.txt) を置ける (本を管理するソフトは、ほかの形式の本も同じ形で置く)。同じ形式の
//! ファイルが 2 つ以上あっても、フォルダは 1 冊。見つけたファイルはすべて `book_files` に入れ、
//! 一覧に出す代表は優先で選ぶ。.txt は、ほかに本のファイルが無いときだけ本にする。フォルダに
//! 置いただけの .txt は、青空文庫形式 (凡例か底本の記載がある) のものだけを本にする。
//!
//! 2回目以降は差分スキャンになる。metadata.opf と本のファイルの mtime が前回と
//! 同じ書籍は、readdir も XML の解析も行わず、キャッシュの行にも触らない。
//! 走査で見つからなかった本だけを最後に消す。

pub mod aozora;
pub mod archive;
pub mod opf;
pub mod walk;
pub mod zipbook;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use rusqlite::{named_params, Connection, OptionalExtension};

use crate::db;
use crate::error::UserError;
use opf::{parse_opf, OpfMetadata};
pub use walk::is_loose_book;
use walk::Item;

/// OPF (metadata.opf と EPUB の中の OPF) として読む最大サイズ。長い説明文を含む
/// 本のフォルダの metadata.opf でも数百KB程度
pub const MAX_OPF_BYTES: u64 = 2 * 1024 * 1024;
/// 1回のトランザクションで書き込む本の数
const CHUNK_SIZE: usize = 256;
/// 同時に読む本の数。NAS のように1回あたりの遅延が大きい環境向けに CPU 数より多めにする
const SCAN_THREADS: usize = 16;
/// フォルダの更新時刻の印 (`dir_stamp`) を信用するのに、更新からあけておく時間 (ms)。
/// 単体テストは、作ったばかりのフォルダでも差分スキャンの動きを確かめるので 0 にしてある
/// (あけておく動きは `dir_stamp_at` を直接呼んで確かめる)
#[cfg(not(test))]
const DIR_STAMP_SETTLE_MS: i64 = 3_000;
#[cfg(test)]
const DIR_STAMP_SETTLE_MS: i64 = 0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanProgress {
    pub total: usize,
    pub scanned: usize,
    /// mtime が変わっておらず再解析を省略した件数
    pub skipped: usize,
    /// 新規追加・更新した件数
    pub updated: usize,
    /// ライブラリから消えて削除した件数
    pub removed: usize,
    pub errors: usize,
}

#[derive(Debug)]
pub enum ScanError {
    LibraryUnavailable,
    /// 本を覚えているのに、ライブラリから1冊も見つからなかった。NAS の切断など
    /// フォルダが一時的に空に見えているだけのことがあるので、キャッシュは消さない
    LibraryLooksEmpty,
    Database(rusqlite::Error),
    ThreadPool(String),
}

impl From<rusqlite::Error> for ScanError {
    fn from(err: rusqlite::Error) -> Self {
        ScanError::Database(err)
    }
}

impl ScanError {
    /// 画面に返すエラー。詳細はログにだけ出す
    pub fn user_error(&self) -> UserError {
        match self {
            ScanError::LibraryUnavailable => UserError::new("libraryUnavailable"),
            ScanError::LibraryLooksEmpty => UserError::new("libraryLooksEmpty"),
            ScanError::Database(err) => {
                eprintln!("hayate-library: scan database error: {err}");
                UserError::new("scanDatabase")
            }
            ScanError::ThreadPool(err) => {
                eprintln!("hayate-library: scan thread pool error: {err}");
                UserError::new("scanStart")
            }
        }
    }
}

/// 本のファイルの形式 (books.format)。MOBI 系・KFX 系・PDF・CBT は系統の値で、
/// 画面に出す名前 (AZW3 など) は拡張子から決める
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Epub,
    /// コミック (画像を ZIP にまとめた .cbz)
    Comic,
    /// 青空文庫形式のテキスト
    Text,
    /// MOBI 系 (.mobi・.azw・.azw3・.prc)
    Mobi,
    /// KFX 系 (.kfx・.azw8・.kfx-zip)
    Kfx,
    Pdf,
    /// 画像を tar にまとめたコミック (.cbt)
    ComicTar,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Epub => "epub",
            Format::Comic => "cbz",
            Format::Text => "txt",
            Format::Mobi => "mobi",
            Format::Kfx => "kfx",
            Format::Pdf => "pdf",
            Format::ComicTar => "cbt",
        }
    }

    /// books.format の値から。知らない値は `None` (並べない形)。EPUB とは見なさない
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "epub" => Some(Format::Epub),
            "cbz" => Some(Format::Comic),
            "txt" => Some(Format::Text),
            "mobi" => Some(Format::Mobi),
            "kfx" => Some(Format::Kfx),
            "pdf" => Some(Format::Pdf),
            "cbt" => Some(Format::ComicTar),
            _ => None,
        }
    }

    /// 画面や書き出しに出す形式の名前 (表示言語に依らない)。`extension` は本のファイルの拡張子。
    /// MOBI 系は拡張子で AZW3 と MOBI を分け、`.kepub`・`.ibooks` は EPUB の値のまま EPUB と出す
    pub fn display_name(self, extension: Option<&str>) -> &'static str {
        match self {
            Format::Epub => "EPUB",
            Format::Comic => "CBZ",
            Format::Text => "TXT",
            Format::Mobi => match extension.map(str::to_ascii_lowercase).as_deref() {
                Some("azw3") => "AZW3",
                _ => "MOBI",
            },
            Format::Kfx => "KFX",
            Format::Pdf => "PDF",
            Format::ComicTar => "CBT",
        }
    }
}

struct BookRow {
    path: String,
    epub_path: String,
    format: Format,
    cover_path: Option<String>,
    /// 表紙が本のファイルの中にあるときの、その名前 (cover_path は本のファイル)
    cover_entry: Option<String>,
    metadata: OpfMetadata,
    file_size: i64,
    last_modified: String,
    opf_mtime: i64,
    epub_mtime: i64,
    /// 本のフォルダの表紙ファイル (cover.jpg など) の印 (`cover_stamp`)。本のファイルの
    /// 中の表紙・表紙の無い本は 0
    cover_stamp: i64,
    /// 本のフォルダの更新時刻の印 (`dir_stamp`)。本のファイルや表紙ファイルが足された・
    /// 消されたことに気づくための印 (フォルダに置いただけの本は 0)
    dir_stamp: i64,
    /// 見つけた本のファイルすべて (代表を含む)。同じ本の複数の形式は `book_files` に入る
    files: Vec<crate::book_files::Found>,
}

/// 差分判定に使う、キャッシュに入っている前回の状態
struct Cached {
    epub_path: String,
    file_size: i64,
    opf_mtime: i64,
    epub_mtime: i64,
    /// 表紙ファイルのパス。本のファイルの中の表紙 (`cover_entry` がある) ときは None
    cover_file: Option<String>,
    cover_stamp: i64,
    dir_stamp: i64,
    /// 代表のほかのファイルの (パス、更新時刻、大きさ)。ファイルが 1 つの本は空
    other_files: Vec<(String, i64, i64)>,
}

const UPSERT_SQL: &str = "
    INSERT INTO books
      (path, epub_path, format, cover_path, cover_entry, title, authors, creators, publisher, language,
       published_date, series, series_index, tags,
       file_size, last_modified, opf_mtime, epub_mtime, cover_stamp, dir_stamp, scanned_at)
    VALUES
      (:path, :epub_path, :format, :cover_path, :cover_entry, :title, :authors, :creators, :publisher,
       :language, :published_date, :series, :series_index, :tags,
       :file_size, :last_modified, :opf_mtime, :epub_mtime, :cover_stamp, :dir_stamp,
       datetime('now'))
    ON CONFLICT(path) DO UPDATE SET
      epub_path = excluded.epub_path,
      format = excluded.format,
      cover_path = excluded.cover_path,
      cover_entry = excluded.cover_entry,
      -- 本のファイルが変わっていれば、作ってあった指紋は捨てる (要るときに作り直す)
      fingerprint = CASE
        WHEN books.epub_path = excluded.epub_path AND books.epub_mtime = excluded.epub_mtime
             AND books.file_size = excluded.file_size
        THEN books.fingerprint END,
      title = excluded.title,
      authors = excluded.authors,
      creators = excluded.creators,
      publisher = excluded.publisher,
      language = excluded.language,
      published_date = excluded.published_date,
      series = excluded.series,
      series_index = excluded.series_index,
      tags = excluded.tags,
      file_size = excluded.file_size,
      last_modified = excluded.last_modified,
      opf_mtime = excluded.opf_mtime,
      epub_mtime = excluded.epub_mtime,
      cover_stamp = excluded.cover_stamp,
      dir_stamp = excluded.dir_stamp,
      scanned_at = datetime('now')
    RETURNING id
";

/// ライブラリ全体を走査してキャッシュを更新する。スキャン専用の接続を開いて書き込む
pub fn scan_library(
    db_path: &Path,
    library_path: &Path,
    priority: &crate::book_files::Priority,
    on_progress: &dyn Fn(&ScanProgress),
) -> Result<ScanProgress, ScanError> {
    // シンボリックリンクを解決した実体を基準にする。配信時の「ライブラリの内側か」の判定とそろえるため
    let root = fs::canonicalize(library_path)
        .ok()
        .filter(|path| path.is_dir())
        .ok_or(ScanError::LibraryUnavailable)?;
    let conn = db::open(db_path)?;
    scan_with_connection(&conn, &root, priority, on_progress)
}

/// `priority` は、同じ本の複数のファイルから代表を選ぶ優先。走査の初めに、前の優先で選んだ代表を
/// DB の中だけで選び直す (フォルダは読まない)。ほかのライブラリを開いている間に優先を変えたとき、
/// そのライブラリの本は、次に走査するときに今の優先に追いつく。選び直した本は、更新に数える
pub fn scan_with_connection(
    conn: &Connection,
    root: &Path,
    priority: &crate::book_files::Priority,
    on_progress: &dyn Fn(&ScanProgress),
) -> Result<ScanProgress, ScanError> {
    // 別のライブラリのキャッシュが残っていれば消す
    db::ensure_cache_matches_library(conn, root)?;

    let mut pool = Some(
        rayon::ThreadPoolBuilder::new()
            .num_threads(SCAN_THREADS)
            .build()
            .map_err(|err| ScanError::ThreadPool(err.to_string()))?,
    );

    let listing = pool
        .as_ref()
        .unwrap()
        .install(|| walk::list_books(root))
        .ok_or(ScanError::LibraryUnavailable)?;
    let mut items = Some(listing.items);
    let unreadable = listing.unreadable;
    let total = items.as_ref().unwrap().len();
    let existing: i64 = conn.query_row("SELECT COUNT(*) FROM books", [], |row| row.get(0))?;
    if total == 0 && existing > 0 {
        return Err(ScanError::LibraryLooksEmpty);
    }

    let mut progress = ScanProgress {
        total,
        ..ScanProgress::default()
    };
    progress.updated += crate::book_files::apply_priority(conn, priority)?.len();

    let multi_file_books = if existing == 0 {
        HashSet::new()
    } else {
        multi_file_book_ids(conn)?
    };
    let mut walk = || -> Result<(), ScanError> {
        let pool_ref = pool.as_ref().unwrap();
        let items_ref = items.as_deref().unwrap();
        for chunk in items_ref.chunks(CHUNK_SIZE) {
            // 初回スキャン (キャッシュが空) では既存の行を引く問い合わせを省く
            let cached = if existing == 0 {
                (0..chunk.len()).map(|_| None).collect()
            } else {
                load_cached(conn, chunk, &multi_file_books)?
            };
            let results: Vec<Result<Option<BookRow>, String>> = pool_ref.install(|| {
                chunk
                    .par_iter()
                    .zip(cached.into_par_iter())
                    .map(|(item, cached)| inspect(item, cached, priority))
                    .collect()
            });

            let tx = conn.unchecked_transaction()?;
            {
                let mut upsert = tx.prepare_cached(UPSERT_SQL)?;
                for (item, result) in chunk.iter().zip(results) {
                    let dir = item.path();
                    progress.scanned += 1;
                    match result {
                        Err(reason) => {
                            eprintln!("hayate-library: skipped {}: {reason}", dir.display());
                            // 読めなかっただけでは消えたとみなさない。NAS の一時的な失敗で
                            // 本 (と縮小した表紙) が一覧から消えないよう、前回の行を残す
                            // (走査で見つけた本なので、remove_unseen は消さない)
                            progress.errors += 1;
                        }
                        Ok(Some(mut row)) => {
                            // 本から読んだ書誌は、DB に入れる前に長さと個数を上限に収める
                            row.metadata.clamp();
                            let m = &row.metadata;
                            // RETURNING id: 追加でも更新でも、タグを入れ替える先の本が分かる
                            let book_id: i64 = upsert.query_row(
                                named_params! {
                                    ":path": row.path,
                                    ":epub_path": row.epub_path,
                                    ":format": row.format.as_str(),
                                    ":cover_path": row.cover_path,
                                    ":cover_entry": row.cover_entry,
                                    ":title": m.title,
                                    ":authors": m.authors.join(", "),
                                    ":creators": crate::creators::to_column(&m.creators),
                                    ":publisher": m.publisher,
                                    ":language": m.languages.join(", "),
                                    ":published_date": m.published_date,
                                    ":series": m.series,
                                    ":series_index": m.series_index,
                                    ":tags": m.tags.join(", "),
                                    ":file_size": row.file_size,
                                    ":last_modified": row.last_modified,
                                    ":opf_mtime": row.opf_mtime,
                                    ":epub_mtime": row.epub_mtime,
                                    ":cover_stamp": row.cover_stamp,
                                    ":dir_stamp": row.dir_stamp,
                                },
                                |r| r.get(0),
                            )?;
                            // 見つけたファイルをすべて渡す。代表は優先の順で選ぶ
                            crate::book_files::sync_files(&tx, book_id, &row.files, priority)?;
                            db::replace_book_tags(&tx, book_id, &m.tags)?;
                            db::replace_book_description(&tx, book_id, &m.description)?;
                            if progress.updated == 0 {
                                db::mark_groups_stale(&tx)?;
                            }
                            progress.updated += 1;
                        }
                        Ok(None) => {
                            // 変更が無かったか対象外。行には触らない (走査で見つけた本なので、
                            // remove_unseen は消さない)。変わっていない何千冊もの行を毎回
                            // 書き直すと、そのたびに DB を丸ごと書くことになる
                            progress.skipped += 1;
                        }
                    }
                }
            }
            tx.commit()?;
            on_progress(&progress);
        }
        // FTS5 の一括再構築やシリーズ集計と重ならないよう、走査スレッドと不要な一覧を先に手放す
        pool.take();
        if existing == 0 {
            items.take();
        }
        Ok(())
    };

    if existing == 0 {
        // 初回は大半の行が新規になるので、全文検索インデックスは最後にまとめて作る
        db::with_fts_deferred(conn, walk)??;
    } else {
        walk()?;
    }
    pool.take();

    // 今回の走査で見なかった行 = ライブラリから消えた本。
    // 削除とまとめ直しを1つのトランザクションにして、一覧に途中の状態を見せない。
    // 走査一覧はソート済みなので HashSet を別途作らず二分探索で照合し、シリーズ集計の前に解放する
    let tx = conn.unchecked_transaction()?;
    if let Some(items) = items.take() {
        progress.removed = remove_unseen(&tx, &items, &unreadable)?;
        drop(items);
    }
    drop(unreadable);
    if progress.removed > 0 {
        db::drop_orphan_tags(&tx)?;
    }
    // 本が 1 冊も増えも減りも変わりもしなければ、まとまりも変わらない
    if progress.removed > 0 || db::groups_stale(&tx)? {
        db::update_series_groups(&tx)?;
    }
    tx.commit()?;
    on_progress(&progress);
    Ok(progress)
}

/// 複数のファイルを持つ本の番号。ほとんどの本はファイルが 1 つなので、走査の初めに 1 回だけ引く
fn multi_file_book_ids(conn: &Connection) -> rusqlite::Result<HashSet<i64>> {
    conn.prepare("SELECT book_id FROM book_files GROUP BY book_id HAVING COUNT(*) > 1")?
        .query_map([], |row| row.get(0))?
        .collect()
}

fn load_cached(
    conn: &Connection,
    items: &[Item],
    multi_file_books: &HashSet<i64>,
) -> rusqlite::Result<Vec<Option<Cached>>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, epub_path, file_size, opf_mtime, epub_mtime,
                    CASE WHEN cover_entry IS NULL THEN cover_path END, cover_stamp, dir_stamp
             FROM books WHERE path = ?1",
    )?;
    items
        .iter()
        .map(|item| {
            let path = item.path().to_string_lossy();
            let found = stmt
                .query_row([path.as_ref()], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        Cached {
                            epub_path: row.get(1)?,
                            file_size: row.get(2)?,
                            opf_mtime: row.get(3)?,
                            epub_mtime: row.get(4)?,
                            cover_file: row.get(5)?,
                            cover_stamp: row.get(6)?,
                            dir_stamp: row.get(7)?,
                            other_files: Vec::new(),
                        },
                    ))
                })
                .optional()?;
            let Some((book_id, mut cached)) = found else {
                return Ok(None);
            };
            // ファイルが 1 つの本 (ほとんどの本) は、books の行だけで足りる
            if multi_file_books.contains(&book_id) {
                let mut others = conn.prepare_cached(
                    "SELECT path, mtime, file_size FROM book_files
                     WHERE book_id = ?1 AND path <> ?2",
                )?;
                cached.other_files = others
                    .query_map(rusqlite::params![book_id, cached.epub_path], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
            }
            Ok(Some(cached))
        })
        .collect()
}

/// 今回の走査で見なかった本 (ライブラリから消えた本) を消し、消した数を返す。
/// 中を読めなかったフォルダの下にある本は、消えたとみなさずに残す。
/// `items` は `walk::list_books` が `Path` 順に並べてある前提で二分探索する
fn remove_unseen(
    conn: &Connection,
    items: &[Item],
    unreadable: &[PathBuf],
) -> rusqlite::Result<usize> {
    // 非 UTF-8 パスは DB に置換文字 (to_string_lossy) で入っているため、稀な該当項目だけ別に持つ
    let non_utf8: Vec<String> = items
        .iter()
        .filter(|item| item.path().to_str().is_none())
        .map(|item| item.path().to_string_lossy().into_owned())
        .collect();

    let mut gone = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT id, path FROM books")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let path = row.get_ref(1)?.as_str()?;
            if items
                .binary_search_by(|item| item.path().cmp(Path::new(path)))
                .is_ok()
                || (!non_utf8.is_empty() && non_utf8.iter().any(|p| p == path))
            {
                continue;
            }
            if unreadable
                .iter()
                .any(|dir| Path::new(path).starts_with(dir))
            {
                eprintln!("hayate-library: kept {path}: its folder could not be read");
                continue;
            }
            gone.push(row.get::<_, i64>(0)?);
        }
    }
    let mut delete = conn.prepare_cached("DELETE FROM books WHERE id = ?1")?;
    for id in &gone {
        delete.execute([id])?;
    }
    Ok(gone.len())
}

/// 1冊分の処理。差分が無い・対象外なら Ok(None)、読み込めないなら Err
fn inspect(
    item: &Item,
    cached: Option<Cached>,
    priority: &crate::book_files::Priority,
) -> Result<Option<BookRow>, String> {
    match item {
        Item::Folder(dir) => inspect_folder(dir, cached, priority),
        Item::File(file) => inspect_file(file, cached),
    }
}

/// OPF の本のフォルダ
fn inspect_folder(
    dir: &Path,
    cached: Option<Cached>,
    priority: &crate::book_files::Priority,
) -> Result<Option<BookRow>, String> {
    let opf_path = dir.join("metadata.opf");
    let Some(opf_meta) = regular_file_metadata(&opf_path) else {
        return Ok(None); // metadata.opf が無いフォルダは対象外
    };
    if opf_meta.len() > MAX_OPF_BYTES {
        return Err("metadata.opf が大きすぎるため読み込みません".into());
    }
    let opf_mtime = mtime_ms(&opf_meta);

    // --- 差分なしの高速パス ---
    // 既知の書籍なら、記録済みの本のファイルを直接確認する。readdir も解析もしない
    if let Some(cached) = &cached {
        if let Some(book_meta) = regular_file_metadata(Path::new(&cached.epub_path)) {
            if opf_mtime == cached.opf_mtime
                && mtime_ms(&book_meta) == cached.epub_mtime
                && file_size_of(&book_meta) == cached.file_size
                && other_files_unchanged(cached)
                && cover_unchanged(dir, cached)
            {
                return Ok(None);
            }
        }
    }

    // --- 変更あり、または新規 ---
    // フォルダの更新時刻は、中を読む前に控える。読んだ後に表紙ファイルが足されても、次の
    // 走査で更新時刻が違って見えるように
    let dir_stamp_before = dir_stamp(dir);
    let BookDir {
        files: book_files,
        cover: cover_path,
    } = read_book_dir(dir)?;
    let found: Vec<crate::book_files::Found> = book_files
        .iter()
        .filter_map(|(path, format)| {
            let meta = regular_file_metadata(path)?;
            Some(crate::book_files::Found {
                path: path_string(path),
                format: format.as_str().to_string(),
                file_size: file_size_of(&meta),
                mtime: mtime_ms(&meta),
            })
        })
        .collect();
    // 代表は、一覧に出すファイル (書誌と表紙の読み元でもある)。優先の順で選ぶ
    let Some(primary) = crate::book_files::choose_found(&found, priority) else {
        return Ok(None);
    };
    let Some(format) = Format::from_db(&primary.format) else {
        return Ok(None);
    };
    let book_path = PathBuf::from(&primary.path);
    let Some(book_meta) = regular_file_metadata(&book_path) else {
        return Ok(None);
    };

    // 大きさを見てから読むまでの間に差し替えられても、上限より多くは読まない
    let content = crate::files::read_limited(&opf_path, MAX_OPF_BYTES)
        .ok_or_else(|| "metadata.opf を読み込めないか、大きすぎます".to_string())
        .and_then(|bytes| {
            String::from_utf8(bytes).map_err(|err| format!("metadata.opf を読み込めません: {err}"))
        })?;
    let metadata = parse_opf(&content)?;
    // 表紙ファイルが本のフォルダにあれば、その印を残す (cover.jpg が無ければ、本のファイルの
    // 中の表紙を使うので 0)
    let cover_stamp_now = cover_path
        .as_deref()
        .and_then(regular_file_metadata)
        .map_or(0, |meta| cover_stamp(&meta));
    // フォルダの更新時刻を残す。後から本のファイルや表紙ファイルが足された・消されたことに
    // 気づくため (表紙ファイルの差し替えは、表紙ファイルの印で見る)
    let dir_stamp_now = dir_stamp_before;
    let (cover_path, cover_entry) = match cover_path {
        Some(cover) => (Some(cover), None),
        None => match archive::cover_entry(&book_path, format) {
            Some(entry) => (Some(book_path.clone()), Some(entry)),
            None => (None, None),
        },
    };

    Ok(Some(BookRow {
        path: path_string(dir),
        epub_path: path_string(&book_path),
        format,
        cover_path: cover_path.as_deref().map(path_string),
        cover_entry,
        metadata,
        file_size: file_size_of(&book_meta),
        last_modified: mtime_ms(&book_meta).to_string(),
        opf_mtime,
        epub_mtime: mtime_ms(&book_meta),
        cover_stamp: cover_stamp_now,
        dir_stamp: dir_stamp_now,
        files: found,
    }))
}

/// 代表のほかのファイル (同じ本の別の形式) が、前回の走査から変わっていないか (stat だけ)。
/// 別の形式が足された・消されたことは、フォルダの更新時刻 ([`cover_unchanged`]) で見る
fn other_files_unchanged(cached: &Cached) -> bool {
    cached.other_files.iter().all(|(path, mtime, size)| {
        regular_file_metadata(Path::new(path))
            .is_some_and(|meta| mtime_ms(&meta) == *mtime && file_size_of(&meta) == *size)
    })
}

/// 本のフォルダの表紙とフォルダの中身が、前回の走査から変わっていないか (stat だけ。readdir は
/// しない)。
///
/// - 表紙ファイル (cover.jpg など) があった本: 表紙ファイルの更新時刻と大きさの印を確かめる。
///   差し替えても `metadata.opf` と本のファイルは変わらないため。無くなっていれば
///   (stat できなければ) 変わったとする
/// - どの本でも、フォルダの更新時刻の印を確かめる。表紙ファイルや別の形式の本のファイルが
///   足されれば、フォルダの更新時刻が変わる。残した印が 0 (信用していなかった。[`dir_stamp`]) なら、
///   変わったとして読み直す
fn cover_unchanged(dir: &Path, cached: &Cached) -> bool {
    let cover_unchanged = match &cached.cover_file {
        Some(cover) => regular_file_metadata(Path::new(cover))
            .is_some_and(|meta| cover_stamp(&meta) == cached.cover_stamp),
        None => true,
    };
    cover_unchanged && cached.dir_stamp != 0 && dir_stamp(dir) == cached.dir_stamp
}

/// フォルダに置いただけの本。書誌と表紙は本のファイルの中から読む
fn inspect_file(file: &Path, cached: Option<Cached>) -> Result<Option<BookRow>, String> {
    let is_zip = walk::is_zip(file);
    let loose = walk::loose_format(file);
    if loose.is_none() && !is_zip {
        return Ok(None);
    }
    let Some(meta) = regular_file_metadata(file) else {
        return Ok(None);
    };
    let mtime = mtime_ms(&meta);
    if cached
        .is_some_and(|cached| cached.epub_mtime == mtime && cached.file_size == file_size_of(&meta))
    {
        return Ok(None);
    }

    let (format, inside) = if is_zip {
        // .zip はほかの用途のものがありうるので、本でない zip は並べない。ZIP として読めない
        // ものも、本が壊れたのか本でないのか分からないので、読めなかった本として数えず、
        // 一覧に出さない (理由は標準エラーに残す。キャッシュの行には触らない)
        match zipbook::read(file) {
            Ok(zipbook::Outcome::Book(kind, inside)) => (kind.format(), *inside),
            Ok(zipbook::Outcome::Rejected(_)) => return Ok(None),
            Err(reason) => {
                eprintln!(
                    "hayate-library: not a book, skipped {}: {reason}",
                    file.display()
                );
                return Ok(None);
            }
        }
    } else {
        let format = loose.unwrap_or(Format::Epub);
        let inside = match format {
            Format::Comic => archive::read_comic(file)?,
            Format::Text => match aozora::read(file)? {
                Some(metadata) => archive::Inside {
                    metadata,
                    cover_entry: None,
                },
                // 青空文庫形式でないテキストは本ではない
                None => return Ok(None),
            },
            Format::Epub => match archive::read_epub(file) {
                Ok(inside) => inside,
                // .kepub・.ibooks は、読めなくても ZIP であれば読まずに並べる (.epub は今までどおり
                // 読めなかった本として数える)
                Err(_) if walk::is_epub_variant(file) => unread_inside(file, format)?,
                Err(reason) => return Err(reason),
            },
            // 中身は読まない。先頭の印だけを確かめて、題名はファイルの名前、表紙は代わりの表紙にする
            Format::Mobi | Format::Kfx | Format::Pdf | Format::ComicTar => {
                unread_inside(file, format)?
            }
        };
        (format, inside)
    };
    let mut metadata = inside.metadata;
    // 題名の無い本は、ファイルの名前で呼ぶ
    if metadata.title.trim().is_empty() {
        metadata.title = file
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    Ok(Some(BookRow {
        path: path_string(file),
        epub_path: path_string(file),
        format,
        cover_path: inside.cover_entry.is_some().then(|| path_string(file)),
        cover_entry: inside.cover_entry,
        metadata,
        file_size: file_size_of(&meta),
        last_modified: mtime.to_string(),
        opf_mtime: 0,
        epub_mtime: mtime,
        cover_stamp: 0,
        dir_stamp: 0,
        files: vec![crate::book_files::Found {
            path: path_string(file),
            format: format.as_str().to_string(),
            file_size: file_size_of(&meta),
            mtime,
        }],
    }))
}

/// 本の中身を読まずに並べるときの書誌 (空。題名は呼び出し側がファイルの名前にする) と、表紙 (無い)。
/// 先頭の印がその形式のものでなければ、並べずに `Err` (読めなかった本として数え、前回の行は残す。
/// 利用者が置いたファイルが一覧に出ない理由に気づけるように)。先頭を読めなくても `Err`。
/// 印の確かめは、開くときの確かめ ([`crate::opener`]) と同じ
fn unread_inside(file: &Path, format: Format) -> Result<archive::Inside, String> {
    let head = crate::opener::read_head(file).map_err(|err| format!("先頭を読めません: {err}"))?;
    let looks_right = match format {
        // .kepub・.ibooks は EPUB の値のままで、入れ物は ZIP
        Format::Epub => head.starts_with(&crate::opener::ZIP_SIGNATURE),
        _ => crate::opener::has_signature(&head, format),
    };
    if !looks_right {
        return Err(format!("先頭の印が {} ではありません", format.as_str()));
    }
    Ok(archive::Inside {
        metadata: OpfMetadata::default(),
        cover_entry: None,
    })
}

/// 本のフォルダに置く表紙ファイルの名前 (小文字)。前にあるほど優先する
const COVER_FILE_NAMES: [&str; 5] = [
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "cover.webp",
    "cover.gif",
];

/// 本のフォルダにある本のファイルと表紙
#[derive(Debug, Default)]
struct BookDir {
    /// 本のファイル。パスの順 (readdir の順には依らない)
    files: Vec<(PathBuf, Format)>,
    cover: Option<PathBuf>,
}

/// 本のフォルダの本のファイルの形式。拡張子 (小文字の名前の終わり) で決める
fn folder_book_format(lower_name: &str) -> Option<Format> {
    const EXTENSIONS: [(&str, Format); 14] = [
        (".epub", Format::Epub),
        (".kepub", Format::Epub),
        (".ibooks", Format::Epub),
        (".cbz", Format::Comic),
        (".txt", Format::Text),
        (".mobi", Format::Mobi),
        (".azw", Format::Mobi),
        (".azw3", Format::Mobi),
        (".prc", Format::Mobi),
        (".kfx", Format::Kfx),
        (".azw8", Format::Kfx),
        (".kfx-zip", Format::Kfx),
        (".pdf", Format::Pdf),
        (".cbt", Format::ComicTar),
    ];
    EXTENSIONS
        .iter()
        .find(|(extension, _)| lower_name.ends_with(extension))
        .map(|(_, format)| *format)
}

/// 1度の readdir で本のファイルとカバーを拾う。本のファイルはすべて返し、どれを代表にするかは
/// 優先で決める ([`crate::book_files::choose`])。`.txt` は本とは限らない (青空文庫形式かは
/// 確かめていない) ので、ほかに本のファイルが無いときだけ本のファイルにする。
/// 通常のファイルだけを対象にする。シンボリックリンクはライブラリの外を指せるので辿らない
fn read_book_dir(dir: &Path) -> Result<BookDir, String> {
    let entries = fs::read_dir(dir).map_err(|err| format!("フォルダを読めません: {err}"))?;
    let mut files = Vec::new();
    let mut cover = None;
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if let Some(format) = folder_book_format(&name) {
            files.push((entry.path(), format));
        } else if let Some(rank) = COVER_FILE_NAMES.iter().position(|n| *n == name) {
            // 優先の高い名前を採る。フォルダの中の並びには頼らない
            if cover.as_ref().is_none_or(|(best, _)| rank < *best) {
                cover = Some((rank, entry.path()));
            }
        }
    }
    if files.iter().any(|(_, format)| *format != Format::Text) {
        files.retain(|(_, format)| *format != Format::Text);
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(BookDir {
        files,
        cover: cover.map(|(_, path)| path),
    })
}

/// 通常のファイルなら metadata を返す。存在しない・シンボリックリンク・FIFO などは None
fn regular_file_metadata(path: &Path) -> Option<fs::Metadata> {
    fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.file_type().is_file())
}

fn mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn file_size_of(meta: &fs::Metadata) -> i64 {
    i64::try_from(meta.len()).unwrap_or(i64::MAX)
}

/// 表紙ファイルが差し替わったかを見分ける印 (更新時刻と大きさ)。中身は読まない。
/// 縮小した表紙を残すときの鍵にもなる (library::cover_source)
fn cover_stamp(meta: &fs::Metadata) -> i64 {
    mtime_ms(meta)
        .wrapping_mul(0x9E37_79B9)
        .wrapping_add(file_size_of(meta))
}

/// 本のフォルダの更新時刻 (ms) の印。フォルダの更新時刻は、中のファイルの追加・削除・名前の
/// 変更で変わり、中身の書き換えでは変わらない。表紙ファイルが足されたかを見るにはこれで足りる
/// (表紙ファイルの差し替えは `cover_stamp` で見る)。
///
/// 更新時刻の粒度が粗い (1〜2 秒の) ファイルシステムでは、印を取った直後に足されたファイルが
/// 同じ更新時刻に見えて、気づけない。更新が直近 [`DIR_STAMP_SETTLE_MS`] 以内 (未来の
/// 時刻を含む) のフォルダは信用せず、0 (次の走査で必ず読み直す) にする。読めなければ 0
fn dir_stamp(dir: &Path) -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    dir_stamp_at(dir, now, DIR_STAMP_SETTLE_MS)
}

fn dir_stamp_at(dir: &Path, now: i64, settle_ms: i64) -> i64 {
    let Some(meta) = fs::symlink_metadata(dir)
        .ok()
        .filter(|meta| meta.file_type().is_dir())
    else {
        return 0;
    };
    let modified = mtime_ms(&meta);
    if modified > 0 && now.saturating_sub(modified) >= settle_ms {
        modified
    } else {
        0
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZIP: &[u8] = &[0x50, 0x4b, 0x03, 0x04, 0x14, 0, 0, 0];

    const ALL_FORMATS: [Format; 7] = [
        Format::Epub,
        Format::Comic,
        Format::Text,
        Format::Mobi,
        Format::Kfx,
        Format::Pdf,
        Format::ComicTar,
    ];

    #[test]
    fn format_values_round_trip_through_the_database() {
        for format in ALL_FORMATS {
            assert_eq!(Format::from_db(format.as_str()), Some(format));
        }
        let values: Vec<_> = ALL_FORMATS.iter().map(|f| f.as_str()).collect();
        assert_eq!(values, ["epub", "cbz", "txt", "mobi", "kfx", "pdf", "cbt"]);
    }

    #[test]
    fn unknown_format_values_are_not_treated_as_epub() {
        for value in ["", "EPUB", "azw3", "tar", "pdb", "zzz"] {
            assert_eq!(Format::from_db(value), None, "{value}");
        }
    }

    #[test]
    fn format_display_names_follow_the_extension() {
        assert_eq!(Format::Mobi.display_name(Some("azw3")), "AZW3");
        assert_eq!(Format::Mobi.display_name(Some("AZW3")), "AZW3");
        for ext in ["mobi", "azw", "prc"] {
            assert_eq!(Format::Mobi.display_name(Some(ext)), "MOBI");
        }
        assert_eq!(Format::Mobi.display_name(None), "MOBI");
        assert_eq!(Format::Kfx.display_name(Some("azw8")), "KFX");
        assert_eq!(Format::Epub.display_name(Some("kepub")), "EPUB");
        assert_eq!(Format::Epub.display_name(Some("ibooks")), "EPUB");
    }

    fn opf(title: &str, description: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>{title}</dc:title>
    <dc:creator opf:role="aut">Test Author</dc:creator>
    <dc:description>{description}</dc:description>
  </metadata>
</package>"#
        )
    }

    fn make_book(root: &Path, name: &str, opf: &str) -> PathBuf {
        let dir = root.join("Test Author").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("metadata.opf"), opf).unwrap();
        fs::write(dir.join("book.epub"), ZIP).unwrap();
        dir
    }

    fn titles(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT title FROM books ORDER BY title")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn scan(conn: &Connection, root: &Path) -> ScanProgress {
        let root = fs::canonicalize(root).unwrap();
        scan_with_connection(
            conn,
            &root,
            &crate::book_files::Priority::default(),
            &|_| {},
        )
        .unwrap()
    }

    /// 役割 (訳・絵) は表示のための別の列に持ち、並べ替え・絞り込み・検索の鍵の `authors` は
    /// 名前だけのまま。役割の言葉では探せない
    #[test]
    fn creator_roles_are_kept_apart_from_the_names_that_sort_and_search() {
        use crate::creators::{authors_text, Creator};
        use crate::library::{list_books, ListQuery, QueryParams};
        use crate::ui::i18n::find;

        let tmp = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&tmp.path().join("t.db")).unwrap();
        let library = tmp.path().join("lib");
        make_book(
            &library,
            "Translated",
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>貧しき人々</dc:title>
    <dc:creator opf:role="aut">フョードル・ドストエフスキー</dc:creator>
    <dc:creator opf:role="trl">神西清</dc:creator>
  </metadata>
</package>"#,
        );
        make_book(&library, "Plain", &opf("Plain", ""));
        scan(&conn, &library);

        let list = |q: Option<&str>| {
            let query = ListQuery::new(QueryParams {
                q: q.map(String::from),
                ..QueryParams::default()
            });
            list_books(&conn, &query).unwrap().books
        };
        let books = list(None);
        let translated = books.iter().find(|b| b.title == "貧しき人々").unwrap();
        // 鍵は名前だけ (役割の言葉は入らない)
        assert_eq!(translated.authors, "フョードル・ドストエフスキー, 神西清");
        assert_eq!(
            translated.creators,
            [
                Creator {
                    name: "フョードル・ドストエフスキー".into(),
                    role: "aut".into()
                },
                Creator {
                    name: "神西清".into(),
                    role: "trl".into()
                },
            ]
        );
        let shown = |code: &str| {
            authors_text(
                &translated.creators,
                &translated.authors,
                find(code).unwrap(),
            )
        };
        assert_eq!(shown("ja"), "フョードル・ドストエフスキー, 神西清（訳）");
        assert_eq!(
            shown("en"),
            "フョードル・ドストエフスキー, 神西清 (translator)"
        );

        // 著者だけの本は、表示が名前のまま
        let plain = books.iter().find(|b| b.title == "Plain").unwrap();
        assert_eq!(plain.authors, "Test Author");
        assert_eq!(
            authors_text(&plain.creators, &plain.authors, find("ja").unwrap()),
            "Test Author"
        );

        // 名前では探せて、役割の言葉では探せない
        assert_eq!(list(Some("神西清")).len(), 1);
        assert_eq!(list(Some("translator")).len(), 0);
        assert_eq!(list(Some("神西清（訳）")).len(), 0);
    }

    fn cover_of(conn: &Connection, title: &str) -> (Option<String>, i64) {
        conn.query_row(
            "SELECT cover_path, cover_stamp FROM books WHERE title = ?1",
            [title],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    }

    #[test]
    fn a_replaced_cover_file_is_picked_up_by_the_next_scan() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let one = make_book(lib.path(), "One (1)", &opf("One", ""));
        make_book(lib.path(), "Two (2)", &opf("Two", ""));
        fs::write(one.join("cover.jpg"), b"old cover").unwrap();
        scan(&conn, lib.path());
        let (_, before) = cover_of(&conn, "One");
        assert_ne!(before, 0);

        // 何も変えなければ、読み直さない
        let again = scan(&conn, lib.path());
        assert_eq!((again.updated, again.skipped), (0, 2));

        // metadata.opf と本のファイルはそのままで、表紙だけを差し替える
        fs::write(one.join("cover.jpg"), b"a different, longer cover").unwrap();
        let after_swap = scan(&conn, lib.path());
        assert_eq!((after_swap.updated, after_swap.skipped), (1, 1));
        let (_, after) = cover_of(&conn, "One");
        assert_ne!(after, before);

        // 更新時刻だけが変わった (同じ大きさの別の画像) ときも気づく
        let file = fs::File::options()
            .write(true)
            .open(one.join("cover.jpg"))
            .unwrap();
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
        drop(file);
        assert_eq!(scan(&conn, lib.path()).updated, 1);
        assert_ne!(cover_of(&conn, "One").1, after);
    }

    /// フォルダの更新時刻を、決めた時刻にする (作ったばかりのフォルダは、足したファイルと
    /// 同じ時刻に見えうるので、前もって遠い過去にしておく)
    fn set_dir_mtime(dir: &Path, seconds: u64) {
        let mut options = fs::File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_BACKUP_SEMANTICS: フォルダを開くのに要る
            options.write(true).custom_flags(0x0200_0000);
        }
        options
            .open(dir)
            .unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(seconds))
            .unwrap();
    }

    fn cover_entry_of(conn: &Connection, title: &str) -> Option<String> {
        conn.query_row(
            "SELECT cover_entry FROM books WHERE title = ?1",
            [title],
            |row| row.get(0),
        )
        .unwrap()
    }

    /// 表紙ファイルの無い本 2 冊 (1 冊は本のファイルの中の表紙、1 冊は表紙なし) を走査した状態
    fn two_books_without_a_cover_file(lib: &Path, conn: &Connection) -> (PathBuf, PathBuf) {
        use archive::testing::write_zip;
        // 走査は根を実体のパスにして DB に書く (macOS の一時フォルダは /var が /private/var への
        // リンク) ので、返すパスも実体の根から作り、DB の値と比べられるようにする
        let lib = &fs::canonicalize(lib).unwrap();
        let plain = make_book(lib, "Plain (1)", &opf("Plain", ""));
        let inside = lib.join("Test Author").join("Inside (2)");
        fs::create_dir_all(&inside).unwrap();
        fs::write(inside.join("metadata.opf"), opf("Inside", "")).unwrap();
        write_zip(&inside.join("Inside.cbz"), &[("p1.png", b"x".as_slice())]);
        set_dir_mtime(&plain, 1_000);
        set_dir_mtime(&inside, 1_000);
        let first = scan(conn, lib);
        assert_eq!((first.updated, first.errors), (2, 0));
        assert_eq!(cover_of(conn, "Plain"), (None, 0));
        assert_eq!(cover_entry_of(conn, "Inside").as_deref(), Some("p1.png"));
        (plain, inside)
    }

    #[test]
    fn a_cover_file_added_later_is_picked_up_and_its_removal_undone() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let (plain, inside) = two_books_without_a_cover_file(lib.path(), &conn);

        // 何も足さなければ、読み直さず、書き込みもしない
        let changes = conn.total_changes();
        let again = scan(&conn, lib.path());
        assert_eq!((again.updated, again.skipped), (0, 2));
        assert_eq!(conn.total_changes(), changes, "変わっていない本は書かない");

        // metadata.opf と本のファイルはそのままで、表紙ファイルだけを足す。本のファイルの中に
        // 表紙のある本も、フォルダの表紙ファイルを使う
        fs::write(plain.join("cover.jpg"), b"added cover").unwrap();
        fs::write(inside.join("cover.jpg"), b"added cover too").unwrap();
        let added = scan(&conn, lib.path());
        assert_eq!((added.updated, added.skipped, added.errors), (2, 0, 0));
        for (title, dir) in [("Plain", &plain), ("Inside", &inside)] {
            let (path, stamp) = cover_of(&conn, title);
            assert_eq!(path, Some(path_string(&dir.join("cover.jpg"))), "{title}");
            assert_ne!(stamp, 0, "{title}");
            assert_eq!(cover_entry_of(&conn, title), None, "{title}");
        }
        // 足した後は表紙ファイルの印で見るので、読み直さない
        let changes = conn.total_changes();
        let settled = scan(&conn, lib.path());
        assert_eq!((settled.updated, settled.skipped), (0, 2));
        assert_eq!(conn.total_changes(), changes);

        // 足した表紙ファイルを消すと、元に戻る
        fs::remove_file(plain.join("cover.jpg")).unwrap();
        fs::remove_file(inside.join("cover.jpg")).unwrap();
        let removed = scan(&conn, lib.path());
        assert_eq!((removed.updated, removed.skipped), (2, 0));
        assert_eq!(cover_of(&conn, "Plain"), (None, 0));
        assert_eq!(cover_entry_of(&conn, "Inside").as_deref(), Some("p1.png"));
        assert_ne!(cover_of(&conn, "Inside").0, None);
    }

    #[test]
    fn a_cover_gif_is_a_cover_file_and_added_later_it_is_picked_up() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let (plain, inside) = two_books_without_a_cover_file(lib.path(), &conn);

        fs::write(plain.join("cover.gif"), b"added gif").unwrap();
        fs::write(inside.join("Cover.GIF"), b"added gif too").unwrap();
        let added = scan(&conn, lib.path());
        assert_eq!((added.updated, added.skipped, added.errors), (2, 0, 0));
        let (path, stamp) = cover_of(&conn, "Plain");
        assert_eq!(path, Some(path_string(&plain.join("cover.gif"))));
        assert_ne!(stamp, 0);
        // 本のファイルの中の表紙より、フォルダの表紙ファイルが優先
        let (path, _) = cover_of(&conn, "Inside");
        assert_eq!(path, Some(path_string(&inside.join("Cover.GIF"))));
        assert_eq!(cover_entry_of(&conn, "Inside"), None);

        // 足した後は印で見るので、読み直さない
        let changes = conn.total_changes();
        let settled = scan(&conn, lib.path());
        assert_eq!((settled.updated, settled.skipped), (0, 2));
        assert_eq!(conn.total_changes(), changes);
    }

    #[test]
    fn the_cover_file_name_with_the_highest_priority_wins_whatever_the_listing_order() {
        // jpg > jpeg > png > webp > gif。置いた順や readdir の順には頼らない
        let names = [
            "cover.jpg",
            "cover.jpeg",
            "cover.png",
            "cover.webp",
            "cover.gif",
        ];
        for start in 0..names.len() {
            let dir = tempfile::tempdir().unwrap();
            // 優先の低いものから先に作る (作った順が並びになるファイルシステムでも)
            for name in names[start..].iter().rev() {
                fs::write(dir.path().join(name), b"img").unwrap();
            }
            fs::write(dir.path().join("book.epub"), b"x").unwrap();
            let cover = read_book_dir(dir.path()).unwrap().cover;
            assert_eq!(
                cover,
                Some(dir.path().join(names[start])),
                "残りが {:?} のとき",
                &names[start..]
            );
        }
        let only_gif = tempfile::tempdir().unwrap();
        fs::write(only_gif.path().join("cover.gif"), b"img").unwrap();
        fs::write(only_gif.path().join("a.epub"), b"x").unwrap();
        let listing = read_book_dir(only_gif.path()).unwrap();
        assert_eq!(listing.files.len(), 1);
        assert_eq!(listing.cover, Some(only_gif.path().join("cover.gif")));
    }

    #[test]
    fn a_changed_folder_is_read_once_and_then_left_alone_again() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let (plain, _) = two_books_without_a_cover_file(lib.path(), &conn);

        // 表紙ではないファイルが足されても、フォルダの更新時刻は変わる。1 度だけ読み直し、
        // 表紙は変わらない
        fs::write(plain.join("notes.pdf"), b"not a cover").unwrap();
        let once = scan(&conn, lib.path());
        assert_eq!((once.updated, once.skipped), (1, 1));
        assert_eq!(cover_of(&conn, "Plain"), (None, 0));
        // 読み直したときの更新時刻が覚えられている。直近のものは信用せず読み直すので、
        // 遠い過去に戻してから確かめる
        set_dir_mtime(&plain, 2_000);
        scan(&conn, lib.path());
        let changes = conn.total_changes();
        let again = scan(&conn, lib.path());
        assert_eq!((again.updated, again.skipped), (0, 2));
        assert_eq!(conn.total_changes(), changes);
    }

    #[test]
    fn a_recently_changed_folder_is_not_trusted_to_have_settled() {
        let dir = tempfile::tempdir().unwrap();
        set_dir_mtime(dir.path(), 1_000);
        let stamp = dir_stamp_at(dir.path(), 1_000_000 + 10_000, 3_000);
        assert_eq!(stamp, 1_000_000, "十分に古ければ、その更新時刻");
        assert_eq!(dir_stamp_at(dir.path(), 1_000_000 + 2_999, 3_000), 0);
        assert_eq!(
            dir_stamp_at(dir.path(), 1_000_000 + 3_000, 3_000),
            1_000_000
        );
        // 時計のずれで未来の更新時刻に見えるものも、信用しない
        assert_eq!(dir_stamp_at(dir.path(), 500_000, 3_000), 0);
        // フォルダでなければ (読めなければ) 0
        assert_eq!(dir_stamp_at(&dir.path().join("none"), i64::MAX, 3_000), 0);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_the_row_when_a_folder_with_a_new_cover_cannot_be_listed() {
        use std::os::unix::fs::PermissionsExt;
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let (plain, _) = two_books_without_a_cover_file(lib.path(), &conn);

        // 表紙ファイルが足された (フォルダの更新時刻が変わった) が、フォルダの中の一覧を読めない
        // (NAS の一時的な失敗のかわり。ファイル 1 つ 1 つの stat はできる)。root では効かないので、
        // 読めてしまう環境ではこの確認を飛ばす
        fs::write(plain.join("cover.jpg"), b"added cover").unwrap();
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o311)).unwrap();
        let unreadable = fs::read_dir(&plain).is_err();
        let failed = scan(&conn, lib.path());
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o755)).unwrap();
        if unreadable {
            assert_eq!((failed.updated, failed.errors, failed.removed), (0, 1, 0));
            assert_eq!(titles(&conn), ["Inside", "Plain"]);
            assert_eq!(cover_of(&conn, "Plain"), (None, 0));
            // 読めるようになれば、表紙が出る
            assert_eq!(scan(&conn, lib.path()).updated, 1);
            assert_eq!(
                cover_of(&conn, "Plain").0,
                Some(path_string(&plain.join("cover.jpg")))
            );
        }
    }

    #[test]
    fn a_cover_file_next_to_a_loose_book_is_not_its_cover() {
        use archive::testing::write_zip;
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let shelf = lib.path().join("shelf");
        fs::create_dir_all(&shelf).unwrap();
        write_zip(&shelf.join("loose.cbz"), &[("p1.png", b"x".as_slice())]);
        set_dir_mtime(&shelf, 1_000);
        scan(&conn, lib.path());
        let before = conn
            .query_row(
                "SELECT cover_path, cover_entry, cover_stamp, dir_stamp FROM books",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
            .unwrap();
        assert!(before.0.ends_with("loose.cbz"));
        assert_eq!((before.1.as_str(), before.2, before.3), ("p1.png", 0, 0));

        // 同じフォルダに cover.jpg を足しても、置いただけの本は読み直さず、表紙も変わらない
        fs::write(shelf.join("cover.jpg"), b"not for this book").unwrap();
        let again = scan(&conn, lib.path());
        assert_eq!((again.updated, again.skipped), (0, 1));
    }

    #[test]
    fn a_removed_cover_file_falls_back_to_no_cover() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let one = make_book(lib.path(), "One (1)", &opf("One", ""));
        fs::write(one.join("cover.jpg"), b"cover").unwrap();
        scan(&conn, lib.path());

        fs::remove_file(one.join("cover.jpg")).unwrap();
        assert_eq!(scan(&conn, lib.path()).updated, 1);
        assert_eq!(cover_of(&conn, "One"), (None, 0));
    }

    #[test]
    fn a_replaced_book_file_is_picked_up_even_with_the_same_mtime() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let one = make_book(lib.path(), "One (1)", &opf("One", ""));
        scan(&conn, lib.path());
        let book = one.join("book.epub");
        let mtime = fs::metadata(&book).unwrap().modified().unwrap();

        // 大きさが変われば、更新時刻が同じでも変わったとみなす
        let longer = [ZIP, b"more"].concat();
        fs::write(&book, longer).unwrap();
        fs::File::options()
            .write(true)
            .open(&book)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert_eq!(scan(&conn, lib.path()).updated, 1);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_the_cover_of_a_book_that_could_not_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let one = make_book(lib.path(), "One (1)", &opf("One", ""));
        make_book(lib.path(), "Two (2)", &opf("Two", ""));
        fs::write(one.join("cover.jpg"), b"cover").unwrap();
        scan(&conn, lib.path());
        let before = cover_of(&conn, "One");

        // 本のフォルダの中を読めない (NAS の一時的な失敗のかわり)。root では効かないので、
        // 読めてしまう環境ではこの確認を飛ばす
        fs::set_permissions(&one, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = fs::read_dir(&one).is_err();
        let failed = scan(&conn, lib.path());
        fs::set_permissions(&one, fs::Permissions::from_mode(0o755)).unwrap();
        if unreadable {
            assert_eq!((failed.updated, failed.removed), (0, 0));
            assert_eq!(titles(&conn), ["One", "Two"]);
            assert_eq!(cover_of(&conn, "One"), before);
        }
    }

    #[test]
    fn scans_incrementally_and_removes_deleted_books() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        make_book(lib.path(), "One (1)", &opf("One", ""));
        let two = make_book(lib.path(), "Two (2)", &opf("Two", ""));

        let first = scan(&conn, lib.path());
        assert_eq!(
            (first.total, first.updated, first.skipped, first.errors),
            (2, 2, 0, 0)
        );
        assert_eq!(titles(&conn), ["One", "Two"]);

        let second = scan(&conn, lib.path());
        assert_eq!(
            (second.updated, second.skipped),
            (0, 2),
            "変更が無ければ解析しない"
        );

        fs::remove_dir_all(two).unwrap();
        let third = scan(&conn, lib.path());
        assert_eq!(third.removed, 1);
        assert_eq!(titles(&conn), ["One"]);
    }

    #[test]
    fn descriptions_follow_their_books() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let one = make_book(lib.path(), "One (1)", &opf("One", "最初の説明"));
        let two = make_book(lib.path(), "Two (2)", &opf("Two", ""));
        scan(&conn, lib.path());

        let descriptions = |conn: &Connection| -> Vec<String> {
            conn.prepare("SELECT description FROM book_descriptions ORDER BY book_id")
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        // 説明文の無い本は行を持たない
        assert_eq!(descriptions(&conn), ["最初の説明"]);

        // 書き直した説明文に入れ替わり、空になれば消える
        let rewrite = |dir: &Path, opf: String, seconds: u64| {
            let file = dir.join("metadata.opf");
            fs::write(&file, opf).unwrap();
            let when = UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(when)
                .unwrap();
        };
        rewrite(&one, opf("One", ""), 1_000);
        rewrite(&two, opf("Two", "二冊目の説明"), 1_000);
        assert_eq!(scan(&conn, lib.path()).updated, 2);
        assert_eq!(descriptions(&conn), ["二冊目の説明"]);

        // 本が消えれば、説明文も残さない
        fs::remove_dir_all(two).unwrap();
        assert_eq!(scan(&conn, lib.path()).removed, 1);
        assert!(descriptions(&conn).is_empty());
    }

    #[test]
    fn rescanning_an_unchanged_library_writes_nothing() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        make_book(lib.path(), "One (1)", &opf("はやて図書室 1", ""));
        make_book(lib.path(), "Two (2)", &opf("はやて図書室 2", ""));
        scan(&conn, lib.path());

        // 変わっていない本の行も、まとまりも書き直さない
        let before = conn.total_changes();
        assert_eq!(scan(&conn, lib.path()).skipped, 2);
        assert_eq!(conn.total_changes(), before);
        let groups: i64 = conn
            .query_row("SELECT COUNT(*) FROM book_groups", [], |row| row.get(0))
            .unwrap();
        assert_eq!(groups, 1);
    }

    #[test]
    fn regroups_books_written_by_a_scan_that_stopped_before_grouping() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        make_book(lib.path(), "One (1)", &opf("はやて図書室 1", ""));
        make_book(lib.path(), "Two (2)", &opf("はやて図書室 2", ""));
        scan(&conn, lib.path());

        // 本を書き込んだところで止まったスキャン: 本は変わったが、まとまりはまだ前のまま
        conn.execute(
            "UPDATE books SET title = 'はやて冒険者 2' WHERE title = 'はやて図書室 2'",
            [],
        )
        .unwrap();
        db::mark_groups_stale(&conn).unwrap();

        // 次のスキャンで本は変わっていなくても、まとまりを決め直す
        assert_eq!(scan(&conn, lib.path()).updated, 0);
        let groups: i64 = conn
            .query_row("SELECT COUNT(*) FROM book_groups", [], |row| row.get(0))
            .unwrap();
        assert_eq!(groups, 2);
        assert!(!db::groups_stale(&conn).unwrap());
    }

    #[test]
    fn takes_an_aozora_text_when_there_is_no_epub() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let text_only = lib.path().join("Test Author").join("Kokoro (1)");
        fs::create_dir_all(&text_only).unwrap();
        fs::write(text_only.join("metadata.opf"), opf("こころ", "")).unwrap();
        fs::write(text_only.join("Kokoro.TXT"), "こころ\n夏目漱石\n").unwrap();
        // 両方ある: EPUB が勝つ
        let both = make_book(lib.path(), "Both (2)", &opf("Both", ""));
        fs::write(both.join("Both.txt"), "text").unwrap();
        // どちらも無い: 本ではない
        let neither = lib.path().join("Test Author").join("Notes (3)");
        fs::create_dir_all(&neither).unwrap();
        fs::write(neither.join("metadata.opf"), opf("Notes", "")).unwrap();

        scan(&conn, lib.path());
        let rows: Vec<(String, String, String)> = conn
            .prepare("SELECT title, format, epub_path FROM books ORDER BY title")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].0.as_str(), rows[0].1.as_str()), ("Both", "epub"));
        assert!(rows[0].2.ends_with("book.epub"));
        assert_eq!((rows[1].0.as_str(), rows[1].1.as_str()), ("こころ", "txt"));
        assert!(rows[1].2.ends_with("Kokoro.TXT"));
    }

    #[test]
    fn keeps_books_that_could_not_be_read() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        make_book(lib.path(), "One (1)", &opf("One", ""));
        let two = make_book(lib.path(), "Two (2)", &opf("Two", ""));
        scan(&conn, lib.path());

        // 読み込めなくなった本 (ここでは大きすぎる metadata.opf) は、前回の行を残す
        fs::write(
            two.join("metadata.opf"),
            "x".repeat(MAX_OPF_BYTES as usize + 1),
        )
        .unwrap();
        let progress = scan(&conn, lib.path());
        assert_eq!((progress.errors, progress.removed), (1, 0));
        assert_eq!(titles(&conn), ["One", "Two"]);
    }

    #[test]
    fn an_empty_library_does_not_wipe_the_cache() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        make_book(lib.path(), "One (1)", &opf("One", ""));
        scan(&conn, lib.path());

        // NAS が外れてマウント先が空に見えている状態
        fs::remove_dir_all(lib.path().join("Test Author")).unwrap();
        let root = fs::canonicalize(lib.path()).unwrap();
        let result = scan_with_connection(
            &conn,
            &root,
            &crate::book_files::Priority::default(),
            &|_| {},
        );
        assert!(matches!(result, Err(ScanError::LibraryLooksEmpty)));
        assert_eq!(titles(&conn), ["One"]);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_books_in_an_author_folder_that_could_not_be_read() {
        use std::os::unix::fs::PermissionsExt;
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        make_book(lib.path(), "One (1)", &opf("One", ""));
        let other = lib.path().join("Other Author").join("Two (2)");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("metadata.opf"), opf("Two", "")).unwrap();
        fs::write(other.join("book.epub"), ZIP).unwrap();
        scan(&conn, lib.path());

        let author = lib.path().join("Other Author");
        fs::set_permissions(&author, fs::Permissions::from_mode(0o000)).unwrap();
        // root は権限を無視して読めるので、そのときは確かめられない
        let readable = fs::read_dir(&author).is_ok();
        let progress = scan(&conn, lib.path());
        fs::set_permissions(&author, fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            return;
        }
        assert_eq!(progress.removed, 0);
        assert_eq!(titles(&conn), ["One", "Two"]);
    }

    #[test]
    fn groups_books_by_series_inferred_from_titles() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        make_book(
            lib.path(),
            "A (1)",
            &opf("はやて図書室（２） (はやてコミックス)", ""),
        );
        make_book(
            lib.path(),
            "B (2)",
            &opf("はやて図書室（１） (はやてコミックス)", ""),
        );
        make_book(lib.path(), "C (3)", &opf("はやて冒険者 1 (はやて文庫)", ""));
        scan(&conn, lib.path());

        let groups: Vec<(String, Option<f64>)> = conn
            .prepare("SELECT group_series, group_index FROM books ORDER BY path")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            groups,
            [
                ("はやて図書室".to_string(), Some(2.0)),
                ("はやて図書室".to_string(), Some(1.0)),
                // 1冊しか無いものはシリーズにしない
                (String::new(), None),
            ]
        );
    }

    #[test]
    fn skips_hostile_or_oversized_metadata() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        make_book(lib.path(), "Good (1)", &opf("Good", ""));
        make_book(
            lib.path(),
            "Bomb (2)",
            r#"<!DOCTYPE p [<!ENTITY a "a">]><package><metadata><title>&a;</title></metadata></package>"#,
        );
        make_book(
            lib.path(),
            "Huge (3)",
            &opf("Huge", &"a".repeat(MAX_OPF_BYTES as usize + 1)),
        );
        // 大きさの上限に収まる、極端に長い題名と多すぎるタグ (括弧を外すごとに題名をためる形と、
        // 空白の区切りごとに題名全体を走る形は、シリーズの推定が題名の長さの 2 乗になる)
        make_book(lib.path(), "Long (4)", &long_bibliography_opf("()", " 1 b"));

        let progress = scan(&conn, lib.path());
        assert_eq!(progress.errors, 2);
        let titles = titles(&conn);
        assert_eq!(titles.len(), 2);
        assert_eq!(titles[0], "Good");
        assert_eq!(titles[1].chars().count(), crate::limits::MAX_TITLE_CHARS);
    }

    /// 題名が `unit` の繰り返しで 2 MiB 近くあり、タグも多い OPF
    fn long_bibliography_opf(first_unit: &str, second_unit: &str) -> String {
        let title = format!(
            "a{}{}",
            first_unit.repeat(40_000),
            second_unit.repeat(20_000)
        );
        let subjects: String = (0..40_000)
            .map(|n| format!("<dc:subject>t{n}</dc:subject>"))
            .collect();
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>Test Author</dc:creator>
    {subjects}
  </metadata>
</package>"#
        )
    }

    #[test]
    fn a_long_bibliography_is_cut_before_it_reaches_the_database() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let content = long_bibliography_opf("()", " 1 b");
        assert!(content.len() < MAX_OPF_BYTES as usize, "{}", content.len());
        make_book(lib.path(), "Long (1)", &content);

        let started = std::time::Instant::now();
        let progress = scan(&conn, lib.path());
        assert_eq!((progress.updated, progress.errors), (1, 0));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        let tags: i64 = conn
            .query_row("SELECT COUNT(*) FROM book_tags", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tags as usize, crate::limits::MAX_TAGS);
        let title: String = conn
            .query_row("SELECT title FROM books", [], |row| row.get(0))
            .unwrap();
        assert_eq!(title.chars().count(), crate::limits::MAX_TITLE_CHARS);
    }

    #[test]
    fn shelves_loose_epubs_and_comics_with_what_they_say_inside() {
        use archive::testing::{epub, write_zip};

        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let shelf = lib.path().join("Novels");
        fs::create_dir_all(&shelf).unwrap();
        epub(&shelf.join("neko.epub"), "吾輩は猫である");
        write_zip(
            &lib.path().join("はやて図書室 03.cbz"),
            &[
                ("002.jpg", b"x".as_slice()),
                ("001.jpg", b"x".as_slice()),
                (
                    "ComicInfo.xml",
                    b"<ComicInfo><Series>Hayate</Series><Number>3</Number></ComicInfo>",
                ),
            ],
        );
        write_zip(
            &lib.path().join("untitled.cbz"),
            &[("1.png", b"x".as_slice())],
        );

        let progress = scan(&conn, lib.path());
        assert_eq!(
            (progress.total, progress.updated, progress.errors),
            (3, 3, 0)
        );
        let rows: Vec<(String, String, Option<String>, String)> = conn
            .prepare("SELECT title, format, cover_entry, series FROM books ORDER BY title")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "Hayate 3".into(),
                    "cbz".into(),
                    Some("001.jpg".into()),
                    "Hayate".into()
                ),
                (
                    "untitled".into(),
                    "cbz".into(),
                    Some("1.png".into()),
                    String::new()
                ),
                (
                    "吾輩は猫である".into(),
                    "epub".into(),
                    Some("images/cover 1.png".into()),
                    String::new()
                ),
            ]
        );

        // 変わっていなければ読み直さない。消せば一覧からも消える
        assert_eq!(scan(&conn, lib.path()).skipped, 3);
        fs::remove_file(lib.path().join("untitled.cbz")).unwrap();
        assert_eq!(scan(&conn, lib.path()).removed, 1);
    }

    /// 置いただけの、MOBI 系・KFX 系・PDF・CBT。形式ごとの印だけを持つ
    fn put_unread_books(dir: &Path) -> Vec<(&'static str, &'static str, Format)> {
        let books = [
            ("novel.azw3", "novel", Format::Mobi),
            ("old.MOBI", "old", Format::Mobi),
            ("kindle.kfx", "kindle", Format::Kfx),
            ("paper.pdf", "paper", Format::Pdf),
            ("pages.cbt", "pages", Format::ComicTar),
        ];
        for (name, _, format) in books {
            fs::write(dir.join(name), crate::opener::tests::signed(format)).unwrap();
        }
        books.to_vec()
    }

    #[test]
    fn shelves_loose_mobi_kfx_pdf_and_cbt_without_reading_them() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let shelf = lib.path().join("Kindle");
        fs::create_dir_all(&shelf).unwrap();
        let books = put_unread_books(&shelf);

        let progress = scan(&conn, lib.path());
        assert_eq!(
            (progress.total, progress.updated, progress.errors),
            (5, 5, 0)
        );
        // 記録の道は正規化した道 (Windows の \\?\ や macOS の /private を含む)
        let shelf_on_record = fs::canonicalize(&shelf).unwrap();
        for (name, title, format) in books {
            // 題名はファイルの名前、書誌は空、表紙は無い (代わりの表紙になる)。1 ファイル 1 冊
            let row: (
                String,
                String,
                String,
                Option<String>,
                Option<String>,
                String,
            ) = conn
                .query_row(
                    "SELECT title, format, authors, cover_path, cover_entry, epub_path
                     FROM books WHERE title = ?1",
                    [title],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                        ))
                    },
                )
                .unwrap();
            assert_eq!(row.1, format.as_str(), "{name}");
            assert_eq!((row.2.as_str(), row.3, row.4), ("", None, None), "{name}");
            assert_eq!(row.5, path_string(&shelf_on_record.join(name)), "{name}");
            assert_eq!(files_of(&conn, title).len(), 1, "{name}");
        }

        // 変わっていなければ読み直さない (stat だけ)。消せば一覧からも消える
        assert_eq!(scan(&conn, lib.path()).skipped, 5);
        fs::remove_file(shelf.join("paper.pdf")).unwrap();
        assert_eq!(scan(&conn, lib.path()).removed, 1);
    }

    #[test]
    fn a_loose_file_without_the_signature_of_its_format_is_not_shelved_and_counts_as_unreadable() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        for name in ["script.pdf", "script.azw3", "script.kfx", "script.cbt"] {
            fs::write(lib.path().join(name), "#!/bin/sh\necho pwned\n").unwrap();
        }
        // 別の形式の印を持つファイル
        fs::write(lib.path().join("really-a-pdf.mobi"), b"%PDF-1.7\n").unwrap();
        fs::write(lib.path().join("empty.pdf"), b"").unwrap();
        fs::write(
            lib.path().join("good.pdf"),
            crate::opener::tests::signed(Format::Pdf),
        )
        .unwrap();

        let progress = scan(&conn, lib.path());
        // 印の無い 6 つは、並べず、読めなかった本として数える
        assert_eq!((progress.updated, progress.errors), (1, 6));
        assert_eq!(titles(&conn), ["good"]);

        // 並んでいた本が印の無いものに替わっても、前回の行は残る
        let good = lib.path().join("good.pdf");
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&good, "#!/bin/sh\n").unwrap();
        let progress = scan(&conn, lib.path());
        assert_eq!(progress.errors, 7);
        assert_eq!(titles(&conn), ["good"]);
    }

    #[test]
    fn loose_kepub_and_ibooks_are_read_like_epub_and_fall_back_to_unread() {
        use archive::testing::{epub, write_zip};

        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        epub(&lib.path().join("kobo.kepub"), "吾輩は猫である");
        epub(&lib.path().join("apple.IBOOKS"), "坊っちゃん");
        // ZIP だが EPUB として読めない (OPF が無い)。読まずに並べる
        write_zip(
            &lib.path().join("author-made.ibooks"),
            &[("index.xml", b"<x/>".as_slice())],
        );
        // ZIP でないものは、並べず、読めなかった本として数える
        fs::write(lib.path().join("broken.kepub"), b"not a zip").unwrap();
        // 同じ形の .epub は、読めなければ今までどおり読めなかった本
        fs::write(lib.path().join("broken.epub"), b"not a zip").unwrap();

        let progress = scan(&conn, lib.path());
        assert_eq!((progress.updated, progress.errors), (3, 2));
        let rows: Vec<(String, String, Option<String>)> = conn
            .prepare("SELECT title, format, cover_entry FROM books ORDER BY title")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            [
                ("author-made".into(), "epub".into(), None),
                (
                    "吾輩は猫である".into(),
                    "epub".into(),
                    Some("images/cover 1.png".into())
                ),
                (
                    "坊っちゃん".into(),
                    "epub".into(),
                    Some("images/cover 1.png".into())
                ),
            ]
        );
        // 読めなかった 2 つは、毎回読み直して数える
        let again = scan(&conn, lib.path());
        assert_eq!((again.skipped, again.errors), (3, 2));
    }

    #[test]
    fn an_opf_folder_may_hold_kepub_and_ibooks() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let dir = opf_folder(
            lib.path(),
            "Book (1)",
            "Folder Book",
            &["a.kepub", "a.ibooks"],
        );
        let found = read_book_dir(&dir).unwrap();
        let names: Vec<_> = found
            .files
            .iter()
            .map(|(path, format)| {
                (
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    *format,
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("a.ibooks".to_string(), Format::Epub),
                ("a.kepub".to_string(), Format::Epub)
            ]
        );
        assert_eq!(scan(&conn, lib.path()).updated, 1);
        assert_eq!(files_of(&conn, "Folder Book").len(), 2);
    }

    #[test]
    fn shelves_loose_aozora_texts_but_not_other_texts() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let shelf = lib.path().join("青空文庫");
        fs::create_dir_all(&shelf).unwrap();
        let (kokoro, _, _) = encoding_rs::SHIFT_JIS
            .encode("こころ\r\n夏目漱石\r\n\r\n　本文。\r\n\r\n底本：「こころ」新潮文庫\r\n");
        fs::write(shelf.join("kokoro.txt"), kokoro).unwrap();
        fs::write(shelf.join("readme.txt"), "not a book").unwrap();

        scan(&conn, lib.path());
        let rows: Vec<(String, String, String, Option<String>)> = conn
            .prepare("SELECT title, authors, format, cover_path FROM books")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            [("こころ".into(), "夏目漱石".into(), "txt".into(), None)]
        );

        // 変わっていなければ読み直さない。消せば一覧からも消える
        let again = scan(&conn, lib.path());
        assert_eq!((again.updated, again.removed), (0, 0));
        fs::remove_file(shelf.join("kokoro.txt")).unwrap();
        assert_eq!(scan(&conn, lib.path()).removed, 1);
    }

    #[test]
    fn shelves_zip_books_but_not_other_zips() {
        use zipbook::tests::zip_with;

        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let entry = |name: &str, data: &[u8]| (name.to_string(), data.to_vec());
        let (kokoro, _, _) = encoding_rs::SHIFT_JIS
            .encode("こころ\r\n夏目漱石\r\n\r\n　本文。\r\n\r\n底本：「こころ」新潮文庫\r\n");
        zip_with(
            &lib.path().join("kokoro.zip"),
            &[entry("kokoro.txt", &kokoro), entry("fig/1.png", b"x")],
        );
        zip_with(
            &lib.path().join("scans.ZIP"),
            &[
                entry("2.png", b"x"),
                entry("1.png", b"x"),
                entry(
                    "ComicInfo.xml",
                    "<ComicInfo><Title>スキャン</Title></ComicInfo>".as_bytes(),
                ),
            ],
        );
        // 本ではない zip: ほかの用途のファイル、中身の読めない zip、テキストが複数ある zip
        zip_with(&lib.path().join("backup.zip"), &[entry("notes.docx", b"x")]);
        zip_with(
            &lib.path().join("two.zip"),
            &[
                entry("a.txt", b"a"),
                entry("b.txt", b"b"),
                entry("1.png", b"x"),
            ],
        );
        fs::write(lib.path().join("broken.zip"), "not a zip").unwrap();

        let progress = scan(&conn, lib.path());
        assert_eq!(
            (
                progress.total,
                progress.updated,
                progress.skipped,
                progress.errors
            ),
            (5, 2, 3, 0)
        );
        let rows: Vec<(String, String, String, Option<String>)> = conn
            .prepare("SELECT title, format, epub_path, cover_entry FROM books ORDER BY title")
            .unwrap()
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        // DB には実体のパスが入る (macOS の一時フォルダは /var が /private/var へのリンク)
        let root = fs::canonicalize(lib.path()).unwrap();
        let path = |name: &str| path_string(&root.join(name));
        assert_eq!(
            rows,
            [
                ("こころ".into(), "txt".into(), path("kokoro.zip"), None),
                (
                    "スキャン".into(),
                    "cbz".into(),
                    path("scans.ZIP"),
                    Some("1.png".into())
                ),
            ]
        );

        // 変わっていない zip の本は読み直さない (本でない zip は、行が無いので毎回見る)。
        // 消せば一覧からも消える
        let again = scan(&conn, lib.path());
        assert_eq!((again.updated, again.removed, again.skipped), (0, 0, 5));
        fs::remove_file(lib.path().join("kokoro.zip")).unwrap();
        assert_eq!(scan(&conn, lib.path()).removed, 1);
    }

    #[test]
    fn an_opf_folder_may_hold_a_comic_and_takes_its_cover_from_inside() {
        use archive::testing::write_zip;

        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let dir = lib.path().join("Test Author").join("Comic (1)");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("metadata.opf"), opf("コミック", "")).unwrap();
        write_zip(&dir.join("Comic.cbz"), &[("p1.png", b"x".as_slice())]);

        scan(&conn, lib.path());
        let (format, cover, entry): (String, String, Option<String>) = conn
            .query_row(
                "SELECT format, cover_path, cover_entry FROM books",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(format, "cbz");
        assert!(cover.ends_with("Comic.cbz"));
        assert_eq!(entry.as_deref(), Some("p1.png"));
    }

    #[test]
    fn a_book_that_cannot_be_read_inside_is_an_error_and_not_shelved() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        fs::write(lib.path().join("broken.epub"), ZIP).unwrap();
        let progress = scan(&conn, lib.path());
        assert_eq!((progress.errors, progress.updated), (1, 0));
    }

    #[test]
    fn a_changed_file_forgets_its_fingerprint() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let dir = make_book(lib.path(), "One (1)", &opf("One", ""));
        scan(&conn, lib.path());
        // 指紋は、本番と同じ道 (ファイルの行と本の行に書く) で残す
        let (id, path, mtime, size): (i64, String, i64, i64) = conn
            .query_row(
                "SELECT id, epub_path, epub_mtime, file_size FROM books",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert!(crate::book_files::write_fingerprint(
            &conn,
            id,
            &path,
            mtime,
            size,
            "v1:8:0000000000000000"
        )
        .unwrap());

        // metadata.opf だけが変わった: 本のファイルは同じなので指紋は残る
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("metadata.opf"), opf("One!", "")).unwrap();
        scan(&conn, lib.path());
        let kept: Option<String> = conn
            .query_row("SELECT fingerprint FROM books", [], |row| row.get(0))
            .unwrap();
        assert!(kept.is_some());

        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("book.epub"), [ZIP, b"more"].concat()).unwrap();
        scan(&conn, lib.path());
        let dropped: Option<String> = conn
            .query_row("SELECT fingerprint FROM books", [], |row| row.get(0))
            .unwrap();
        assert!(dropped.is_none());
    }

    #[test]
    fn does_not_follow_symlinked_epub_or_cover() {
        use crate::test_links::{dir_link, file_symlink};

        let lib = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "TOP SECRET").unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();

        let cover_dir = make_book(lib.path(), "Symlink Cover (1)", &opf("Symlink Cover", ""));

        let epub_dir = lib.path().join("Test Author").join("Symlink Epub (2)");
        fs::create_dir_all(&epub_dir).unwrap();
        fs::write(epub_dir.join("metadata.opf"), opf("Symlink Epub", "")).unwrap();

        // 表紙と EPUB のシンボリックリンクは辿らない (作れない環境では、どちらも無い本になる)
        if file_symlink(&secret, &cover_dir.join("cover.jpg")) {
            file_symlink(&secret, &epub_dir.join("book.epub"));
        }

        // フォルダごとのリンク (Windows ではジャンクション) も辿らない。外の本は棚に載らない
        make_book(outside.path(), "Outside (3)", &opf("Outside", ""));
        dir_link(
            &outside.path().join("Test Author"),
            &lib.path().join("Linked Author"),
        );

        scan(&conn, lib.path());
        assert_eq!(titles(&conn), ["Symlink Cover"]);
        let cover: Option<String> = conn
            .query_row("SELECT cover_path FROM books", [], |row| row.get(0))
            .unwrap();
        assert_eq!(cover, None);
    }
    // ---- 本のフォルダに置く、いろいろな形式 ----

    /// 本のフォルダに、中身の無い (形式の印だけが要らない) ファイルを置く
    fn put(dir: &Path, names: &[&str]) {
        for name in names {
            fs::write(dir.join(name), name.as_bytes()).unwrap();
        }
    }

    /// 走査が `book_files` に入れたファイルの (名前, 形式) を、名前の順に
    fn files_of(conn: &Connection, title: &str) -> Vec<(String, String)> {
        let mut stmt = conn
            .prepare(
                "SELECT f.path, f.format FROM book_files f JOIN books b ON b.id = f.book_id
                 WHERE b.title = ?1 ORDER BY f.path",
            )
            .unwrap();
        stmt.query_map([title], |row| {
            let path: String = row.get(0)?;
            Ok((
                Path::new(&path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                row.get(1)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    }

    /// 代表のファイルの名前と形式
    fn primary_of(conn: &Connection, title: &str) -> (String, String) {
        conn.query_row(
            "SELECT epub_path, format FROM books WHERE title = ?1",
            [title],
            |row| {
                let path: String = row.get(0)?;
                Ok((
                    Path::new(&path)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    row.get(1)?,
                ))
            },
        )
        .unwrap()
    }

    fn opf_folder(root: &Path, name: &str, title: &str, files: &[&str]) -> PathBuf {
        let dir = root.join("Test Author").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("metadata.opf"), opf(title, "")).unwrap();
        put(&dir, files);
        dir
    }

    #[test]
    fn a_book_folder_lists_every_book_file_in_path_order() {
        let dir = tempfile::tempdir().unwrap();
        put(
            dir.path(),
            &[
                "l.cbz",
                "k.AZW",
                "j.mobi",
                "i.kfx",
                "h.azw8",
                "g.prc",
                "f.txt",
                "e.cbt",
                "d.kfx-zip",
                "c.azw3",
                "b.EPUB",
                "a.pdf",
                "cover.jpg",
                "notes.docx",
            ],
        );
        let listing = read_book_dir(dir.path()).unwrap();
        let found: Vec<_> = listing
            .files
            .iter()
            .map(|(path, format)| {
                (
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    *format,
                )
            })
            .collect();
        // 青空文庫形式か確かめていない .txt は、ほかに本のファイルがあれば本のファイルにしない
        let expected = [
            ("a.pdf", Format::Pdf),
            ("b.EPUB", Format::Epub),
            ("c.azw3", Format::Mobi),
            ("d.kfx-zip", Format::Kfx),
            ("e.cbt", Format::ComicTar),
            ("g.prc", Format::Mobi),
            ("h.azw8", Format::Kfx),
            ("i.kfx", Format::Kfx),
            ("j.mobi", Format::Mobi),
            ("k.AZW", Format::Mobi),
            ("l.cbz", Format::Comic),
        ]
        .map(|(name, format)| (name.to_string(), format));
        assert_eq!(found, expected);
        assert_eq!(listing.cover, Some(dir.path().join("cover.jpg")));

        // .txt だけなら、それが本のファイル
        let only_text = tempfile::tempdir().unwrap();
        put(only_text.path(), &["story.txt"]);
        assert_eq!(read_book_dir(only_text.path()).unwrap().files.len(), 1);
    }

    #[test]
    fn a_folder_with_several_formats_is_one_book_that_keeps_every_file() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        opf_folder(
            lib.path(),
            "Many (1)",
            "Many",
            &["a.pdf", "b.mobi", "c.azw3", "d.kfx", "e.cbt", "f.epub"],
        );
        let progress = scan(&conn, lib.path());
        assert_eq!((progress.updated, progress.errors), (1, 0));
        assert_eq!(titles(&conn), ["Many"]);
        assert_eq!(
            files_of(&conn, "Many"),
            [
                ("a.pdf", "pdf"),
                ("b.mobi", "mobi"),
                ("c.azw3", "mobi"),
                ("d.kfx", "kfx"),
                ("e.cbt", "cbt"),
                ("f.epub", "epub"),
            ]
            .map(|(name, format)| (name.to_string(), format.to_string()))
        );
        assert_eq!(
            primary_of(&conn, "Many"),
            ("f.epub".to_string(), "epub".to_string())
        );
        // どの行にも、ファイルの更新時刻と大きさが入る
        let empty: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM book_files WHERE mtime = 0 OR file_size = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(empty, 0);
    }

    #[test]
    fn a_folder_with_only_a_new_format_is_a_book_of_that_format() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let books = [
            ("Mobi", "book.mobi", "mobi"),
            ("Azw", "book.azw", "mobi"),
            ("Azw3", "book.azw3", "mobi"),
            ("Prc", "book.prc", "mobi"),
            ("Kfx", "book.kfx", "kfx"),
            ("Azw8", "book.azw8", "kfx"),
            ("KfxZip", "book.kfx-zip", "kfx"),
            ("Pdf", "book.pdf", "pdf"),
            ("Cbt", "book.cbt", "cbt"),
        ];
        for (title, file, _) in books {
            opf_folder(lib.path(), title, title, &[file, "cover.jpg"]);
        }
        let progress = scan(&conn, lib.path());
        assert_eq!((progress.updated, progress.errors), (9, 0));
        for (title, file, format) in books {
            assert_eq!(
                primary_of(&conn, title),
                (file.to_string(), format.to_string()),
                "{title}"
            );
            // 表紙は cover.jpg から。本のファイルの中は読まない
            let (cover, entry): (Option<String>, Option<String>) = conn
                .query_row(
                    "SELECT cover_path, cover_entry FROM books WHERE title = ?1",
                    [title],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert!(cover.unwrap().ends_with("cover.jpg"), "{title}");
            assert_eq!(entry, None, "{title}");
        }
        // 変わっていなければ、読み直さない
        let again = scan(&conn, lib.path());
        assert_eq!((again.updated, again.skipped), (0, 9));
    }

    fn scan_with(
        conn: &Connection,
        root: &Path,
        priority: &crate::book_files::Priority,
    ) -> ScanProgress {
        let root = fs::canonicalize(root).unwrap();
        scan_with_connection(conn, &root, priority, &|_| {}).unwrap()
    }

    /// 優先を変えると、次の走査の初めに、DB の中だけで代表が替わる (フォルダは読み直さない)。
    /// 同じ優先で走査し直しても、何も更新しない。優先を元に戻せば、代表も戻る
    #[test]
    fn a_changed_priority_moves_the_primary_at_the_next_scan_without_reading_the_folder() {
        use crate::book_files::{Kind, Priority};
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        opf_folder(
            lib.path(),
            "Two (1)",
            "Two",
            &["book.epub", "book.mobi", "cover.jpg"],
        );
        let mobi_first = Priority::with_kinds(&[Kind::Mobi, Kind::Epub]);
        let first = scan_with(&conn, lib.path(), &mobi_first);
        assert_eq!(first.updated, 1);
        assert_eq!(
            primary_of(&conn, "Two"),
            ("book.mobi".to_string(), "mobi".to_string())
        );
        let again = scan_with(&conn, lib.path(), &mobi_first);
        assert_eq!((again.updated, again.skipped), (0, 1));

        // 優先を戻す。フォルダは読まず (書誌は同じ)、代表だけが替わる
        let back = scan_with(&conn, lib.path(), &Priority::default());
        assert_eq!((back.updated, back.errors), (1, 0));
        assert_eq!(
            primary_of(&conn, "Two"),
            ("book.epub".to_string(), "epub".to_string())
        );
        let settled = scan_with(&conn, lib.path(), &Priority::default());
        assert_eq!((settled.updated, settled.skipped), (0, 1));
        // どちらのファイルも残っている
        assert_eq!(files_of(&conn, "Two").len(), 2);
    }

    /// 優先は、フォルダを読み直す本 (ファイルを足した・書き換えた) の代表にも使う
    #[test]
    fn a_changed_book_is_read_again_with_the_current_priority() {
        use crate::book_files::{Kind, Priority};
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let dir = opf_folder(lib.path(), "One (1)", "One", &["book.epub"]);
        let pdf_first = Priority::with_kinds(&[Kind::Pdf, Kind::Epub]);
        scan_with(&conn, lib.path(), &pdf_first);
        assert_eq!(primary_of(&conn, "One").1, "epub");
        fs::write(dir.join("book.pdf"), b"%PDF-1.4\n").unwrap();
        let progress = scan_with(&conn, lib.path(), &pdf_first);
        assert_eq!(progress.updated, 1);
        assert_eq!(
            primary_of(&conn, "One"),
            ("book.pdf".to_string(), "pdf".to_string())
        );
    }

    #[test]
    fn the_default_order_picks_the_primary_whatever_the_names() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        // 既定の順は EPUB → CBZ → KFX → AZW3 → MOBI → PDF → CBT。名前の順とは逆にしてある
        opf_folder(
            lib.path(),
            "Order (1)",
            "Order",
            &["a.cbt", "b.pdf", "c.mobi", "d.azw3", "e.kfx"],
        );
        // 項目の中の拡張子の順は .mobi → .azw → .prc、.kfx → .kfx-zip → .azw8
        opf_folder(
            lib.path(),
            "Extension (2)",
            "Extension",
            &["a.prc", "b.azw", "c.mobi"],
        );
        opf_folder(
            lib.path(),
            "KfxExtension (3)",
            "KfxExtension",
            &["a.azw8", "b.kfx-zip"],
        );
        // 同じ形式のファイルが 2 つ以上あっても 1 冊。同じ拡張子なら、パスの名前順で先のもの
        opf_folder(
            lib.path(),
            "Twins (4)",
            "Twins",
            &["z.pdf", "b.pdf", "m.PDF", "A.pdf"],
        );
        scan(&conn, lib.path());
        assert_eq!(primary_of(&conn, "Order").0, "e.kfx");
        assert_eq!(primary_of(&conn, "Extension").0, "c.mobi");
        assert_eq!(primary_of(&conn, "KfxExtension").0, "b.kfx-zip");
        assert_eq!(primary_of(&conn, "Twins").0, "A.pdf");
        assert_eq!(files_of(&conn, "Twins").len(), 4);
        assert_eq!(titles(&conn).len(), 4);
        // 走査をやり直しても同じファイルが代表
        set_dir_mtime(&lib.path().join("Test Author").join("Twins (4)"), 1_000);
        scan(&conn, lib.path());
        assert_eq!(primary_of(&conn, "Twins").0, "A.pdf");
    }

    #[test]
    fn a_book_file_added_or_removed_later_is_picked_up_even_next_to_a_cover_file() {
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let dir = opf_folder(
            lib.path(),
            "Later (1)",
            "Later",
            &["book.epub", "cover.jpg"],
        );
        set_dir_mtime(&dir, 1_000);
        scan(&conn, lib.path());
        assert_eq!(files_of(&conn, "Later").len(), 1);

        // 何も足さなければ、読み直さず、書き込みもしない
        let changes = conn.total_changes();
        let again = scan(&conn, lib.path());
        assert_eq!((again.updated, again.skipped), (0, 1));
        assert_eq!(conn.total_changes(), changes);

        // 表紙ファイルのある本でも、別の形式が足されたことに気づく
        put(&dir, &["book.pdf"]);
        let added = scan(&conn, lib.path());
        assert_eq!((added.updated, added.skipped), (1, 0));
        assert_eq!(files_of(&conn, "Later").len(), 2);
        assert_eq!(primary_of(&conn, "Later").0, "book.epub");

        // 読み直したあと、直近の更新でなくなれば、また読み直さない
        set_dir_mtime(&dir, 2_000);
        scan(&conn, lib.path());
        let changes = conn.total_changes();
        let settled = scan(&conn, lib.path());
        assert_eq!((settled.updated, settled.skipped), (0, 1));
        assert_eq!(conn.total_changes(), changes);

        // 代表でないファイルの中身だけが変わっても (フォルダの更新時刻は変わらない)、気づく
        let pdf = dir.join("book.pdf");
        fs::write(&pdf, b"%PDF-1.7 changed and longer").unwrap();
        set_dir_mtime(&dir, 2_000);
        let changed = scan(&conn, lib.path());
        assert_eq!((changed.updated, changed.skipped), (1, 0));
        let size: i64 = conn
            .query_row(
                "SELECT f.file_size FROM book_files f WHERE f.path LIKE '%.pdf'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(size, 27);

        // 消せば、その行も消える
        fs::remove_file(&pdf).unwrap();
        let removed = scan(&conn, lib.path());
        assert_eq!((removed.updated, removed.skipped), (1, 0));
        assert_eq!(files_of(&conn, "Later").len(), 1);
    }

    #[test]
    fn removing_the_primary_file_promotes_the_next_one() {
        // 代表のファイルを消すと、残ったファイルが代表になる (本は 1 冊のまま)
        let lib = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let conn = db::open(&data.path().join("t.db")).unwrap();
        let dir = opf_folder(lib.path(), "Gone (1)", "Gone", &["book.epub", "book.mobi"]);
        scan(&conn, lib.path());
        assert_eq!(primary_of(&conn, "Gone").0, "book.epub");
        fs::remove_file(dir.join("book.epub")).unwrap();
        let progress = scan(&conn, lib.path());
        assert_eq!((progress.updated, progress.removed), (1, 0));
        assert_eq!(titles(&conn), ["Gone"]);
        assert_eq!(
            primary_of(&conn, "Gone"),
            ("book.mobi".to_string(), "mobi".to_string())
        );
        assert_eq!(files_of(&conn, "Gone").len(), 1);
    }
    // ---- 2 万冊の走査の測定 (手で測る。環境変数 HAYATE_MEASURE_DIR に作業フォルダ、
    // HAYATE_MEASURE_KIND に plain・mixed・loose・loose-mixed) ----

    fn measure_hwm() -> String {
        std::fs::read_to_string("/proc/self/status")
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("VmHWM") || l.starts_with("VmRSS"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn measure_library(base: &Path, kind: &str) -> PathBuf {
        use archive::testing::{epub, write_zip};
        let lib = base.join(format!("lib-{kind}"));
        if lib.join("DONE").exists() {
            return lib;
        }
        const N: usize = 20_000;
        if kind.starts_with("loose") {
            // フォルダに置いただけの本 (OPF なし)。loose は EPUB と CBZ だけ、loose-mixed は
            // MOBI 系・KFX 系・PDF・CBT・.kepub を混ぜる
            use crate::opener::tests::signed;
            for i in 0..N {
                let dir = lib.join(format!("Shelf{:03}", i / 50));
                fs::create_dir_all(&dir).unwrap();
                let name = |extension: &str| dir.join(format!("Book {i}.{extension}"));
                let comic = |extension: &str| {
                    write_zip(&name(extension), &[("p1.png", b"x".as_slice())]);
                };
                let stub = |extension: &str, format: Format| {
                    fs::write(name(extension), signed(format)).unwrap();
                };
                let slot = if kind == "loose" { i % 10 } else { 10 + i % 20 };
                match slot {
                    0..=6 => epub(&name("epub"), &format!("Book{i}")),
                    7..=9 => comic("cbz"),
                    10..=17 => epub(&name("epub"), &format!("Book{i}")),
                    18..=19 => epub(&name("kepub"), &format!("Book{i}")),
                    20..=21 => comic("cbz"),
                    22..=23 => stub("azw3", Format::Mobi),
                    24 => stub("mobi", Format::Mobi),
                    25..=26 => stub("kfx", Format::Kfx),
                    27..=28 => stub("pdf", Format::Pdf),
                    _ => stub("cbt", Format::ComicTar),
                }
            }
            fs::write(lib.join("DONE"), b"").unwrap();
            return lib;
        }
        for i in 0..N {
            let dir = lib
                .join(format!("Author{:03}", i / 50))
                .join(format!("Book {i} ({i})"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("metadata.opf"), opf(&format!("Book{i}"), "説明")).unwrap();
            if i % 2 == 0 {
                fs::write(dir.join("cover.jpg"), [0xFF, 0xD8, 0xFF, (i % 251) as u8]).unwrap();
            }
            let make_epub = |name: &str| {
                if i % 10 < 3 {
                    epub(&dir.join(name), &format!("Book{i}"));
                } else {
                    write_zip(&dir.join(name), &[("mimetype", b"application/epub+zip")]);
                }
            };
            let stub = |name: &str| fs::write(dir.join(name), format!("stub{i}")).unwrap();
            let comic = |name: &str| write_zip(&dir.join(name), &[("p1.png", b"x".as_slice())]);
            if kind == "plain" {
                if i % 10 < 7 {
                    make_epub("b.epub");
                } else {
                    comic("b.cbz");
                }
            } else {
                match i % 20 {
                    0..=9 => make_epub("b.epub"),
                    10..=12 => comic("b.cbz"),
                    13 => {
                        make_epub("b.epub");
                        stub("b.pdf");
                    }
                    14 => {
                        make_epub("b.epub");
                        stub("b.azw3");
                        stub("b.kfx");
                    }
                    15 => stub("b.mobi"),
                    16 => stub("b.kfx"),
                    17 => stub("b.pdf"),
                    18 => stub("b.cbt"),
                    _ => {
                        stub("b.pdf");
                        stub("b.mobi");
                    }
                }
            }
        }
        fs::write(lib.join("DONE"), b"").unwrap();
        lib
    }

    /// 作る・初回の走査・変更のない走査・組織のキャッシュの作り直しを、段階 (HAYATE_MEASURE_PHASE) ごとに測る
    #[test]
    #[ignore]
    fn measure_scan_twenty_thousand_books() {
        let base = PathBuf::from(std::env::var("HAYATE_MEASURE_DIR").unwrap());
        let kind = std::env::var("HAYATE_MEASURE_KIND").unwrap_or("plain".into());
        let phase = std::env::var("HAYATE_MEASURE_PHASE").unwrap();
        let db_path = base.join(format!(
            "db-{kind}-{}.db",
            std::env::var("HAYATE_MEASURE_TAG").unwrap_or_default()
        ));
        match phase.as_str() {
            "generate" => {
                measure_library(&base, &kind);
            }
            "first" => {
                let lib = fs::canonicalize(measure_library(&base, &kind)).unwrap();
                for suffix in ["", "-wal", "-shm"] {
                    let _ = fs::remove_file(format!("{}{suffix}", db_path.display()));
                }
                let conn = db::open(&db_path).unwrap();
                let started = std::time::Instant::now();
                let progress = scan_with_connection(
                    &conn,
                    &lib,
                    &crate::book_files::Priority::default(),
                    &|_| {},
                )
                .unwrap();
                println!(
                    "MEASURE first_ms={} updated={} errors={} {}",
                    started.elapsed().as_millis(),
                    progress.updated,
                    progress.errors,
                    measure_hwm()
                );
            }
            "rescan" => {
                let lib = fs::canonicalize(measure_library(&base, &kind)).unwrap();
                let conn = db::open(&db_path).unwrap();
                let mut times = Vec::new();
                for _ in 0..6 {
                    let started = std::time::Instant::now();
                    let progress = scan_with_connection(
                        &conn,
                        &lib,
                        &crate::book_files::Priority::default(),
                        &|_| {},
                    )
                    .unwrap();
                    times.push((
                        started.elapsed().as_millis(),
                        progress.updated,
                        progress.skipped,
                    ));
                }
                println!("MEASURE rescan_runs={times:?} {}", measure_hwm());
            }
            "org" => {
                use crate::book_organization::{BookRecord, Change, Records};
                let conn = db::open(&db_path).unwrap();
                let paths: Vec<String> = conn
                    .prepare("SELECT epub_path FROM books")
                    .unwrap()
                    .query_map([], |r| r.get(0))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect();
                let mut records = Records::default();
                for path in &paths {
                    let mut record = BookRecord::default();
                    record.changes.favorite = Some(Change {
                        value: Some(true),
                        updated_at: "2026-12-16T00:00:00.000Z".into(),
                    });
                    records.books.insert(path.clone(), record);
                }
                let mut times = Vec::new();
                for _ in 0..6 {
                    let started = std::time::Instant::now();
                    crate::organization::refresh_cache(&conn, &records, Some("stamp")).unwrap();
                    times.push(started.elapsed().as_millis());
                }
                println!(
                    "MEASURE org_runs={times:?} books={} {}",
                    paths.len(),
                    measure_hwm()
                );
            }
            // 優先を切り替えて戻すことを繰り返す。1 回ごとに、代表の選び直し (DB の中だけ) と、そのあとの
            // 組織のキャッシュの作り直しの時間を測り、RSS の増え方を見る (HAYATE_MEASURE_ROUNDS 往復)
            "switch" => {
                use crate::book_files::{apply_priority, Kind, Priority};
                use crate::book_organization::{BookRecord, Change, Records};
                let rounds: usize = std::env::var("HAYATE_MEASURE_ROUNDS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(6);
                let conn = db::open(&db_path).unwrap();
                let paths: Vec<String> = conn
                    .prepare("SELECT epub_path FROM books")
                    .unwrap()
                    .query_map([], |r| r.get(0))
                    .unwrap()
                    .map(Result::unwrap)
                    .collect();
                let mut records = Records::default();
                for path in &paths {
                    let mut record = BookRecord::default();
                    record.changes.favorite = Some(Change {
                        value: Some(true),
                        updated_at: "2026-12-16T00:00:00.000Z".into(),
                    });
                    records.books.insert(path.clone(), record);
                }
                let pdf_first = Priority::with_kinds(&[
                    Kind::Pdf,
                    Kind::ComicTar,
                    Kind::Mobi,
                    Kind::Azw3,
                    Kind::Kfx,
                    Kind::Comic,
                    Kind::Epub,
                    Kind::Text,
                ]);
                let default = Priority::default();
                let rss = || {
                    std::fs::read_to_string("/proc/self/status")
                        .unwrap_or_default()
                        .lines()
                        .find(|l| l.starts_with("VmRSS"))
                        .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
                        .unwrap_or(0)
                };
                let mut reselect = Vec::new();
                let mut org = Vec::new();
                let mut changed = Vec::new();
                let mut series = Vec::new();
                for round in 0..rounds {
                    for priority in [&pdf_first, &default] {
                        let started = std::time::Instant::now();
                        let changes = apply_priority(&conn, priority).unwrap();
                        reselect.push(started.elapsed().as_micros());
                        changed.push(changes.len());
                        let started = std::time::Instant::now();
                        crate::organization::refresh_cache(&conn, &records, Some("stamp")).unwrap();
                        org.push(started.elapsed().as_millis());
                    }
                    if round % (rounds / 10).max(1) == 0 || round + 1 == rounds {
                        series.push((round + 1, rss()));
                    }
                }
                println!(
                    "MEASURE switch_reselect_us={reselect:?} org_ms={org:?} changed={changed:?} rss_kib_by_round={series:?} {}",
                    measure_hwm()
                );
            }
            _ => panic!("unknown phase"),
        }
    }
}
