//! Hayate Reader で付けたしおり・メモ・マーカーを、本をまたいで探す。
//!
//! 「あの一節に線を引いたけれど、どの本だったか覚えていない」ときのための検索で、対象は
//! マーカーを引いた文字列、メモ、しおりの見出しと書き出し。書名の検索 (`books_fts`) と同じ
//! 作りで、SQLite の FTS5 (trigram) に入れて部分一致で引く (日本語でも使える。3 文字未満は
//! LIKE)。
//!
//! 正は共有フォルダの `annotations/` (この端末の Reader が書く) と、同期のフォルダにある
//! ほかの端末の記録で、DB の表 (`annotations` など) はそれを引きやすくした、作り直せる
//! キャッシュ。こちらは読むだけで、共有フォルダには書かない。ファイルの読み方 (大きさの
//! 上限・リンクを辿らない・新しい版は読まない・値の範囲) と、同じ本の記録の合わせ方
//! (後から変えた方を採る・消したものは出さない) は、詳細 (crate::annotations) と同じ関数を使う。
//!
//! 取り込む (`ingest`) のは、読書状態の取り込み (crate::ingest) と同じとき。起動したとき、
//! ウィンドウにフォーカスが戻ったとき、しばらくごと、同期の取り込み、走査のあと。
//! 本ごとのファイルのフォルダの更新時刻を見て、変わっていなければ何も読まない。変わっていれば
//! ファイルごとの印 (更新時刻と大きさ) を見て、変わったファイルだけを読み直し、そのファイルの
//! 本の分だけを入れ替える。同じ本の別のファイル (ほかの端末の記録) は、その本の記録を合わせ
//! 直すために読む。
//!
//! 本との結び付けは次のとおり。この端末のファイルは、ファイルが記録している本のパスで
//! `books.epub_path` を引き (リンクを解決したパスでも)、無ければ記録している指紋で探す。
//! ほかの端末のファイルは指紋で探す (どの端末のパスも使わない)。指紋で探すのは、移動した本の
//! 記録を探すのと同じ `moved_books::Shelf` で、同じ大きさの本だけを読む。詳細と同じく、
//! 1 冊に結び付いたこの端末のファイルが複数あれば、パスで見つけたものを先に、その中で名前の
//! 小さい 1 つだけを使い、ほかの端末のものはすべて合わせる。
//!
//! 同じ中身の写し (指紋が同じ本) が本棚に複数あれば、ほかの端末の記録はそのすべての本に
//! 出る (詳細と同じ)。この端末のファイルは、パスで見つけた本と、パスで見つからなかったときの
//! 指紋で見つけた本に結び付き、パスで見つけた写しがほかの写しにも出る詳細の動きまでは
//! 取らない (写しごとに指紋を作るため、取り込みが本を読むことになる)。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::annotations::{self, Mark, MarkKind};
use crate::moved_books::Shelf;
use crate::private_file::clamp_chars;
use crate::sync::Sync;
use crate::{internal, AppState, CommandResult};

const META_DIRS: &str = "annotations_dirs";
const META_LINKED: &str = "annotations_resolved";
/// 1 つのトランザクションで入れ替える本の数。長く書き込みを持ち続けて、走査を待たせない
const BATCH_BOOKS: usize = 100;
/// 入れ替える本がこれ以上なら (初めての取り込みなど)、全文検索インデックスを 1 行ずつ更新せず、
/// 入れ終えてから作り直す (trigram の索引は 1 行ずつ更新するより、まとめて作る方が速い)
const REBUILD_BOOKS: usize = 300;
const META_FTS_STALE: &str = "annotations_fts_stale";
/// 検索語の長さの上限 (文字数)。書名の検索と同じ
const MAX_QUERY_CHARS: usize = 200;
/// 検索の結果として返す件数の上限
pub(crate) const MAX_HITS: usize = 200;
/// FTS5 (trigram) で引ける最小文字数。これ未満は LIKE で探す。書名の検索と同じ
const FTS_MIN_CHARS: usize = 3;
/// 結果に出す一節の長さ (文字数) の上限と、一致したところの前後に残す文字数。見出しは 1 行の
/// 小さな欄に出すので短い
const SNIPPET_CHARS: usize = 140;
const LABEL_CHARS: usize = 48;
const LABEL_BEFORE: usize = 8;
/// 一致の前に残す文字数。結果の行は 2 行までしか出さないので (狭い窓では 60 字ほど)、一致が
/// 先頭に近いほど、強調が省略で隠れにくい
const SNIPPET_BEFORE: usize = 16;
/// 1 つの文字列で強調する一致の数の上限。画面の欠片の数 (ui/mark-results.slint の `Highlighted`)
/// と合わせる。超えた一致は強調せず、ふつうの文字で出す
pub(crate) const HIGHLIGHT_SLOTS: usize = 8;
/// 画面に渡す欠片の数。一致しない・一致する・一致しない … の順
pub(crate) const HIGHLIGHT_PARTS: usize = HIGHLIGHT_SLOTS * 2 + 1;

/// 取り込み元のファイル 1 つ。`local:<名前>` (この端末) か `<端末>:<名前>` (ほかの端末)
#[derive(Clone, Debug, Default, PartialEq)]
struct Source {
    stamp: String,
    /// ファイルが記録している本のパスと指紋 (ほかの端末のものはパスを持たない)
    record_path: String,
    fingerprint: String,
    /// 結び付いた本 (`books.epub_path`)。値は、記録しているパスで見つけたか
    links: BTreeMap<String, bool>,
}

fn source_id(owner: &str, name: &str) -> String {
    format!("{owner}:{name}")
}

fn split_id(id: &str) -> (&str, &str) {
    id.split_once(':').unwrap_or(("", id))
}

fn meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .optional()
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// 前回までに取り込んだファイルと、その本への結び付き
fn load_sources(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Source>> {
    let mut sources: BTreeMap<String, Source> = BTreeMap::new();
    let mut stmt =
        conn.prepare("SELECT source, stamp, record_path, fingerprint FROM annotation_sources")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        sources.insert(
            row.get(0)?,
            Source {
                stamp: row.get(1)?,
                record_path: row.get(2)?,
                fingerprint: row.get(3)?,
                links: BTreeMap::new(),
            },
        );
    }
    let mut stmt = conn.prepare("SELECT source, epub_path, by_path FROM annotation_links")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if let Some(source) = sources.get_mut(&row.get::<_, String>(0)?) {
            source.links.insert(row.get(1)?, row.get(2)?);
        }
    }
    Ok(sources)
}

/// 今ある取り込み元のファイル (id と印)
fn list_sources(shared_dir: &Path, sync: Option<&Sync>) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for (name, stamp) in annotations::list_files(shared_dir) {
        found.insert(source_id("local", &name), stamp);
    }
    if let Some(sync) = sync {
        for (device, name, stamp) in sync.reader_book_files() {
            found.insert(source_id(&device, &name), stamp);
        }
    }
    found
}

/// ファイルが記録している本のパスと指紋を読む。読めなければ None
fn read_header(
    shared_dir: &Path,
    sync: Option<&Sync>,
    owner: &str,
    name: &str,
) -> Option<(String, String)> {
    if owner == "local" {
        return annotations::read_header(shared_dir, name);
    }
    let fingerprint = sync?.reader_book_fingerprint(owner, name)?;
    Some((String::new(), fingerprint))
}

/// ファイルが、本棚のどの本のものか。この端末のファイルは、記録しているパス (リンクを解決した
/// ものでも) の本を、無ければ指紋が同じ本を探す。ほかの端末のファイルは指紋で探す
fn resolve(
    shelf: &Shelf,
    local: bool,
    record_path: &str,
    fingerprint: &str,
) -> BTreeMap<String, bool> {
    let mut links = BTreeMap::new();
    if local && !record_path.is_empty() {
        let real = std::fs::canonicalize(record_path)
            .ok()
            .map(|path| path.to_string_lossy().into_owned());
        for path in std::iter::once(record_path.to_string()).chain(real) {
            if shelf.has(&path) {
                links.insert(path, true);
            }
        }
    }
    if links.is_empty() && !fingerprint.is_empty() {
        for path in shelf.find_all(fingerprint) {
            links.insert(path, false);
        }
    }
    links
}

