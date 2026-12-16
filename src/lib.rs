//! Hayate Library のアプリ本体。
//!
//! ここにあるのは、画面から呼ぶ操作の状態 ([`AppState`]) と起動。操作そのもの (一覧・詳細・
//! スキャン・設定・本を開く) は `queries`・`ingest`・`scanning`・`app_settings`・`opening` に
//! 分けてあり、ここから `crate::list_books` のように出す。画面 (src/ui/ と ui/*.slint) は、
//! これらを別のスレッドで呼び、結果を表示するだけ。ファイルやフォルダの場所を画面から受け取る
//! 操作は、ライブラリの場所の登録 ([`add_library`]) と、OS のダイアログで選んだ同期のフォルダ
//! ([`set_sync_folder`]) だけ。

mod annotation_index;
mod annotations;
mod app_settings;
mod book_files;
mod book_organization;
mod cover_store;
mod covers;
mod creators;
mod db;
mod duplicates;
mod error;
mod export;
mod files;
mod fingerprint;
mod ingest;
mod library;
mod licenses;
mod limits;
mod memory;
mod moved_books;
mod next_volume;
mod opener;
mod opening;
mod organization;
mod private_file;
mod queries;
mod reader_app;
mod reading_history;
mod reading_log;
mod reading_marks;
mod reading_state;
mod remote_reading;
mod scanner;
mod scanning;
mod series;
mod settings;
#[cfg(test)]
mod shared_format;
mod sync;
#[cfg(test)]
mod test_links;
#[cfg(test)]
mod test_support;
mod ui;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::covers::{CoverCache, DiskCache};
use crate::error::UserError;
use crate::scanner::ScanProgress;
use crate::settings::{Library, Settings};

/// アプリの識別子。データフォルダの名前になる (変えると、今までの設定とキャッシュが見えなくなる)
pub(crate) const IDENTIFIER: &str = "com.hayatedayon.hayatelibrary";
/// ライブラリを 1 つも登録していないとき (既定の場所を開いているとき) のキャッシュの id。
/// 最初に登録したライブラリと同じ id なので、登録しても走査し直さずに済む
const FIRST_LIBRARY_ID: &str = "lib-1";

/// ライブラリごとのキャッシュのファイル名
fn db_file_name(id: &str) -> String {
    format!("library-{id}.db")
}

/// ライブラリごとの、縮小した表紙の置き場所
fn thumbnails_dir_name(id: &str) -> String {
    format!("thumbnails-{id}")
}

/// エラーは文言ではなくコードで返し、画面の表示言語で翻訳する
type CommandResult<T> = Result<T, UserError>;

/// 開いているライブラリ。場所・キャッシュの接続・ためた表紙を 1 つにまとめる。
///
/// ライブラリを切り替えるときは、新しいものを作ってから丸ごと差し替える
/// ([`AppState::use_library`])。操作は始めに 1 度だけ [`AppState::library`] で受け取り、
/// 最後までそれを使う。切り替えの途中でも、あるライブラリの場所と別のライブラリの
/// キャッシュを組み合わせることがない
pub(crate) struct OpenLibrary {
    /// ライブラリの場所 (設定に登録したまま。実体はファイルを使う前に確かめる)
    path: PathBuf,
    /// キャッシュの DB のファイル
    db_path: PathBuf,
    /// 画面からの読み取り用の接続。スキャンと読書位置の取り込みは別の接続で書き込むので、
    /// その間も一覧や検索は止まらない (WAL)
    reader: Mutex<rusqlite::Connection>,
    /// 表紙 (cover_store.rs) が表紙の場所を引くための接続。一覧は数十枚の表紙を
    /// 一度に求めるので、上の接続を共にすると、一覧の続きと順番を待ち合うことになる。
    /// WAL なので、読むだけなら並んで読める
    cover_db: Mutex<rusqlite::Connection>,
    /// 読書位置の取り込み ([`ingest_reading_state`]) が使う接続
    ingest_db: Mutex<rusqlite::Connection>,
    /// 一度読んだ表紙。NAS の上のライブラリを何度も読みに行かないように
    pub(crate) covers: CoverCache,
    /// 縮小した表紙の置き場所。設定で切り替える。アプリを開き直しても作り直さずに済む
    pub(crate) thumbnails: DiskCache,
}

