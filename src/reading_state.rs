//! Hayate Reader が残した読書位置を読む。
//!
//! 位置を書くのは Reader だけで、こちらは読むだけ。同じファイルを 2 つのアプリが
//! 書き合うと、どちらが勝つかを決める話が必要になるので、そうしていない。
//! 形式は Reader 側の `src-tauri/src/reading_state.rs` と共有していて、
//! フィールド名を変えるときは両方のアプリを直すことになる。
//!
//! 置き場所は、どちらのアプリのデータフォルダでもない共有のフォルダ。
//!
//!   Linux    $XDG_DATA_HOME/com.hayatedayon.hayate-shared/reading-state.json
//!   macOS    ~/Library/Application Support/com.hayatedayon.hayate-shared/...
//!   Windows  %LOCALAPPDATA%\com.hayatedayon.hayate-shared\...
//!
//! ファイルは「あれば使う」程度のもの。Reader を入れていなければ無いし、壊れて
//! いることもある。読めないものは「記録なし」として扱い、本棚の表示は止めない。
//!
//! しおり・メモ・マーカーは、Reader は別のファイルに書く (crate::annotations)。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::private_file::{self, clamp_fraction};

/// 共有フォルダの名前 (Reader 側の SHARED_DIR と同じ)
const SHARED_DIR: &str = "com.hayatedayon.hayate-shared";
const FILE_NAME: &str = "reading-state.json";
/// Reader が書くこのファイルの版 (Reader 側の FORMAT_VERSION)。これより新しい版のファイルは、
/// 形が変わっているかもしれないので、読まない (無いのと同じ)
const READER_FORMAT_VERSION: u32 = 2;
/// これより大きいものは壊れているとみなして読まない。Reader 側の MAX_FILE_BYTES と
/// 同じ値にそろえる (本の数には上限を設けず、書いてあるものはすべて取り込む)
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// 1 冊分の読書状態。表示に使う値だけを取り出す
#[derive(Debug, PartialEq)]
pub struct Entry {
    /// この状態を結びつける EPUB のパス。Reader が記録した見出し (シンボリック
    /// リンクを解決したもの) と、Reader に渡された元のパスの両方を持つ。
    /// 本棚の epub_path はどちらの書き方にもなりうるので、両方で照合する
    pub paths: Vec<String>,
    /// 本のファイルの指紋 (crate::fingerprint)。本が移動したときに、今の場所の本を
    /// 探すのに使う (crate::moved_books)。Reader が指紋を作れなかった本や、手で付けた状態では空のことがある
    pub fingerprint: String,
    /// 0〜1。表示用で、Reader がページ数を見積もったまま止めた値も含む
    pub progress: f64,
    pub finished: bool,
    /// RFC 3339。並べ替えに使うだけなので、文字列のまま持つ
    pub last_read_at: String,
}

/// 読み込んだ結果。取り込み直すかどうかは、ファイルの更新時刻 (`mtime_ms`) で別に決める
#[derive(Debug, Default)]
pub struct Snapshot {
    pub entries: Vec<Entry>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct StateFile {
    books: BTreeMap<String, BookState>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct BookState {
    path: String,
    fingerprint: String,
    progress: f64,
    finished: bool,
    last_read_at: String,
}

/// 共有フォルダの場所。`local_data_dir` は OS ごとのローカルデータフォルダ
pub fn shared_dir(local_data_dir: &Path) -> PathBuf {
    local_data_dir.join(SHARED_DIR)
}

/// 共有ファイルの場所
pub fn file_path(local_data_dir: &Path) -> PathBuf {
    shared_dir(local_data_dir).join(FILE_NAME)
}

/// ファイルの更新時刻だけを見る。取り込み直す必要があるかの判断に使う
pub fn mtime_ms(file: &Path) -> i64 {
    fs::symlink_metadata(file)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 共有ファイルを読む。無い・壊れている・大きすぎる場合は空として返す
pub fn load(file: &Path) -> Snapshot {
    let Some(parsed) =
        private_file::read_versioned::<StateFile>(file, MAX_FILE_BYTES, READER_FORMAT_VERSION)
    else {
        return Snapshot::default();
    };
    let entries = parsed
        .books
        .into_iter()
        .filter_map(|(key, state)| {
            // 同じ本を指す 2 通りの書き方をまとめる
            let mut paths = Vec::with_capacity(2);
            for path in [key, state.path] {
                if !path.is_empty() && !paths.contains(&path) {
                    paths.push(path);
                }
            }
            if paths.is_empty() {
                return None;
            }
            Some(Entry {
                paths,
                fingerprint: valid_fingerprint(state.fingerprint),
                progress: clamp_fraction(state.progress),
                finished: state.finished,
                last_read_at: state.last_read_at,
            })
        })
        .collect();

    Snapshot { entries }
}

/// 指紋の形をしていなければ空にする (比べる前に捨てる)
pub fn valid_fingerprint(value: String) -> String {
    if crate::fingerprint::is_valid(&value) {
        value
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, json: &str) -> PathBuf {
        let file = dir.join(FILE_NAME);
        fs::write(&file, json).unwrap();
        file
    }

    #[test]
    fn reads_a_position() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(
            dir.path(),
            r#"{"version":1,"books":{"/books/a.epub":{"path":"/books/a.epub",
               "progress":0.25,"finished":false,"lastReadAt":"2026-01-01T00:00:00Z"}}}"#,
        );

