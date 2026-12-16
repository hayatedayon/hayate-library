//! 同じ本の複数のファイルから、一覧に出す代表を選ぶ。
//!
//! 本 (`books` の 1 行) は複数のファイル (`book_files`) を持てる。一覧・検索・並べ替えは
//! `books` の代表のファイルの値だけを読むので、代表を選び直すのは DB の中だけで済み、
//! フォルダを読み直さない。選ぶ順は形式の種類の並びで決める。

// 代表の選び直しを呼ぶ側 (優先の画面、複数のファイルを 1 冊にまとめる走査) はこの先の変更で入る。
// それまでは、テストだけが使う
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension};

use crate::scanner::Format;

/// 代表を選ぶときに順位を付ける、ファイルの種類。形式の系統 (`Format`) より細かく、
/// MOBI 系は拡張子で AZW3 と MOBI を分ける。`.kepub`・`.ibooks` は EPUB と同じ
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Epub,
    Comic,
    Kfx,
    Azw3,
    Mobi,
    Pdf,
    ComicTar,
    /// 青空文庫形式のテキスト
    Text,
}

/// 既定の順番。EPUB → CBZ → KFX → AZW3 → MOBI → PDF → CBT → 青空文庫のテキスト
pub const DEFAULT_ORDER: [Kind; 8] = [
    Kind::Epub,
    Kind::Comic,
    Kind::Kfx,
    Kind::Azw3,
    Kind::Mobi,
    Kind::Pdf,
    Kind::ComicTar,
    Kind::Text,
];

/// 項目 (`Kind`) の中の拡張子の既定の順。EPUB は .epub → .kepub → .ibooks、KFX は
/// .kfx → .kfx-zip → .azw8、MOBI は .mobi → .azw → .prc。ほかの項目は拡張子が 1 つ
pub fn default_extensions(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Epub => &["epub", "kepub", "ibooks"],
        Kind::Comic => &["cbz"],
        Kind::Kfx => &["kfx", "kfx-zip", "azw8"],
        Kind::Azw3 => &["azw3"],
        Kind::Mobi => &["mobi", "azw", "prc"],
        Kind::Pdf => &["pdf"],
        Kind::ComicTar => &["cbt"],
        Kind::Text => &["txt"],
    }
}

/// 代表を選ぶ優先。項目の順 → 項目の中の拡張子の順 → パスの名前順で決める。
/// 設定に持つ形は後で決めるので、選ぶ側は既定の順を引数で受け取る
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Priority {
    /// 項目の順
    pub kinds: Vec<Kind>,
    /// 項目ごとの拡張子の順 (小文字、ドット無し)。無い項目は既定の順
    pub extensions: BTreeMap<Kind, Vec<String>>,
}

impl Priority {
    /// 項目の順だけを指定し、項目の中の拡張子の順は既定にする
    pub fn with_kinds(kinds: &[Kind]) -> Self {
        Self {
            kinds: kinds.to_vec(),
            extensions: BTreeMap::new(),
        }
    }

    /// `path` の拡張子の、項目の中での順位。順に無い拡張子は、あるものより後
    fn extension_rank(&self, kind: Kind, path: &str) -> usize {
        let extension = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        match self.extensions.get(&kind) {
            Some(order) => order
                .iter()
                .position(|e| *e == extension)
                .unwrap_or(order.len()),
            None => default_extensions(kind)
                .iter()
                .position(|e| *e == extension)
                .unwrap_or(default_extensions(kind).len()),
        }
    }
}

impl Default for Priority {
    fn default() -> Self {
        Self::with_kinds(&DEFAULT_ORDER)
    }
}

impl Kind {
    /// `books.format` の値と、本のファイルのパスから
    pub fn of(format: Format, path: &str) -> Kind {
        match format {
            Format::Epub => Kind::Epub,
            Format::Comic => Kind::Comic,
            Format::Text => Kind::Text,
            Format::Kfx => Kind::Kfx,
            Format::Pdf => Kind::Pdf,
            Format::ComicTar => Kind::ComicTar,
            Format::Mobi => {
                let extension = Path::new(path).extension().and_then(|e| e.to_str());
                match extension.map(str::to_ascii_lowercase).as_deref() {
                    Some("azw3") => Kind::Azw3,
                    _ => Kind::Mobi,
                }
            }
        }
    }
}

