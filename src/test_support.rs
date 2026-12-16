//! 画面から呼ぶ操作 (`ingest`・`queries`・`scanning`・`app_settings`・`opening`) のテストが
//! 共有する、一時フォルダに作ったライブラリの準備。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::library::{self, QueryParams};
use crate::scanner::ScanProgress;
use crate::{
    add_library, fingerprint, get_book, list_books, reading_state, scan_library, AppState,
};

/// ZIP の見出し。本の中身は読まないが、開く前の確認は ZIP かを見る
pub(crate) const ZIP: &[u8] = &[0x50, 0x4b, 0x03, 0x04, 0x14, 0, 0, 0];

pub(crate) struct Env {
    _dir: tempfile::TempDir,
    /// OS のローカルデータフォルダに当たるところ
    pub(crate) local: PathBuf,
    pub(crate) home: PathBuf,
    pub(crate) state: Arc<AppState>,
}

impl Env {
    /// 空のデータフォルダで起動したところ (ライブラリは未登録)
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local");
        let home = dir.path().join("home");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(&home).unwrap();
        let state = Arc::new(AppState::open(&local, home.clone()).unwrap());
        Env {
            _dir: dir,
            local,
            home,
            state,
        }
    }

    /// ホームの下にライブラリのフォルダを作る
    pub(crate) fn library(&self, name: &str) -> PathBuf {
        let root = self.home.join(name);
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// 共有フォルダ (端末ごとの設定のところ)
    pub(crate) fn shared_dir(&self) -> PathBuf {
        reading_state::shared_dir(&self.local)
    }

    /// 登録して走査したところ
    pub(crate) fn add_and_scan(&self, root: &Path) -> ScanProgress {
        add_library(&self.state, root.to_str().unwrap()).unwrap();
        scan_library(&self.state).unwrap()
    }

    /// 登録済みのライブラリを、もう一度走査する
    pub(crate) fn rescan(&self) -> ScanProgress {
        scan_library(&self.state).unwrap()
    }

    pub(crate) fn titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = list_books(&self.state, QueryParams::default())
            .unwrap()
            .books
            .into_iter()
            .map(|book| book.title)
            .collect();
        titles.sort();
        titles
    }

    pub(crate) fn id(&self, title: &str) -> i64 {
        list_books(&self.state, QueryParams::default())
            .unwrap()
            .books
            .into_iter()
            .find(|book| book.title == title)
            .unwrap_or_else(|| panic!("{title} is not listed"))
            .id
    }

    /// 本棚が覚えている本のファイルの場所 (Reader が記録するのもこの場所)
    pub(crate) fn epub(&self, title: &str) -> String {
        // 一覧を引くのも同じ接続なので、id を先に引いてから借りる
        let id = self.id(title);
        let library = self.state.library();
        let conn = library.reader().unwrap();
        library::epub_path(&conn, id).unwrap().unwrap()
    }

    pub(crate) fn reading(&self, title: &str) -> Option<library::Reading> {
        get_book(&self.state, self.id(title))
            .unwrap()
            .summary
            .reading
    }

    /// Hayate Reader が読書位置を書いたところ。`books` は (題名, 進み具合, 読了)。
    /// Reader と同じく、本のファイルの指紋を添える
    pub(crate) fn write_reader_state(&self, books: &[(&str, f64, bool)]) {
        let entries: serde_json::Map<String, serde_json::Value> = books
            .iter()
            .map(|(title, progress, finished)| {
                let path = self.epub(title);
                let entry = serde_json::json!({
                    "path": path,
                    "fingerprint": fingerprint::of_file(Path::new(&path)).unwrap(),
                    "progress": progress,
                    "finished": finished,
                    "lastReadAt": "2026-09-01T00:00:00.000Z",
                });
                (path, entry)
            })
            .collect();
        let file = reading_state::file_path(&self.local);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let json = serde_json::json!({ "version": 1, "books": entries });
        fs::write(&file, json.to_string()).unwrap();
        // 取り込み直すかは更新時刻で決まる。同じミリ秒に 2 度書いても取り込み直すように
        bump_mtime(&file);
    }
}

/// 更新時刻を少し進める (ファイルシステムの時刻の細かさに左右されないように)。
/// 取り込みは更新時刻 (ms) の変化だけを見る。書く間隔が 1ms より短いと `now + 2s` が同じ値になり、
/// 変わっていないと見なされるので、前に付けた時刻より必ず後にする
pub(crate) fn bump_mtime(file: &Path) {
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    static LAST_MS: Mutex<u64> = Mutex::new(0);
    let now_ms = (SystemTime::now() + Duration::from_secs(2))
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut last = LAST_MS.lock().unwrap_or_else(|e| e.into_inner());
    let ms = now_ms.max(*last + 1);
    *last = ms;
    fs::File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_millis(ms))
        .unwrap();
}

pub(crate) fn opf(title: &str, series: Option<(&str, f64)>) -> String {
    let series = series
        .map(|(name, index)| {
            format!(
                r#"<meta name="calibre:series" content="{name}"/>
    <meta name="calibre:series_index" content="{index}"/>"#
            )
        })
        .unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>{title}</dc:title>
    <dc:creator opf:role="aut">Test Author</dc:creator>
    {series}
  </metadata>
</package>"#
    )
}

/// OPF の本のフォルダを作る。本のファイルの中身は題名ごとに変える (指紋が同じにならないように)
pub(crate) fn add_book(root: &Path, title: &str, series: Option<(&str, f64)>) -> PathBuf {
    let dir = root.join("Test Author").join(title);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("metadata.opf"), opf(title, series)).unwrap();
    let epub = dir.join("book.epub");
    fs::write(&epub, [ZIP, title.as_bytes()].concat()).unwrap();
    epub
}

/// テストが `books` に直接足した行を、走査と同じ道 (`book_files::sync_files`) で `book_files` にも入れる
pub(crate) fn register_files(conn: &rusqlite::Connection) {
    let books: Vec<(i64, String, String, i64, i64)> = conn
        .prepare("SELECT id, epub_path, format, file_size, epub_mtime FROM books")
        .unwrap()
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for (id, path, format, file_size, mtime) in books {
        crate::book_files::sync_files(
            conn,
            id,
            &[crate::book_files::Found {
                path,
                format,
                file_size,
                mtime,
            }],
            &crate::book_files::Priority::default(),
        )
        .unwrap();
    }
}