impl OpenLibrary {
    /// `id` のライブラリのキャッシュを開く。`root` はライブラリの実体のパス。分かっていれば、
    /// 場所が変わったライブラリの古いキャッシュを捨てる (引けないとき、たとえばつながって
    /// いない NAS では消さない。つなぎ直せば、また使えるため)
    fn open(
        data_dir: &Path,
        id: &str,
        path: PathBuf,
        root: Option<&Path>,
        cache_thumbnails: bool,
    ) -> rusqlite::Result<Self> {
        let db_path = data_dir.join(db_file_name(id));
        let reader = db::open(&db_path)?;
        if let Some(root) = root {
            db::ensure_cache_matches_library(&reader, root)?;
        }
        Ok(OpenLibrary {
            path,
            // 表紙の接続は主キー (id) で 1 冊ずつ引くだけ、取り込みの接続は取り込み時しか使わないので、
            // どちらも小さいキャッシュ (2 MiB) に抑えて常駐メモリを減らす
            cover_db: Mutex::new(db::open_with_cache_kb(&db_path, 2048)?),
            ingest_db: Mutex::new(db::open_with_cache_kb(&db_path, 2048)?),
            reader: Mutex::new(reader),
            db_path,
            covers: CoverCache::default(),
            thumbnails: DiskCache::new(data_dir.join(thumbnails_dir_name(id)), cache_thumbnails),
        })
    }

    /// ライブラリの場所
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    fn reader(&self) -> CommandResult<MutexGuard<'_, rusqlite::Connection>> {
        self.reader.lock().map_err(internal)
    }

    /// 表紙のための接続
    pub(crate) fn cover_db(&self) -> Option<MutexGuard<'_, rusqlite::Connection>> {
        self.cover_db.lock().ok()
    }
}

pub(crate) struct AppState {
    /// アプリのデータフォルダ。ライブラリごとのキャッシュはこの下に作る
    data_dir: PathBuf,
    /// 今のライブラリ。切り替えで丸ごと差し替わる
    library: Mutex<Arc<OpenLibrary>>,
    /// Hayate Reader が読書位置を書く共有ファイル。こちらは読むだけ
    reading_state_file: PathBuf,
    /// Hayate Reader と共有するフォルダ。Reader の場所の登録 (reader_app.rs) と、
    /// Reader がしおり・メモ・マーカーを書くフォルダ (annotations.rs。こちらは読むだけ) もここ
    shared_dir: PathBuf,
    /// 本棚で手で付けた読書状態のファイル。書くのはこのアプリだけ
    reading_marks_file: PathBuf,
    /// 読み終えた本の控え (reading_history.rs)。書くのはこのアプリだけ
    reading_history_file: PathBuf,
    /// 本棚の記録を書き直す間と、共有ファイルを取り込む間に持つ鍵。
    records: Mutex<book_organization::LoadedRecords>,
    settings: Settings,
    status: Arc<Mutex<Status>>,
}

#[derive(Clone, Default)]
pub(crate) struct Status {
    pub(crate) scanning: bool,
    pub(crate) progress: Option<ScanProgress>,
    /// 設定の保存中はスキャンを始めない (途中でキャッシュが消されないように)
    saving_settings: bool,
}

impl AppState {
    /// データフォルダを用意して、前回のライブラリのキャッシュを開く
    fn open(local_data_dir: &Path, home: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        // ローカルデータフォルダ/識別子
        let data_dir = local_data_dir.join(IDENTIFIER);
        private_file::ensure_private_dir(&data_dir)?;
        // 共有フォルダはアプリごとのフォルダの隣 (com.hayatedayon.hayate-shared)。
        // Hayate Reader を入れていなければ、ファイルは無いままになる
        let reading_state_file = reading_state::file_path(local_data_dir);
        let settings = Settings::load(data_dir.join("settings.json"), home);
        // キャッシュはライブラリごとに分けてある。1 つも登録していなければ、
        // 最初のライブラリの置き場所を開いておく
        let library_id = settings
            .current_library()
            .map_or_else(|| FIRST_LIBRARY_ID.to_string(), |library| library.id);
        let (path, _) = settings.current();
        // 前回と違うライブラリのキャッシュが残っていれば消す。
        // ライブラリにアクセスできない (NAS 未接続など) ときは消さない
        let root = std::fs::canonicalize(&path).ok();
        let library = OpenLibrary::open(
            &data_dir,
            &library_id,
            path,
            root.as_deref(),
            settings.cache_thumbnails(),
        )?;
        Ok(AppState {
            library: Mutex::new(Arc::new(library)),
            shared_dir: reading_state::shared_dir(local_data_dir),
            reading_state_file,
            reading_marks_file: reading_marks::file_path(&data_dir),
            reading_history_file: reading_history::file_path(&data_dir),
            records: Mutex::default(),
            data_dir,
            settings,
            status: Arc::new(Mutex::new(Status::default())),
        })
    }

    /// このアプリのデータフォルダ
    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 今のライブラリ。操作の始めに 1 度だけ受け取り、最後までそれを使う
    pub(crate) fn library(&self) -> Arc<OpenLibrary> {
        let library = self
            .library
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(&library)
    }

