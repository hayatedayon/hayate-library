//! ほかの端末の Reader が書いた読書位置の控え。
//!
//! 同期のフォルダの `reader/books/` には、端末ごとに本 1 冊につき 1 つのファイルがある (何千冊
//! にもなる)。読書状態の取り込み (crate::ingest) は、ほかの端末が何か書くたびに、全部の
//! ファイルから読書位置を集め直す。ファイルは 1 冊ぶんのしおり・メモ・マーカーも含み、1 つが
//! 数 KB から数 MB あり、同期のフォルダは遅いディスクや NAS にあることもあるので、毎回すべてを
//! 読むと数秒から数十秒かかる。
//!
//! そこで読んだ読書位置を DB の表 (`sync_reading`) に残し、ファイルごとの印 (更新時刻と大きさ。
//! `Sync::reader_book_files`) が前と同じなら読み直さない (本をまたいだメモ・マーカーの検索の
//! 取り込み (crate::annotation_index) と同じ作り)。DB は作り直せるキャッシュで、正は同期の
//! フォルダの方。集めた結果は、ファイルをすべて読む `Sync::reader_states` と同じ。
//!
//! 読めなかったファイル (壊れている・一時的に読めないなど) も次の取り込みで読み直す。
//!
//! 更新時刻の粒度が粗いファイルシステム (秒単位など) では、読んだ直後に同じ印のまま書き換え
//! られても気づけない。そこで、更新から [`SETTLE_NANOS`] 以内のファイルは印を残さず、次の
//! 取り込みで読み直す (スキャンの `dir_stamp` と同じ考え方)。

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use crate::reading_marks::Limit;
use crate::sync::{BookRead, LatestStates, RemoteState, Sync};

/// 更新からこれだけ経っていないファイルは、読んだ控えに印を残さない (ナノ秒)
const SETTLE_NANOS: u128 = 3_000_000_000;
const META_ROOT: &str = "sync_reading_root";

/// 控えの 1 行。`state` が None なら、読書位置を取り出せなかったファイル
struct Cached {
    stamp: String,
    state: Option<RemoteState>,
}

/// ファイルの印 (`<更新時刻のナノ秒>:<大きさ>`) の更新時刻が、読んだ時点から [`SETTLE_NANOS`]
/// 以内か (未来の時刻も含む)。読めない形なら、安全のため新しいとみなす
fn is_recent(stamp: &str, now_nanos: u128) -> bool {
    stamp
        .split_once(':')
        .and_then(|(nanos, _)| nanos.parse::<u128>().ok())
        .is_none_or(|modified| modified + SETTLE_NANOS > now_nanos)
}

fn load(conn: &Connection) -> rusqlite::Result<HashMap<String, Cached>> {
    let mut stmt = conn.prepare(
        "SELECT source, stamp, fingerprint, progress, finished, last_read_at FROM sync_reading",
    )?;
    let mut rows = stmt.query([])?;
    let mut cached = HashMap::new();
    while let Some(row) = rows.next()? {
        let fingerprint: String = row.get(2)?;
        let state = (!fingerprint.is_empty())
            .then(|| -> rusqlite::Result<RemoteState> {
                Ok(RemoteState {
                    fingerprint,
                    progress: row.get(3)?,
                    finished: row.get(4)?,
                    last_read_at: row.get(5)?,
                })
            })
            .transpose()?;
        cached.insert(
            row.get(0)?,
            Cached {
                stamp: row.get(1)?,
                state,
            },
        );
    }
    Ok(cached)
}

fn root_of(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        [META_ROOT],
        |row| row.get(0),
    )
    .optional()
}

