//! Hayate Reader で付けたしおり・メモ・マーカーを読む。
//!
//! Reader はこれらを、読書位置とは別の共有フォルダ `annotations/` に、本 1 冊ずつのファイル
//! として書く (Reader 側の `src-tauri/src/annotations.rs`)。ファイルの名前は本のパス
//! (シンボリックリンクを解決したもの) の FNV-1a 64 の 16 進 (`<16 桁>.json`、まれに同じ値の
//! 別のパスがあれば `<16 桁>-1.json` …)。同じフォルダの `index.json` には、どのファイルが
//! どの本 (パス・指紋) のものかがまとめてある。読書位置のファイルは古い本の記録から
//! 落としていくが、こちらは何も落とさない。書くのは Reader だけで、こちらは本の詳細を
//! 開いたときに、その本の分だけを読む。
//!
//! 本はパスで探し、見つからなければ指紋で探す (本が移動していても、そこで付けたしおりが
//! 出るように)。指紋は `index.json` から引き、索引に載っていないファイルがあればそれも見る
//! (Reader の書き込みが索引の手前で途切れたとき)。
//!
//! 同期していれば (crate::sync)、ほかの端末の Reader が付けたものも合わせて並べる。
//! 合わせ方は Reader 側の `annotations::merge` と同じで、同じしおりは後から変えた方を採り、
//! 外した日時より前に変えたものは出さない。
//!
//! 本をまたいだ検索 (crate::annotation_index) は、ここの読み方・合わせ方をそのまま使う。
//! 本ごとのファイルの一覧 (`list_files`)・パスと指紋だけを読む (`read_header`)・1 冊の
//! 全体を読む (`read_file`) を足してあるだけで、大きさの上限・リンクを辿らない・新しい版を
//! 読まない、は詳細と同じ関数 (`read_book`) を通る。
//!
//! 中身は Reader が本から読み取った文字列なので、画面では textContent で扱う。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::private_file::{self, clamp_chars, clamp_fraction};
use crate::reading_marks::Limit;

/// 本ごとのファイルを置くフォルダと、その索引。Reader 側の DIR_NAME・INDEX_FILE_NAME と同じ
pub(crate) const DIR_NAME: &str = "annotations";
const INDEX_FILE_NAME: &str = "index.json";
/// Reader が書く本のファイルと索引の版 (Reader 側の FORMAT_VERSION)。これより新しい版のファイルは、
/// 形が変わっているかもしれないので、読まない (無いのと同じ)
const READER_FORMAT_VERSION: u32 = 2;
/// 1 冊のファイルを読む大きさの上限。Reader 側の MAX_FILE_BYTES と同じ
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// 索引を読む大きさの上限。Reader 側の MAX_INDEX_BYTES と同じ
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
/// 1 つのパスのファイルが取りうる名前の数。Reader 側の MAX_SLOTS と同じ
const MAX_SLOTS: usize = 8;
/// 1 冊から読むしおりとマーカーの数の上限。Reader 側の MAX_BOOKMARKS・MAX_HIGHLIGHTS と同じ
const MAX_BOOKMARKS: usize = 1000;
pub(crate) const MAX_HIGHLIGHTS: usize = 2000;
/// 文字列を読む長さの上限 (文字数)。Reader 側で書くときの上限と同じ
const MAX_TEXT_CHARS: usize = 2000;
/// Reader 側の HIGHLIGHT_COLORS と同じ
const HIGHLIGHT_COLORS: [&str; 4] = ["yellow", "green", "blue", "pink"];

/// Reader で付けたしおり 1 つ。メモ (note) のあるものはメモとして表示する
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Bookmark {
    /// Reader に「このしおりで開く」と頼むときの名前 (`--bookmark=<id>`)
    id: String,
    /// 目次の見出し。無ければ空
    label: String,
    /// しおりを挟んだページの書き出し
    excerpt: String,
    /// 書き留めたメモ。無ければ空
    note: String,
    /// 本全体での何ページ目か (1 から)。分からなければ 0
    page: usize,
    /// 0〜1
    progress: f64,
    created_at: String,
    /// 最後に変えた日時。ほかの端末の記録と合わせるときに使う
    updated_at: String,
}

impl Bookmark {
    /// 長さと範囲を抑えた、画面に出してよい形
    fn bounded(self) -> Self {
        Self {
            id: clamp_chars(self.id, 64),
            label: clamp_chars(self.label, MAX_TEXT_CHARS),
            excerpt: clamp_chars(self.excerpt, MAX_TEXT_CHARS),
            note: clamp_chars(self.note, MAX_TEXT_CHARS),
            page: self.page,
            progress: clamp_fraction(self.progress),
            created_at: clamp_chars(self.created_at, 64),
            updated_at: self.updated_at,
        }
    }
}

/// Reader でマーカーを引いた一節
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Highlight {
    id: String,
    /// 引いた文字列
    text: String,
    label: String,
    color: String,
    note: String,
    page: usize,
    progress: f64,
    created_at: String,
    updated_at: String,
}