        let snapshot = load(&file);
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].paths, ["/books/a.epub"]);
        assert_eq!(snapshot.entries[0].progress, 0.25);
        assert!(mtime_ms(&file) > 0);
    }

    #[test]
    fn keeps_both_the_key_and_the_recorded_path() {
        let dir = tempfile::tempdir().unwrap();
        // 見出しはシンボリックリンクを解決したパス、path は Reader に渡されたパス
        let file = write(
            dir.path(),
            r#"{"books":{"/real/a.epub":{"path":"/link/a.epub","progress":0.5,
               "finished":true,"lastReadAt":"2026-01-01T00:00:00Z"}}}"#,
        );

        let entry = &load(&file).entries[0];
        assert_eq!(entry.paths, ["/real/a.epub", "/link/a.epub"]);
        assert!(entry.finished);
    }

    #[test]
    fn a_missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = load(&dir.path().join(FILE_NAME));
        assert!(snapshot.entries.is_empty());
        assert_eq!(mtime_ms(&dir.path().join(FILE_NAME)), 0);
    }

    #[test]
    fn a_corrupt_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "{ではない");
        assert!(load(&file).entries.is_empty());
    }

    #[test]
    fn progress_outside_the_range_is_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(
            dir.path(),
            r#"{"books":{"/books/a.epub":{"path":"/books/a.epub","progress":9.0},
               "/books/b.epub":{"path":"/books/b.epub","progress":-1.0}}}"#,
        );

        let entries = load(&file).entries;
        assert_eq!(entries[0].progress, 1.0);
        assert_eq!(entries[1].progress, 0.0);
    }

    #[test]
    fn every_book_is_read_however_many_there_are() {
        let dir = tempfile::tempdir().unwrap();
        let books: Vec<String> = (0..2000)
            .map(|i| format!(r#""/books/{i:04}.epub":{{"path":"/books/{i:04}.epub"}}"#))
            .collect();
        let file = write(
            dir.path(),
            &format!(r#"{{"books":{{{}}}}}"#, books.join(",")),
        );
        assert_eq!(load(&file).entries.len(), 2000);
    }

    #[test]
    fn an_entry_without_a_path_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), r#"{"books":{"":{"path":"","progress":0.5}}}"#);
        assert!(load(&file).entries.is_empty());
    }
}

/// Hayate Reader と共有する形 (shared-format/)
#[cfg(test)]
mod shared_format_tests {
    use super::*;

    #[test]
    fn reads_the_reading_state_the_reader_writes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        fs::write(&file, crate::shared_format::text("reading-state.json")).unwrap();
        let snapshot = load(&file);
        assert_eq!(
            snapshot.entries,
            vec![Entry {
                paths: vec!["/home/user/Books/Natsume/Neko.epub".into()],
                fingerprint: "v1:6:da01564fe7117561".into(),
                progress: 0.4,
                finished: false,
                last_read_at: "2026-01-02T03:04:05.678Z".into(),
            }]
        );
    }

    /// Reader が書く `authors` (表示用の著者の一覧) は、Library は使わない (本の著者は自分で
    /// 走査した書誌から出す)。見本の `authors` があっても、無くても、形が違っても、読み込みを
    /// 落とさず、使う値は同じ
    #[test]
    fn the_authors_a_reader_writes_do_not_change_what_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let sample = crate::shared_format::text("reading-state.json");
        assert!(sample.contains(r#""authors""#));
        fs::write(&file, &sample).unwrap();
        let expected = load(&file).entries;
        assert_eq!(expected.len(), 1);

        let mut json: serde_json::Value = serde_json::from_str(&sample).unwrap();
        let book = &mut json["books"]["/home/user/Books/Natsume/Neko.epub"];
        book.as_object_mut().unwrap().remove("authors");
        fs::write(&file, json.to_string()).unwrap();
        assert_eq!(load(&file).entries, expected);

        json["books"]["/home/user/Books/Natsume/Neko.epub"]["authors"] = "not a list".into();
        fs::write(&file, json.to_string()).unwrap();
        assert_eq!(load(&file).entries, expected);
    }
}

/// 計算の見本 (shared-format/vectors/) に従う。Hayate Reader の reading_state.rs も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{number, string, vectors};

    #[test]
    fn names_and_limits_are_the_shared_ones() {
        let c = vectors("constants");
        assert_eq!(SHARED_DIR, string(&c["sharedDir"], "sharedDir"));
        assert_eq!(
            FILE_NAME,
            string(&c["files"]["readingState"], "readingState")
        );
        assert_eq!(
            MAX_FILE_BYTES,
            number(
                &c["limits"]["readingStateFileBytes"],
                "readingStateFileBytes"
            )
        );
    }
}

/// 自分より新しい版のファイル (shared-format/vectors/newer-version.json)
#[cfg(test)]
mod newer_version_tests {
    use super::*;

    #[test]
    fn a_reading_state_from_a_newer_reader_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let body = crate::shared_format::newer_file("readingState");
        fs::write(&file, &body).unwrap();
        assert!(load(&file).entries.is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), body);

        // 同じ内容でも、今の版なら読める
        fs::write(
            &file,
            r#"{"version":2,"books":{"/a.epub":{"path":"/a.epub","progress":0.5}}}"#,
        )
        .unwrap();
        assert_eq!(load(&file).entries.len(), 1);
        let c = crate::shared_format::vectors("constants");
        assert_eq!(
            u64::from(READER_FORMAT_VERSION),
            crate::shared_format::number(&c["formatVersions"]["readingState"], "readingState")
        );
    }
}