/// メモ・マーカーのキャッシュを、共有フォルダの記録に合わせる。何か変わったら true。
///
/// 本ごとのファイルのフォルダの更新時刻が前と同じで、本棚も変わっていなければ、何も読まない
pub(crate) fn ingest(
    conn: &Connection,
    library_root: &Path,
    shared_dir: &Path,
    sync: Option<&Sync>,
) -> rusqlite::Result<bool> {
    let dirs = format!(
        "{}|{}",
        annotations::dir_stamp(&shared_dir.join(annotations::DIR_NAME)),
        sync.map(Sync::reader_books_stamp).unwrap_or_default()
    );
    // 前の取り込みが、索引を作り直す前に止まっていた
    if meta(conn, META_FTS_STALE)?.is_some() {
        rebuild_index(conn)?;
    }
    let linked = meta(conn, META_LINKED)?.is_some();
    if linked && meta(conn, META_DIRS)?.as_deref() == Some(dirs.as_str()) {
        return Ok(false);
    }

    let shelf = Shelf::new(conn, library_root);
    let mut now = load_sources(conn)?;
    let listing = list_sources(shared_dir, sync);
    // 入れ替える本。ファイルが変わった・消えた・結び付きが変わった本
    let mut affected: BTreeSet<String> = BTreeSet::new();
    let mut touched: BTreeSet<String> = BTreeSet::new();

    // 消えたファイルを先に取り除く (全体を clone せずに in-place で更新する)
    now.retain(|id, source| {
        if listing.contains_key(id) {
            true
        } else {
            affected.extend(source.links.keys().cloned());
            touched.insert(id.clone());
            false
        }
    });
    for (id, stamp) in &listing {
        if now.get(id).is_some_and(|source| &source.stamp == stamp) {
            continue;
        }
        let (owner, name) = split_id(id);
        let (record_path, fingerprint) =
            read_header(shared_dir, sync, owner, name).unwrap_or_default();
        let links = resolve(&shelf, owner == "local", &record_path, &fingerprint);
        if let Some(source) = now.get(id) {
            affected.extend(source.links.keys().cloned());
        }
        affected.extend(links.keys().cloned());
        now.insert(
            id.clone(),
            Source {
                stamp: stamp.clone(),
                record_path,
                fingerprint,
                links,
            },
        );
        touched.insert(id.clone());
    }
    if !linked {
        // 本棚が変わった (走査・移動)。ファイルは読まずに、記録しているパスと指紋で結び直す
        for (id, source) in &mut now {
            if touched.contains(id) {
                continue;
            }
            let links = resolve(
                &shelf,
                split_id(id).0 == "local",
                &source.record_path,
                &source.fingerprint,
            );
            if links != source.links {
                affected.extend(source.links.keys().cloned());
                affected.extend(links.keys().cloned());
                source.links = links;
                touched.insert(id.clone());
            }
        }
    }

    // 本ごとの、結び付いたファイル
    let mut by_book: HashMap<&str, Vec<(&str, bool)>> = HashMap::new();
    for (id, source) in &now {
        for (path, by_path) in &source.links {
            by_book
                .entry(path.as_str())
                .or_default()
                .push((id.as_str(), *by_path));
        }
    }

    let books: Vec<&String> = affected.iter().collect();
    let bulk = books.len() >= REBUILD_BOOKS;
    if bulk {
        set_meta(conn, META_FTS_STALE, "1")?;
        conn.execute_batch(
            "DROP TRIGGER IF EXISTS annotations_ai; DROP TRIGGER IF EXISTS annotations_ad;",
        )?;
    }
    for batch in books.chunks(BATCH_BOOKS) {
        let tx = conn.unchecked_transaction()?;
        for path in batch {
            let sources = by_book.get(path.as_str()).map(Vec::as_slice).unwrap_or(&[]);
            let marks = marks_of(shared_dir, sync, sources);
            replace_book(&tx, path, &marks)?;
        }
        tx.commit()?;
    }
    if bulk {
        rebuild_index(conn)?;
    }

    // どのファイルを取り込んだかは、本の分を入れ替えた後に残す。途中で止まれば、次にやり直す
    let tx = conn.unchecked_transaction()?;
    {
        let mut del_links = tx.prepare_cached("DELETE FROM annotation_links WHERE source = ?1")?;
        let mut del_source =
            tx.prepare_cached("DELETE FROM annotation_sources WHERE source = ?1")?;
        let mut put_source = tx.prepare_cached(
            "INSERT OR REPLACE INTO annotation_sources (source, stamp, record_path, fingerprint)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        let mut put_link = tx.prepare_cached(
            "INSERT INTO annotation_links (source, epub_path, by_path) VALUES (?1, ?2, ?3)",
        )?;
        for id in &touched {
            del_links.execute([id])?;
            let Some(source) = now.get(id) else {
                del_source.execute([id])?;
                continue;
            };
            put_source.execute(params![
                id,
                source.stamp,
                source.record_path,
                source.fingerprint
            ])?;
            for (path, by_path) in &source.links {
                put_link.execute(params![id, path, by_path])?;
            }
        }
    }
    set_meta(&tx, META_DIRS, &dirs)?;
    set_meta(&tx, META_LINKED, "1")?;
    tx.commit()?;
    Ok(!affected.is_empty())
}

/// 全文検索インデックスを、`annotations` から作り直して、行ごとの更新に戻す
fn rebuild_index(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(crate::db::ANNOTATION_TRIGGERS)?;
    tx.execute_batch("INSERT INTO annotations_fts(annotations_fts) VALUES('rebuild')")?;
    tx.execute("DELETE FROM meta WHERE key = ?1", [META_FTS_STALE])?;
    tx.commit()
}

/// 1 冊の、合わせたしおり・メモ・マーカー。この端末のファイルは 1 つだけ (パスで見つけたものを
/// 先に、その中で名前の小さいもの)、ほかの端末のものはすべて。同じ時刻なら、この端末のものが
/// 先、次にほかの端末の名前の昇順 (詳細の `get_marks` と同じ)
fn marks_of(shared_dir: &Path, sync: Option<&Sync>, sources: &[(&str, bool)]) -> Vec<Mark> {
    let mut local: Vec<(&str, bool)> = Vec::new();
    let mut remote: Vec<&str> = Vec::new();
    for (id, by_path) in sources {
        if split_id(id).0 == "local" {
            local.push((id, *by_path));
        } else {
            remote.push(id);
        }
    }
    let local = local
        .iter()
        .min_by_key(|(id, by_path)| {
            let name = split_id(id).1;
            (
                !by_path,
                name.split('-').next().unwrap_or("").to_string(),
                annotations::slot_of(name),
            )
        })
        .copied();
    remote.sort_unstable();

    // 1 つずつ合わせて、足した記録はすぐ手放す。ほかの端末の記録を読む大きさの合計には上限がある
    let mut merger = annotations::Merger::new();
    if let Some((id, _)) = local {
        merger.extend_local(annotations::read_file(shared_dir, split_id(id).1));
    }
    if let Some(sync) = sync {
        let mut budget = crate::sync::Budget::new(crate::sync::MAX_OTHERS_TOTAL_BYTES);
        for id in remote {
            let (device, name) = split_id(id);
            merger.extend(sync.reader_book_marks(device, name, &mut budget));
        }
    }
    merger.marks()
}

/// 1 冊の分を入れ替える。検索で当たりようのない (文字が何も無い) ものは入れない。注釈が 1 件も
/// 残らない本は、本の番号 (`annotation_books`) も消す
fn replace_book(conn: &Connection, epub_path: &str, marks: &[Mark]) -> rusqlite::Result<()> {
    let marks: Vec<&Mark> = marks
        .iter()
        .filter(|mark| !(mark.excerpt.is_empty() && mark.note.is_empty() && mark.label.is_empty()))
        .collect();
    conn.prepare_cached(
        "DELETE FROM annotations WHERE book = (SELECT id FROM annotation_books WHERE epub_path = ?1)",
    )?
    .execute([epub_path])?;
    if marks.is_empty() {
        conn.prepare_cached("DELETE FROM annotation_books WHERE epub_path = ?1")?
            .execute([epub_path])?;
        return Ok(());
    }
    conn.prepare_cached("INSERT OR IGNORE INTO annotation_books (epub_path) VALUES (?1)")?
        .execute([epub_path])?;
    let book: i64 = conn
        .prepare_cached("SELECT id FROM annotation_books WHERE epub_path = ?1")?
        .query_row([epub_path], |row| row.get(0))?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO annotations
           (book, mark_id, kind, color, label, passage, note, search_label, page, progress, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?;
    for mark in marks {
        let bookmark = mark.kind == MarkKind::Bookmark;
        insert.execute(params![
            book,
            mark.id,
            i64::from(!bookmark),
            mark.color,
            mark.label,
            mark.excerpt,
            mark.note,
            // 検索の対象にするのはしおりの見出しだけ。マーカーの見出しは章の名前で、同じ章の
            // マーカーがすべて当たってしまう
            if bookmark { mark.label.as_str() } else { "" },
            i64::try_from(mark.page).unwrap_or(0),
            mark.progress,
            mark.created_at,
        ])?;
    }
    Ok(())
}

/// 検索で当たった 1 件
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hit {
    pub book_id: i64,
    pub title: String,
    pub authors: String,
    pub creators: String,
    /// Reader に「この位置で開く」と頼むときの名前 (`--bookmark=<id>`)
    pub mark_id: String,
    pub kind: MarkKind,
    pub color: String,
    /// しおりの見出し (マーカーでは章の名前)
    pub label: String,
    /// しおりのページの書き出し、マーカーを引いた文字列。一致したところの前後を残して短くしてある
    pub passage: String,
    /// メモ。一致したところの前後を残して短くしてある
    pub note: String,
    /// `passage`・`note` の中で検索語に一致したところ (文字の位置の範囲。強調に使う)
    pub passage_marks: Vec<Range<usize>>,
    pub note_marks: Vec<Range<usize>>,
    /// 検索の対象にしているしおりの見出しが当たったときの、見出しを出す欄に入る長さに切った
    /// 見出し (`…` 付き) と、その中で一致したところ。マーカーの見出し (章の名前) は対象外で、
    /// 一致が無ければ空
    pub label_found: String,
    pub label_marks: Vec<Range<usize>>,
    pub page: usize,
    pub progress: f64,
    pub created_at: String,
}

/// 検索の結果
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// 当たった件数 (`hits` は多くても [`MAX_HITS`] 件)
    pub total: usize,
    pub hits: Vec<Hit>,
    /// 検索語が空のときの、本棚の本に付いたものの件数
    pub indexed: usize,
}

