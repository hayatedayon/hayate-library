//! Hayate Reader に、シリーズの次の巻を伝える。
//!
//! Reader は本をファイルとして開くだけで、シリーズを知らない。そこで本棚から
//! Hayate Reader で本を開くとき、その本の次の巻を共有フォルダの
//! `library-next.json` に書いておく。Reader は最後のページでこれを引き、
//! 「次の巻を開く」を出す (Reader 側の `src-tauri/src/next_volume.rs`)。
//!
//! 書くのは開いた本の次の巻だけでなく、そこからシリーズの後ろの巻までのつながり
//! (1 → 2、2 → 3、…)。Reader が「次の巻を開く」で開いた本は本棚を通らないので、
//! その本の分も先に書いておかないと、続けて読めるのが 1 巻分だけになる。
//!
//! 読書位置の共有ファイル (crate::reading_state) とは向きが逆で、このファイルは
//! 本棚だけが書き、Reader は読むだけ。どちらのファイルも書き手は 1 つに保つ。
//! パスはどちらも、ライブラリの内側だと確かめた実体のパス
//! ([`crate::files::resolve_library_file`] を通したもの) だけを書く。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::private_file::{self, ensure_private_dir, write_private_file_atomically};

const FILE_NAME: &str = "library-next.json";
/// 形を変えたら (欄を足すだけでも) 上げる。これより新しい版のファイルは、このビルドは読まず、
/// 書き直さない (Reader も同じ版を読む)
const FORMAT_VERSION: u32 = 1;
/// これより大きいものは壊れているとみなして読まない (Reader 側も同じ上限で読む)
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// 覚えておく本の数。開いた順に古いものから捨てる
const MAX_ENTRIES: usize = 200;
/// Reader に渡す題名の長さの上限 (文字数)
const MAX_TITLE_CHARS: usize = 200;
/// 一度に書くつながりの数の上限。長いシリーズを開いても、ほかの本の分を
/// 押し出しすぎない (MAX_ENTRIES の半分)
pub const MAX_LINKS: usize = MAX_ENTRIES / 2;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct NextFile {
    version: u32,
    /// Reader に渡した本のパス → その次の巻
    books: BTreeMap<String, Entry>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Entry {
    next_path: String,
    next_title: String,
    /// 書いた日時。上限を超えたとき、古いものから捨てるのに使う
    written_at: String,
}

/// 本とその次の巻のつながり。`next` が None なら、その本に次の巻は無い
pub struct Link<'a> {
    pub book: &'a Path,
    pub next: Option<(&'a Path, &'a str)>,
}