/// 代表の候補になるファイル
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub format: String,
    pub file_size: i64,
    pub mtime: i64,
    pub fingerprint: Option<String>,
}

/// 優先で先にあるファイルを代表にする。項目の順、項目の中の拡張子の順の順に比べ、それでも
/// 決まらない (同じ拡張子のファイルが 2 つ以上) ときは、パスの昇順で先のもの (走査の順にも
/// 端末にも依らず、いつも同じファイルになる)。項目の順に無い項目と、知らない形式の値のファイルは、
/// 順にある項目のファイルが無いときだけ、同じ規則で選ぶ
pub fn choose<'a>(files: &'a [File], priority: &Priority) -> Option<&'a File> {
    files
        .iter()
        .filter_map(|file| {
            let format = Format::from_db(&file.format)?;
            let kind = Kind::of(format, &file.path);
            let rank = priority
                .kinds
                .iter()
                .position(|k| *k == kind)
                .unwrap_or(priority.kinds.len());
            Some((
                rank,
                priority.extension_rank(kind, &file.path),
                &file.path,
                file,
            ))
        })
        .min_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)))
        .map(|(_, _, _, file)| file)
}

/// 走査が見つけたファイルから、優先で先にあるものを選ぶ ([`choose`] と同じ規則)
pub fn choose_found<'a>(found: &'a [Found], priority: &Priority) -> Option<&'a Found> {
    let files: Vec<File> = found
        .iter()
        .map(|file| File {
            path: file.path.clone(),
            format: file.format.clone(),
            file_size: file.file_size,
            mtime: file.mtime,
            fingerprint: None,
        })
        .collect();
    let chosen = choose(&files, priority)?;
    found.iter().find(|file| file.path == chosen.path)
}

/// 走査が見つけたファイル
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: String,
    pub format: String,
    pub file_size: i64,
    pub mtime: i64,
}

/// 走査が見つけたファイルの集合で、本の `book_files` の行を置き換え、代表を `order` で選び直して
/// `books` に写す。見つからなくなったファイルの行は消し、見つかったファイルは行を足すか直す。
/// 更新時刻と大きさが前と同じファイルは、残してある指紋を引き継ぎ、変わったファイルは捨てる。
/// 走査が `books` の行を書いたあと (書いた行の代表は、走査が見つけたファイルの 1 つ) に、同じ
/// トランザクションで呼ぶので、優先で選んでいた代表は、走査のあとも変わらない。
/// `book_files` の行を作る・直すのは、これと [`reselect_primaries`]・[`write_fingerprint`] だけ
pub fn sync_files(
    conn: &Connection,
    book_id: i64,
    found: &[Found],
    order: &Priority,
) -> rusqlite::Result<()> {
    let existing: BTreeMap<String, (i64, i64, Option<String>)> = {
        let mut stmt = conn.prepare_cached(
            "SELECT path, mtime, file_size, fingerprint FROM book_files WHERE book_id = ?1",
        )?;
        let rows = stmt.query_map([book_id], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for path in existing.keys() {
        if !found.iter().any(|file| &file.path == path) {
            conn.prepare_cached("DELETE FROM book_files WHERE book_id = ?1 AND path = ?2")?
                .execute(rusqlite::params![book_id, path])?;
        }
    }
    let mut files = Vec::with_capacity(found.len());
    for file in found {
        let fingerprint = existing
            .get(&file.path)
            .filter(|(mtime, size, _)| *mtime == file.mtime && *size == file.file_size)
            .and_then(|(_, _, fingerprint)| fingerprint.clone());
        conn.prepare_cached(
            "INSERT INTO book_files (book_id, path, format, file_size, mtime, fingerprint)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(book_id, path) DO UPDATE SET
               format = excluded.format, file_size = excluded.file_size,
               mtime = excluded.mtime, fingerprint = excluded.fingerprint",
        )?
        .execute(rusqlite::params![
            book_id,
            file.path,
            file.format,
            file.file_size,
            file.mtime,
            fingerprint
        ])?;
        files.push(File {
            path: file.path.clone(),
            format: file.format.clone(),
            file_size: file.file_size,
            mtime: file.mtime,
            fingerprint,
        });
    }
    // 選べなければ (知らない形式だけ)、走査が書いた代表のまま
    if let Some(chosen) = choose(&files, order) {
        set_primary(conn, book_id, chosen)?;
    }
    Ok(())
}

/// `books` の代表のファイルの列を、選んだファイルの値にする
fn set_primary(conn: &Connection, book_id: i64, chosen: &File) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "UPDATE books SET epub_path = ?1, format = ?2, file_size = ?3, epub_mtime = ?4,
                          fingerprint = ?5
         WHERE id = ?6",
    )?
    .execute(rusqlite::params![
        chosen.path,
        chosen.format,
        chosen.file_size,
        chosen.mtime,
        chosen.fingerprint,
        book_id
    ])?;
    Ok(())
}