/// 検索語を引く SQL の条件 (`a` は annotations) と、その値 (`?1`、あれば `?2`)
struct Condition {
    sql: String,
    values: Vec<String>,
}

/// 全文検索に渡す 3 文字の語の数の上限。長い検索語でも式を小さく保つ (FTS5 の式の深さの
/// 上限は 256)。足りない分は、候補を `annotation_contains` で確かめるので結果は変わらない
const MAX_FTS_TERMS: usize = 24;

/// 検索語の条件。3 文字ちょうどは trigram の 1 語を引くだけで足りる。4 文字以上は、索引が位置を
/// 持たない (`detail=none`。フレーズを引けない) ので、3 文字ずつの語がすべてある注釈を候補にして、
/// 検索語が続いて現れるかを `annotation_contains` で確かめる。3 文字未満は LIKE (書名と同じ)
fn condition(query: &str) -> Condition {
    let chars: Vec<char> = query.chars().collect();
    if chars.len() < FTS_MIN_CHARS {
        let escaped = query
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        return Condition {
            sql: "(a.passage LIKE ?1 ESCAPE '\\' OR a.note LIKE ?1 ESCAPE '\\' \
                  OR a.search_label LIKE ?1 ESCAPE '\\')"
                .to_string(),
            values: vec![format!("%{escaped}%")],
        };
    }
    let mut terms: Vec<String> = Vec::new();
    for window in chars.windows(FTS_MIN_CHARS) {
        let term: String = window.iter().collect();
        if !terms.contains(&term) {
            terms.push(term);
        }
        if terms.len() == MAX_FTS_TERMS {
            break;
        }
    }
    // FTS5 のクエリ構文を無効化して、入力をそのまま語として扱う (書名の検索と同じ)
    let terms: Vec<String> = terms
        .iter()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect();
    let mut sql =
        "a.id IN (SELECT rowid FROM annotations_fts WHERE annotations_fts MATCH ?1)".to_string();
    let mut values = vec![terms.join(" AND ")];
    if chars.len() > FTS_MIN_CHARS {
        sql.push_str(" AND annotation_contains(?2, a.passage, a.note, a.search_label)");
        values.push(query.to_string());
    }
    Condition { sql, values }
}

/// 文字を `fold` でそろえて、`needle` (そろえてある) が続いて現れるか
fn contains_folded(text: &str, needle: &[char], ascii_only: bool) -> bool {
    use std::cell::RefCell;
    thread_local! {
        // 1 行ごとに文字の並びを作り直さないよう、置き場を使い回す
        static FOLDED: RefCell<Vec<char>> = const { RefCell::new(Vec::new()) };
    }
    let Some(&first) = needle.first() else {
        return false;
    };
    if text.is_empty() {
        return false;
    }
    FOLDED.with_borrow_mut(|folded| {
        folded.clear();
        folded.extend(text.chars().map(|ch| fold(ch, ascii_only)));
        let mut from = 0;
        while let Some(at) = folded[from..].iter().position(|&ch| ch == first) {
            let start = from + at;
            if folded.len() < start + needle.len() {
                return false;
            }
            if folded[start..start + needle.len()] == *needle {
                return true;
            }
            from = start + 1;
        }
        false
    })
}

/// SQL の関数 `annotation_contains(検索語, 欄, 欄, …)`: どれかの欄に検索語が続いて現れれば真。
/// 全文検索の 3 文字ずつの語が揃った候補が、本当に検索語のとおりに並んでいるかを確かめる。
/// 3 文字以上のときの FTS5 (trigram) と同じ、空白もそのまま比べる、Unicode の大文字小文字の
/// 同一視 (`fold`)。欄は文字列の列だけを見る
pub(crate) fn register(conn: &Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "annotation_contains",
        -1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        |ctx| {
            // 検索語をそろえるのは文の最初の 1 回だけ (引数 0 の補助データに持つ)
            let needle: std::sync::Arc<Vec<char>> =
                ctx.get_or_create_aux(0, |value| -> rusqlite::Result<_> {
                    let query = value
                        .as_str()
                        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
                    Ok(query.chars().map(|ch| fold(ch, false)).collect::<Vec<_>>())
                })?;
            for index in 1..ctx.len() {
                if let rusqlite::types::ValueRef::Text(bytes) = ctx.get_raw(index) {
                    if std::str::from_utf8(bytes)
                        .is_ok_and(|text| contains_folded(text, &needle, false))
                    {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        },
    )
}

/// 検索語で、しおり・マーカー・メモを探す。新しく付けた順。検索語が空なら、探さずに件数だけ
pub(crate) fn search(conn: &Connection, query: &str) -> rusqlite::Result<Found> {
    let query = clamp_chars(query.trim().to_string(), MAX_QUERY_CHARS);
    if query.is_empty() {
        let indexed = conn.query_row(
            "SELECT COUNT(*) FROM annotations a
             JOIN annotation_books ab ON ab.id = a.book
             JOIN books b ON b.epub_path = ab.epub_path",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        return Ok(Found {
            indexed: usize::try_from(indexed).unwrap_or(0),
            ..Found::default()
        });
    }
    let Condition { sql, values } = condition(&query);
    let total: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM annotations a
             JOIN annotation_books ab ON ab.id = a.book
             JOIN books b ON b.epub_path = ab.epub_path
             WHERE {sql}"
        ),
        rusqlite::params_from_iter(&values),
        |row| row.get(0),
    )?;
    let mut stmt = conn.prepare(&format!(
        "SELECT b.id, b.title, b.authors, b.creators, a.mark_id, a.kind, a.color, a.label,
                a.passage, a.note, a.page, a.progress, a.created_at
         FROM annotations a
         JOIN annotation_books ab ON ab.id = a.book
         JOIN books b ON b.epub_path = ab.epub_path
         WHERE {sql}
         ORDER BY a.created_at DESC, a.id DESC
         LIMIT {MAX_HITS}"
    ))?;
    let matcher = Matcher::new(&query);
    let hits = stmt
        .query_map(rusqlite::params_from_iter(&values), |row| {
            let kind: i64 = row.get(5)?;
            let page: i64 = row.get(10)?;
            let passage = snippet(
                &row.get::<_, String>(8)?,
                &matcher,
                SNIPPET_CHARS,
                SNIPPET_BEFORE,
            );
            let note = snippet(
                &row.get::<_, String>(9)?,
                &matcher,
                SNIPPET_CHARS,
                SNIPPET_BEFORE,
            );
            let label: String = row.get(7)?;
            // 見出しは、検索の対象にしているしおりのものだけ強調する
            let label_cut = if kind == 0 {
                snippet(&label, &matcher, LABEL_CHARS, LABEL_BEFORE)
            } else {
                Snippet::default()
            };
            Ok(Hit {
                book_id: row.get(0)?,
                title: row.get(1)?,
                authors: row.get(2)?,
                creators: row.get(3)?,
                mark_id: row.get(4)?,
                kind: if kind == 0 {
                    MarkKind::Bookmark
                } else {
                    MarkKind::Highlight
                },
                color: row.get(6)?,
                label,
                passage: passage.text,
                note: note.text,
                passage_marks: passage.marks,
                note_marks: note.marks,
                label_found: if label_cut.marks.is_empty() {
                    String::new()
                } else {
                    label_cut.text
                },
                label_marks: label_cut.marks,
                page: usize::try_from(page).unwrap_or(0),
                progress: row.get(11)?,
                created_at: row.get(12)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Found {
        total: usize::try_from(total).unwrap_or(0),
        hits,
        indexed: 0,
    })
}

/// 検索語に一致したところを探す。規則は検索 (`search`) と同じ。検索語は 1 つのフレーズとして
/// 部分一致で、3 文字以上 (FTS5 の trigram) は大文字と小文字を Unicode で区別せず、3 文字未満
/// (LIKE) は ASCII だけ区別しない。全角と半角・かなの種類は、検索がそのまま別の文字として
/// 扱うので、ここでも同じ。文字ごとに 1 対 1 で置き換えるので、元の文字列の位置がずれない
struct Matcher {
    needle: Vec<char>,
    /// 検索語が 3 文字未満のとき (LIKE): ASCII だけ大文字と小文字を区別しない
    ascii_only: bool,
}

impl Matcher {
    fn new(query: &str) -> Self {
        let ascii_only = query.chars().count() < FTS_MIN_CHARS;
        // 一致を探す文字列は空白を 1 つにして 1 行にしてある (`flatten`) ので、検索語もそろえる
        let needle = flatten(query)
            .into_iter()
            .map(|ch| fold(ch, ascii_only))
            .collect();
        Self { needle, ascii_only }
    }

    /// `haystack` の `from` 以降で、`needle` が最初に現れる文字の位置
    fn find(&self, haystack: &[char], from: usize) -> Option<usize> {
        let len = self.needle.len();
        if len == 0 || haystack.len() < from + len {
            return None;
        }
        (from..=haystack.len() - len).find(|&start| {
            haystack[start..start + len]
                .iter()
                .zip(&self.needle)
                .all(|(a, b)| fold(*a, self.ascii_only) == *b)
        })
    }

    /// 一致したところすべて (重ならない。前から)。文字の位置の範囲
    fn ranges(&self, haystack: &[char]) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let mut from = 0;
        while let Some(start) = self.find(haystack, from) {
            let end = start + self.needle.len();
            found.push(start..end);
            from = end;
        }
        found
    }
}

/// 文字を、検索が同じとみなす形にそろえる。FTS5 (trigram) は Unicode の単純な大文字小文字の
/// 同一視で、複数の文字になるもの (ß・İ など) は変えない。LIKE は ASCII だけ。結果はいつも
/// 1 文字
fn fold(ch: char, ascii_only: bool) -> char {
    if ascii_only || ch.is_ascii() {
        return ch.to_ascii_lowercase();
    }
    // 大文字小文字の無い文字 (仮名・漢字・ハングルなど。日本語の文章のほとんど) は、そのまま。
    // 検索のたびに数十万文字をそろえるので、大文字小文字の変換 (下) を省く
    if is_caseless(ch) {
        return ch;
    }
    fold_unicode(ch)
}

/// 大文字小文字の無い文字の範囲。範囲の中のすべての文字が `fold_unicode` で変わらないことは、
/// テストで確かめる
fn is_caseless(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2000..=0x206F // 一般の句読点
            | 0x3000..=0x9FFF // 記号・仮名・漢字
            | 0xAC00..=0xD7A3 // ハングル
            | 0xFF61..=0xFFEF // 半角の仮名・記号
            | 0x20000..=0x3FFFF // 漢字の拡張
    )
}