/// 詳細に並べる 1 件。しおりもマーカーも同じ形にして、本の中の位置の順に並べる
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub kind: MarkKind,
    /// Reader にこの位置で開くよう頼むときの名前 (`--bookmark=<id>`)
    pub id: String,
    pub label: String,
    /// しおりならページの書き出し、マーカーなら引いた文字列
    pub excerpt: String,
    pub note: String,
    /// マーカーの色 (yellow・green・blue・pink)。しおりは空
    pub color: String,
    pub page: usize,
    pub progress: f64,
    pub created_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    Bookmark,
    Highlight,
}

/// Reader が書く 1 冊の記録 (ほかの端末の Reader が同期のフォルダに書くものも同じ形)
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct BookAnnotations {
    path: String,
    fingerprint: String,
    bookmarks: Vec<Bookmark>,
    highlights: Vec<Highlight>,
    /// 外したしおりとマーカー
    deleted: Vec<Deleted>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Deleted {
    id: String,
    deleted_at: String,
}

/// 本ごとのファイルの索引。キーは本のパス (シンボリックリンクを解決したもの)
#[derive(Default, Deserialize)]
#[serde(default)]
struct Index {
    books: BTreeMap<String, IndexEntry>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct IndexEntry {
    /// フォルダの中のファイルの名前
    file: String,
    fingerprint: String,
}

/// 1 冊のしおりとマーカー。`paths` のどれかで記録された本のものを、無ければ同じ
/// `fingerprint` の本のものを返し、ほかの端末の記録と合わせる。ほかの端末の記録は、`elsewhere` が
/// 渡された [`Merger`] に 1 台ずつ足す (全部を集めない)。その本の記録が無ければ空。`shared_dir` は
/// Reader との共有フォルダ。日時が今 + 24 時間より後の印は、無いものとして扱う
pub fn load_with(
    shared_dir: &Path,
    paths: &[String],
    fingerprint: Option<&str>,
    elsewhere: impl FnOnce(&mut Merger),
) -> Vec<Mark> {
    let fingerprint = fingerprint.filter(|value| crate::fingerprint::is_valid(value));
    let books = shared_dir.join(DIR_NAME);
    let here = by_path(&books, paths).or_else(|| by_fingerprint(&books, fingerprint?));
    let mut merger = Merger::new();
    merger.extend_local(here);
    elsewhere(&mut merger);
    merger.marks()
}

/// [`load_with`] の、ほかの端末の記録を `Vec` で渡す版 (テスト用)
#[cfg(test)]
pub fn load(
    shared_dir: &Path,
    paths: &[String],
    fingerprint: Option<&str>,
    elsewhere: Vec<BookAnnotations>,
) -> Vec<Mark> {
    load_with(shared_dir, paths, fingerprint, |merger| {
        for record in elsewhere {
            merger.add(record);
        }
    })
}

/// 同じ本の記録を 1 つずつ合わせる。同じしおり (id) は後から変えた方、同じ時刻なら先に足した記録の方を
/// 採り、外した日時より前に変えたものは除く。Reader 側の `annotations::merge` と同じ規則。日時が
/// 今 + 24 時間より後の印と外した印は、無いものとして扱う (`reading_marks::Limit`)。
/// 足した記録は持たず、持つのは合わせた結果だけ
pub struct Merger {
    limit: Limit,
    deleted: HashMap<String, String>,
    merged: BookAnnotations,
}

impl Merger {
    /// 今の時刻での限度で、空から始める
    pub fn new() -> Self {
        Self::within(Limit::now())
    }

    fn within(limit: Limit) -> Self {
        Self {
            limit,
            deleted: HashMap::new(),
            merged: BookAnnotations::default(),
        }
    }

    /// ほかの端末の記録があれば足す (`Option` をそのまま渡せるように)
    pub fn extend(&mut self, record: Option<BookAnnotations>) {
        if let Some(record) = record {
            self.add(record);
        }
    }

    /// この端末の記録があれば、先に足す (同じ時刻なら、先に足したこの端末の記録が勝つ)。日時が
    /// 先すぎる印は、消さずに、日時を今にして足す (`reading_marks::Limit::clamp`)
    pub fn extend_local(&mut self, record: Option<BookAnnotations>) {
        if let Some(mut record) = record {
            for gone in &mut record.deleted {
                self.limit.clamp(&mut gone.deleted_at);
            }
            for mark in &mut record.bookmarks {
                self.limit.clamp(&mut mark.updated_at);
            }
            for mark in &mut record.highlights {
                self.limit.clamp(&mut mark.updated_at);
            }
            self.add(record);
        }
    }

    /// ほかの端末の記録を 1 つ足す。日時が先すぎる印と外した印は、無いものとして足さない
    pub fn add(&mut self, record: BookAnnotations) {
        for gone in &record.deleted {
            if self.limit.is_future(&gone.deleted_at) {
                continue;
            }
            let at = self.deleted.entry(gone.id.clone()).or_default();
            if gone.deleted_at > *at {
                at.clone_from(&gone.deleted_at);
            }
        }
        let limit = &self.limit;
        let mut bookmarks = record.bookmarks;
        bookmarks.retain(|mark| !limit.is_future(&mark.updated_at));
        let mut highlights = record.highlights;
        highlights.retain(|mark| !limit.is_future(&mark.updated_at));
        latest(&mut self.merged.bookmarks, bookmarks, |mark| {
            (mark.id.as_str(), mark.updated_at.as_str())
        });
        latest(&mut self.merged.highlights, highlights, |mark| {
            (mark.id.as_str(), mark.updated_at.as_str())
        });
    }

    /// 合わせた結果。外した日時より前に変えた印は除く
    fn finish(self) -> BookAnnotations {
        let Self {
            deleted,
            mut merged,
            ..
        } = self;
        let kept = |id: &str, updated_at: &str| {
            deleted
                .get(id)
                .is_none_or(|deleted_at| updated_at > deleted_at.as_str())
        };
        merged
            .bookmarks
            .retain(|mark| kept(&mark.id, &mark.updated_at));
        merged
            .highlights
            .retain(|mark| kept(&mark.id, &mark.updated_at));
        merged
    }

    /// 詳細に並べる 1 つの並び
    pub fn marks(self) -> Vec<Mark> {
        marks(self.finish())
    }
}

/// `into` に `from` の印を足す。同じ id がすでにあれば、後から変えた方を残す
fn latest<T>(into: &mut Vec<T>, from: Vec<T>, key: impl Fn(&T) -> (&str, &str)) {
    let mut at: HashMap<String, usize> = into
        .iter()
        .enumerate()
        .map(|(i, mark)| (key(mark).0.to_string(), i))
        .collect();
    let mut seen: HashSet<String> = HashSet::with_capacity(from.len());
    for mark in from {
        let (id, updated_at) = key(&mark);
        if seen.contains(id) {
            continue;
        }
        let id_owned = id.to_string();
        if let Some(&i) = at.get(id) {
            let newer = updated_at > key(&into[i]).1;
            seen.insert(id_owned);
            if newer {
                into[i] = mark;
            }
        } else {
            seen.insert(id_owned.clone());
            at.insert(id_owned, into.len());
            into.push(mark);
        }
    }
}

/// `key` の本のファイルが取りうる名前。試す順。Reader 側の file_names と同じ
fn file_names(key: &str) -> impl Iterator<Item = String> {
    let hash = crate::fingerprint::hash_hex(key.as_bytes());
    (0..MAX_SLOTS).map(move |slot| match slot {
        0 => format!("{hash}.json"),
        _ => format!("{hash}-{slot}.json"),
    })
}

/// 本のファイルの名前か。索引や、Reader が壊れていて退避したファイル、書きかけの一時
/// ファイルは違う
fn is_book_file(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    let (hash, slot) = stem.split_once('-').unwrap_or((stem, "0"));
    hash.len() == 16
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && !slot.is_empty()
        && slot.bytes().all(|b| b.is_ascii_digit())
}

fn read_book(file: &Path) -> Option<BookAnnotations> {
    private_file::read_versioned(file, MAX_FILE_BYTES, READER_FORMAT_VERSION)
}

/// 本ごとのファイルから、どの本のものかを知るのに要る欄だけ
#[derive(Default, Deserialize)]
#[serde(default)]
struct Header {
    path: String,
    fingerprint: String,
}

/// ファイルの大きさと更新時刻から作る印。変わったかどうかだけを見る (通常のファイルでなければ None)
pub(crate) fn stamp_of(meta: &fs::Metadata, max_bytes: u64) -> Option<String> {
    if !meta.file_type().is_file() || meta.len() > max_bytes {
        return None;
    }
    let nanos = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{nanos}:{}", meta.len()))
}

/// フォルダの更新時刻 (ナノ秒)。中のファイルを置き換えると変わる。無ければ 0
pub(crate) fn dir_stamp(dir: &Path) -> u128 {
    fs::metadata(dir)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_nanos())
}

/// Reader が書いた本ごとのファイル (名前と印)。Reader の索引は使わず、フォルダにあるものを
/// 見る。通常のファイルでないもの (リンクなど)・上限より大きいもの・本のファイルの名前でない
/// ものは入れない。名前の順
pub(crate) fn list_files(shared_dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(shared_dir.join(DIR_NAME)) else {
        return Vec::new();
    };
    let mut files: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !is_book_file(&name) {
                return None;
            }
            // DirEntry::metadata はリンクを辿らない
            let stamp = stamp_of(&entry.metadata().ok()?, MAX_FILE_BYTES)?;
            Some((name, stamp))
        })
        .collect();
    files.sort();
    files
}