/// ほかの端末の Reader の読書位置。同じ本は、いちばん後に読んだもの (`Sync::reader_states` と
/// 同じ)。印が変わった (新しい・書き換えられた) ファイルだけを読み、消えたファイルの控えは捨てる
pub(crate) fn states(
    conn: &Connection,
    sync: &Sync,
    limit: &Limit,
) -> rusqlite::Result<Vec<RemoteState>> {
    let key = sync.cache_key();
    // 別の同期のフォルダの控えは使わない
    let same_folder = root_of(conn)?.as_deref() == Some(key.as_str());
    let mut cached = if same_folder {
        load(conn)?
    } else {
        HashMap::new()
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    // 端末の名前の順、同じ端末の中は名前の順
    let mut latest = LatestStates::default();
    let mut fresh: Vec<(String, Cached)> = Vec::new();
    for (device, name, stamp) in sync.reader_book_files() {
        let source = format!("{device}:{name}");
        let state = match cached.remove(&source) {
            Some(known) if known.stamp == stamp => known.state,
            _ => {
                let (state, settled) = match sync.read_reader_book(&device, &name) {
                    BookRead::State(state) => (Some(state), true),
                    BookRead::NoState => (None, true),
                    // 一時的に読めなかっただけかもしれないので、次も読み直す
                    BookRead::Unreadable => (None, false),
                };
                // 書かれて間もないファイルも、次も読み直す
                let kept = if !settled || is_recent(&stamp, now) {
                    String::new()
                } else {
                    stamp
                };
                fresh.push((
                    source,
                    Cached {
                        stamp: kept,
                        state: state.clone(),
                    },
                ));
                state
            }
        };
        // 本ごとに 1 つに畳む (全部を持たない)。日時が先すぎるものは使わない (`limit`)。控えには
        // そのまま残すので、時間が追いつけば、ファイルが変わらなくても使われる
        if let Some(state) = state {
            latest.add(state, limit);
        }
    }
    // 控えに残っていて、今は無いファイル
    let gone = cached;
    if same_folder && fresh.is_empty() && gone.is_empty() {
        return Ok(latest.finish());
    }
    let tx = conn.unchecked_transaction()?;
    if !same_folder {
        tx.execute("DELETE FROM sync_reading", [])?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![META_ROOT, key],
        )?;
    }
    if !gone.is_empty() {
        let mut delete = tx.prepare("DELETE FROM sync_reading WHERE source = ?1")?;
        for source in gone.keys() {
            delete.execute([source])?;
        }
    }
    {
        let mut put = tx.prepare(
            "INSERT OR REPLACE INTO sync_reading
             (source, stamp, fingerprint, progress, finished, last_read_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (source, row) in &fresh {
            match &row.state {
                Some(state) => put.execute(params![
                    source,
                    row.stamp,
                    state.fingerprint,
                    state.progress,
                    state.finished,
                    state.last_read_at
                ])?,
                None => put.execute(params![source, row.stamp, "", 0.0, false, ""])?,
            };
        }
    }
    tx.commit()?;
    Ok(latest.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states_now(conn: &Connection, sync: &Sync) -> rusqlite::Result<Vec<RemoteState>> {
        states(conn, sync, &Limit::now())
    }
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    const FP_A: &str = "v1:6:da01564fe7117561";
    const FP_B: &str = "v1:7:da01564fe7117562";

    struct Folder {
        _dir: tempfile::TempDir,
        folder: PathBuf,
        sync: Sync,
        conn: Connection,
    }

    fn folder() -> Folder {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Sync");
        fs::create_dir_all(&folder).unwrap();
        let shared = dir.path().join("shared");
        fs::create_dir_all(&shared).unwrap();
        let settings = crate::sync::set_folder(&shared, Some(&folder)).unwrap();
        let sync = Sync::from_settings(&settings).unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        Folder {
            _dir: dir,
            folder,
            sync,
            conn,
        }
    }

    /// ほかの端末の Reader が書くのと同じ形のファイルを、更新時刻 `age` 秒前で置く
    fn put(folder: &Path, device: &str, fingerprint: &str, body: &str, age: u64) -> PathBuf {
        let dir = folder
            .join("hayate-sync/devices")
            .join(device)
            .join("reader/books");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!(
            "{}.json",
            crate::fingerprint::hash_hex(fingerprint.as_bytes())
        ));
        fs::write(&file, body).unwrap();
        set_age(&file, age);
        file
    }

    fn set_age(file: &Path, age: u64) {
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(age))
            .unwrap();
    }

    fn book(fingerprint: &str, progress: f64, finished: bool, at: &str) -> String {
        format!(
            r#"{{"version":1,"fingerprint":"{fingerprint}","state":{{"progress":{progress},"finished":{finished},"lastReadAt":"{at}"}},"annotations":{{"bookmarks":[]}}}}"#
        )
    }

    const T1: &str = "2026-01-01T00:00:00.000Z";
    const T2: &str = "2026-01-02T00:00:00.000Z";

    fn cached_rows(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM sync_reading", [], |row| row.get(0))
            .unwrap()
    }

    /// 控えを使っても、ファイルをすべて読む `reader_states` と同じ結果になる (同じ本を複数の
    /// 端末が記録していても。日時が同じなら端末の名前の小さい方)
    #[test]
    fn gives_what_reading_every_file_gives() {
        let f = folder();
        put(
            &f.folder,
            "000000000000000a",
            FP_A,
            &book(FP_A, 0.2, false, T1),
            100,
        );
        put(
            &f.folder,
            "000000000000000b",
            FP_A,
            &book(FP_A, 0.9, false, T2),
            100,
        );
        put(
            &f.folder,
            "000000000000000c",
            FP_A,
            &book(FP_A, 0.5, false, T2),
            100,
        );
        put(
            &f.folder,
            "000000000000000a",
            FP_B,
            &book(FP_B, 1.0, true, T1),
            100,
        );
        // 使えないもの (壊れている・読書位置が無い)
        put(
            &f.folder,
            "000000000000000a",
            "v1:8:da01564fe7117563",
            "{broken",
            100,
        );
        put(
            &f.folder,
            "000000000000000b",
            "v1:9:da01564fe7117564",
            r#"{"fingerprint":"v1:9:da01564fe7117564"}"#,
            100,
        );

        let expected = f.sync.reader_states(&Limit::now());
        assert_eq!(expected.len(), 2);
        assert_eq!(states_now(&f.conn, &f.sync).unwrap(), expected);
        // 2 回目 (控えから) も同じ
        assert_eq!(states_now(&f.conn, &f.sync).unwrap(), expected);
        assert_eq!(
            cached_rows(&f.conn),
            6,
            "使えないファイルも、読み直さないよう残す"
        );
    }

    /// 印が同じファイルは読み直さず、変わったファイルだけを読む。消えたファイルの控えは捨てる
    #[test]
    fn reads_only_the_files_whose_stamp_changed() {
        let f = folder();
        let a = put(
            &f.folder,
            "000000000000000a",
            FP_A,
            &book(FP_A, 0.2, false, T1),
            100,
        );
        let b = put(
            &f.folder,
            "000000000000000a",
            FP_B,
            &book(FP_B, 0.4, false, T1),
            100,
        );
        states_now(&f.conn, &f.sync).unwrap();

        // 更新時刻と大きさを変えずに中身だけ書き換えると、読み直さない (控えのまま)
        let modified = fs::metadata(&a).unwrap().modified().unwrap();
        let same_size = book(FP_A, 0.7, false, T1);
        assert_eq!(same_size.len(), fs::read_to_string(&a).unwrap().len());
        fs::write(&a, same_size).unwrap();
        fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let got = states_now(&f.conn, &f.sync).unwrap();
        assert_eq!(
            got.iter().find(|s| s.fingerprint == FP_A).unwrap().progress,
            0.2
        );

        // 大きさが変われば読み直す
        fs::write(&a, book(FP_A, 0.65, false, T2)).unwrap();
        set_age(&a, 100);
        let got = states_now(&f.conn, &f.sync).unwrap();
        assert_eq!(
            got.iter().find(|s| s.fingerprint == FP_A).unwrap().progress,
            0.65
        );
        assert_eq!(
            got.iter().find(|s| s.fingerprint == FP_B).unwrap().progress,
            0.4
        );

        // 消えたファイルは出なくなり、控えからも消える
        fs::remove_file(&b).unwrap();
        let got = states_now(&f.conn, &f.sync).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(cached_rows(&f.conn), 1);
    }

    /// 読めなかったファイル (壊れている・一時的に読めないなど) は、印が同じでも次に読み直す
    #[test]
    fn rereads_a_file_that_could_not_be_read() {
        let f = folder();
        let good = book(FP_A, 0.2, false, T1);
        let a = put(
            &f.folder,
            "000000000000000a",
            FP_A,
            &"x".repeat(good.len()),
            100,
        );
        assert!(states_now(&f.conn, &f.sync).unwrap().is_empty());
        let modified = fs::metadata(&a).unwrap().modified().unwrap();
        fs::write(&a, good).unwrap();
        fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(states_now(&f.conn, &f.sync).unwrap()[0].progress, 0.2);
    }

    /// 書かれて間もないファイルは、更新時刻の粒度が粗い場合に備えて、次も読み直す
    #[test]
    fn rereads_a_file_written_a_moment_ago() {
        let f = folder();
        let a = put(
            &f.folder,
            "000000000000000a",
            FP_A,
            &book(FP_A, 0.2, false, T1),
            0,
        );
        assert_eq!(states_now(&f.conn, &f.sync).unwrap()[0].progress, 0.2);
        let stamp = |conn: &Connection| -> String {
            conn.query_row("SELECT stamp FROM sync_reading", [], |row| row.get(0))
                .unwrap()
        };
        assert_eq!(stamp(&f.conn), "", "印を残さない");

        // 更新時刻も大きさも同じままの書き換えも拾う
        let meta = fs::metadata(&a).unwrap();
        let modified = meta.modified().unwrap();
        fs::write(&a, book(FP_A, 0.7, false, T1)).unwrap();
        fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(states_now(&f.conn, &f.sync).unwrap()[0].progress, 0.7);

        // 時間が経てば、印を残す
        set_age(&a, 100);
        states_now(&f.conn, &f.sync).unwrap();
        assert_ne!(stamp(&f.conn), "");
    }

    /// 同期のフォルダを替えたら、前のフォルダの控えは使わない
    #[test]
    fn a_cache_from_another_folder_is_not_used() {
        let f = folder();
        let a = put(
            &f.folder,
            "000000000000000a",
            FP_A,
            &book(FP_A, 0.2, false, T1),
            100,
        );
        states_now(&f.conn, &f.sync).unwrap();

        // 別のフォルダに、同じ名前・同じ更新時刻・同じ大きさで、中身の違うファイルがある
        let other = f.folder.with_file_name("Other");
        let moved = put(
            &other,
            "000000000000000a",
            FP_A,
            &book(FP_A, 0.7, false, T1),
            100,
        );
        fs::set_permissions(&moved, fs::metadata(&a).unwrap().permissions()).unwrap();
        let same_time = fs::metadata(&a).unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(&moved)
            .unwrap()
            .set_modified(same_time)
            .unwrap();
        let shared = f.folder.with_file_name("shared");
        let settings = crate::sync::set_folder(&shared, Some(&other)).unwrap();
        let sync = Sync::from_settings(&settings).unwrap();
        assert_eq!(states_now(&f.conn, &sync).unwrap()[0].progress, 0.7);
        assert_eq!(cached_rows(&f.conn), 1);
    }
}