    fn records(&self) -> MutexGuard<'_, book_organization::LoadedRecords> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// ライブラリを切り替える。キャッシュは id ごとに分かれているので、
    /// 開き直すだけで前に走査した結果をそのまま使える。
    /// `root` は検証で分かっているライブラリの実体のパス。分かっていなければ
    /// ここで引く (つながっていない NAS などでは引けないこともある)
    fn use_library(&self, library: Option<&Library>, root: Option<&Path>) -> CommandResult<()> {
        let id = library.map_or(FIRST_LIBRARY_ID, |library| library.id.as_str());
        let path =
            library.map_or_else(|| self.settings.current().0, |library| library.path.clone());
        let resolved = root
            .map(Path::to_path_buf)
            .or_else(|| std::fs::canonicalize(&path).ok());
        let opened = OpenLibrary::open(
            &self.data_dir,
            id,
            path,
            resolved.as_deref(),
            self.settings.cache_thumbnails(),
        )
        .map_err(internal)?;
        let opened = Arc::new(opened);
        let previous = {
            let mut slot = self
                .library
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::replace(&mut *slot, Arc::clone(&opened))
        };
        // 開いている間に縮小した表紙を残すかを切り替えていたら、その設定にする
        // (set_cache_thumbnails が前のライブラリに当てたかもしれない)
        opened
            .thumbnails
            .set_enabled(self.settings.cache_thumbnails());
        // 前のライブラリの表紙を、同じ ID の本の表紙としてためないように
        cover_store::invalidate();
        // 前のライブラリのキャッシュ (最大 32 MiB の表紙・3 本の SQLite 接続) を手放して OS に返す
        drop(previous);
        memory::release_freed();
        Ok(())
    }

    /// 今の同期の設定 (sync.rs)。同期していなければ None。Hayate Reader の側で変えられても
    /// すぐ分かるよう、覚えておかずに毎回読む (小さなファイル 1 つ)
    fn current_sync(&self) -> Option<sync::Sync> {
        sync::Sync::from_settings(&sync::load_settings(&self.shared_dir))
    }

    fn status(&self) -> CommandResult<MutexGuard<'_, Status>> {
        self.status.lock().map_err(internal)
    }

    /// スキャンの状態 (画面が進み具合を出すために見る)
    pub(crate) fn scan_status(&self) -> Status {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default()
    }
}

/// 詳細 (パスや SQL のエラー) はログにだけ残し、画面には一般的なエラーを返す
fn internal<E: std::fmt::Display>(err: E) -> UserError {
    eprintln!("hayate-library: {err}");
    UserError::new("internal")
}

pub(crate) use annotation_index::{ingest_annotations, search_marks};
pub(crate) use app_settings::{
    add_library, apply_format_priority, get_format_priority, get_licenses, get_settings,
    list_libraries, remove_library, rename_library, set_cache_thumbnails, set_format_priority,
    set_sync_folder, switch_library, sync_folder, SettingsView,
};
pub(crate) use ingest::{ingest_reading_state, set_reading_mark};
pub(crate) use opening::{open_book, reader_app_available, reveal_book};
#[cfg(test)]
pub(crate) use queries::get_marks;
pub(crate) use queries::{
    continue_series, find_book, get_book, get_book_view, get_reading_stats, get_stats, list_books,
    list_books_in, list_filters, list_series_groups_in, readings, BookDetailView, BookReading,
};
pub(crate) use scanning::scan_library;

// --------------------------------------------------
// 起動
// --------------------------------------------------
/// OS ごとのローカルデータフォルダ。アプリのフォルダと、Reader との共有フォルダはこの下。
///
/// 開発版だけは、環境変数 `HAYATE_DEV_DATA_DIR` があればそちらを使う。利用者の設定・
/// キャッシュ・読書位置に触れずにアプリを動かすため。Linux なら XDG_DATA_HOME で足りるが、
/// Windows の既定の場所 (%LOCALAPPDATA%) は環境変数では変わらない。リリース版はこの変数を読まない
fn local_data_dir() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("HAYATE_DEV_DATA_DIR").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    dirs::data_local_dir()
}

/// アプリを起動する。ウィンドウを閉じるまで戻らない
pub fn run() {
    let Some(local_data_dir) = local_data_dir() else {
        eprintln!("hayate-library: データフォルダが見つかりません");
        std::process::exit(1);
    };
    let home = dirs::home_dir().unwrap_or_default();
    if let Err(err) = ui::run(&local_data_dir, home) {
        eprintln!("hayate-library: {err}");
        std::process::exit(1);
    }
}
