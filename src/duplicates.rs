//! 同じ本が複数ある候補を探す。
//!
//! 見分け方は 2 つ。
//!
//! 1. **同じファイル**: 本のファイルの指紋 ([`crate::fingerprint`]) が同じ (中身が同じ写し)。
//!    指紋は全冊に作ってあるわけではない (要る本の分だけ後から作る) ので、大きさ
//!    (`books.file_size`) が別の本と同じで、指紋がまだ無い本だけ、本を読んで作り、キャッシュに
//!    残す。指紋が同じなら大きさも同じなので、大きさの違う本は読まずに済む。2 回目からは
//!    残してある指紋を引くだけ。
//! 2. **題名と著者が同じ**: 形式違い・版違いの候補。全角と半角・大文字と小文字・空白の違いは
//!    無視して比べる。著者が空の本は比べない (「序章」のような題名が無関係な本を結んでしまう)。
//!    1 の写し同士だけの組は 1 で出すので、ここには出さない。
//!
//! 消す操作は無い。どれを残すかは、利用者が自分のファイルマネージャで判断する。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use crate::error::UserError;
use crate::moved_books::{store_fingerprints, StoredFingerprint};
use crate::{fingerprint, internal, AppState, CommandResult};

/// 指紋を作るときの並列数。本のファイルは NAS にあることもあり、待ちの重なりだけが目的
const FINGERPRINT_THREADS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 指紋が同じ (中身が同じファイル)
    SameFile,
    /// 題名と著者が同じ (形式違い・版違いの候補)
    SameTitle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub id: i64,
    pub title: String,
    pub authors: String,
    /// "epub" / "cbz" / "txt" / "mobi" / "kfx" / "pdf" / "cbt"
    pub format: String,
    /// 本のファイルのパス
    pub path: String,
    pub size: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Group {
    pub kind: Kind,
    pub members: Vec<Member>,
}

#[derive(Debug, Default)]
pub struct Duplicates {
    /// 同じファイルの組、題名と著者が同じ組の順。組の中はパスの順
    pub groups: Vec<Group>,
    /// 読めなくて指紋を調べられなかった本の数 (NAS が切れているなど)
    pub unreadable: usize,
}

/// 本の題名・著者を比べるためのキー。全角英数字は半角に、大文字は小文字にし、空白を除く
fn comparison_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let ch = match ch {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            _ => ch,
        };
        if !ch.is_whitespace() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