/// 本ごとのファイルが記録している、本のパスと指紋 (指紋は形が合うものだけ。合わなければ空)
pub(crate) fn read_header(shared_dir: &Path, name: &str) -> Option<(String, String)> {
    let header: Header = private_file::read_versioned(
        &shared_dir.join(DIR_NAME).join(name),
        MAX_FILE_BYTES,
        READER_FORMAT_VERSION,
    )?;
    let fingerprint = if crate::fingerprint::is_valid(&header.fingerprint) {
        header.fingerprint
    } else {
        String::new()
    };
    Some((header.path, fingerprint))
}

/// 本ごとのファイルを 1 つ、すべて読む
pub(crate) fn read_file(shared_dir: &Path, name: &str) -> Option<BookAnnotations> {
    is_book_file(name).then(|| read_book(&shared_dir.join(DIR_NAME).join(name)))?
}

/// 本ごとのファイルの、同じパスの中での並び (`<16 桁>.json` が先、次に `-1`、`-2` …)
pub(crate) fn slot_of(name: &str) -> usize {
    name.strip_suffix(".json")
        .and_then(|stem| stem.split_once('-'))
        .and_then(|(_, slot)| slot.parse().ok())
        .unwrap_or(0)
}

/// パスで探す。Reader は本を開いたときのパスを記録に残し、ファイルの名前にはリンクを
/// 解決したパスを使う
fn by_path(books: &Path, paths: &[String]) -> Option<BookAnnotations> {
    paths.iter().find_map(|key| {
        file_names(key)
            .filter_map(|name| read_book(&books.join(name)))
            .find(|book| {
                paths.contains(&book.path)
                    || fs::canonicalize(&book.path)
                        .is_ok_and(|real| real.to_string_lossy() == key.as_str())
            })
    })
}

