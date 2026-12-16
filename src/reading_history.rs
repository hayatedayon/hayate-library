//! 読み終えた本の控え。
//!
//! Hayate Reader の読書位置の共有ファイル (crate::reading_state) は、本の数に上限は
//! 無いものの、ファイルが大きさの上限を超えるときは読んだのがいちばん古い本から記録を
//! 落とす。Reader の「最近開いた本」から消した本の記録も消える。本棚はそのファイルを
//! 正として取り込むので、そのままでは昔読み終えた本の「読了」がいつの間にか消える。
//!
//! そこで、取り込んだ記録で読み終えていた本を、このアプリのデータフォルダの別の
//! ファイルに控えておく。共有ファイルからその本の記録が消えても、控えがあれば
//! 読了として扱う (`apply`)。共有ファイルに記録がある本は、そちらをそのまま使う。
//!
//! 書くのはこのアプリだけで、共有ファイルには書かない (crate::reading_state の決まり)。
//! 手で付けた状態 (crate::reading_marks) は、控えを重ねた後にさらに重ねるので、
//! 控えのある本も「未読」に戻せる。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::moved_books::Fingerprinted;
use crate::private_file;
use crate::reading_state::{Entry, Snapshot};

/// reading-history.json の版。形を変えたら (欄を足すだけでも) 上げる。これより新しい版のファイルは、
/// このビルドは読まず、書き直さない (crate::private_file)
const FORMAT_VERSION: u32 = 1;
const FILE_NAME: &str = "reading-history.json";
/// これより大きいものは壊れているとみなして読まない。1 冊の控えは数百バイトなので、
/// 数十万冊分になる。本の数には上限を設けず、控えを捨てることはしない。この大きさを
/// 超える保存は書かない (書くと次に読めず、控えがすべて消えるので)
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// 本のパスとして受け付ける長さの上限
const MAX_PATH_BYTES: usize = 4096;

/// 読み終えた 1 冊の控え
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Finished {
    /// Reader が最後にその本を読んだ日時 (RFC 3339)。並べ替えと、手で付けた状態との
    /// 前後の比較に使う
    pub last_read_at: String,
    /// 本のファイルの指紋 (crate::fingerprint)。本が移動したときに、今の場所の本を探す
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
}

impl Finished {
    /// 同じ本の控えが複数のファイルにあるときの、新しさの順。日時、同じなら指紋の大きい控え。
    /// 大きいほうが採られる (端末の優先には依らない。印の順 `Mark::order_key` と同じ考え)
    pub fn order_key(&self) -> (String, String) {
        (self.last_read_at.clone(), self.fingerprint.clone())
    }
}

impl Fingerprinted for Finished {
    fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    fn set_fingerprint(&mut self, fingerprint: String) {
        self.fingerprint = fingerprint;
    }
}

/// EPUB のパス → 読み終えた控え。Reader が記録したパスを、書き方ごとにすべて持つ
pub type History = BTreeMap<String, Finished>;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct StoredHistory {
    version: u32,
    books: History,
}

/// ファイルの場所。`data_dir` はこのアプリのデータフォルダ
pub fn file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// 控えを、表示のために読む。無い・壊れている・大きすぎる・読めない場合は空として返す
pub fn load(file: &Path) -> History {
    private_file::read_versioned::<StoredHistory>(file, MAX_FILE_BYTES, FORMAT_VERSION)
        .map(|stored| stored.books)
        .unwrap_or_default()
}

/// 書き直すために読む。今読めなければエラー (空として上書きし、控えをすべて失わない
/// ように)。壊れていれば脇へ移して空から始める (crate::private_file)
pub fn load_for_update(file: &Path) -> std::io::Result<History> {
    private_file::read_versioned_for_update::<StoredHistory>(file, MAX_FILE_BYTES, FORMAT_VERSION)
        .map(|stored| stored.books)
}

/// Reader の記録で読み終えている本を控えに足す。変わったときだけ true を返す
pub fn record(history: &mut History, snapshot: &Snapshot) -> bool {
    let mut changed = false;
    for entry in snapshot.entries.iter().filter(|entry| entry.finished) {
        for path in &entry.paths {
            if path.is_empty() || path.len() > MAX_PATH_BYTES {
                continue;
            }
            // Reader の記録に指紋が無くても (Reader が本を読めなかったとき)、控えに付いていたものは残す
            let fingerprint = if entry.fingerprint.is_empty() {
                history
                    .get(path)
                    .map(|known| known.fingerprint.clone())
                    .unwrap_or_default()
            } else {
                entry.fingerprint.clone()
            };
            let finished = Finished {
                last_read_at: entry.last_read_at.clone(),
                fingerprint,
            };
            if history.get(path) != Some(&finished) {
                history.insert(path.clone(), finished);
                changed = true;
            }
        }
    }
    changed
}

#[derive(Serialize)]
struct StoredHistoryRef<'a> {
    version: u32,
    books: &'a History,
}

/// 控えを書き出す
pub fn save(file: &Path, history: &History) -> std::io::Result<()> {
    private_file::write_json_within(
        file,
        &StoredHistoryRef {
            version: FORMAT_VERSION,
            books: history,
        },
        MAX_FILE_BYTES,
    )
}