/// 作った指紋を、そのファイルの行に残す。代表のファイルなら `books` にも残す。更新時刻と大きさが
/// 引いたときと同じファイルにだけ当てる (読んでいる間に差し替えられたファイルに、前の指紋を
/// 残さない)。残せたら true
pub fn write_fingerprint(
    conn: &Connection,
    book_id: i64,
    path: &str,
    mtime: i64,
    file_size: i64,
    value: &str,
) -> rusqlite::Result<bool> {
    let in_files = conn
        .prepare_cached(
            "UPDATE book_files SET fingerprint = ?1
             WHERE book_id = ?2 AND path = ?3 AND mtime = ?4 AND file_size = ?5",
        )?
        .execute(rusqlite::params![value, book_id, path, mtime, file_size])?;
    conn.prepare_cached(
        "UPDATE books SET fingerprint = ?1
         WHERE id = ?2 AND epub_path = ?3 AND epub_mtime = ?4 AND file_size = ?5",
    )?
    .execute(rusqlite::params![value, book_id, path, mtime, file_size])?;
    Ok(in_files > 0)
}

/// 本棚に、複数のファイルを持つ本があるか。1 冊も無ければ、記録を代表に寄せる処理は要らない。
/// 主キーの並び (本の番号順) を 1 回たどり、同じ本の 2 行目が見つかれば止める。無いと答えるときは、
/// 全行をたどる (2 万冊で 1 ミリ秒ほどの見込みだが、測っていない)
pub fn any_book_has_other_files(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM book_files GROUP BY book_id HAVING COUNT(*) > 1)",
        [],
        |row| row.get::<_, bool>(0),
    )
    // 引けなければ、寄せる側に倒す (寄せて困ることは無い)
    .unwrap_or(true)
}

/// 代表が替わった本
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub book_id: i64,
    pub old_path: String,
    pub new_path: String,
}