/// 指紋で探す。索引に同じ指紋の本があればそのファイルを、無ければ索引に載っていない
/// ファイルを読んで確かめる
fn by_fingerprint(books: &Path, fingerprint: &str) -> Option<BookAnnotations> {
    let index: Index = private_file::read_versioned(
        &books.join(INDEX_FILE_NAME),
        MAX_INDEX_BYTES,
        READER_FORMAT_VERSION,
    )
    .unwrap_or_default();
    let listed = index
        .books
        .values()
        .filter(|entry| entry.fingerprint == fingerprint && is_book_file(&entry.file))
        .filter_map(|entry| read_book(&books.join(&entry.file)))
        .find(|book| book.fingerprint == fingerprint);
    if listed.is_some() {
        return listed;
    }
    let indexed: BTreeSet<&str> = index
        .books
        .values()
        .map(|entry| entry.file.as_str())
        .collect();
    fs::read_dir(books)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_book_file(name) && !indexed.contains(name.as_str()))
        .filter_map(|name| read_book(&books.join(name)))
        .find(|book| book.fingerprint == fingerprint)
}

/// しおりとマーカーを 1 つの並びにする。本の中の位置の順
fn marks(book: BookAnnotations) -> Vec<Mark> {
    let bookmarks = book
        .bookmarks
        .into_iter()
        .filter(|bookmark| !bookmark.id.is_empty())
        .take(MAX_BOOKMARKS)
        .map(from_bookmark);
    let highlights = book
        .highlights
        .into_iter()
        .filter(|highlight| !highlight.id.is_empty())
        .take(MAX_HIGHLIGHTS)
        .map(|highlight| Mark {
            kind: MarkKind::Highlight,
            id: clamp_chars(highlight.id, 64),
            label: clamp_chars(highlight.label, MAX_TEXT_CHARS),
            excerpt: clamp_chars(highlight.text, MAX_TEXT_CHARS),
            note: clamp_chars(highlight.note, MAX_TEXT_CHARS),
            color: if HIGHLIGHT_COLORS.contains(&highlight.color.as_str()) {
                highlight.color
            } else {
                HIGHLIGHT_COLORS[0].to_string()
            },
            page: highlight.page,
            progress: clamp_fraction(highlight.progress),
            created_at: clamp_chars(highlight.created_at, 64),
        });
    let mut all: Vec<Mark> = bookmarks.chain(highlights).collect();
    // 同じ位置なら、しおりを先に
    all.sort_by(|a, b| {
        a.progress
            .total_cmp(&b.progress)
            .then((a.kind as u8).cmp(&(b.kind as u8)))
    });
    all
}