/// 題名と著者のキーの 64 ビットの値 (FNV-1a)。全冊のキーの文字列を持たずに、同じものを探す
fn key_hash(title: &str, authors: &str) -> u64 {
    fn feed_bytes(hash: &mut u64, bytes: &[u8]) {
        for &byte in bytes {
            *hash = (*hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    fn feed_key(hash: &mut u64, text: &str) {
        let mut buf = [0u8; 4];
        for ch in text.chars() {
            let ch = match ch {
                '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
                _ => ch,
            };
            if !ch.is_whitespace() {
                for lower in ch.to_lowercase() {
                    feed_bytes(hash, lower.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    feed_key(&mut hash, title);
    feed_bytes(&mut hash, &[0x1f]);
    feed_key(&mut hash, authors);
    hash
}

pub(crate) fn find_duplicates(state: &AppState) -> CommandResult<Duplicates> {
    let library = state.library();
    find_duplicates_for(&library)
}

pub(crate) fn find_duplicates_for(library: &crate::OpenLibrary) -> CommandResult<Duplicates> {
    let root =
        std::fs::canonicalize(library.path()).map_err(|_| UserError::new("libraryUnavailable"))?;

    // 1. 同じファイル。指紋のまだ無い本 (大きさが別の本と同じものだけ) の指紋を作ってから、
    //    指紋が同じ本だけを引く (全冊の指紋をメモリに持たない)
    let unreadable = fill_fingerprints(library, &root).map_err(internal)?;
    let conn = library.reader()?;
    let same_file: Vec<Vec<i64>> = {
        let mut select = conn
            .prepare(
                "SELECT fingerprint, id FROM books
                  WHERE fingerprint IN (SELECT fingerprint FROM books
                                         WHERE fingerprint IS NOT NULL AND fingerprint <> ''
                                         GROUP BY fingerprint HAVING COUNT(*) > 1)
                  ORDER BY fingerprint, id",
            )
            .map_err(internal)?;
        let rows = select
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(internal)?;
        let mut groups: Vec<Vec<i64>> = Vec::new();
        let mut last: Option<String> = None;
        for (fingerprint, id) in rows.flatten() {
            if last.as_deref() == Some(fingerprint.as_str()) {
                if let Some(group) = groups.last_mut() {
                    group.push(id);
                }
            } else {
                groups.push(vec![id]);
                last = Some(fingerprint);
            }
        }
        groups
    };
    // 本が入っている、同じファイルの組 (番号)
    let file_group_of: HashMap<i64, usize> = same_file
        .iter()
        .enumerate()
        .flat_map(|(index, ids)| ids.iter().map(move |id| (*id, index)))
        .collect();

    // 2. 題名と著者が同じ。まず 64 ビットの値で同じものを探し、見つかった本だけを読み直して確かめる
    let mut hashed: Vec<(u64, i64)> = Vec::new();
    {
        let mut select = conn
            .prepare("SELECT id, title, authors FROM books WHERE authors <> '' AND title <> ''")
            .map_err(internal)?;
        let mut rows = select.query([]).map_err(internal)?;
        while let Some(row) = rows.next().map_err(internal)? {
            let Ok(id) = row.get::<_, i64>(0) else {
                continue;
            };
            let (Ok(title), Ok(authors)) = (
                row.get_ref(1).and_then(|v| v.as_str().map_err(Into::into)),
                row.get_ref(2).and_then(|v| v.as_str().map_err(Into::into)),
            ) else {
                continue;
            };
            hashed.push((key_hash(title, authors), id));
        }
    }
    hashed.sort_unstable();
    let mut same_title_ids: Vec<Vec<i64>> = Vec::new();
    for run in hashed.chunk_by(|a, b| a.0 == b.0) {
        if run.len() > 1 {
            same_title_ids.push(run.iter().map(|(_, id)| *id).collect());
        }
    }
    drop(hashed);

    // 組に入る本の情報
    let mut wanted: Vec<i64> = same_file.iter().flatten().copied().collect();
    wanted.extend(same_title_ids.iter().flatten().copied());
    wanted.sort_unstable();
    wanted.dedup();
    let details = load_members(&conn, &wanted).map_err(internal)?;

    let mut groups: Vec<Group> = Vec::new();
    for ids in &same_file {
        groups.push(Group {
            kind: Kind::SameFile,
            members: members_of(ids, &details),
        });
    }
    for ids in same_title_ids {
        // 値が同じでも、キーが同じとは限らないので、キーで分け直す
        let mut by_key: HashMap<(String, String), Vec<i64>> = HashMap::new();
        for id in ids {
            if let Some(member) = details.get(&id) {
                by_key
                    .entry((
                        comparison_key(&member.title),
                        comparison_key(&member.authors),
                    ))
                    .or_default()
                    .push(id);
            }
        }
        for ids in by_key.into_values().filter(|ids| ids.len() > 1) {
            // 同じファイルの写し同士だけの組は、同じファイルのほうで出す
            let first = file_group_of.get(&ids[0]).copied();
            if first.is_some() && ids.iter().all(|id| file_group_of.get(id).copied() == first) {
                continue;
            }
            groups.push(Group {
                kind: Kind::SameTitle,
                members: members_of(&ids, &details),
            });
        }
    }
    groups.sort_by_cached_key(|group| {
        (
            group.kind as u8,
            comparison_key(&group.members[0].title),
            group.members[0].path.clone(),
        )
    });
    Ok(Duplicates { groups, unreadable })
}

/// 一覧の「重複候補」絞り込みに使う結果
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DuplicateIds {
    pub ids: Vec<i64>,
    pub unreadable: usize,
}

/// 重複候補に含まれる本の ID を重複なく昇順で返す (一覧の絞り込み用)
pub(crate) fn duplicate_book_ids_for(library: &crate::OpenLibrary) -> CommandResult<DuplicateIds> {
    let duplicates = find_duplicates_for(library)?;
    let unreadable = duplicates.unreadable;
    let mut ids: Vec<i64> = duplicates
        .groups
        .into_iter()
        .flat_map(|group| group.members.into_iter().map(|member| member.id))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(DuplicateIds { ids, unreadable })
}

/// 組の中の本。パスの順
fn members_of(ids: &[i64], details: &HashMap<i64, Member>) -> Vec<Member> {
    let mut members: Vec<Member> = ids
        .iter()
        .filter_map(|id| details.get(id).cloned())
        .collect();
    members.sort_by(|a, b| a.path.cmp(&b.path).then(a.id.cmp(&b.id)));
    members
}

fn load_members(
    conn: &rusqlite::Connection,
    ids: &[i64],
) -> rusqlite::Result<HashMap<i64, Member>> {
    let mut select = conn.prepare_cached(
        "SELECT title, authors, format, epub_path, file_size FROM books WHERE id = ?1",
    )?;
    let mut found = HashMap::with_capacity(ids.len());
    for &id in ids {
        let member = select.query_row([id], |row| {
            Ok(Member {
                id,
                title: row.get(0)?,
                authors: row.get(1)?,
                format: row.get(2)?,
                path: row.get(3)?,
                size: u64::try_from(row.get::<_, i64>(4)?).unwrap_or(0),
            })
        });
        if let Ok(member) = member {
            found.insert(id, member);
        }
    }
    Ok(found)
}

/// 指紋のまだ無い本のうち、大きさが別の本と同じもの (指紋が同じなら大きさも同じなので、
/// 大きさの違う本は読まずに済む) の指紋を作ってキャッシュに残す。読めなかった本の数を返す
fn fill_fingerprints(library: &crate::OpenLibrary, root: &Path) -> Result<usize, rusqlite::Error> {
    fill_fingerprints_with(library, root, &|_| {})
}

/// [`fill_fingerprints`] の本体。`before_read` は、本のファイルを読む直前にそのパスで呼ぶ
/// (テストが、読んでいる間の走査を再現するための差し込み口)
fn fill_fingerprints_with(
    library: &crate::OpenLibrary,
    root: &Path,
    before_read: &(dyn Fn(&str) + Sync),
) -> Result<usize, rusqlite::Error> {
    let ids: Vec<i64> = {
        let conn = library
            .reader()
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut select = conn.prepare(
            "SELECT id FROM books
              WHERE (fingerprint IS NULL OR fingerprint = '') AND file_size > 0
                AND file_size IN (SELECT file_size FROM books WHERE file_size > 0
                                  GROUP BY file_size HAVING COUNT(*) > 1)",
        )?;
        let ids = select
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        ids
    };
    if ids.is_empty() {
        return Ok(0);
    }
    // 本のファイルを読む前に引いた更新時刻と大きさを一緒に持ち、書き戻すときに当てる
    let compute = |(_, path): &(StoredFingerprint, String)| -> Option<String> {
        let real = resolve_in(root, Path::new(path))?;
        before_read(path);
        fingerprint::of_file(&real)
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(FINGERPRINT_THREADS)
        .build();
    let mut unreadable = 0;
    // 区切りながら進める (途中で止めても、それまでの分は残る)。パスは区切りごとに引く
    for chunk in ids.chunks(2000) {
        let books: Vec<(StoredFingerprint, String)> = {
            let conn = library
                .reader()
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            let mut select = conn.prepare_cached(
                "SELECT path, mtime, file_size FROM book_files
                 WHERE book_id = ?1 AND path = (SELECT epub_path FROM books WHERE id = ?1)",
            )?;
            chunk
                .iter()
                .filter_map(|&id| {
                    select
                        .query_row([id], |row| {
                            Ok((
                                StoredFingerprint {
                                    id,
                                    path: row.get(0)?,
                                    fingerprint: None,
                                    epub_mtime: row.get(1)?,
                                    file_size: row.get(2)?,
                                },
                                row.get::<_, String>(0)?,
                            ))
                        })
                        .ok()
                })
                .collect()
        };
        let values: Vec<Option<String>> = match &pool {
            Ok(pool) => pool.install(|| books.par_iter().map(compute).collect()),
            Err(_) => books.iter().map(compute).collect(),
        };
        let found: Vec<(&StoredFingerprint, String)> = books
            .iter()
            .zip(values)
            .filter_map(|((stored, _), value)| value.map(|value| (stored, value)))
            .collect();
        unreadable += chunk.len() - found.len();
        // 書き込みは取り込みの接続で (画面の読み取りを止めない)。読んでいる間に走査が本を
        // 差し替えていたら、更新時刻と大きさが合わず、前のファイルの指紋は残らない
        if let Ok(conn) = library.ingest_db.lock() {
            store_fingerprints(
                &conn,
                found
                    .iter()
                    .map(|(stored, value)| (*stored, value.as_str())),
            );
        }
    }
    Ok(unreadable)
}

/// ライブラリの内側にある通常のファイルの実体 (`files::resolve_library_file` と同じ確認。
/// ライブラリの場所の実体は 1 回だけ引いて渡す)
fn resolve_in(root: &Path, file: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(file).ok()?;
    if real == root || !real.starts_with(root) {
        return None;
    }
    std::fs::metadata(&real)
        .ok()
        .filter(|meta| meta.is_file())
        .map(|_| real)
}

/// 大きさの言い方 ("1.9 KB"、"5.3 MB")。1024 で割る。単位は言語に依らない
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_titles_without_width_case_or_spaces() {
        assert_eq!(
            comparison_key("Ｈａｙａｔｅ　Ｎｏ．１"),
            comparison_key("hayate no.1")
        );
        assert_ne!(comparison_key("A"), comparison_key("B"));
        assert_eq!(
            key_hash("吾輩は 猫である", "夏目漱石"),
            key_hash("吾輩は猫である", "夏目 漱石")
        );
        // 題名と著者の境目が動いても同じにならない
        assert_ne!(key_hash("ab", "c"), key_hash("a", "bc"));
    }

    #[test]
    fn says_sizes_the_same_way_in_every_language() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(1023), "1023 B");
        assert_eq!(size_text(1900), "1.9 KB");
        assert_eq!(size_text(5 * 1024 * 1024 + 300 * 1024), "5.3 MB");
        assert_eq!(size_text(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[cfg(unix)]
    mod with_a_library {
        use super::*;
        use crate::test_support::{opf, Env, ZIP};
        use std::fs;

        /// OPF の本のフォルダ。`bytes` が本のファイルの中身 (同じなら同じファイル)
        fn book(root: &Path, dir: &str, title: &str, author: &str, name: &str, bytes: &[u8]) {
            let folder = root.join(dir);
            fs::create_dir_all(&folder).unwrap();
            let opf = opf(title, None).replace("Test Author", author);
            fs::write(folder.join("metadata.opf"), opf).unwrap();
            fs::write(folder.join(name), [ZIP, bytes].concat()).unwrap();
        }

        fn found(env: &Env) -> Duplicates {
            find_duplicates(&env.state).unwrap()
        }

        fn titles(group: &Group) -> Vec<&str> {
            group.members.iter().map(|m| m.title.as_str()).collect()
        }

        #[test]
        fn finds_copies_of_the_same_file_under_any_title() {
            let env = Env::new();
            let root = env.library("Books");
            book(&root, "a/Alpha", "Alpha", "Ann", "book.epub", b"same bytes");
            book(
                &root,
                "b/Copy of Alpha",
                "Copy of Alpha",
                "Ann",
                "copy.epub",
                b"same bytes",
            );
            book(
                &root,
                "c/Gamma",
                "Gamma",
                "Gus",
                "book.epub",
                b"other bytes!",
            );
            env.add_and_scan(&root);

            let result = found(&env);
            assert_eq!(result.groups.len(), 1, "{:?}", result.groups);
            assert_eq!(result.groups[0].kind, Kind::SameFile);
            assert_eq!(titles(&result.groups[0]), ["Alpha", "Copy of Alpha"]);
            assert_eq!(result.groups[0].members[0].format, "epub");
            assert_eq!(result.unreadable, 0);
        }

        #[test]
        fn finds_the_same_title_and_author_in_another_edition_but_not_other_authors() {
            let env = Env::new();
            let root = env.library("Books");
            book(
                &root,
                "a/Alpha",
                "Alpha",
                "Ann",
                "book.epub",
                b"first edition",
            );
            book(
                &root,
                "b/Alpha",
                "ＡＬＰＨＡ",
                "Ann",
                "book.epub",
                b"second edition!",
            );
            book(
                &root,
                "c/Alpha",
                "Alpha",
                "Bob",
                "book.epub",
                b"third edition",
            );
            env.add_and_scan(&root);

            let result = found(&env);
            assert_eq!(result.groups.len(), 1, "{:?}", result.groups);
            assert_eq!(result.groups[0].kind, Kind::SameTitle);
            assert_eq!(result.groups[0].members.len(), 2);
            assert!(result.groups[0].members.iter().all(|m| m.authors == "Ann"));
        }

        #[test]
        fn a_pair_of_identical_files_is_listed_once_and_a_book_without_an_author_is_not_compared() {
            let env = Env::new();
            let root = env.library("Books");
            book(&root, "a/Alpha", "Alpha", "Ann", "book.epub", b"same bytes");
            book(&root, "b/Alpha", "Alpha", "Ann", "book.epub", b"same bytes");
            // 著者の無い同じ題名 (ファイルは別)
            book(&root, "c/Intro", "Intro", "", "book.epub", b"one");
            book(&root, "d/Intro", "Intro", "", "book.epub", b"two!");
            env.add_and_scan(&root);

            let result = found(&env);
            assert_eq!(result.groups.len(), 1, "{:?}", result.groups);
            assert_eq!(result.groups[0].kind, Kind::SameFile);
        }

        #[test]
        fn a_third_edition_joins_the_same_title_group_of_two_identical_files() {
            let env = Env::new();
            let root = env.library("Books");
            book(&root, "a/Alpha", "Alpha", "Ann", "book.epub", b"same bytes");
            book(&root, "b/Alpha", "Alpha", "Ann", "book.epub", b"same bytes");
            book(
                &root,
                "c/Alpha",
                "Alpha",
                "Ann",
                "book.cbz",
                b"other edition",
            );
            env.add_and_scan(&root);

            let kinds: Vec<Kind> = found(&env).groups.iter().map(|g| g.kind).collect();
            assert_eq!(kinds, [Kind::SameFile, Kind::SameTitle]);
        }

        #[test]
        fn keeps_the_fingerprints_it_made_and_does_not_read_the_files_again() {
            let env = Env::new();
            let root = env.library("Books");
            book(&root, "a/Alpha", "Alpha", "Ann", "book.epub", b"same bytes");
            book(&root, "b/Beta", "Beta", "Bob", "book.epub", b"same bytes");
            env.add_and_scan(&root);
            let first = found(&env);
            assert_eq!(first.groups.len(), 1);
            {
                let library = env.state.library();
                let conn = library.reader().unwrap();
                let stored: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM books WHERE fingerprint IS NOT NULL",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(stored, 2);
            }
            // ファイルが読めなくなっても (NAS が切れても)、残してある指紋で同じ結果になる
            fs::remove_file(root.join("a/Alpha/book.epub")).unwrap();
            let second = found(&env);
            assert_eq!(second.groups.len(), 1);
            assert_eq!(second.unreadable, 0);
        }

        #[test]
        fn a_book_replaced_while_it_was_read_keeps_no_fingerprint_of_the_old_file() {
            let env = Env::new();
            let root = env.library("Books");
            book(&root, "a/Alpha", "Alpha", "Ann", "book.epub", b"same bytes");
            book(&root, "b/Beta", "Beta", "Bob", "book.epub", b"same bytes");
            env.add_and_scan(&root);
            let library = env.state.library();
            let real_root = fs::canonicalize(library.path()).unwrap();
            // Alpha を読む直前に、走査が Alpha を差し替えた (更新時刻が変わり、指紋を捨てた) ことにする
            let replaced = |path: &str| {
                if path.contains("Alpha") {
                    library
                        .ingest_db
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE books SET epub_mtime = epub_mtime + 1, fingerprint = NULL
                              WHERE epub_path = ?1",
                            [path],
                        )
                        .unwrap();
                }
            };
            let unreadable = fill_fingerprints_with(&library, &real_root, &replaced).unwrap();
            assert_eq!(unreadable, 0);

            let conn = library.reader().unwrap();
            let stored = |title: &str| -> Option<String> {
                conn.query_row(
                    "SELECT fingerprint FROM books WHERE title = ?1",
                    [title],
                    |row| row.get(0),
                )
                .unwrap()
            };
            assert_eq!(stored("Alpha"), None);
            assert!(stored("Beta").is_some());
        }

        #[test]
        fn counts_the_books_it_could_not_read() {
            let env = Env::new();
            let root = env.library("Books");
            book(&root, "a/Alpha", "Alpha", "Ann", "book.epub", b"same size!");
            book(&root, "b/Beta", "Beta", "Bob", "book.epub", b"same size?");
            book(&root, "c/Gamma", "Gamma", "Gus", "book.epub", b"same size.");
            env.add_and_scan(&root);
            fs::remove_file(root.join("b/Beta/book.epub")).unwrap();
            let result = found(&env);
            // 大きさが同じ 3 冊のうち、読めたのは 2 冊 (中身は別)
            assert!(result.groups.is_empty());
            assert_eq!(result.unreadable, 1);
        }

        #[test]
        fn duplicate_book_ids_filters_list_to_matching_candidates_only() {
            let env = Env::new();
            let root = env.library("Books");
            book(&root, "a/Alpha", "Alpha", "Ann", "book.epub", b"same bytes");
            book(&root, "b/Copy", "Copy", "Bob", "book.epub", b"same bytes");
            book(&root, "c/Unique", "Unique", "Cid", "book.epub", b"unique!");
            env.add_and_scan(&root);

            let result = duplicate_book_ids_for(&env.state.library()).unwrap();
            assert_eq!(result.unreadable, 0);
            assert_eq!(result.ids.len(), 2);
            let list = crate::library::list_books(
                &env.state.library().reader().unwrap(),
                &crate::library::ListQuery::new(crate::library::QueryParams {
                    book_ids: Some(result.ids),
                    ..Default::default()
                }),
            )
            .unwrap();
            let titles: Vec<&str> = list.books.iter().map(|b| b.title.as_str()).collect();
            assert_eq!(titles, vec!["Alpha", "Copy"]);
        }
    }
}