fn fold_unicode(ch: char) -> char {
    fn single<I: Iterator<Item = char>>(mut it: I) -> Option<char> {
        let first = it.next()?;
        it.next().is_none().then_some(first)
    }
    // ı (点の無い i) は、大文字を経ると i になるが、同一視しない (トルコ語の規則のときだけ)
    if ch == 'ı' {
        return ch;
    }
    // 小文字にして、大文字を経て小文字に戻す (語末の ς を σ に、ſ を s にそろえる)
    let Some(lower) = single(ch.to_lowercase()) else {
        return ch;
    };
    match single(lower.to_uppercase()).and_then(|upper| single(upper.to_lowercase())) {
        Some(folded) => folded,
        None => lower,
    }
}

/// 空白の並びを 1 つの空白にして、1 行にした文字
fn flatten(text: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut need_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                need_space = true;
            }
        } else {
            if need_space {
                out.push(' ');
                need_space = false;
            }
            out.push(ch);
        }
    }
    out
}

/// 結果に出す文字列と、その中で一致したところ
#[derive(Debug, Default, PartialEq)]
struct Snippet {
    text: String,
    marks: Vec<Range<usize>>,
}

/// 一致したところの前後を少し残して、1 行にした文字列と、一致したところの範囲。短ければ
/// そのまま。一致が無ければ (別の欄に当たったとき) 先頭から。前後を切ったときは `…` を付け、
/// 範囲は付けた後の文字列の位置
fn snippet(text: &str, matcher: &Matcher, limit: usize, before: usize) -> Snippet {
    let flat = flatten(text);
    let marks = matcher.ranges(&flat);
    if flat.len() <= limit {
        return Snippet {
            text: flat.into_iter().collect(),
            marks,
        };
    }
    let at = marks.first().map_or(0, |first| first.start);
    let start = at.saturating_sub(before);
    let end = (start + limit).min(flat.len());
    let start = end.saturating_sub(limit).min(start);
    let lead = usize::from(start > 0);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&flat[start..end]);
    if end < flat.len() {
        out.push('…');
    }
    // 切り口にかかった一致は、残ったところだけを強調する
    let marks = marks
        .into_iter()
        .filter(|mark| mark.end > start && mark.start < end)
        .map(|mark| mark.start.max(start) - start + lead..mark.end.min(end) - start + lead)
        .collect();
    Snippet { text: out, marks }
}

/// 文字列を、一致しない・一致する・一致しない … の欠片に分ける (画面の `Highlighted` に渡す)。
/// 欠片はいつも [`HIGHLIGHT_PARTS`] 個で、使わない後ろは空。強調する数の上限を超えた一致は、
/// 後ろのふつうの文字に含める。つなげると元の文字列に戻る
pub(crate) fn highlight_parts(text: &str, marks: &[Range<usize>]) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut parts = Vec::with_capacity(HIGHLIGHT_PARTS);
    let mut at = 0;
    for mark in marks.iter().take(HIGHLIGHT_SLOTS) {
        let (start, end) = (mark.start.min(chars.len()), mark.end.min(chars.len()));
        if start < at || start >= end {
            continue;
        }
        parts.push(chars[at..start].iter().collect());
        parts.push(chars[start..end].iter().collect());
        at = end;
    }
    parts.push(chars[at..].iter().collect());
    parts.resize(HIGHLIGHT_PARTS, String::new());
    parts
}

/// メモ・マーカーのキャッシュを取り込む (読書状態の取り込みと同じとき。src/ui/reading.rs)。
/// 変わったら true。変わっていなければ、フォルダの更新時刻を見るだけで戻る
pub(crate) fn ingest_annotations(state: &AppState) -> CommandResult<bool> {
    let library = state.library();
    let conn = library.ingest_db.lock().map_err(internal)?;
    let sync = state.current_sync();
    let changed =
        ingest(&conn, library.path(), &state.shared_dir, sync.as_ref()).map_err(internal)?;
    if changed {
        // 読み込んだ分のページキャッシュとヒープ (初めての取り込みでは数十 MB) を、使い終えたら返す
        crate::db::shrink_memory(&conn);
        drop(conn);
        crate::memory::release_freed();
    }
    Ok(changed)
}

/// 本をまたいだ、しおり・メモ・マーカーの検索
pub(crate) fn search_marks(state: &AppState, query: &str) -> CommandResult<Found> {
    let library = state.library();
    let conn = library.reader()?;
    search(&conn, query).map_err(internal)
}