/// しおりを、マーカーと同じ形にする
fn from_bookmark(bookmark: Bookmark) -> Mark {
    let bookmark = bookmark.bounded();
    Mark {
        kind: MarkKind::Bookmark,
        id: bookmark.id,
        label: bookmark.label,
        excerpt: bookmark.excerpt,
        note: bookmark.note,
        color: String::new(),
        page: bookmark.page,
        progress: bookmark.progress,
        created_at: bookmark.created_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const FP: &str = "v1:6:da01564fe7117561";

    /// Reader が書くのと同じ形で、1 冊の記録を本ごとのフォルダに置く
    fn put_book(shared: &Path, key: &str, json: &str) -> PathBuf {
        let books = shared.join(DIR_NAME);
        fs::create_dir_all(&books).unwrap();
        let file = books.join(file_names(key).next().unwrap());
        fs::write(&file, json).unwrap();
        file
    }

    #[test]
    fn lists_the_bookmarks_and_highlights_of_one_book_in_reading_order() {
        let dir = tempfile::tempdir().unwrap();
        put_book(
            dir.path(),
            "/real/a.epub",
            r#"{"path":"/link/a.epub","bookmarks":[
                {"id":"bm-1","label":"第一章","excerpt":"吾輩は猫である。","page":3,"progress":0.5,
                 "createdAt":"2026-01-01T00:00:00Z","note":"ここから"},
                {"id":"","label":"id の無いものは読まない"}
              ],"highlights":[
                {"id":"hl-1","text":"名前はまだ無い。","label":"第一章","color":"green","progress":0.2},
                {"id":"hl-2","text":"どこで生れたか","color":"url(x)","progress":0.8,"note":"大事"}
              ]}"#,
        );
        put_book(
            dir.path(),
            "/b/other.epub",
            r#"{"path":"/b/other.epub","bookmarks":[{"id":"x"}]}"#,
        );

        // Library が知っているパスと、リンクを解決したパスの 2 つで引く
        let paths = ["/link/a.epub".to_string(), "/real/a.epub".to_string()];
        let marks = load(dir.path(), &paths, None, vec![]);
        let ids: Vec<&str> = marks.iter().map(|mark| mark.id.as_str()).collect();
        assert_eq!(ids, ["hl-1", "bm-1", "hl-2"]);
        assert_eq!(marks[0].kind, MarkKind::Highlight);
        assert_eq!(marks[0].excerpt, "名前はまだ無い。");
        assert_eq!(marks[0].color, "green");
        assert_eq!(marks[1].kind, MarkKind::Bookmark);
        assert_eq!(marks[1].note, "ここから");
        // 知らない色は最初の色として出す
        assert_eq!(marks[2].color, "yellow");
        // 別の本のファイルは、名前が合っても中のパスが違えば使わない
        assert!(load(dir.path(), &["/b/none.epub".to_string()], None, vec![]).is_empty());
    }

    #[test]
    fn marks_made_on_other_computers_are_listed_too() {
        let dir = tempfile::tempdir().unwrap();
        put_book(
            dir.path(),
            "/b/a.epub",
            r#"{"path":"/b/a.epub","bookmarks":[
                {"id":"bm-here","progress":0.1,"updatedAt":"2026-01-01T00:00:00.000Z"},
                {"id":"bm-both","note":"古いメモ","progress":0.2,"updatedAt":"2026-01-01T00:00:00.000Z"},
                {"id":"bm-gone","progress":0.3,"updatedAt":"2026-01-01T00:00:00.000Z"}
              ]}"#,
        );
        let elsewhere: BookAnnotations = serde_json::from_str(
            r#"{"bookmarks":[
                {"id":"bm-both","note":"新しいメモ","progress":0.2,"updatedAt":"2026-01-02T00:00:00.000Z"},
                {"id":"bm-there","progress":0.4,"updatedAt":"2026-01-02T00:00:00.000Z"}
              ],"deleted":[{"id":"bm-gone","deletedAt":"2026-01-02T00:00:00.000Z"}]}"#,
        )
        .unwrap();
        let marks = load(
            dir.path(),
            &["/b/a.epub".to_string()],
            None,
            vec![elsewhere],
        );
        let ids: Vec<&str> = marks.iter().map(|mark| mark.id.as_str()).collect();
        assert_eq!(ids, ["bm-here", "bm-both", "bm-there"]);
        assert_eq!(marks[1].note, "新しいメモ");
    }

    /// 同じしおりを同じ時刻に変えた版が複数あるときは、先に渡した記録の版 (この端末、次に
    /// ほかの端末を端末の名前の昇順)。Reader の `annotations::merge` と同じ
    #[test]
    fn the_same_time_keeps_the_record_given_first() {
        let dir = tempfile::tempdir().unwrap();
        let record = |note: &str, at: &str| -> BookAnnotations {
            serde_json::from_str(&format!(
                r#"{{"bookmarks":[{{"id":"bm-1","note":"{note}","updatedAt":"{at}"}}]}}"#
            ))
            .unwrap()
        };
        let (t1, t2) = ("2026-01-01T00:00:00.000Z", "2026-01-02T00:00:00.000Z");
        let note = |marks: Vec<Mark>| marks[0].note.clone();
        let none: &[String] = &[];
        // 同じ時刻: 先の記録
        let marks = load(
            dir.path(),
            none,
            None,
            vec![record("a", t1), record("b", t1), record("c", t1)],
        );
        assert_eq!(note(marks), "a");
        let marks = load(
            dir.path(),
            none,
            None,
            vec![record("c", t1), record("b", t1), record("a", t1)],
        );
        assert_eq!(note(marks), "c");
        // 時刻が違えば、渡す順に依らず新しい方
        for order in [["a", "b", "c"], ["c", "b", "a"], ["b", "c", "a"]] {
            let at = |n: &str| if n == "b" { t2 } else { t1 };
            let records = order.iter().map(|n| record(n, at(n))).collect();
            assert_eq!(note(load(dir.path(), none, None, records)), "b");
        }
        // この端末の記録と同じ時刻なら、この端末の記録 (先頭)
        put_book(
            dir.path(),
            "/b/a.epub",
            &format!(
                r#"{{"path":"/b/a.epub","bookmarks":[{{"id":"bm-1","note":"here","updatedAt":"{t1}"}}]}}"#
            ),
        );
        let marks = load(
            dir.path(),
            &["/b/a.epub".to_string()],
            None,
            vec![record("a", t1)],
        );
        assert_eq!(note(marks), "here");
    }

    #[test]
    fn values_the_file_holds_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let long = "長".repeat(MAX_TEXT_CHARS + 10);
        put_book(
            dir.path(),
            "/b/a.epub",
            &format!(
                r#"{{"path":"/b/a.epub","bookmarks":[{{"id":"bm-1","progress":7,"note":"{long}"}}]}}"#
            ),
        );
        let marks = load(dir.path(), &["/b/a.epub".to_string()], None, vec![]);
        assert_eq!(marks[0].progress, 1.0);
        assert_eq!(marks[0].note.chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn a_name_taken_by_another_path_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let first = put_book(
            dir.path(),
            "/b/a.epub",
            r#"{"path":"/b/other.epub","bookmarks":[{"id":"other"}]}"#,
        );
        fs::write(
            first.with_file_name(file_names("/b/a.epub").nth(1).unwrap()),
            r#"{"path":"/b/a.epub","bookmarks":[{"id":"mine"}]}"#,
        )
        .unwrap();
        let marks = load(dir.path(), &["/b/a.epub".to_string()], None, vec![]);
        assert_eq!(marks[0].id, "mine");
    }

    #[test]
    fn finds_a_book_that_moved_by_its_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let file = put_book(
            dir.path(),
            "/old/a.epub",
            &format!(
                r#"{{"path":"/old/a.epub","fingerprint":"{FP}","bookmarks":[{{"id":"bm-1"}}]}}"#
            ),
        );
        let paths = ["/new/a.epub".to_string()];
        // 索引に載っていないファイルも見る
        assert_eq!(load(dir.path(), &paths, Some(FP), vec![]).len(), 1);

        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        fs::write(
            dir.path().join(DIR_NAME).join(INDEX_FILE_NAME),
            format!(r#"{{"books":{{"/old/a.epub":{{"file":"{name}","fingerprint":"{FP}"}}}}}}"#),
        )
        .unwrap();
        assert_eq!(load(dir.path(), &paths, Some(FP), vec![]).len(), 1);
        assert!(load(dir.path(), &paths, None, vec![]).is_empty());
        assert!(load(dir.path(), &paths, Some("not a fingerprint"), vec![]).is_empty());
    }

    #[test]
    fn the_index_cannot_point_outside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("secret.json"),
            format!(r#"{{"path":"/x.epub","fingerprint":"{FP}","bookmarks":[{{"id":"x"}}]}}"#),
        )
        .unwrap();
        fs::create_dir_all(dir.path().join(DIR_NAME)).unwrap();
        fs::write(
            dir.path().join(DIR_NAME).join(INDEX_FILE_NAME),
            format!(
                r#"{{"books":{{"/x.epub":{{"file":"../secret.json","fingerprint":"{FP}"}}}}}}"#
            ),
        )
        .unwrap();
        assert!(load(dir.path(), &["/y.epub".to_string()], Some(FP), vec![]).is_empty());
    }

    #[test]
    fn a_book_without_a_record_or_a_missing_file_has_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path(), &["/b/a.epub".to_string()], None, vec![]).is_empty());
        put_book(dir.path(), "/b/a.epub", r#"{"path":"/b/a.epub"}"#);
        assert!(load(dir.path(), &["/b/a.epub".to_string()], None, vec![]).is_empty());
        assert!(load(dir.path(), &["/b/none.epub".to_string()], None, vec![]).is_empty());
    }

    #[test]
    fn only_the_files_of_books_are_read() {
        assert!(is_book_file("0123456789abcdef.json"));
        assert!(is_book_file("0123456789abcdef-3.json"));
        assert!(!is_book_file("index.json"));
        assert!(!is_book_file("../0123456789abcdef.json"));
        assert!(!is_book_file("0123456789abcdef.1767225600.broken.json"));
    }
}