/// Reader で開く本からのつながりを記録する。次の巻が無い本は、前に書いた分を消す
pub fn record(shared_dir: &Path, links: &[Link<'_>], now: &str) -> std::io::Result<()> {
    let file = shared_dir.join(FILE_NAME);
    let data = fs::symlink_metadata(&file)
        .ok()
        .filter(|meta| meta.is_file() && meta.len() <= MAX_FILE_BYTES)
        .and_then(|_| fs::read(&file).ok());
    // この端末の、より新しい版のビルドが書いたものは、古いビルドの書き直しで置き換えない
    if let Some(found) = data
        .as_deref()
        .and_then(|data| private_file::newer_version(data, FORMAT_VERSION))
    {
        return Err(private_file::newer_error(&file, found, FORMAT_VERSION));
    }
    let mut stored = read(&file);
    let mut changed = false;
    for link in links {
        let key = link.book.to_string_lossy().into_owned();
        match link.next {
            Some((path, title)) => {
                let entry = Entry {
                    next_path: path.to_string_lossy().into_owned(),
                    next_title: title.chars().take(MAX_TITLE_CHARS).collect(),
                    written_at: now.to_string(),
                };
                stored.books.insert(key, entry);
                changed = true;
            }
            None => changed |= stored.books.remove(&key).is_some(),
        }
    }
    if !changed {
        return Ok(());
    }
    trim_oldest(&mut stored.books);
    stored.version = FORMAT_VERSION;
    let data = serde_json::to_vec_pretty(&stored).map_err(std::io::Error::other)?;
    ensure_private_dir(shared_dir)?;
    write_private_file_atomically(&file, &data)
}

/// 前に書いたもの。無い・壊れているときは空から始める (書き手はこのアプリだけなので、
/// 壊れていても失うのは「次の巻」の案内だけ)
fn read(file: &Path) -> NextFile {
    let usable = fs::symlink_metadata(file)
        .is_ok_and(|meta| meta.file_type().is_file() && meta.len() <= MAX_FILE_BYTES);
    if !usable {
        return NextFile::default();
    }
    fs::read(file)
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

fn trim_oldest(books: &mut BTreeMap<String, Entry>) {
    if books.len() <= MAX_ENTRIES {
        return;
    }
    let mut by_age: Vec<(String, String)> = books
        .iter()
        .map(|(key, entry)| (entry.written_at.clone(), key.clone()))
        .collect();
    by_age.sort();
    let excess = books.len() - MAX_ENTRIES;
    for (_, key) in by_age.into_iter().take(excess) {
        books.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_the_next_volume_and_forgets_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let book = Path::new("/lib/a/1.epub");
        let link = Link {
            book,
            next: Some((Path::new("/lib/a/2.epub"), "風の旅人 2")),
        };
        record(dir.path(), &[link], "2026-01-01T00:00:00.000Z").unwrap();

        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(json["books"]["/lib/a/1.epub"]["nextPath"], "/lib/a/2.epub");
        assert_eq!(json["books"]["/lib/a/1.epub"]["nextTitle"], "風の旅人 2");

        let link = Link { book, next: None };
        record(dir.path(), &[link], "2026-01-02T00:00:00.000Z").unwrap();
        assert!(read(&dir.path().join(FILE_NAME)).books.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(FILE_NAME))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn records_every_link_of_a_series_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (v1, v2, v3) = (
            Path::new("/lib/a/1.epub"),
            Path::new("/lib/a/2.epub"),
            Path::new("/lib/a/3.epub"),
        );
        // 3 巻が最後の巻だった頃の、3 巻の分
        let old = Link {
            book: v3,
            next: Some((Path::new("/lib/a/gone.epub"), "消えた巻")),
        };
        record(dir.path(), &[old], "2026-01-01T00:00:00.000Z").unwrap();

        let links = [
            Link {
                book: v1,
                next: Some((v2, "2")),
            },
            Link {
                book: v2,
                next: Some((v3, "3")),
            },
            Link {
                book: v3,
                next: None,
            },
        ];
        record(dir.path(), &links, "2026-01-02T00:00:00.000Z").unwrap();

        let books = read(&dir.path().join(FILE_NAME)).books;
        assert_eq!(books.len(), 2);
        assert_eq!(books["/lib/a/1.epub"].next_path, "/lib/a/2.epub");
        assert_eq!(books["/lib/a/2.epub"].next_path, "/lib/a/3.epub");
    }

    #[test]
    fn writes_nothing_for_a_book_without_a_next_volume() {
        let dir = tempfile::tempdir().unwrap();
        let link = Link {
            book: Path::new("/lib/a.epub"),
            next: None,
        };
        record(dir.path(), &[link], "x").unwrap();
        assert!(!dir.path().join(FILE_NAME).exists());
    }

    #[test]
    fn keeps_the_books_opened_most_recently() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..MAX_ENTRIES + 2 {
            let book = format!("/lib/{i:04}.epub");
            let link = Link {
                book: Path::new(&book),
                next: Some((Path::new("/lib/next.epub"), "Next")),
            };
            let now = format!("2026-01-01T00:{:02}:{:02}.000Z", i / 60, i % 60);
            record(dir.path(), &[link], &now).unwrap();
        }
        let books = read(&dir.path().join(FILE_NAME)).books;
        assert_eq!(books.len(), MAX_ENTRIES);
        assert!(!books.contains_key("/lib/0000.epub"));
        assert!(books.contains_key(&format!("/lib/{:04}.epub", MAX_ENTRIES + 1)));
    }
}

/// Hayate Reader と共有する形 (shared-format/)
#[cfg(test)]
mod shared_format_tests {
    use super::*;

    #[test]
    fn writes_the_shared_next_volumes() {
        crate::shared_format::assert_writes::<NextFile>("library-next.json");
    }
}

/// 計算の見本 (shared-format/vectors/) に従う。Hayate Reader の next_volume.rs も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{number, string, vectors};

    #[test]
    fn names_and_limits_are_the_shared_ones() {
        let c = vectors("constants");
        assert_eq!(FILE_NAME, string(&c["files"]["libraryNext"], "libraryNext"));
        assert_eq!(
            MAX_FILE_BYTES,
            number(&c["limits"]["libraryNextBytes"], "libraryNextBytes")
        );
        assert_eq!(
            MAX_TITLE_CHARS as u64,
            number(
                &c["limits"]["libraryNextTitleChars"],
                "libraryNextTitleChars"
            )
        );
    }
}

/// 自分より新しい版のファイル (shared-format/vectors/newer-version.json)
#[cfg(test)]
mod newer_version_tests {
    use super::*;

    #[test]
    fn a_file_from_a_newer_version_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let body = crate::shared_format::newer_file("libraryNext");
        fs::write(&file, &body).unwrap();
        let link = Link {
            book: Path::new("/lib/a/1.epub"),
            next: Some((Path::new("/lib/a/2.epub"), "2")),
        };
        let err = record(dir.path(), &[link], "2026-01-01T00:00:00.000Z").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(fs::read_to_string(&file).unwrap(), body);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        let c = crate::shared_format::vectors("constants");
        assert_eq!(
            u64::from(FORMAT_VERSION),
            crate::shared_format::number(&c["formatVersions"]["libraryNext"], "libraryNext")
        );
    }
}