#[cfg(test)]
// 範囲 1 つだけの配列は、期待する一致の位置の書き方
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    use crate::test_support::{add_book, Env};
    use crate::{fingerprint, get_marks};
    use std::fs;
    use std::path::PathBuf;

    const MAX_FILE_BYTES_FOR_TEST: u64 = 64 * 1024 * 1024;
    const T1: &str = "2026-01-01T00:00:00.000Z";
    const T2: &str = "2026-01-02T00:00:00.000Z";
    const T3: &str = "2026-01-03T00:00:00.000Z";

    struct Fixture {
        env: Env,
        alpha: String,
        beta: String,
    }

    fn fixture() -> Fixture {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let alpha = env.epub("Alpha");
        let beta = env.epub("Beta");
        Fixture { env, alpha, beta }
    }

    impl Fixture {
        fn ingest(&self) -> bool {
            let library = self.env.state.library();
            let conn = library.ingest_db.lock().unwrap();
            let sync = self.env.state.current_sync();
            ingest(&conn, library.path(), &self.env.shared_dir(), sync.as_ref()).unwrap()
        }

        fn search(&self, query: &str) -> Found {
            search_marks(&self.env.state, query).unwrap()
        }

        fn put(&self, epub: &str, json: &str) -> PathBuf {
            let books = self.env.shared_dir().join(annotations::DIR_NAME);
            fs::create_dir_all(&books).unwrap();
            let name = crate::fingerprint::hash_hex(epub.as_bytes());
            let file = books.join(format!("{name}.json"));
            fs::write(&file, json).unwrap();
            file
        }

        fn fp(&self, epub: &str) -> String {
            fingerprint::of_file(Path::new(epub)).unwrap()
        }

        /// 同期のフォルダと、ほかの端末の Reader が書いた記録
        fn remote(&self, device: &str, epub: &str, annotations: &str) {
            let shared = self.env.shared_dir();
            let folder = self.env.home.join("Sync");
            fs::create_dir_all(&folder).unwrap();
            if self.env.state.current_sync().is_none() {
                crate::sync::set_folder(&shared, Some(&folder)).unwrap();
            }
            let fp = self.fp(epub);
            let dir = folder
                .join("hayate-sync/devices")
                .join(device)
                .join("reader/books");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join(format!(
                    "{}.json",
                    crate::fingerprint::hash_hex(fp.as_bytes())
                )),
                format!(r#"{{"version":1,"fingerprint":"{fp}","annotations":{annotations}}}"#),
            )
            .unwrap();
        }
    }

    fn local_json(epub: &str, body: &str) -> String {
        let path = serde_json::to_string(epub).unwrap();
        format!(r#"{{"version":2,"path":{path},{body}}}"#)
    }

    #[test]
    fn finds_marks_by_substring_across_books_newest_first() {
        let f = fixture();
        f.put(&f.alpha, &local_json(&f.alpha, &format!(r#""bookmarks":[
            {{"id":"bm-1","label":"第三章 出発","excerpt":"朝の光","note":"","createdAt":"{T1}","updatedAt":"{T1}"}}],
          "highlights":[
            {{"id":"hl-1","text":"吾輩は猫である。名前はまだ無い。","label":"序章","color":"green","createdAt":"{T2}","updatedAt":"{T2}"}}]"#)));
        f.put(&f.beta, &local_json(&f.beta, &format!(r#""highlights":[
            {{"id":"hl-2","text":"猫の手も借りたい","note":"Memo About CATS","color":"pink","createdAt":"{T3}","updatedAt":"{T3}"}}]"#)));
        assert!(f.ingest());

        let found = f.search("猫");
        // 1 文字は LIKE。新しく付けた順
        assert_eq!(found.total, 2);
        assert_eq!(found.hits[0].title, "Beta");
        assert_eq!(found.hits[0].color, "pink");
        assert_eq!(found.hits[1].mark_id, "hl-1");
        // 3 文字以上は FTS。大文字小文字を区別せず、メモも探す
        let found = f.search("about cats");
        assert_eq!(found.total, 1);
        assert_eq!(found.hits[0].mark_id, "hl-2");
        assert_eq!(f.search("名前はまだ").total, 1);
        // しおりの見出しは探すが、マーカーの見出し (章の名前) は探さない
        assert_eq!(f.search("第三章").hits[0].mark_id, "bm-1");
        assert_eq!(f.search("序章").total, 0);
        // % は文字として探す
        assert_eq!(f.search("%").total, 0);
        // 空の検索語は探さず、件数だけ
        let none = f.search("  ");
        assert!(none.hits.is_empty());
        assert_eq!(none.indexed, 3);
        // FTS の構文は文字として扱う
        assert_eq!(f.search("\"猫\" OR 吾輩").total, 0);
    }

    #[test]
    fn reads_only_the_files_that_changed() {
        let f = fixture();
        let a = local_json(
            &f.alpha,
            &format!(r#""bookmarks":[{{"id":"bm-1","note":"最初のメモ","updatedAt":"{T1}"}}]"#),
        );
        let b = local_json(
            &f.beta,
            &format!(r#""bookmarks":[{{"id":"bm-2","note":"別の本のメモ","updatedAt":"{T1}"}}]"#),
        );
        let file_a = f.put(&f.alpha, &a);
        f.put(&f.beta, &b);
        assert!(f.ingest());
        // 変わっていなければ読まない
        assert!(!f.ingest());
        let id_of = |note: &str| -> i64 {
            let library = f.env.state.library();
            let conn = library.reader().unwrap();
            conn.query_row("SELECT id FROM annotations WHERE note = ?1", [note], |r| {
                r.get(0)
            })
            .unwrap()
        };
        let beta_row = id_of("別の本のメモ");

        // 1 冊のファイルだけ書き換える。もう 1 冊の行は入れ替えない
        fs::write(
            &file_a,
            local_json(
                &f.alpha,
                &format!(
                    r#""bookmarks":[{{"id":"bm-1","note":"書き換えたメモ","updatedAt":"{T2}"}}]"#
                ),
            ),
        )
        .unwrap();
        let now = std::time::SystemTime::now() + std::time::Duration::from_secs(3);
        fs::File::options()
            .write(true)
            .open(&file_a)
            .unwrap()
            .set_modified(now)
            .unwrap();
        // フォルダの更新時刻は、ファイルを置き換えたときに変わる (Reader は一時ファイルから置き換える)
        let tmp = file_a.with_extension("tmp");
        fs::copy(&file_a, &tmp).unwrap();
        fs::rename(&tmp, &file_a).unwrap();
        assert!(f.ingest());
        assert_eq!(f.search("書き換えた").total, 1);
        assert_eq!(f.search("最初のメモ").total, 0);
        assert_eq!(id_of("別の本のメモ"), beta_row);

        // ファイルが消えたら、その本の分も消える
        fs::remove_file(&file_a).unwrap();
        assert!(f.ingest());
        assert_eq!(f.search("書き換えた").total, 0);
        assert_eq!(f.search("別の本").total, 1);
        // 注釈の無くなった本の番号も消える (残るのは別の本だけ)
        let library = f.env.state.library();
        let conn = library.reader().unwrap();
        let books: Vec<String> = conn
            .prepare("SELECT epub_path FROM annotation_books")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(books, std::slice::from_ref(&f.beta));
    }

    #[test]
    fn merges_other_computers_like_the_details_do_and_hides_deleted_marks() {
        let f = fixture();
        f.put(
            &f.alpha,
            &local_json(
                &f.alpha,
                &format!(
                    r#""bookmarks":[
            {{"id":"bm-both","note":"古いメモ","progress":0.2,"updatedAt":"{T1}"}},
            {{"id":"bm-gone","note":"消すメモ","progress":0.3,"updatedAt":"{T1}"}},
            {{"id":"bm-here","note":"ここだけ","progress":0.1,"updatedAt":"{T1}"}}]"#
                ),
            ),
        );
        f.remote(
            "000000000000000a",
            &f.alpha,
            &format!(
                r#"{{"bookmarks":[
            {{"id":"bm-both","note":"新しいメモ","progress":0.2,"updatedAt":"{T2}"}},
            {{"id":"bm-there","note":"向こうだけ","progress":0.4,"updatedAt":"{T2}"}}],
          "deleted":[{{"id":"bm-gone","deletedAt":"{T2}"}}]}}"#
            ),
        );
        assert!(f.ingest());
        let mut found: Vec<String> = f.search("メモ").hits.into_iter().map(|h| h.note).collect();
        found.sort();
        assert_eq!(found, ["新しいメモ"]);
        assert_eq!(f.search("ここだけ").total, 1);
        assert_eq!(f.search("向こうだけ").total, 1);
        assert_eq!(f.search("消すメモ").total, 0);
        assert_eq!(f.search("古いメモ").total, 0);

        // 詳細の一覧と同じ顔ぶれ
        let id = f.env.id("Alpha");
        let mut detail: Vec<String> = get_marks(&f.env.state, id)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        let mut indexed: Vec<String> = {
            let library = f.env.state.library();
            let conn = library.reader().unwrap();
            let mut stmt = conn.prepare("SELECT mark_id FROM annotations").unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        detail.sort();
        indexed.sort();
        assert_eq!(detail, indexed);

        // ほかの端末の記録が消えたら、その分も消える
        fs::remove_dir_all(f.env.home.join("Sync")).unwrap();
        assert!(f.ingest());
        assert_eq!(f.search("向こうだけ").total, 0);
        assert_eq!(f.search("消すメモ").total, 1);
    }

    #[test]
    fn skips_broken_newer_and_linked_files_and_follows_a_moved_book() {
        let f = fixture();
        f.put(&f.alpha, "{ではない");
        f.put(
            &f.beta,
            &format!(
                r#"{{"version":99,"path":"{}","bookmarks":[{{"id":"x","note":"新しい版"}}]}}"#,
                f.beta
            ),
        );
        // 指紋だけで探す (パスが今の場所と違う)。記録のパスは本棚に無い
        let books = f.env.shared_dir().join(annotations::DIR_NAME);
        let fp = f.fp(&f.alpha);
        fs::write(books.join("0123456789abcdef.json"), format!(r#"{{"version":2,"path":"/old/place/a.epub","fingerprint":"{fp}","bookmarks":[{{"id":"m","note":"引っ越した本のメモ","updatedAt":"{T1}"}}]}}"#)).unwrap();
        #[cfg(unix)]
        {
            let outside = f.env.home.join("outside.json");
            fs::write(
                &outside,
                r#"{"path":"/x","bookmarks":[{"id":"l","note":"リンクの先"}]}"#,
            )
            .unwrap();
            std::os::unix::fs::symlink(&outside, books.join("fedcba9876543210.json")).unwrap();
        }
        f.ingest();
        assert_eq!(f.search("新しい版").total, 0);
        assert_eq!(f.search("リンクの先").total, 0);
        let moved = f.search("引っ越した");
        assert_eq!(moved.total, 1);
        assert_eq!(moved.hits[0].title, "Alpha");
    }

    #[test]
    fn a_first_import_of_many_books_rebuilds_the_index_and_keeps_it_in_step_afterwards() {
        let env = Env::new();
        let root = env.library("Books");
        let count = REBUILD_BOOKS + 20;
        for i in 0..count {
            add_book(&root, &format!("Book{i:04}"), None);
        }
        env.add_and_scan(&root);
        let epubs: Vec<String> = {
            let library = env.state.library();
            let conn = library.reader().unwrap();
            let mut stmt = conn
                .prepare("SELECT epub_path FROM books ORDER BY title")
                .unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap();
            rows.map(Result::unwrap).collect()
        };
        assert_eq!(epubs.len(), count);
        let f = Fixture {
            alpha: epubs[0].clone(),
            beta: epubs[1].clone(),
            env,
        };
        for (i, epub) in epubs.iter().enumerate() {
            f.put(
                epub,
                &local_json(
                    epub,
                    &format!(r#""highlights":[{{"id":"hl-{i}","text":"一括の一節{i:04}と共通の言葉","updatedAt":"{T1}","createdAt":"{T1}"}}]"#),
                ),
            );
        }
        assert!(f.ingest());
        // 作り直しのあとで、トリガーと印が戻っている
        {
            let library = f.env.state.library();
            let conn = library.reader().unwrap();
            assert!(meta(&conn, META_FTS_STALE).unwrap().is_none());
            let triggers: i64 = conn
                .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('annotations_ai','annotations_ad')", [], |r| r.get(0))
                .unwrap();
            assert_eq!(triggers, 2);
        }
        assert_eq!(f.search("共通の言葉").total, count);
        assert_eq!(f.search("一括の一節0007").total, 1);
        // 1 冊だけ書き換えると、行ごとの更新で索引が合う
        let file = f.put(&f.alpha, &local_json(&f.alpha, &format!(r#""highlights":[{{"id":"hl-0","text":"書き換えた一節","updatedAt":"{T2}","createdAt":"{T1}"}}]"#)));
        let tmp = file.with_extension("tmp");
        fs::copy(&file, &tmp).unwrap();
        fs::rename(&tmp, &file).unwrap();
        assert!(f.ingest());
        assert_eq!(f.search("一括の一節0000").total, 0);
        assert_eq!(f.search("書き換えた一節").total, 1);
        assert_eq!(f.search("共通の言葉").total, count - 1);
    }

    #[test]
    fn respects_the_size_and_count_limits_of_the_details() {
        let f = fixture();
        // 上限より大きいファイルは読まない (詳細と同じ。中身は穴あきで作る)
        let big = f.put(
            &f.alpha,
            &local_json(&f.alpha, r#""bookmarks":[{"id":"x","note":"大きすぎる"}]"#),
        );
        fs::OpenOptions::new()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(MAX_FILE_BYTES_FOR_TEST + 1)
            .unwrap();
        // 1 冊から読むマーカーの数にも、詳細と同じ上限がある
        let many: Vec<String> = (0..annotations::MAX_HIGHLIGHTS + 50)
            .map(|i| {
                format!(
                    r#"{{"id":"hl-{i}","text":"数の上限{i}","color":"red","updatedAt":"{T1}"}}"#
                )
            })
            .collect();
        f.put(
            &f.beta,
            &local_json(&f.beta, &format!(r#""highlights":[{}]"#, many.join(","))),
        );
        f.ingest();
        assert_eq!(f.search("大きすぎる").total, 0);
        let found = f.search("数の上限");
        assert_eq!(found.total, annotations::MAX_HIGHLIGHTS);
        // 知らない色は最初の色にして出す (詳細と同じ)
        assert_eq!(found.hits[0].color, "yellow");
    }

    #[test]
    fn marks_of_books_that_left_the_library_are_not_listed() {
        let f = fixture();
        f.put(
            &f.beta,
            &local_json(
                &f.beta,
                &format!(
                    r#""bookmarks":[{{"id":"b","note":"消える本のメモ","updatedAt":"{T1}"}}]"#
                ),
            ),
        );
        f.ingest();
        assert_eq!(f.search("消える本").total, 1);
        let dir = PathBuf::from(&f.beta).parent().unwrap().to_path_buf();
        fs::remove_dir_all(dir).unwrap();
        crate::scan_library(&f.env.state).unwrap();
        assert_eq!(f.search("消える本").total, 0);
    }

    fn rss_kib() -> (u64, u64) {
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let field = |name: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|value| value.parse().ok())
                .unwrap_or(0)
        };
        (field("VmRSS:"), field("VmHWM:"))
    }

    /// 2 万冊・10 万件の測定 (手で動かす: `HAYATE_BENCH_LIBRARY`・`HAYATE_BENCH_SHARED`
    /// (annotations/ を持つフォルダ)・`HAYATE_BENCH_SYNC` (同期のフォルダ。無くてもよい) を渡し、
    /// `cargo test --release bench_ -- --ignored --nocapture`)。結果は標準エラーに JSON で出す
    #[test]
    #[ignore]
    fn bench_twenty_thousand_books() {
        use std::time::Instant;
        let library = std::env::var("HAYATE_BENCH_LIBRARY").expect("HAYATE_BENCH_LIBRARY");
        let shared =
            PathBuf::from(std::env::var("HAYATE_BENCH_SHARED").expect("HAYATE_BENCH_SHARED"));
        let sync_folder = std::env::var("HAYATE_BENCH_SYNC").ok();
        let env = Env::new();
        let report = |what: &str, ms: f64, extra: String| {
            let (rss, hwm) = rss_kib();
            eprintln!(
                r#"BENCH {{"what":"{what}","ms":{ms:.1},"rssKiB":{rss},"hwmKiB":{hwm}{extra}}}"#
            );
        };
        let t = Instant::now();
        crate::add_library(&env.state, &library).unwrap();
        crate::scan_library(&env.state).unwrap();
        report("scan", t.elapsed().as_secs_f64() * 1e3, String::new());

        let library_state = env.state.library();
        let sync = sync_folder.as_ref().map(|folder| {
            let settings =
                crate::sync::set_folder(&env.shared_dir(), Some(Path::new(folder))).unwrap();
            Sync::from_settings(&settings).unwrap()
        });
        let run = |what: &str, root_sync: Option<&Sync>| {
            let conn = library_state.ingest_db.lock().unwrap();
            let t = Instant::now();
            let changed = ingest(&conn, library_state.path(), &shared, root_sync).unwrap();
            let rows: i64 = conn
                .query_row("SELECT COUNT(*) FROM annotations", [], |r| r.get(0))
                .unwrap();
            report(
                what,
                t.elapsed().as_secs_f64() * 1e3,
                format!(r#","changed":{changed},"rows":{rows}"#),
            );
        };
        let db_size = || -> u64 {
            let conn = library_state.ingest_db.lock().unwrap();
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                .unwrap();
            fs::metadata(&library_state.db_path).unwrap().len()
        };
        let before = db_size();
        run("ingest-first", None);
        let after = db_size();
        // 内訳を調べるために、できた DB を写しておく (測定の道具。後からの試験用)
        if let Ok(copy) = std::env::var("HAYATE_BENCH_DB_COPY") {
            fs::copy(&library_state.db_path, copy).unwrap();
        }
        report(
            "db-size",
            0.0,
            format!(r#","beforeBytes":{before},"afterBytes":{after}"#),
        );
        run("ingest-unchanged", None);

        // 本棚が変わった (走査) あとの結び直し
        {
            let conn = library_state.ingest_db.lock().unwrap();
            crate::db::invalidate_annotation_links(&conn).unwrap();
        }
        run("ingest-relink", None);

        // 1 冊・100 冊のファイルが変わった
        let files = annotations::list_files(&shared);
        let touch = |n: usize| {
            for (name, _) in files.iter().take(n) {
                let file = shared.join(annotations::DIR_NAME).join(name);
                let text = fs::read_to_string(&file).unwrap();
                let tmp = file.with_extension("tmp");
                fs::write(&tmp, text.replacen("\"deleted\":[]", "\"deleted\":[ ]", 1)).unwrap();
                fs::rename(&tmp, &file).unwrap();
            }
        };
        touch(1);
        run("ingest-delta-1", None);
        touch(100);
        run("ingest-delta-100", None);
        run("ingest-unchanged-2", None);

        let searches = [
            "猫の",
            "吾輩は猫である",
            "名前はまだ無い",
            "Hello World",
            "あ",
            "猫",
            "第3章",
            "zzzzqq",
            "海空風光",
            "あいう",
        ];
        for query in searches {
            let mut times = Vec::new();
            let mut total = 0;
            for _ in 0..20 {
                let t = Instant::now();
                let found = search_marks(&env.state, query).unwrap();
                times.push(t.elapsed().as_secs_f64() * 1e3);
                total = found.total;
            }
            times.sort_by(f64::total_cmp);
            report(
                "search",
                times[times.len() / 2],
                format!(
                    r#","query":"{query}","total":{total},"maxMs":{:.1},"minMs":{:.1}"#,
                    times[times.len() - 1],
                    times[0]
                ),
            );
        }
        // 100 回繰り返して、メモリが頭打ちになるか
        for round in 0..100 {
            let query = searches[round % 4];
            search_marks(&env.state, query).unwrap();
            if round % 20 == 19 {
                report("search-repeat", 0.0, format!(r#","round":{}"#, round + 1));
            }
        }
        if let Some(sync) = &sync {
            run("ingest-with-sync-first", Some(sync));
            run("ingest-with-sync-unchanged", Some(sync));
            let after = db_size();
            report("db-size-sync", 0.0, format!(r#","afterBytes":{after}"#));
        }
    }

    fn cut(text: &str, query: &str) -> Snippet {
        snippet(text, &Matcher::new(query), SNIPPET_CHARS, SNIPPET_BEFORE)
    }

    /// 一致した範囲を、文字列の中の文字として取り出す
    fn marked(found: &Snippet) -> Vec<String> {
        let chars: Vec<char> = found.text.chars().collect();
        found
            .marks
            .iter()
            .map(|mark| chars[mark.clone()].iter().collect())
            .collect()
    }

    #[test]
    fn cuts_a_long_text_around_the_match() {
        let text = format!("{}猫の話{}", "あ".repeat(200), "い".repeat(200));
        let found = cut(&text, "猫の話");
        assert!(found.text.starts_with('…') && found.text.ends_with('…'));
        assert!(found.text.contains("猫の話"));
        // 前の SNIPPET_BEFORE 文字、一致、残りで、全体は上限の近く
        assert!(found.text.chars().count() <= SNIPPET_CHARS + 2);
        assert_eq!(cut("短い\n文", "短").text, "短い 文");
        // 一致が無ければ先頭から
        assert!(cut(&"あ".repeat(300), "zzz").text.ends_with('…'));
        assert!(!cut(&"あ".repeat(300), "zzz").text.starts_with('…'));
        assert!(cut(&"あ".repeat(300), "zzz").marks.is_empty());
    }

    #[test]
    fn matches_without_regard_to_case() {
        let text = format!("{}Hello World{}", "x".repeat(100), "y".repeat(100));
        assert!(cut(&text, "hello world").text.contains("Hello World"));
        assert_eq!(marked(&cut(&text, "hello world")), ["Hello World"]);
    }

    #[test]
    fn marks_every_match_in_the_text_that_is_shown() {
        let found = cut("猫と猫と犬と猫", "猫");
        assert_eq!(found.marks, [0..1, 2..3, 6..7]);
        // 重ならない: aa の中の aa は 1 つずつ
        assert_eq!(cut("aaaaa", "aa").marks, [0..2, 2..4]);
        // 一致が無ければ印も無い。空の検索語にも印は付けない
        assert!(cut("犬", "猫").marks.is_empty());
        assert!(cut("犬", "  ").marks.is_empty());
    }

    #[test]
    fn marks_are_positions_in_the_text_after_the_ellipsis_is_added() {
        let text = format!(
            "{}猫の話{}猫の話{}",
            "あ".repeat(200),
            "い".repeat(10),
            "う".repeat(200)
        );
        let found = cut(&text, "猫の話");
        assert!(found.text.starts_with('…'));
        // 前に … が付くので、一致は 1 つずれる。2 つ目も残りの中に入っている
        assert_eq!(found.marks[0].start, 1 + SNIPPET_BEFORE);
        assert_eq!(marked(&found), ["猫の話", "猫の話"]);
    }

    #[test]
    fn a_match_cut_by_the_end_of_the_snippet_is_marked_as_far_as_it_is_shown() {
        // 2 つ目の一致が、上限の切り口にかかる
        let text = format!("猫の話{}猫の話", "あ".repeat(SNIPPET_CHARS - 4));
        let found = cut(&text, "猫の話");
        assert!(found.text.ends_with('…'));
        assert_eq!(found.marks, [0..3, SNIPPET_CHARS - 1..SNIPPET_CHARS]);
        assert_eq!(marked(&found), ["猫の話", "猫"]);
    }

    #[test]
    fn the_range_stays_right_when_a_letter_changes_length_under_case_mapping() {
        // İ (U+0130) は小文字にすると 2 文字 (i + 結合点)、ẞ・ß・ǅ なども大文字小文字で長さが
        // 変わる。1 文字ずつ 1 対 1 でそろえるので、位置は元の文字列のまま
        let found = cut("İİ猫ẞ猫ß猫", "猫");
        assert_eq!(found.marks, [2..3, 4..5, 6..7]);
        assert_eq!(marked(&found), ["猫", "猫", "猫"]);
        let found = cut("Straße ẞ straße", "straße");
        assert_eq!(found.marks, [0..6, 9..15]);
        // 結合文字 (e + U+0301) は 2 文字として数える。範囲は文字の位置なので、文字の境で切れる
        let found = cut("cafe\u{301} cafe", "cafe");
        assert_eq!(found.marks, [0..4, 6..10]);
        let parts = highlight_parts("cafe\u{301} cafe", &found.marks);
        assert_eq!(parts[0], "");
        assert_eq!(parts[1], "cafe");
        assert_eq!(parts[2], "\u{301} ");
        // 全角の英字は、検索がそのまま別の文字として扱うので、ここでも別の文字 (大文字小文字は同一視)
        assert!(cut("ＡＢＣ", "abc").marks.is_empty());
        assert_eq!(cut("ＡＢＣ ａｂｃ", "ａｂｃ").marks, [0..3, 4..7]);
        // ギリシャ語の語末の σ (ς) は σ と同じ
        assert_eq!(cut("ΟΔΥΣΣΕΥΣ οδυσσευς", "οδυσσευσ").marks, [0..8, 9..17]);
    }

    #[test]
    fn a_query_with_spaces_matches_across_the_squeezed_whitespace_of_the_text() {
        let found = cut("a  b\nc d", "a  b");
        assert_eq!(found.text, "a b c d");
        assert_eq!(found.marks, [0..3]);
    }

    #[test]
    fn short_queries_fold_only_ascii_like_the_like_search_does() {
        // 3 文字未満の検索は LIKE で、ASCII だけ大文字小文字を区別しない
        assert!(cut("É", "é").marks.is_empty());
        assert_eq!(cut("É é", "É").marks, [0..1]);
        assert_eq!(cut("Éa éA", "éa").marks, [3..5]);
        // 3 文字以上は FTS5 (trigram) で、Unicode で区別しない
        assert_eq!(cut("Éab", "éab").marks, [0..3]);
    }

    #[test]
    fn splits_into_parts_that_join_back_to_the_text() {
        let text = "猫と猫と犬";
        let parts = highlight_parts(text, &[0..1, 2..3]);
        assert_eq!(parts.len(), HIGHLIGHT_PARTS);
        assert_eq!(&parts[..5], ["", "猫", "と", "猫", "と犬"]);
        assert!(parts[5..].iter().all(String::is_empty));
        assert_eq!(parts.concat(), text);
        // 一致が無ければ全部が先頭の欠片
        let parts = highlight_parts(text, &[]);
        assert_eq!(parts[0], text);
        assert_eq!(parts.concat(), text);
        // 上限を超えた一致は、後ろのふつうの文字に入る
        let many = "猫".repeat(HIGHLIGHT_SLOTS + 3);
        let marks: Vec<_> = (0..HIGHLIGHT_SLOTS + 3).map(|i| i..i + 1).collect();
        let parts = highlight_parts(&many, &marks);
        assert_eq!(parts.concat(), many);
        assert_eq!(parts[HIGHLIGHT_PARTS - 1], "猫".repeat(3));
        assert_eq!(parts[HIGHLIGHT_PARTS - 2], "猫");
        // 範囲が文字列からはみ出しても落ちない
        assert_eq!(highlight_parts("猫", &[0..5]).concat(), "猫");
    }

    /// FTS5 (3 文字以上) と LIKE (3 文字未満) が当たると決めた文字列には、必ず印が付き、
    /// 当たらないと決めた文字列には付かない。ランダムな文字列で、検索と同じ規則かを確かめる
    #[test]
    fn the_marks_agree_with_what_the_search_matches() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE annotations (
               id INTEGER PRIMARY KEY, book INTEGER NOT NULL, mark_id TEXT NOT NULL,
               kind INTEGER NOT NULL, color TEXT NOT NULL, label TEXT NOT NULL,
               passage TEXT NOT NULL, note TEXT NOT NULL, search_label TEXT NOT NULL,
               page INTEGER NOT NULL, progress REAL NOT NULL, created_at TEXT NOT NULL);
             CREATE VIRTUAL TABLE annotations_fts USING fts5(
               passage, note, search_label,
               content='annotations', content_rowid='id', tokenize='trigram',
               detail=none, columnsize=0);",
        )
        .unwrap();
        register(&conn).unwrap();
        conn.execute_batch(crate::db::ANNOTATION_TRIGGERS).unwrap();
        let alphabet: Vec<char> = "aAbBéÉßẞİiıΣσςＡａ猫ネねネ 　\n".chars().collect();
        let mut seed = 99u64;
        let mut rnd = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n
        };
        let mut id = 0;
        for _ in 0..4000 {
            let text: String = (0..rnd(14) + 1)
                .map(|_| alphabet[rnd(alphabet.len())])
                .collect();
            let query: String = (0..rnd(4) + 1)
                .map(|_| alphabet[rnd(alphabet.len())])
                .collect();
            if query.trim().is_empty() {
                continue;
            }
            id += 1;
            conn.execute("DELETE FROM annotations", []).unwrap();
            conn.execute(
                "INSERT INTO annotations (id, book, mark_id, kind, color, label, passage, note, search_label, page, progress, created_at)
                 VALUES (?1, 1, 'm', 1, '', '', ?2, '', '', 0, 0, 't')",
                rusqlite::params![id, text],
            )
            .unwrap();
            // 本の表を引かないよう、条件だけを search() と同じに作る
            let trimmed = query.trim();
            let Condition { sql, values } = condition(trimmed);
            let matched: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM annotations a WHERE {sql}"),
                    rusqlite::params_from_iter(&values),
                    |row| row.get(0),
                )
                .unwrap();
            let marks = cut(&text, trimmed).marks;
            // 空白は検索では文字のまま比べ、こちらは 1 つにそろえて比べる。空白の長さが違う
            // ものだけは、印の側が多く当たりうるので、そのときは比べない
            let plain = !text.contains(['\n', '　'])
                && !text.contains("  ")
                && !trimmed.contains(['\n', '　']);
            if plain {
                assert_eq!(
                    matched == 1,
                    !marks.is_empty(),
                    "text={text:?} query={trimmed:?} sql={matched} marks={marks:?}"
                );
            }
        }
    }

    /// 索引が位置を持たなくても (`detail=none`)、4 文字以上の検索語は、続いて現れる注釈だけに
    /// 当たる (3 文字ずつの語が離れて揃っているだけでは当たらない)。長い検索語でも同じ
    #[test]
    fn long_queries_still_match_as_a_phrase() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        let long: String = (0..150u32)
            .map(|i| char::from_u32(0x3041 + i % 80 + i / 80).unwrap())
            .collect();
        // 先頭の 3 文字ずつの語は揃うが、並びが違う (最後の 1 文字を替えた)
        let almost: String = long
            .chars()
            .take(149)
            .chain(std::iter::once('ん'))
            .collect();
        let texts = [
            "abcd",
            "xabcxbcdx",
            "ABCD",
            "ａｂｃｄ",
            "abc bcd",
            "a\nbcd",
            long.as_str(),
            almost.as_str(),
        ];
        conn.execute(
            "INSERT INTO annotation_books (id, epub_path) VALUES (1, 'p')",
            [],
        )
        .unwrap();
        for (i, text) in texts.iter().enumerate() {
            conn.execute(
                "INSERT INTO annotations (id, book, mark_id, kind, color, label, passage, note, search_label, page, progress, created_at)
                 VALUES (?1, 1, 'm', 1, '', '', ?2, '', '', 0, 0, 't')",
                rusqlite::params![i as i64 + 1, text],
            )
            .unwrap();
        }
        let ids = |query: &str| -> Vec<i64> {
            let Condition { sql, values } = condition(query);
            conn.prepare(&format!(
                "SELECT a.id FROM annotations a WHERE {sql} ORDER BY a.id"
            ))
            .unwrap()
            .query_map(rusqlite::params_from_iter(&values), |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        };
        assert_eq!(ids("abcd"), [1, 3]);
        assert_eq!(ids("abc"), [1, 2, 3, 5]);
        assert_eq!(ids("bcd"), [1, 2, 3, 5, 6]);
        assert_eq!(ids("abc b"), [5]);
        assert_eq!(ids("\"abcd\""), Vec::<i64>::new());
        assert_eq!(ids(&long), [7]);
        assert_eq!(ids(&almost), [8]);
        // 200 文字 (検索語の上限) でも式の深さに引っかからない
        let max: String = long.chars().cycle().take(MAX_QUERY_CHARS).collect();
        assert!(ids(&max).is_empty());
    }

    /// 大文字小文字の無い文字として変換を省く範囲 (`is_caseless`) のどの文字も、変換しても変わらない
    #[test]
    fn caseless_characters_are_unchanged_by_the_case_folding() {
        let mut checked = 0;
        for code in 0..=0x10FFFFu32 {
            let Some(ch) = char::from_u32(code) else {
                continue;
            };
            if is_caseless(ch) {
                checked += 1;
                assert_eq!(fold_unicode(ch), ch, "U+{code:04X}");
                assert_eq!(ch.to_lowercase().collect::<String>(), ch.to_string());
                assert_eq!(ch.to_uppercase().collect::<String>(), ch.to_string());
            }
        }
        assert!(checked > 100_000);
    }

    /// 大文字小文字の同一視 (`fold`) が、FTS5 (trigram) と同じ文字の組を同じとみなすか。
    /// Unicode の全面 (サロゲートを除く) で、その文字と、小文字・大文字・そろえた文字の組を
    /// 実際に引いて比べる
    #[test]
    fn fold_agrees_with_fts5_on_every_character() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE VIRTUAL TABLE t USING fts5(x, tokenize='trigram')")
            .unwrap();
        let same = |a: char, b: char| -> bool {
            conn.execute("DELETE FROM t", []).unwrap();
            conn.execute("INSERT INTO t(x) VALUES (?1)", [format!("ab{a}")])
                .unwrap();
            let phrase = format!("\"ab{b}\"");
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM t WHERE t MATCH ?1", [phrase], |row| {
                    row.get(0)
                })
                .unwrap();
            n == 1
        };
        let mut bad = Vec::new();
        // 検索 (同梱の SQLite) より新しい Unicode で大文字小文字が決まった文字は、検索は別の文字
        // として扱うので、こちらだけ同一視する。確かめるのは、実際の文章に出る範囲 (ラテン・
        // ギリシャ・キリル・アルメニア・拡張ラテン・ギリシャ拡張・全角) で、その例外を除く
        // (0x0277 と 0x027C は Rust 1.100 の標準ライブラリ (Unicode 17) で大文字が決まった。
        // 1.99 までは大文字が無く、検索と食い違わなかった)
        const NEWER: [u32; 15] = [
            0x019B, 0x025C, 0x0261, 0x0264, 0x026A, 0x026C, 0x0277, 0x027C, 0x0282, 0x0287, 0x029D,
            0x029E, 0x037F, 0x03F3, 0x0528,
        ];
        let ranges = [0x80..0x0528u32, 0x1E00..0x2000, 0xFF00..0xFFF0];
        for code in ranges.into_iter().flatten() {
            let Some(c) = char::from_u32(code) else {
                continue;
            };
            if NEWER.contains(&code) {
                continue;
            }
            let lower = c.to_lowercase().next().unwrap();
            let upper = c.to_uppercase().next().unwrap();
            for d in [lower, upper, fold(c, false)] {
                if (fold(c, false) == fold(d, false)) != same(c, d) {
                    bad.push(format!("U+{code:04X} vs U+{:04X}", d as u32));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "{} differ: {:?}",
            bad.len(),
            &bad[..bad.len().min(30)]
        );
    }
}