/// Hayate Reader と共有する形 (shared-format/)
#[cfg(test)]
mod shared_format_tests {
    use super::*;

    #[test]
    fn reads_the_annotations_the_reader_writes() {
        let book: BookAnnotations = crate::shared_format::read("annotations-book.json");
        assert_eq!(book.path, "/home/user/Books/Natsume/Neko.epub");
        assert_eq!(book.fingerprint, "v1:6:da01564fe7117561");
        assert_eq!(book.deleted[0].id, "bm-1767000000000-old999");
        assert_eq!(book.deleted[0].deleted_at, "2026-01-02T01:00:00.000Z");
        let dir = tempfile::tempdir().unwrap();
        let marks = load(dir.path(), &[], None, vec![book]);
        assert_eq!(marks.len(), 2);
        let bookmark = marks
            .iter()
            .find(|mark| mark.kind == MarkKind::Bookmark)
            .unwrap();
        assert_eq!(bookmark.id, "bm-1767323045678-abc123");
        assert_eq!(bookmark.label, "一");
        assert_eq!(bookmark.excerpt, "吾輩は猫である。名前はまだ無い。");
        assert_eq!(bookmark.note, "書き出し");
        assert_eq!(bookmark.page, 12);
        assert_eq!(bookmark.progress, 0.4);
        assert_eq!(bookmark.created_at, "2026-01-01T00:00:00.000Z");
        let highlight = marks
            .iter()
            .find(|mark| mark.kind == MarkKind::Highlight)
            .unwrap();
        assert_eq!(highlight.excerpt, "名前はまだ無い");
        assert_eq!(highlight.color, "green");
        assert_eq!(highlight.note, "有名な一節");
    }

    #[test]
    fn reads_the_index_the_reader_writes() {
        let index: Index = crate::shared_format::read("annotations-index.json");
        let entry = &index.books["/home/user/Books/Natsume/Neko.epub"];
        assert_eq!(entry.file, "0123456789abcdef.json");
        assert_eq!(entry.fingerprint, "v1:6:da01564fe7117561");
    }
}