/// 共有ファイルから記録が消えた本を、控えから読了として戻す。
/// 共有ファイルに記録が残っている本には触らない (読み直している途中かもしれないので)
pub fn apply(snapshot: &mut Snapshot, history: &History) {
    // 本が何万冊あっても、控えごとに記録を端から探さずに済むように
    let recorded: HashSet<&str> = snapshot
        .entries
        .iter()
        .flat_map(|entry| entry.paths.iter().map(String::as_str))
        .collect();
    let missing: Vec<(&String, &Finished)> = history
        .iter()
        .filter(|(path, _)| !recorded.contains(path.as_str()))
        .collect();
    drop(recorded);
    snapshot.entries.reserve(missing.len());
    for (path, finished) in missing {
        snapshot.entries.push(Entry {
            paths: vec![path.clone()],
            fingerprint: finished.fingerprint.clone(),
            progress: 1.0,
            finished: true,
            last_read_at: finished.last_read_at.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn entry(paths: &[&str], finished: bool, at: &str) -> Entry {
        Entry {
            paths: paths.iter().map(|path| path.to_string()).collect(),
            fingerprint: String::new(),
            progress: if finished { 1.0 } else { 0.3 },
            finished,
            last_read_at: at.to_string(),
        }
    }

    const EARLY: &str = "2025-01-01T00:00:00.000Z";
    const LATE: &str = "2026-01-01T00:00:00.000Z";

    #[test]
    fn keeps_a_finished_book_after_the_reader_forgets_it() {
        let mut history = History::new();
        let read = Snapshot {
            entries: vec![
                entry(&["/real/a.epub", "/link/a.epub"], true, EARLY),
                entry(&["/b/reading.epub"], false, LATE),
            ],
        };
        assert!(record(&mut history, &read));
        // 読みかけの本は控えない
        assert_eq!(history.len(), 2);
        // 同じ記録をもう一度取り込んでも変わらない
        assert!(!record(&mut history, &read));

        // Reader がこの本の記録を落とした
        let mut later = Snapshot {
            entries: vec![entry(&["/b/reading.epub"], false, LATE)],
        };
        apply(&mut later, &history);
        let restored: Vec<_> = later
            .entries
            .iter()
            .filter(|entry| entry.finished)
            .collect();
        assert_eq!(
            restored.len(),
            2,
            "記録されていた 2 通りのパスのどちらでも引ける"
        );
        assert!(restored.iter().all(|entry| entry.last_read_at == EARLY));
    }

    #[test]
    fn the_readers_own_record_wins_while_it_is_there() {
        let mut history = History::new();
        record(
            &mut history,
            &Snapshot {
                entries: vec![entry(&["/b/a.epub"], true, EARLY)],
            },
        );
        let mut snapshot = Snapshot {
            entries: vec![entry(&["/b/a.epub"], false, LATE)],
        };
        apply(&mut snapshot, &history);
        assert_eq!(snapshot.entries, [entry(&["/b/a.epub"], false, LATE)]);
    }

    #[test]
    fn a_mark_set_by_hand_afterwards_still_wins() {
        use crate::reading_marks::{self, Mark, Marks, Status};

        let mut history = History::new();
        record(
            &mut history,
            &Snapshot {
                entries: vec![entry(&["/b/a.epub"], true, EARLY)],
            },
        );
        let mut snapshot = Snapshot::default();
        apply(&mut snapshot, &history);
        let marks: Marks = [(
            "/b/a.epub".to_string(),
            Mark {
                status: Some(Status::Unread),
                set_at: LATE.to_string(),
                fingerprint: String::new(),
            },
        )]
        .into();
        reading_marks::apply(&mut snapshot, &marks);
        assert!(snapshot.entries.is_empty());
    }

    #[test]
    fn saves_privately_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        let mut history = History::new();
        record(
            &mut history,
            &Snapshot {
                entries: vec![entry(&["/b/a.epub"], true, EARLY)],
            },
        );
        save(&file, &history).unwrap();
        assert_eq!(load(&file), history);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn a_missing_or_corrupt_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        assert!(load(&file).is_empty());
        fs::write(&file, "{ではない").unwrap();
        assert!(load(&file).is_empty());
    }

    #[test]
    fn every_finished_book_is_kept_however_many_there_are() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        let finished: Vec<Entry> = (0..30_000)
            .map(|i| entry(&[&format!("/b/{i:05}.epub")], true, EARLY))
            .collect();
        let mut history = History::new();
        assert!(record(&mut history, &Snapshot { entries: finished }));
        save(&file, &history).unwrap();
        assert_eq!(load(&file).len(), 30_000);

        let mut snapshot = Snapshot::default();
        apply(&mut snapshot, &history);
        assert_eq!(snapshot.entries.len(), 30_000);
    }

    #[test]
    fn a_history_too_large_to_read_back_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        let small = History::from([(
            "/b/a.epub".to_string(),
            Finished {
                last_read_at: EARLY.to_string(),
                fingerprint: String::new(),
            },
        )]);
        save(&file, &small).unwrap();

        let huge = StoredHistory {
            version: 1,
            books: small.clone(),
        };
        assert!(private_file::write_json_within(&file, &huge, 10).is_err());
        // 書かなかったので、前の控えがそのまま読める
        assert_eq!(load(&file), small);
    }
}

/// 自分より新しい版のファイルは、読まず、書き直さない
#[cfg(test)]
mod newer_version_tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_file_from_a_newer_version_is_not_read_or_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let body = r#"{"version":99,"books":"a new shape","futureField":1}"#;
        fs::write(&file, body).unwrap();
        assert!(load(&file).is_empty());
        let err = load_for_update(&file).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(fs::read_to_string(&file).unwrap(), body);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