/// 複数のファイルを持つ本の代表を、`order` で選び直して `books` に反映する。DB の中だけで
/// 済み、ファイルは読まない。替わった本を返す。
///
/// 一覧に出す題名・著者・表紙は代表を替えても変えない (本のフォルダの書誌と表紙はどのファイルでも
/// 同じ。ファイルごとに書誌が違う本は、まとめる側がファイルごとの書誌を持ってから扱う)
pub fn reselect_primaries(conn: &Connection, order: &Priority) -> rusqlite::Result<Vec<Change>> {
    let tx = conn.unchecked_transaction()?;
    let mut by_book: BTreeMap<i64, Vec<File>> = BTreeMap::new();
    {
        let mut stmt = tx.prepare(
            "SELECT book_id, path, format, file_size, mtime, fingerprint FROM book_files
             WHERE book_id IN (SELECT book_id FROM book_files GROUP BY book_id HAVING COUNT(*) > 1)",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            by_book.entry(row.get(0)?).or_default().push(File {
                path: row.get(1)?,
                format: row.get(2)?,
                file_size: row.get(3)?,
                mtime: row.get(4)?,
                fingerprint: row.get(5)?,
            });
        }
    }
    let mut changes = Vec::new();
    for (book_id, files) in by_book {
        let Some(chosen) = choose(&files, order) else {
            continue;
        };
        let current: Option<String> = tx
            .query_row(
                "SELECT epub_path FROM books WHERE id = ?1",
                [book_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(current) = current else { continue };
        if current == chosen.path {
            continue;
        }
        set_primary(&tx, book_id, chosen)?;
        changes.push(Change {
            book_id,
            old_path: current,
            new_path: chosen.path.clone(),
        });
    }
    // 代表が替わると、本ごとの記録 (お気に入り・評価・本棚・手で付けた状態) を寄せる先が替わる。
    // 次の取り込みで、記録のファイルは書き換えずに、キャッシュだけ代表に寄せ直させる
    if !changes.is_empty() {
        crate::db::invalidate_reading_state(&tx)?;
    }
    tx.commit()?;
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, format: &str) -> File {
        File {
            path: path.into(),
            format: format.into(),
            file_size: 10,
            mtime: 5,
            fingerprint: None,
        }
    }

    fn picked(files: &[File], order: &Priority) -> Option<String> {
        choose(files, order).map(|f| f.path.clone())
    }

    #[test]
    fn the_default_order_prefers_epub_then_comic_then_kindle_formats() {
        let files = [
            file("/b/x.pdf", "pdf"),
            file("/b/x.mobi", "mobi"),
            file("/b/x.azw3", "mobi"),
            file("/b/x.kfx", "kfx"),
            file("/b/x.epub", "epub"),
        ];
        assert_eq!(picked(&files, &Priority::default()).unwrap(), "/b/x.epub");
        assert_eq!(
            picked(&files[..4], &Priority::default()).unwrap(),
            "/b/x.kfx"
        );
        assert_eq!(
            picked(&files[..3], &Priority::default()).unwrap(),
            "/b/x.azw3"
        );
        assert_eq!(
            picked(&files[..2], &Priority::default()).unwrap(),
            "/b/x.mobi"
        );
        assert_eq!(
            picked(&files[..1], &Priority::default()).unwrap(),
            "/b/x.pdf"
        );
    }

    #[test]
    fn kepub_and_ibooks_rank_as_epub() {
        let files = [file("/b/x.pdf", "pdf"), file("/b/x.kepub", "epub")];
        assert_eq!(picked(&files, &Priority::default()).unwrap(), "/b/x.kepub");
    }

    #[test]
    fn the_same_kind_is_chosen_by_path_whatever_the_input_order() {
        let a = file("/b/a.epub", "epub");
        let b = file("/b/b.epub", "epub");
        assert_eq!(
            picked(&[a.clone(), b.clone()], &Priority::default()).unwrap(),
            "/b/a.epub"
        );
        assert_eq!(picked(&[b, a], &Priority::default()).unwrap(), "/b/a.epub");
    }

    #[test]
    fn a_custom_order_changes_the_choice_and_missing_kinds_come_last() {
        let files = [file("/b/x.epub", "epub"), file("/b/x.pdf", "pdf")];
        assert_eq!(
            picked(&files, &Priority::with_kinds(&[Kind::Pdf, Kind::Epub])).unwrap(),
            "/b/x.pdf"
        );
        assert_eq!(
            picked(&files, &Priority::with_kinds(&[Kind::Pdf])).unwrap(),
            "/b/x.pdf"
        );
        assert_eq!(
            picked(&files, &Priority::with_kinds(&[Kind::Mobi])).unwrap(),
            "/b/x.epub"
        );
    }

    #[test]
    fn files_of_an_unknown_format_are_never_chosen() {
        let files = [file("/b/x.zzz", "zzz")];
        assert_eq!(picked(&files, &Priority::default()), None);
    }

    /// 項目の順 → 項目の中の拡張子の順 → パスの名前順で決まる
    #[test]
    fn the_extension_order_inside_an_item_comes_before_the_path() {
        let d = Priority::default();
        // EPUB: .epub → .kepub → .ibooks
        let epubs = [
            file("/b/a.ibooks", "epub"),
            file("/b/a.kepub", "epub"),
            file("/b/z.epub", "epub"),
        ];
        assert_eq!(picked(&epubs, &d).unwrap(), "/b/z.epub");
        assert_eq!(picked(&epubs[..2], &d).unwrap(), "/b/a.kepub");
        // KFX: .kfx → .kfx-zip → .azw8
        let kfx = [file("/b/a.azw8", "kfx"), file("/b/b.kfx-zip", "kfx")];
        assert_eq!(picked(&kfx, &d).unwrap(), "/b/b.kfx-zip");
        // MOBI: .mobi → .azw → .prc。AZW3 は別の項目 (MOBI より先)
        let mobi = [
            file("/b/a.prc", "mobi"),
            file("/b/b.azw", "mobi"),
            file("/b/c.mobi", "mobi"),
        ];
        assert_eq!(picked(&mobi, &d).unwrap(), "/b/c.mobi");
        assert_eq!(picked(&mobi[..2], &d).unwrap(), "/b/b.azw");
        // 拡張子の大小は区別しない。項目の順は拡張子の順より先
        let mixed = [file("/b/a.EPUB", "epub"), file("/b/a.kfx", "kfx")];
        assert_eq!(picked(&mixed, &d).unwrap(), "/b/a.EPUB");
        // それでも決まらない (同じ拡張子) ときはパスの名前順の先頭
        let same = [file("/b/y.epub", "epub"), file("/b/x.epub", "epub")];
        assert_eq!(picked(&same, &d).unwrap(), "/b/x.epub");
        // 順に無い拡張子は、順にある拡張子より後
        let unlisted = [file("/b/a.epubx", "epub"), file("/b/z.ibooks", "epub")];
        assert_eq!(picked(&unlisted, &d).unwrap(), "/b/z.ibooks");
    }

    /// 項目の中の拡張子の順は、引数で替えられる
    #[test]
    fn the_extension_order_can_be_given() {
        let mut priority = Priority::default();
        priority.extensions.insert(
            Kind::Epub,
            vec!["ibooks".into(), "kepub".into(), "epub".into()],
        );
        let files = [file("/b/a.epub", "epub"), file("/b/a.kepub", "epub")];
        assert_eq!(picked(&files, &priority).unwrap(), "/b/a.kepub");
        assert_eq!(picked(&files, &Priority::default()).unwrap(), "/b/a.epub");
    }

    fn book(conn: &Connection, path: &str, epub_path: &str, format: &str) -> i64 {
        conn.execute(
            "INSERT INTO books (path, epub_path, format, file_size, epub_mtime, title)
             VALUES (?1, ?2, ?3, 10, 5, 't')",
            rusqlite::params![path, epub_path, format],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        sync_files(
            conn,
            id,
            &[Found {
                path: epub_path.into(),
                format: format.into(),
                file_size: 10,
                mtime: 5,
            }],
            &Priority::default(),
        )
        .unwrap();
        id
    }

    fn found(path: &str, format: &str, file_size: i64, mtime: i64) -> Found {
        Found {
            path: path.into(),
            format: format.into(),
            file_size,
            mtime,
        }
    }

    fn add_file(conn: &Connection, book_id: i64, path: &str, format: &str) {
        conn.execute(
            "INSERT INTO book_files (book_id, path, format, file_size, mtime)
             VALUES (?1, ?2, ?3, 20, 7)",
            rusqlite::params![book_id, path, format],
        )
        .unwrap();
    }

    fn primary(conn: &Connection, id: i64) -> (String, String, i64, i64) {
        conn.query_row(
            "SELECT epub_path, format, file_size, epub_mtime FROM books WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    }

    fn files_of(conn: &Connection, id: i64) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT path FROM book_files WHERE book_id = ?1 ORDER BY path")
            .unwrap();
        stmt.query_map([id], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// 走査の `sync_files` が、見つけたファイルの集合で行を置き換える。本を消せば、ファイルの行も
    /// (外部キーの連鎖で) 消える。`books.epub_path` は、いつも `book_files` にある
    #[test]
    fn the_scanner_replaces_the_rows_with_the_files_it_found_and_deleting_a_book_deletes_its_files()
    {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        let id = book(&conn, "/lib/a", "/lib/a/a.epub", "epub");
        assert_eq!(files_of(&conn, id), ["/lib/a/a.epub"]);
        assert!(write_fingerprint(&conn, id, "/lib/a/a.epub", 5, 10, "v1:x").unwrap());
        // 走査が別のファイルを見つけたら、前のファイルの行は消える
        conn.execute(
            "UPDATE books SET epub_path = '/lib/a/a.cbz', format = 'cbz' WHERE id = ?1",
            [id],
        )
        .unwrap();
        sync_files(
            &conn,
            id,
            &[found("/lib/a/a.cbz", "cbz", 10, 5)],
            &Priority::default(),
        )
        .unwrap();
        assert_eq!(files_of(&conn, id), ["/lib/a/a.cbz"]);
        assert_eq!(primary(&conn, id).0, "/lib/a/a.cbz");
        assert_eq!(primary_is_always_a_file(&conn), 0);
        conn.execute("DELETE FROM books WHERE id = ?1", [id])
            .unwrap();
        assert!(files_of(&conn, id).is_empty());
    }

    /// 代表を選び直した本を走査がもう一度見つけても、見つけたファイルがそろっていれば、選んだ
    /// 代表のままで、ほかのファイルの行も消えない。見つからなくなったファイルの行だけが消える。
    /// 指紋は、更新時刻と大きさが同じファイルだけ引き継ぐ
    #[test]
    fn a_rescan_keeps_the_chosen_primary_and_the_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        let id = book(&conn, "/lib/a", "/lib/a/a.epub", "epub");
        add_file(&conn, id, "/lib/a/a.mobi", "mobi");
        let order = Priority::with_kinds(&[Kind::Mobi, Kind::Epub]);
        reselect_primaries(&conn, &order).unwrap();
        assert_eq!(primary(&conn, id).0, "/lib/a/a.mobi");
        assert!(write_fingerprint(&conn, id, "/lib/a/a.mobi", 7, 20, "v1:m").unwrap());

        // 走査の書き込み: 本の行は、見つけた最初のファイルに戻る
        let rescan = |files: &[Found]| {
            conn.execute(
                "UPDATE books SET epub_path = '/lib/a/a.epub', format = 'epub',
                                  file_size = 10, epub_mtime = 5, fingerprint = NULL WHERE id = ?1",
                [id],
            )
            .unwrap();
            sync_files(&conn, id, files, &order).unwrap();
        };
        let both = [
            found("/lib/a/a.epub", "epub", 10, 5),
            found("/lib/a/a.mobi", "mobi", 20, 7),
        ];
        rescan(&both);
        assert_eq!(files_of(&conn, id), ["/lib/a/a.epub", "/lib/a/a.mobi"]);
        assert_eq!(
            primary(&conn, id),
            ("/lib/a/a.mobi".into(), "mobi".into(), 20, 7)
        );
        let fingerprint: Option<String> = conn
            .query_row("SELECT fingerprint FROM books WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fingerprint.as_deref(), Some("v1:m"));

        // 更新時刻の変わったファイルの指紋は捨てる
        rescan(&[
            found("/lib/a/a.epub", "epub", 10, 5),
            found("/lib/a/a.mobi", "mobi", 20, 8),
        ]);
        let fingerprint: Option<String> = conn
            .query_row("SELECT fingerprint FROM books WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fingerprint, None);

        // MOBI が見つからなくなれば、その行は消え、代表は EPUB になる
        rescan(&[found("/lib/a/a.epub", "epub", 10, 5)]);
        assert_eq!(files_of(&conn, id), ["/lib/a/a.epub"]);
        assert_eq!(primary(&conn, id).0, "/lib/a/a.epub");
        assert_eq!(primary_is_always_a_file(&conn), 0);
    }

    /// 代表のパスが `book_files` に無い本の数
    fn primary_is_always_a_file(conn: &Connection) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM books WHERE NOT EXISTS
             (SELECT 1 FROM book_files WHERE book_id = books.id AND path = books.epub_path)",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// 同じファイルが 2 冊の本にあっても、片方の行を奪わない (どちらの本も自分の行を持つ)
    #[test]
    fn a_path_shared_by_two_books_keeps_a_row_for_each() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        let first = book(&conn, "/lib/a", "/lib/shared.epub", "epub");
        let second = book(&conn, "/lib/b", "/lib/shared.epub", "epub");
        assert_eq!(files_of(&conn, first), ["/lib/shared.epub"]);
        assert_eq!(files_of(&conn, second), ["/lib/shared.epub"]);
        assert_eq!(primary_is_always_a_file(&conn), 0);
        // パスで引くと、番号の小さい本
        assert_eq!(
            crate::moved_books::representative_of(&conn, "/lib/shared.epub").as_deref(),
            Some("/lib/shared.epub")
        );
        let owner: i64 = conn
            .query_row(
                "SELECT book_id FROM book_files WHERE path = '/lib/shared.epub' ORDER BY book_id LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(owner, first);
    }

    #[test]
    fn reselecting_moves_the_primary_and_reports_the_change() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        let id = book(&conn, "/lib/a", "/lib/a/a.epub", "epub");
        add_file(&conn, id, "/lib/a/a.mobi", "mobi");
        let single = book(&conn, "/lib/b", "/lib/b/b.pdf", "pdf");

        // 既定の順なら EPUB のまま。何も替わらない
        assert!(reselect_primaries(&conn, &Priority::default())
            .unwrap()
            .is_empty());

        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('reading_state_mtime', 'x')",
            [],
        )
        .unwrap();
        let order = Priority::with_kinds(&[Kind::Mobi, Kind::Epub]);
        let changes = reselect_primaries(&conn, &order).unwrap();
        assert_eq!(
            changes,
            [Change {
                book_id: id,
                old_path: "/lib/a/a.epub".into(),
                new_path: "/lib/a/a.mobi".into()
            }]
        );
        assert_eq!(
            primary(&conn, id),
            ("/lib/a/a.mobi".into(), "mobi".into(), 20, 7)
        );
        // どのファイルの行も消えない。1 つしかない本は触らない
        assert_eq!(files_of(&conn, id), ["/lib/a/a.epub", "/lib/a/a.mobi"]);
        assert_eq!(primary(&conn, single).0, "/lib/b/b.pdf");

        // 代表が替わったので、記録の取り込みをやり直させる印が消えている
        let stamps: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM meta WHERE key = 'reading_state_mtime'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stamps, 0);
        // 戻すと元の代表に戻る (優先を切り替えて戻しても、ファイルの行は増えも減りもしない)
        let back = reselect_primaries(&conn, &Priority::default()).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(primary(&conn, id).0, "/lib/a/a.epub");
        assert_eq!(files_of(&conn, id).len(), 2);
    }

    /// 読書の進みと読了は、代表のファイルの位置だけを出す。代表が替わると、新しい代表の位置になる
    #[test]
    fn the_reading_progress_is_the_primary_files_position() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        let id = book(&conn, "/lib/a", "/lib/a/a.epub", "epub");
        add_file(&conn, id, "/lib/a/a.mobi", "mobi");
        conn.execute(
            "INSERT INTO reading_state (epub_path, progress, finished, last_read_at)
             VALUES ('/lib/a/a.mobi', 1.0, 1, '2026-01-02T00:00:00.000Z'),
                    ('/lib/a/a.epub', 0.25, 0, '2026-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        let reading = |conn: &Connection| {
            crate::library::get_book(conn, id)
                .unwrap()
                .unwrap()
                .summary
                .reading
        };
        let shown = reading(&conn).unwrap();
        assert_eq!((shown.progress, shown.finished), (0.25, false));

        reselect_primaries(&conn, &Priority::with_kinds(&[Kind::Mobi, Kind::Epub])).unwrap();
        let shown = reading(&conn).unwrap();
        assert_eq!((shown.progress, shown.finished), (1.0, true));
    }

    /// 指紋はファイルごとに残す。代表でないファイルの指紋は本の行に書かず、代表の指紋は両方に書く。
    /// 読んでいる間にファイルが変わっていたら (更新時刻か大きさが合わない) 書かない
    #[test]
    fn a_fingerprint_is_written_to_the_row_of_the_file_that_was_read() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        let id = book(&conn, "/lib/a", "/lib/a/a.epub", "epub");
        add_file(&conn, id, "/lib/a/a.mobi", "mobi");
        let of = |path: &str| -> Option<String> {
            conn.query_row(
                "SELECT fingerprint FROM book_files WHERE path = ?1",
                [path],
                |r| r.get(0),
            )
            .unwrap()
        };
        let in_books = || -> Option<String> {
            conn.query_row("SELECT fingerprint FROM books WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert!(write_fingerprint(&conn, id, "/lib/a/a.mobi", 7, 20, "v1:m").unwrap());
        assert_eq!(of("/lib/a/a.mobi").as_deref(), Some("v1:m"));
        assert_eq!(of("/lib/a/a.epub"), None);
        assert_eq!(in_books(), None);

        // 合わない更新時刻・大きさでは書かない
        assert!(!write_fingerprint(&conn, id, "/lib/a/a.epub", 6, 10, "v1:old").unwrap());
        assert!(!write_fingerprint(&conn, id, "/lib/a/a.epub", 5, 11, "v1:old").unwrap());
        assert_eq!(of("/lib/a/a.epub"), None);

        assert!(write_fingerprint(&conn, id, "/lib/a/a.epub", 5, 10, "v1:e").unwrap());
        assert_eq!(of("/lib/a/a.epub").as_deref(), Some("v1:e"));
        assert_eq!(in_books().as_deref(), Some("v1:e"));
    }

    #[test]
    fn the_cheap_check_for_other_files_follows_the_rows() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        let id = book(&conn, "/lib/a", "/lib/a/a.epub", "epub");
        assert!(!any_book_has_other_files(&conn));
        add_file(&conn, id, "/lib/a/a.mobi", "mobi");
        assert!(any_book_has_other_files(&conn));
    }

    /// 走査で本が変わる・消える・動くとき、`book_files` は `books` と食い違わない
    /// (`books.epub_path` はいつも `book_files` にあり、本を消せばファイルの行も消える)
    #[test]
    fn scanning_keeps_the_file_rows_in_step_when_books_change_move_and_go() {
        use crate::test_support::{add_book, Env};
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let library = env.state.library();
        let rows = |sql: &str| -> i64 {
            library
                .ingest_db
                .lock()
                .unwrap()
                .query_row(sql, [], |r| r.get(0))
                .unwrap()
        };
        let orphans = "SELECT COUNT(*) FROM books WHERE NOT EXISTS
             (SELECT 1 FROM book_files WHERE book_id = books.id AND path = books.epub_path)";
        assert_eq!(rows("SELECT COUNT(*) FROM book_files"), 2);
        assert_eq!(rows(orphans), 0);

        // ファイルが変わると、本の行の更新時刻と大きさが替わり、ファイルの行も同じになる
        std::fs::write(
            &alpha,
            [crate::test_support::ZIP, b"Alpha, longer"].concat(),
        )
        .unwrap();
        env.rescan();
        assert_eq!(rows(orphans), 0);
        assert_eq!(
            rows(
                "SELECT COUNT(*) FROM books JOIN book_files
                  ON book_files.book_id = books.id AND book_files.path = books.epub_path
                  WHERE book_files.file_size = books.file_size
                    AND book_files.mtime = books.epub_mtime"
            ),
            2
        );

        // 本を消すと、ファイルの行も消える
        std::fs::remove_dir_all(alpha.parent().unwrap()).unwrap();
        env.rescan();
        assert_eq!(rows("SELECT COUNT(*) FROM books"), 1);
        assert_eq!(rows("SELECT COUNT(*) FROM book_files"), 1);
        assert_eq!(rows(orphans), 0);

        // 動かしたファイルは、新しいパスの行になり、古いパスの行は残らない
        let beta = root.join("Test Author").join("Beta");
        let moved = root.join("Test Author").join("Moved");
        std::fs::rename(&beta, &moved).unwrap();
        env.rescan();
        assert_eq!(rows("SELECT COUNT(*) FROM book_files"), 1);
        // パスの区切りに依らないように、Path で組み立てたパスと等しいかで確かめる
        let stored: Vec<String> = {
            let conn = library.ingest_db.lock().unwrap();
            let mut stmt = conn.prepare("SELECT path FROM book_files").unwrap();
            let paths = stmt.query_map([], |row| row.get(0)).unwrap();
            paths.map(Result::unwrap).collect()
        };
        // DB には走査が実体のパスにしたもの (`fs::canonicalize`) が入るので、期待も同じに揃える
        // (Windows の `\\?\` や、macOS の `/private` は、一時フォルダの書き方と違う)
        let expected = std::fs::canonicalize(&moved)
            .unwrap()
            .join("book.epub")
            .to_string_lossy()
            .into_owned();
        assert_eq!(stored, [expected]);
        assert_eq!(rows(orphans), 0);
    }
}