/// 計算の見本 (shared-format/vectors/) に従う。Hayate Reader の annotations.rs も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{array, number, orders, string, vectors};
    use serde_json::{json, Value};

    #[test]
    fn names_and_limits_are_the_shared_ones() {
        let c = vectors("constants");
        let limit = |name: &str| number(&c["limits"][name], name);
        assert_eq!(
            DIR_NAME,
            string(&c["files"]["annotationsDir"], "annotationsDir")
        );
        assert_eq!(
            INDEX_FILE_NAME,
            string(&c["files"]["annotationsIndex"], "annotationsIndex")
        );
        assert_eq!(
            MAX_FILE_BYTES,
            limit("annotationsFileBytes"),
            "annotationsFileBytes"
        );
        assert_eq!(
            MAX_INDEX_BYTES,
            limit("annotationsIndexBytes"),
            "annotationsIndexBytes"
        );
        assert_eq!(
            MAX_SLOTS as u64,
            limit("annotationsSlots"),
            "annotationsSlots"
        );
        assert_eq!(MAX_BOOKMARKS as u64, limit("bookmarks"), "bookmarks");
        assert_eq!(MAX_HIGHLIGHTS as u64, limit("highlights"), "highlights");
        // メモの上限は、文字列を読む上限と同じ値を使う
        assert_eq!(MAX_TEXT_CHARS as u64, limit("noteChars"), "noteChars");
        let colors: Vec<&str> = array(&c["highlightColors"], "highlightColors")
            .iter()
            .map(|color| string(color, "color"))
            .collect();
        assert_eq!(HIGHLIGHT_COLORS.to_vec(), colors, "highlightColors");
    }

    #[test]
    fn names_the_files_of_a_book_the_shared_way() {
        let file = vectors("names");
        for case in array(&file["annotationFiles"], "annotationFiles") {
            let key = string(&case["key"], "key");
            let expected: Vec<&str> = array(&case["files"], "files")
                .iter()
                .map(|name| string(name, "file"))
                .collect();
            assert_eq!(
                file_names(key).collect::<Vec<_>>(),
                expected,
                "names.json: file_names({key:?})"
            );
        }
        for case in array(&file["isBookFile"], "isBookFile") {
            let name = string(&case["name"], "name");
            assert_eq!(
                is_book_file(name),
                case["expected"].as_bool().unwrap(),
                "names.json: is_book_file({name:?})"
            );
        }
    }

    fn record(value: &Value) -> BookAnnotations {
        serde_json::from_value(value.clone()).unwrap()
    }

    fn pairs<'a>(
        marks: impl Iterator<Item = (&'a str, &'a str)>,
        sorted: bool,
    ) -> Vec<(String, String)> {
        let mut pairs: Vec<(String, String)> = marks
            .map(|(id, note)| (id.to_string(), note.to_string()))
            .collect();
        if sorted {
            pairs.sort();
        }
        pairs
    }

    fn wanted(expected: &Value, key: &str, sorted: bool) -> Vec<(String, String)> {
        pairs(
            array(&expected[key], key)
                .iter()
                .map(|mark| (string(&mark["id"], "id"), string(&mark["note"], "note"))),
            sorted,
        )
    }

    /// 見本の記録を、この端末の記録 (`local`)、ほかの端末の記録の順に、`limit` で 1 つずつ合わせる (`Merger`)
    fn merge(
        local: Option<BookAnnotations>,
        records: Vec<BookAnnotations>,
        limit: Limit,
    ) -> BookAnnotations {
        let mut merger = Merger::within(limit);
        merger.extend_local(local);
        for record in records {
            merger.add(record);
        }
        merger.finish()
    }

    #[test]
    fn merges_records_the_way_the_shared_vectors_say() {
        let file = vectors("merge-annotations");
        for case in array(&file["cases"], "cases") {
            let name = string(&case["name"], "name");
            let now = case["now"]
                .as_str()
                .unwrap_or_else(|| string(&file["now"], "now"));
            let records: Vec<BookAnnotations> = array(&case["records"], "records")
                .iter()
                .map(record)
                .collect();
            let local = (!case["local"].is_null()).then(|| record(&case["local"]));
            let any_order = case["anyOrder"].as_bool().unwrap();
            for order in orders(records.len(), any_order) {
                let ordered: Vec<BookAnnotations> =
                    order.iter().map(|&i| records[i].clone()).collect();
                let got = merge(local.clone(), ordered, Limit::from_now_text(now).unwrap());
                let context =
                    format!("merge-annotations.json: {name} (records in order {order:?})");
                assert_eq!(
                    pairs(
                        got.bookmarks
                            .iter()
                            .map(|m| (m.id.as_str(), m.note.as_str())),
                        any_order
                    ),
                    wanted(&case["expected"], "bookmarks", any_order),
                    "{context}: bookmarks"
                );
                assert_eq!(
                    pairs(
                        got.highlights
                            .iter()
                            .map(|m| (m.id.as_str(), m.note.as_str())),
                        any_order
                    ),
                    wanted(&case["expected"], "highlights", any_order),
                    "{context}: highlights"
                );
                // 残った印の日時 (この端末の先すぎる印は、今になる)
                for want in case["expected"]["stamps"].as_array().into_iter().flatten() {
                    let id = string(&want["id"], "id");
                    let at = got
                        .bookmarks
                        .iter()
                        .map(|m| (m.id.as_str(), m.updated_at.as_str()))
                        .chain(
                            got.highlights
                                .iter()
                                .map(|m| (m.id.as_str(), m.updated_at.as_str())),
                        )
                        .find(|(mark, _)| *mark == id)
                        .map(|(_, at)| at);
                    assert_eq!(
                        at,
                        Some(string(&want["updatedAt"], "updatedAt")),
                        "{context}: updatedAt of {id}"
                    );
                }
            }
        }
    }

    /// 1 冊の記録を、見本の規則 (`count` 個の印、メモ、色) で作って、詳細に並べる形にする
    fn listed(kind: &str, count: usize, note: &str, color: &str) -> Vec<Mark> {
        let written: Vec<Value> = (0..count)
            .map(|i| json!({ "id": format!("b{i}"), "note": note, "color": color }))
            .collect();
        marks(serde_json::from_value(json!({ kind: written })).unwrap())
    }

    #[test]
    fn keeps_as_many_marks_as_the_shared_limits_say() {
        let file = vectors("read-limits");
        for case in array(&file["counts"], "counts") {
            let kind = string(&case["kind"], "kind");
            let count = number(&case["count"], "count") as usize;
            let kept = number(&case["kept"], "kept") as usize;
            let ids: Vec<String> = listed(kind, count, "", "yellow")
                .into_iter()
                .map(|m| m.id)
                .collect();
            let wanted: Vec<String> = (0..kept).map(|i| format!("b{i}")).collect();
            assert_eq!(ids, wanted, "read-limits.json: {count} {kind}");
        }
    }

    #[test]
    fn keeps_as_long_a_note_as_the_shared_limits_say() {
        let file = vectors("read-limits");
        for case in array(&file["noteChars"], "noteChars") {
            let chars = number(&case["chars"], "chars") as usize;
            let kept = number(&case["kept"], "kept") as usize;
            let note = "あ".repeat(chars);
            for kind in ["bookmarks", "highlights"] {
                let got = listed(kind, 1, &note, "yellow")[0].note.chars().count();
                assert_eq!(
                    got, kept,
                    "read-limits.json: a {chars}-character note of {kind}"
                );
            }
        }
    }

    #[test]
    fn reads_highlight_colors_the_shared_way() {
        let file = vectors("read-limits");
        for case in array(&file["colors"], "colors") {
            let color = string(&case["color"], "color");
            assert_eq!(
                listed("highlights", 1, "", color)[0].color,
                string(&case["kept"], "kept"),
                "read-limits.json: color {color:?}"
            );
        }
    }

    #[test]
    fn reads_files_the_way_the_shared_vectors_say() {
        let file = vectors("read-limits");
        let dir = tempfile::tempdir().unwrap();
        for case in array(&file["files"], "files") {
            let name = string(&case["name"], "name");
            let mut content = string(&case["json"], "json").as_bytes().to_vec();
            if let Some(size) = case["padTo"].as_u64() {
                content.resize(size as usize, b' ');
            }
            let path = dir.path().join("book.json");
            fs::write(&path, &content).unwrap();
            let got = private_file::read_json_checked::<BookAnnotations>(
                &path,
                number(&case["max"], "max"),
            );
            let usable = matches!(got, Ok(Some(_)));
            assert_eq!(
                usable,
                case["usable"].as_bool().unwrap(),
                "read-limits.json: {name}: {got:?}"
            );
            if let Ok(Some(book)) = got {
                let ids: Vec<&str> = book.bookmarks.iter().map(|m| m.id.as_str()).collect();
                let wanted: Vec<&str> = array(&case["bookmarkIds"], "bookmarkIds")
                    .iter()
                    .map(|id| string(id, "id"))
                    .collect();
                assert_eq!(ids, wanted, "read-limits.json: {name}");
            }
        }
    }
}

/// 自分より新しい版のファイル (shared-format/vectors/newer-version.json)
#[cfg(test)]
mod newer_version_tests {
    use super::*;
    use crate::shared_format::newer_file;

    #[test]
    fn files_from_a_newer_reader_are_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let books = dir.path().join(DIR_NAME);
        fs::create_dir_all(&books).unwrap();
        let path = "/books/Neko.epub";
        let file = books.join(file_names(path).next().unwrap());
        let ok = r#"{"version":2,"path":"/books/Neko.epub","fingerprint":"v1:6:da01564fe7117561","bookmarks":[{"id":"bm-1"}]}"#;
        fs::write(&file, ok).unwrap();
        let paths = [path.to_string()];
        assert_eq!(load(dir.path(), &paths, None, Vec::new()).len(), 1);

        let body = newer_file("annotationsBook");
        fs::write(&file, &body).unwrap();
        assert!(load(dir.path(), &paths, None, Vec::new()).is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), body);

        // 索引が新しい版なら、索引は使わない (本のファイルを直接探すことはできる)
        fs::write(&file, ok).unwrap();
        let index = books.join(INDEX_FILE_NAME);
        fs::write(&index, newer_file("annotationsIndex")).unwrap();
        assert_eq!(
            load(dir.path(), &paths, None, Vec::new()).len(),
            1,
            "the book file is found by its path without the index"
        );
        let c = crate::shared_format::vectors("constants");
        assert_eq!(
            u64::from(READER_FORMAT_VERSION),
            crate::shared_format::number(&c["formatVersions"]["annotations"], "annotations")
        );
    }
}
