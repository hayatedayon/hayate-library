//! 端末間の同期。仕組みとファイルの形は Hayate Reader の `src-tauri/src/sync.rs` と同じ。
//!
//! サーバーは使わない。利用者が選んだフォルダ (ファイル同期サービスや NAS の共有など、
//! 別の仕組みがすでに端末の間で同じに保っているもの) に、端末ごとの
//! フォルダを作る。
//!
//! ```text
//! <フォルダ>/hayate-sync/devices/<端末 ID>/reader/books/<指紋の FNV-1a 64>.json   Reader が書く
//! <フォルダ>/hayate-sync/devices/<端末 ID>/library/marks.json                  このアプリが書く
//! ```
//!
//! どの端末も自分のフォルダにだけ書き、ほかの端末のフォルダは読むだけ。同じファイルを
//! 2 台が書くことが無いので、同期の仕組みが片方を捨てることも無い。記録を合わせるのは
//! こちらの仕事で、どの順で合わせても同じ結果になる規則を使う (後からした方を採る。読書位置は、
//! 最後に読んだ日時が同じなら、本の中で進んでいる方を採る)。
//!
//! 本は指紋 (crate::fingerprint) で知る。本のパスは端末ごとに違うので、どの端末のものも
//! フォルダには書かず、フォルダから読んだものをパスとして使うこともしない。今の本棚の
//! どの本かは、指紋で本棚から探す (crate::moved_books::Shelf::find)。
//!
//! ほかの端末から取り込むもの:
//! - Reader の読書位置 (進み具合・読了・最後に読んだ日時)。本棚の読書状態に重ねる
//! - Reader のしおり・メモ・マーカー。本の詳細に並べる
//! - 本棚で手で付けた状態と読了の控え。このアプリの記録 (crate::reading_marks・
//!   crate::reading_history) に合わせる
//!
//! 設定 (`sync.json`) は Reader との共有フォルダにあり、Reader と同じものを使う。共有フォルダの
//! ほかのファイルと違い、どちらのアプリも書く (利用者が設定を変えたときだけ)。
//!
//! ほかの端末が書いたものは、手で書き換えられたファイルと同じに扱う。大きさに上限を
//! 設け、シンボリックリンクは辿らず、値はすべて範囲を抑えてから使う。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::annotations::BookAnnotations;
use crate::book_organization::{Records, Synced, SyncedForWrite};
use crate::fingerprint;
use crate::private_file::{self, clamp_chars, clamp_fraction};
use crate::reading_history::{Finished, History};
use crate::reading_marks::{Limit, Mark, Marks, Status};
use crate::reading_state::{Entry, Snapshot};

/// 設定のファイル (Reader との共有フォルダ)。Reader 側の SETTINGS_FILE と同じ
const SETTINGS_FILE: &str = "sync.json";
/// 選ばれたフォルダの中に作るフォルダ。以下の名前はどれも Reader 側と同じ
const SYNC_DIR: &str = "hayate-sync";
const DEVICES_DIR: &str = "devices";
const READER_DIR: &str = "reader";
const BOOKS_DIR: &str = "books";
/// 端末のフォルダの中の、このアプリの分
const LIBRARY_DIR: &str = "library";
const MARKS_FILE: &str = "marks.json";
const MAX_SETTINGS_BYTES: u64 = 64 * 1024;
/// Reader の 1 冊の記録を読む大きさの上限。Reader 側の MAX_BOOK_BYTES と同じ
const MAX_BOOK_BYTES: u64 = 65 * 1024 * 1024;
/// このアプリの記録の大きさの上限。1 冊分は百バイトほどなので、何十万冊にもなる
const MAX_MARKS_BYTES: u64 = 64 * 1024 * 1024;
/// 受け付けるフォルダの長さ (バイト)
const MAX_FOLDER_BYTES: usize = 4096;
/// 読むほかの端末の数。Reader 側の MAX_DEVICES と同じ
const MAX_DEVICES: usize = 64;
/// 形を変えたら (欄を足すだけでも) 上げる。これより新しい版のファイルは、このビルドは読まず、
/// 書き直さない (crate::private_file)。ほかの端末の記録も同じで、新しい版のものは取り込まない
const FORMAT_VERSION: u32 = 1;
const LIBRARY_FORMAT_VERSION: u32 = 2;
/// 1 冊について、ほかの端末のフォルダから読む記録 (しおり・メモ・マーカー) の大きさの合計の上限。
/// 端末ごとの上限 (`MAX_BOOK_BYTES`) の 2 つ分。1 冊の記録は、数百件の印を付けた本でも 1 MiB に
/// 届かず、端末の数の上限 (`MAX_DEVICES`) の 64 台がどれも 1 MiB なら 64 MiB で、これに収まる。
/// 超えたら、残りの端末は今回は読まない。Hayate Reader の `MAX_OTHERS_TOTAL_BYTES` と同じ値
/// (`shared-format/vectors/constants.json` の `limits.syncBooksTotalBytes`)
pub const MAX_OTHERS_TOTAL_BYTES: u64 = 128 * 1024 * 1024;
/// ほかの端末の、このアプリの記録 (`marks.json`) と読書の記録を、1 回の取り込みで読む大きさの
/// 合計の上限。端末ごとの上限 (64 MiB) の 8 台分。2 万冊のライブラリの記録は 1 台で数 MiB
/// (手で付けた状態・読了の控え・本の整理) なので、10 台以上の端末が同じフォルダを使う場合にも収まる。
/// 超えたら、残りの端末は今回は読まず (端末の名前の順)、次の取り込みでも同じになる。
/// `limits.syncLibraryTotalBytes`
pub const MAX_LIBRARY_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

/// 利用者が決めた設定
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    version: u32,
    /// 選ばれたフォルダ。同期していなければ空
    pub folder: String,
    /// このフォルダの中での、この端末の名前 (16 桁の 16 進)。最初にフォルダを選んだときに
    /// 作り、同期をやめても残す (また始めたときに、同じ場所を続けて使うように)
    pub device_id: String,
}

/// 今の同期の設定。フォルダと、その中でのこの端末の名前
#[derive(Clone, Debug, PartialEq)]
pub struct Sync {
    root: PathBuf,
    device: String,
}

/// 1 回の読み込みで、ほかの端末のフォルダから読むファイルの大きさの合計の残り。ファイルは 1 つずつ
/// 読んで、すぐ手放す (全部を集めてから合わせない)。ここは、ファイルごとの上限とは別に、
/// 端末の数ぶん読み続けさせられないための上限
#[derive(Debug)]
pub struct Budget {
    left: u64,
}

impl Budget {
    pub fn new(total: u64) -> Self {
        Self { left: total }
    }

    /// `file` (通常のファイル) を読む分を、残りから引く。引けなければ false で、残りの端末は
    /// 読まない。通常のファイルでないもの・無いものは読めないので、引かずに true (読む側が
    /// 読めないものとして扱う)。大きさは、ファイルごとの上限 `max` までを数える
    fn take(&mut self, file: &Path, max: u64) -> bool {
        let Some(size) = fs::symlink_metadata(file)
            .ok()
            .filter(|meta| meta.is_file())
            .map(|meta| meta.len().min(max))
        else {
            return true;
        };
        if size > self.left {
            eprintln!(
                "hayate-library: ほかの端末の記録を読む大きさの上限を超えたので、残りの端末は今回は読みません"
            );
            return false;
        }
        self.left -= size;
        true
    }
}

/// ほかの端末の Reader が記録した、1 冊の読書位置 (本棚の表示に使う値だけ)
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteState {
    pub fingerprint: String,
    pub progress: f64,
    pub finished: bool,
    pub last_read_at: String,
}

/// ほかの端末の本ごとのファイルを読んだ結果
#[derive(Clone, Debug, PartialEq)]
pub enum BookRead {
    /// 読書位置を取り出せた
    State(RemoteState),
    /// ファイルは読めたが、読書位置としては使えない (ファイルの名前が中に書かれた本のものでない・
    /// 読書位置が無い)。ファイルが変わらなければ、何度読んでも同じ
    NoState,
    /// 読めない・壊れている・新しい版・指紋の形が違う。読めなかったのが一時的なこと (同期のクライアントが
    /// 掴んでいる・NAS が切れかけているなど) かもしれないので、控えるときは次も読み直す
    Unreadable,
}

/// ほかの端末で本棚に手で付けた状態
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RemoteMark {
    /// None は手で付けた状態を外したこと
    pub status: Option<Status>,
    pub set_at: String,
}

/// 端末のフォルダに書く、このアプリの記録。鍵はどれも本の指紋
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LibraryRecord<Organization = Synced> {
    pub version: u32,
    /// 手で付けた状態 (外したものも、外した日時とともに残す)
    pub marks: BTreeMap<String, RemoteMark>,
    /// 読み終えた本と、Reader で最後に読んだ日時 (crate::reading_history の控え)
    pub finished: BTreeMap<String, String>,
    pub organization: Organization,
}

/// Reader が書く 1 冊の記録のうち、読書位置を出すのに使うところ。しおり・メモ・マーカー
/// (1 冊で数十 MB になりうる) は読み飛ばし、値を作らない。どの本の記録もすべて読むので
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SyncedBookState {
    fingerprint: String,
    state: Option<SyncedState>,
}

/// Reader が書く 1 冊の記録のうち、しおり・メモ・マーカーを出すのに使うところ (詳細を
/// 開いた本の分だけ読む)
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SyncedBookMarks {
    fingerprint: String,
    annotations: Option<BookAnnotations>,
}

/// Reader が書く 1 冊の記録のうち、どの本のものかを知る欄だけ (本をまたいだ検索が、本ごとに
/// 全体を読む前に使う)
#[derive(Default, Deserialize)]
#[serde(default)]
struct SyncedBookHeader {
    fingerprint: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SyncedState {
    progress: f64,
    finished: bool,
    last_read_at: String,
}

fn settings_file(shared_dir: &Path) -> PathBuf {
    shared_dir.join(SETTINGS_FILE)
}

/// 設定を読む。無い・使えないときは同期していない設定
pub fn load_settings(shared_dir: &Path) -> Settings {
    let settings: Settings = private_file::read_versioned(
        &settings_file(shared_dir),
        MAX_SETTINGS_BYTES,
        FORMAT_VERSION,
    )
    .unwrap_or_default();
    usable(settings)
}

/// 読んだ設定の、使える値だけを残したもの
fn usable(mut settings: Settings) -> Settings {
    if !is_device_id(&settings.device_id) {
        settings.device_id.clear();
    }
    if !is_usable_folder(&settings.folder) {
        settings.folder.clear();
    }
    settings
}

/// フォルダを使えなかった理由
#[derive(Debug)]
pub enum FolderError {
    /// すでにあるフォルダの絶対パスではない
    NotAFolder,
    /// フォルダはあるが、中にアプリのフォルダを作れない・設定を書けない
    Io(std::io::Error),
}

impl std::fmt::Display for FolderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAFolder => write!(f, "not a folder"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

/// `folder` で同期する。None なら同期をやめる。フォルダはすでにあるものに限り、
/// 中にアプリのフォルダを作る
pub fn set_folder(shared_dir: &Path, folder: Option<&Path>) -> Result<Settings, FolderError> {
    let file = settings_file(shared_dir);
    // 今読めなければ書かない (空の設定で上書きすると、この端末の名前が変わり、同期のフォルダの
    // 中にこの端末のフォルダがもう 1 つできる)。Reader の sync.rs と同じ
    let mut settings = usable(
        private_file::read_versioned_for_update::<Settings>(
            &file,
            MAX_SETTINGS_BYTES,
            FORMAT_VERSION,
        )
        .map_err(FolderError::Io)?,
    );
    match folder {
        Some(folder) => {
            let text = folder.to_str().unwrap_or_default();
            if !is_usable_folder(text) || !folder.is_dir() {
                return Err(FolderError::NotAFolder);
            }
            if !is_device_id(&settings.device_id) {
                settings.device_id = new_device_id();
            }
            let sync = Sync {
                root: folder.join(SYNC_DIR),
                device: settings.device_id.clone(),
            };
            // 書けないフォルダなら、最初の保存を待たずにここで分かるように
            sync.own_library_dir().map_err(FolderError::Io)?;
            settings.folder = text.to_string();
        }
        None => settings.folder.clear(),
    }
    settings.version = FORMAT_VERSION;
    private_file::write_json(&file, &settings).map_err(FolderError::Io)?;
    Ok(settings)
}

fn is_usable_folder(folder: &str) -> bool {
    !folder.is_empty()
        && folder.len() <= MAX_FOLDER_BYTES
        && !folder.chars().any(char::is_control)
        && Path::new(folder).is_absolute()
}

/// 16 桁の 16 進 (小文字)
fn is_device_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// ほかの端末と重ならない名前。標準ライブラリのハッシュは OS の乱数で種を作るので、
/// それに時刻とプロセスを混ぜる
pub(crate) fn new_device_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    format!("{:016x}", hasher.finish())
}

/// Reader の本ごとのファイルの名前か (`<16 桁の 16 進>.json`)。書きかけの一時ファイルは違う
fn is_book_file(name: &str) -> bool {
    name.strip_suffix(".json").is_some_and(is_device_id)
}

fn mtime_ms(path: &Path) -> i64 {
    fs::symlink_metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Sync {
    /// 設定どおりの同期。同期していなければ None
    pub fn from_settings(settings: &Settings) -> Option<Self> {
        (is_usable_folder(&settings.folder) && is_device_id(&settings.device_id)).then(|| Self {
            root: Path::new(&settings.folder).join(SYNC_DIR),
            device: settings.device_id.clone(),
        })
    }

    fn device_dir(&self, device: &str) -> PathBuf {
        self.root.join(DEVICES_DIR).join(device)
    }

    #[cfg(test)]
    fn reader_books_dir(&self, device: &str) -> PathBuf {
        self.device_dir(device).join(READER_DIR).join(BOOKS_DIR)
    }

    #[cfg(test)]
    fn library_dir(&self, device: &str) -> PathBuf {
        self.device_dir(device).join(LIBRARY_DIR)
    }

    /// ほかの端末の Reader の本のフォルダ。読むときに使う。`reader`・`books` のどれかがリンクなら、
    /// 同期のフォルダに書ける相手が、その先の別のフォルダを読ませられるので、None (書く側の
    /// `ensure_real_dirs` と同じ見方)
    fn readable_books_dir(&self, device: &str) -> Option<PathBuf> {
        real_dirs_below(&self.device_dir(device), &[READER_DIR, BOOKS_DIR])
    }

    /// ほかの端末の Reader のフォルダ (読んだ時間の記録がある)。読むときに使う。リンクなら None
    fn readable_reader_dir(&self, device: &str) -> Option<PathBuf> {
        real_dirs_below(&self.device_dir(device), &[READER_DIR])
    }

    /// ほかの端末のこのアプリのフォルダ。読むときに使う。リンクなら None
    fn readable_library_dir(&self, device: &str) -> Option<PathBuf> {
        real_dirs_below(&self.device_dir(device), &[LIBRARY_DIR])
    }

    /// ほかの端末 (フォルダがあるもの)。いつも同じ順
    fn other_devices(&self) -> Vec<String> {
        // 同期のフォルダの中の `hayate-sync` と `devices` がリンクなら、読まない
        let Some(devices_dir) = self
            .root
            .parent()
            .and_then(|folder| real_dirs_below(folder, &[SYNC_DIR, DEVICES_DIR]))
        else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(devices_dir) else {
            return Vec::new();
        };
        let mut devices: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| is_device_id(name) && *name != self.device)
            .collect();
        devices.sort();
        devices.truncate(MAX_DEVICES);
        devices
    }

    /// ほかの端末の記録が変わったかを見るための値。同期のフォルダと、ほかの端末の Reader の
    /// 本のフォルダ・このアプリの記録の更新時刻をまとめる (フォルダの更新時刻は、中のファイルを
    /// 置き換えると変わる)。中身は読まないので、一覧を出すたびに呼んでも重くない
    pub fn stamp(&self) -> String {
        let mut times: Vec<String> = vec![self.root.to_string_lossy().into_owned()];
        times.extend(self.other_devices().iter().map(|device| {
            format!(
                "{device}:{}:{}",
                self.readable_books_dir(device)
                    .map_or(0, |dir| mtime_ms(&dir)),
                self.readable_library_dir(device)
                    .map_or(0, |dir| mtime_ms(&dir.join(MARKS_FILE)))
            )
        }));
        fingerprint::hash_hex(times.join(",").as_bytes())
    }

    /// ほかの端末の Reader の読書位置。同じ本は、いちばん後に読んだもの (日時が同じなら、
    /// 進んでいる方 (`rank`)。それも同じなら端末の名前の小さい方) だけ。日時が先すぎるもの
    /// (`limit`) は使わない。ファイルは 1 つずつ読んで本ごとの 1 つに畳み、全部を持たない
    pub fn reader_states(&self, limit: &Limit) -> Vec<RemoteState> {
        let mut latest = LatestStates::default();
        for device in self.other_devices() {
            let Some(books_dir) = self.readable_books_dir(&device) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(books_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                // 同じ端末の中の順は、結果に関わらない (ファイルの名前は本の指紋から決まるので、
                // 1 冊に 1 つ)。端末は名前の順に見る
                if let Some(state) = self.reader_book_state(&device, &name) {
                    latest.add(state, limit);
                }
            }
        }
        latest.finish()
    }

    /// ほかの端末の本ごとのファイル 1 つの読書位置。使えないファイル (読めない・新しい版・
    /// 指紋の形が違う・ファイルの名前が中に書かれた本のものでない・読書位置が無い) は None
    pub fn reader_book_state(&self, device: &str, name: &str) -> Option<RemoteState> {
        match self.read_reader_book(device, name) {
            BookRead::State(state) => Some(state),
            BookRead::Unreadable | BookRead::NoState => None,
        }
    }

    /// [`Sync::reader_book_state`] の、使えなかった理由も分かる版
    pub fn read_reader_book(&self, device: &str, name: &str) -> BookRead {
        if !is_device_id(device) || !is_book_file(name) {
            return BookRead::Unreadable;
        }
        let Some(dir) = self.readable_books_dir(device) else {
            return BookRead::Unreadable;
        };
        let Some(book) = read_book::<SyncedBookState>(&dir.join(name), |book| &book.fingerprint)
        else {
            return BookRead::Unreadable;
        };
        // ファイルの名前が、中に書かれた本のものでなければ使わない
        if name != book_file_name(&book.fingerprint) {
            return BookRead::NoState;
        }
        let Some(state) = book.state else {
            return BookRead::NoState;
        };
        BookRead::State(RemoteState {
            progress: clamp_fraction(state.progress),
            finished: state.finished,
            last_read_at: clamp_chars(state.last_read_at, 64),
            fingerprint: book.fingerprint,
        })
    }

    /// 取り込んだ読書位置の控えを使う同期のフォルダの名前 (別のフォルダに替えたら控えを捨てる)
    pub fn cache_key(&self) -> String {
        self.root.to_string_lossy().into_owned()
    }

    /// ほかの端末の Reader が付けた、この本のしおり・メモ・マーカーを、端末の名前の順に 1 台ずつ
    /// `add` へ渡す (渡したものは持たない)。読む大きさの合計には上限がある
    /// (`MAX_OTHERS_TOTAL_BYTES`。超えたら、残りの端末は今回は読まない)
    pub fn for_each_reader_marks(&self, fingerprint: &str, add: impl FnMut(BookAnnotations)) {
        self.for_each_reader_marks_within(fingerprint, MAX_OTHERS_TOTAL_BYTES, add);
    }

    /// [`Sync::for_each_reader_marks`] の、読む大きさの合計の上限を決められる版 (テスト用に分けてある)
    fn for_each_reader_marks_within(
        &self,
        fingerprint: &str,
        total: u64,
        mut add: impl FnMut(BookAnnotations),
    ) {
        if !fingerprint::is_valid(fingerprint) {
            return;
        }
        let name = book_file_name(fingerprint);
        let mut budget = Budget::new(total);
        for device in self.other_devices() {
            let Some(dir) = self.readable_books_dir(&device) else {
                continue;
            };
            let file = dir.join(&name);
            if !budget.take(&file, MAX_BOOK_BYTES) {
                break;
            }
            let Some(book) = read_book::<SyncedBookMarks>(&file, |book| &book.fingerprint) else {
                continue;
            };
            if book.fingerprint == fingerprint {
                if let Some(marks) = book.annotations {
                    add(marks);
                }
            }
        }
    }

    /// [`Sync::for_each_reader_marks`] の記録を集めた一覧 (テストで中身を確かめる)
    #[cfg(test)]
    pub fn reader_marks(&self, fingerprint: &str) -> Vec<BookAnnotations> {
        let mut found = Vec::new();
        self.for_each_reader_marks(fingerprint, |marks| found.push(marks));
        found
    }

    /// ほかの端末の Reader の本のフォルダの更新時刻 (ナノ秒) を並べた印。ファイルを置き換えると
    /// フォルダの更新時刻が変わる。中は読まない (本をまたいだ検索が、10 秒ごとに見る)
    pub fn reader_books_stamp(&self) -> String {
        let mut stamp = self.root.to_string_lossy().into_owned();
        for device in self.other_devices() {
            let at = self
                .readable_books_dir(&device)
                .map_or(0, |dir| crate::annotations::dir_stamp(&dir));
            stamp.push_str(&format!(",{device}:{at}"));
        }
        stamp
    }

    /// ほかの端末の Reader の本ごとのファイル (端末・名前・印)。端末の名前の順、同じ端末の中は
    /// 名前の順。通常のファイルでないもの (リンクなど)・上限より大きいもの・本のファイルの
    /// 名前でないものは入れない
    pub fn reader_book_files(&self) -> Vec<(String, String, String)> {
        let mut files = Vec::new();
        for device in self.other_devices() {
            let Some(books_dir) = self.readable_books_dir(&device) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(books_dir) else {
                continue;
            };
            let mut found: Vec<(String, String)> = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    if !is_book_file(&name) {
                        return None;
                    }
                    let stamp =
                        crate::annotations::stamp_of(&entry.metadata().ok()?, MAX_BOOK_BYTES)?;
                    Some((name, stamp))
                })
                .collect();
            found.sort();
            files.extend(
                found
                    .into_iter()
                    .map(|(name, stamp)| (device.clone(), name, stamp)),
            );
        }
        files
    }

    /// ほかの端末の本ごとのファイルが、どの本 (指紋) のものか。ファイルの名前が中の指紋のものと
    /// 違えば使わない (`reader_states` と同じ)
    pub fn reader_book_fingerprint(&self, device: &str, name: &str) -> Option<String> {
        if !is_device_id(device) || !is_book_file(name) {
            return None;
        }
        let dir = self.readable_books_dir(device)?;
        let book = read_book::<SyncedBookHeader>(&dir.join(name), |book| &book.fingerprint)?;
        (name == book_file_name(&book.fingerprint)).then_some(book.fingerprint)
    }

    /// ほかの端末の本ごとのファイルの、しおり・メモ・マーカー。読む大きさの `budget` を超えるなら
    /// 読まない (None)
    pub fn reader_book_marks(
        &self,
        device: &str,
        name: &str,
        budget: &mut Budget,
    ) -> Option<BookAnnotations> {
        if !is_device_id(device) || !is_book_file(name) {
            return None;
        }
        let file = self.readable_books_dir(device)?.join(name);
        if !budget.take(&file, MAX_BOOK_BYTES) {
            return None;
        }
        let book = read_book::<SyncedBookMarks>(&file, |book| &book.fingerprint)?;
        (name == book_file_name(&book.fingerprint))
            .then_some(book.annotations)
            .flatten()
    }

    /// ほかの端末の Reader の、読んだ時間と読み終えた日の記録を、端末の名前の順に 1 台ずつ
    /// `add` へ渡す (端末の名前と記録。渡したものは持たない)。新しい版・壊れたものは空として
    /// 読む (crate::reading_log)。読む大きさの合計には上限がある (`MAX_LIBRARY_TOTAL_BYTES`。
    /// 超えたら、残りの端末は今回は読まない)
    #[cfg(test)]
    pub fn for_each_reading_log(&self, add: impl FnMut(&str, crate::reading_log::LogFile)) {
        self.for_each_reading_log_for(None, add);
    }

    /// [`Sync::for_each_reading_log`] の、1 冊 (`only`) だけに絞って読める版。
    /// `only` が指定されているときは、ほかの本の項目を読み飛ばしてメモリを抑える
    pub fn for_each_reading_log_for(
        &self,
        only: Option<&str>,
        add: impl FnMut(&str, crate::reading_log::LogFile),
    ) {
        self.for_each_reading_log_within(MAX_LIBRARY_TOTAL_BYTES, only, add);
    }

    fn for_each_reading_log_within(
        &self,
        total: u64,
        only: Option<&str>,
        mut add: impl FnMut(&str, crate::reading_log::LogFile),
    ) {
        let mut budget = Budget::new(total);
        for device in self.other_devices() {
            let Some(dir) = self.readable_reader_dir(&device) else {
                continue;
            };
            let file = dir.join(crate::reading_log::FILE_NAME);
            if !budget.take(&file, crate::reading_log::MAX_FILE_BYTES) {
                break;
            }
            let log = match only {
                Some(target) => crate::reading_log::load_book(&file, target),
                None => crate::reading_log::load(&file),
            };
            add(&device, log);
        }
    }

    /// ほかの端末のこのアプリの記録を、端末の名前の順に 1 台ずつ `add` へ渡す (渡したものは
    /// 持たない)。読む大きさの合計には上限がある (`MAX_LIBRARY_TOTAL_BYTES`)
    pub fn for_each_library_record(&self, add: impl FnMut(LibraryRecord)) {
        self.for_each_library_record_within(MAX_LIBRARY_TOTAL_BYTES, add);
    }

    fn for_each_library_record_within(&self, total: u64, mut add: impl FnMut(LibraryRecord)) {
        let mut budget = Budget::new(total);
        for device in self.other_devices() {
            let Some(dir) = self.readable_library_dir(&device) else {
                continue;
            };
            let file = dir.join(MARKS_FILE);
            if !budget.take(&file, MAX_MARKS_BYTES) {
                break;
            }
            if let Some(record) = private_file::read_versioned::<LibraryRecord>(
                &file,
                MAX_MARKS_BYTES,
                LIBRARY_FORMAT_VERSION,
            ) {
                add(sanitize_record(record));
            }
        }
    }

    /// [`Sync::for_each_library_record`] の記録を集めた一覧 (テストで中身を確かめる)
    #[cfg(test)]
    pub fn library_records(&self) -> Vec<LibraryRecord> {
        let mut found = Vec::new();
        self.for_each_library_record(|record| found.push(record));
        found
    }

    /// この端末のこのアプリの記録を書く。中身が同じなら書かない (変わっていないファイルを
    /// 何度もほかの端末へ送らないように)
    pub fn write_library(&self, record: &LibraryRecord<impl Serialize>) -> std::io::Result<()> {
        let file = self.own_library_dir()?.join(MARKS_FILE);
        let on_disk = match fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_MARKS_BYTES => {
                Some(fs::File::open(&file)?)
            }
            Ok(_) => return Err(std::io::Error::other("unusable library sync file")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        private_file::replace_private_file(&file, |candidate| {
            private_file::write_json_to(candidate, record, MAX_MARKS_BYTES)?;
            if let Some(mut on_disk) = on_disk {
                let size = candidate.metadata()?.len();
                if on_disk.metadata()?.len() == size {
                    candidate.rewind()?;
                    if files_equal(candidate, &mut on_disk, size)? {
                        return Ok(false);
                    }
                    on_disk.rewind()?;
                }
                // 古いビルドの書き出しで、この端末の新しい版の記録を置き換えない。
                let input = BufReader::new(on_disk.take(MAX_MARKS_BYTES + 1));
                if let Some(found) = private_file::newer_version_in(input, LIBRARY_FORMAT_VERSION)?
                {
                    return Err(private_file::newer_error(
                        &file,
                        found,
                        LIBRARY_FORMAT_VERSION,
                    ));
                }
            }
            Ok(true)
        })
    }

    /// この端末のこのアプリのフォルダ。無ければ作る
    fn own_library_dir(&self) -> std::io::Result<PathBuf> {
        let folder = self.root.parent().unwrap_or_else(|| Path::new("."));
        ensure_real_dirs(folder, &[SYNC_DIR, DEVICES_DIR, &self.device, LIBRARY_DIR])
    }
}

/// `folder` の中に `parts` のフォルダを 1 段ずつ作り、いちばん奥を返す。Reader 側の
/// ensure_real_dirs と同じ
///
/// 同期フォルダはほかの端末も書くので、`hayate-sync/devices/<端末 ID>/…` の途中が
/// シンボリックリンクにすり替えられているかもしれない。辿ると、リンク先のフォルダの権限を
/// 変え、そこにファイルを置いてしまう。どの段も本物のフォルダであることを確かめ、そうで
/// なければ書かない。利用者が選んだフォルダ (`folder`) そのものはリンクでもよいが、
/// 無ければ作らない (外れた NAS のマウント先に書き始めないように)
fn ensure_real_dirs(folder: &Path, parts: &[&str]) -> std::io::Result<PathBuf> {
    if !folder.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} is not a folder", folder.display()),
        ));
    }
    let mut dir = folder.to_path_buf();
    for part in parts {
        dir.push(part);
        match fs::create_dir(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
        if !fs::symlink_metadata(&dir)?.file_type().is_dir() {
            return Err(std::io::Error::other(format!(
                "{} is not a real folder",
                dir.display()
            )));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// Reader の本のファイルの名前。Reader 側の file_name と同じ
fn book_file_name(fingerprint: &str) -> String {
    format!("{}.json", fingerprint::hash_hex(fingerprint.as_bytes()))
}

/// Reader の 1 冊の記録。指紋 (`fingerprint_of` で取り出す) の形をしていなければ使わない
/// `base` の下の `parts` を順にたどり、どれも本物のフォルダ (リンクでない) なら、たどり着いた
/// 場所を返す。途中にリンクや、フォルダでないものがあれば None
fn real_dirs_below(base: &Path, parts: &[&str]) -> Option<PathBuf> {
    let mut dir = base.to_path_buf();
    for part in parts {
        dir.push(part);
        if !fs::symlink_metadata(&dir).ok()?.file_type().is_dir() {
            return None;
        }
    }
    Some(dir)
}

fn read_book<T: serde::de::DeserializeOwned>(
    file: &Path,
    fingerprint_of: impl Fn(&T) -> &String,
) -> Option<T> {
    let book: T = private_file::read_versioned(file, MAX_BOOK_BYTES, FORMAT_VERSION)?;
    fingerprint::is_valid(fingerprint_of(&book)).then_some(book)
}

/// ほかの端末の記録の、使ってよい形。指紋の形をしていない鍵は捨てる
fn sanitize_record(record: LibraryRecord) -> LibraryRecord {
    LibraryRecord {
        version: record.version,
        organization: record.organization.sanitize(),
        marks: record
            .marks
            .into_iter()
            .filter(|(fingerprint, _)| fingerprint::is_valid(fingerprint))
            .map(|(fingerprint, mark)| {
                (
                    fingerprint,
                    RemoteMark {
                        status: mark.status,
                        set_at: clamp_chars(mark.set_at, 64),
                    },
                )
            })
            .collect(),
        finished: record
            .finished
            .into_iter()
            .filter(|(fingerprint, _)| fingerprint::is_valid(fingerprint))
            .map(|(fingerprint, at)| (fingerprint, clamp_chars(at, 64)))
            .collect(),
    }
}

/// 記録の新しさの順。最後に読んだ日時、同じなら本の中での進み方 (読了の記録は、そうでない
/// 記録より後ろ。読了が同じなら本全体の進み具合 `progress` が大きい方)。タプルの大小で比べる。
/// Hayate Reader の `reading_state::is_further` と同じ
fn rank(last_read_at: &str, finished: bool, progress: f64) -> (&str, bool, f64) {
    (last_read_at, finished, progress)
}

fn rank_of(state: &RemoteState) -> (&str, bool, f64) {
    rank(&state.last_read_at, state.finished, state.progress)
}

/// 本ごとに、いちばん後に読んだ記録 1 つを覚える。1 つずつ渡して、渡したものは持たない
#[derive(Default)]
pub(crate) struct LatestStates {
    latest: HashMap<String, RemoteState>,
}

impl LatestStates {
    /// `state` を加える。日時が先すぎる (`limit`) ものは、無いものとして扱う。日時も進み具合も
    /// 同じなら、先に渡したもののまま
    pub(crate) fn add(&mut self, state: RemoteState, limit: &Limit) {
        if limit.is_future(&state.last_read_at) {
            return;
        }
        if let Some(known) = self.latest.get_mut(&state.fingerprint) {
            if rank_of(&state) > rank_of(known) {
                *known = state;
            }
        } else {
            self.latest.insert(state.fingerprint.clone(), state);
        }
    }

    /// 指紋の順
    pub(crate) fn finish(self) -> Vec<RemoteState> {
        let mut states: Vec<RemoteState> = self.latest.into_values().collect();
        states.sort_by(|a, b| a.fingerprint.cmp(&b.fingerprint));
        states
    }
}

/// ほかの端末の読書位置から、同じ本の記録をいちばん後に読んだもの 1 つに絞る。`states` は端末の
/// 名前の順に渡す (日時も進み具合も同じなら、先に渡した端末、つまり名前の小さい方のまま)。
/// 日時が先すぎるもの (`limit`) は使わない。結果は指紋の順 (テスト用。取り込みは `LatestStates`)
#[cfg(test)]
pub fn latest_states(
    states: impl IntoIterator<Item = RemoteState>,
    limit: &Limit,
) -> Vec<RemoteState> {
    let mut latest = LatestStates::default();
    for state in states {
        latest.add(state, limit);
    }
    latest.finish()
}

/// ほかの端末の読書位置を、この端末の Reader の記録に重ねる。同じ本 (指紋が同じ) の記録が
/// あれば、後に読んだ方を採り、日時が同じなら、本の中で進んでいる方を採る (この端末の記録も
/// 同じ)。日時も進み具合も同じなら、この端末の記録のまま。無い本はパスの無い記録として足し、
/// どの本かは
/// 指紋で本棚から探す (crate::moved_books::relink_snapshot)。同じ本の記録がいくつ来ても
/// 項目は 1 つで、採るのは上の規則どおりの 1 つ (渡す順序に依らない)
pub fn merge_states(snapshot: &mut Snapshot, remote: Vec<RemoteState>, limit: &Limit) {
    // この端末の記録の日時が先すぎるとき (前に時計が狂っていた) は、消さずに、日時を今にして比べる。
    // ほかの端末の、今より後の使える記録は、それに勝てる
    for entry in &mut snapshot.entries {
        limit.clamp(&mut entry.last_read_at);
    }
    // この端末の記録に同じ指紋が複数あれば (同じ本を 2 つの場所に置いている)、そのすべてを
    // それぞれ規則で比べる。どれか 1 つを選んで重ねると、記録の並びで結果が変わる。
    // Reader も、本ごとに (パスごとの記録を) 同じ規則で比べる
    let mut by_fingerprint: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, entry) in snapshot.entries.iter().enumerate() {
        if !entry.fingerprint.is_empty() {
            by_fingerprint
                .entry(entry.fingerprint.clone())
                .or_default()
                .push(i);
        }
    }
    for state in remote {
        if limit.is_future(&state.last_read_at) {
            continue;
        }
        match by_fingerprint.get(&state.fingerprint) {
            Some(indexes) => {
                for &i in indexes {
                    let entry = &mut snapshot.entries[i];
                    let ours = rank(&entry.last_read_at, entry.finished, entry.progress);
                    if rank_of(&state) > ours {
                        entry.progress = state.progress;
                        entry.finished = state.finished;
                        entry.last_read_at = state.last_read_at.clone();
                    }
                }
            }
            None => {
                // 足した記録も鍵に入れる。同じ本の記録がもう 1 つ来ても、別の項目を作らず
                // 比べて採る (どの順に来ても同じ結果になる。呼び出し側が 1 冊 1 つに絞って
                // いることに頼らない)
                by_fingerprint.insert(state.fingerprint.clone(), vec![snapshot.entries.len()]);
                snapshot.entries.push(Entry {
                    paths: Vec::new(),
                    fingerprint: state.fingerprint,
                    progress: state.progress,
                    finished: state.finished,
                    last_read_at: state.last_read_at,
                });
            }
        }
    }
}

/// 同じ指紋の記録が、この端末のどのパスにあるか (パスの昇順)。同じ本を 2 つの場所に置いて
/// いれば複数になる
fn paths_by_fingerprint<'a, V>(
    records: &'a BTreeMap<String, V>,
    fingerprint_of: impl Fn(&V) -> &str + 'a,
) -> HashMap<String, Vec<String>> {
    let mut known: HashMap<String, Vec<String>> = HashMap::new();
    for (path, record) in records {
        let fingerprint = fingerprint_of(record);
        if !fingerprint.is_empty() {
            known
                .entry(fingerprint.to_string())
                .or_default()
                .push(path.clone());
        }
    }
    known
}

/// 同じ時刻に付けた状態の優劣。進んでいる方 (読了 > 読書中 > 未読 > 外した) が上
fn status_rank(status: Option<Status>) -> u8 {
    match status {
        None => 0,
        Some(Status::Unread) => 1,
        Some(Status::Reading) => 2,
        Some(Status::Finished) => 3,
    }
}

/// ほかの端末のこのアプリの記録 (`marks.json`) から、合わせるのに要るものだけを集めたもの。
/// 端末の記録は 1 台ずつ [`Elsewhere::add`] で渡して、渡したものは持たない。覚えるのは、本 (指紋)
/// ごとに採る状態 1 つ・採る読了の日時 1 つ・本の整理の変更の和だけで、端末の数にも、記録の大きさの
/// 合計にも依らない。合わせる規則はどの順に渡しても同じ結果になる
#[derive(Default)]
pub struct Elsewhere {
    /// 本の指紋ごとの、採る手で付けた状態 (日時が新しい方、同じ日時なら進んでいる方)
    marks: BTreeMap<String, RemoteMark>,
    /// 本の指紋ごとの、いちばん遅い読了の控えの日時
    finished: BTreeMap<String, String>,
    /// 本の整理 (お気に入り・評価・本棚) の、ほかの端末の変更を合わせたもの
    pub organization: Synced,
}

impl Elsewhere {
    /// 1 台の端末の記録を加える。日時が今 + 24 時間より後 (`limit`) の項目は、無いものとして
    /// 加えない
    pub fn add(&mut self, record: LibraryRecord, limit: &Limit) {
        for (fingerprint, theirs) in record.marks {
            if limit.is_future(&theirs.set_at) {
                continue;
            }
            // 同じ指紋の 2 つの状態は、日時が新しい方、同じ日時なら進んでいる方 (`status_rank`)。
            // 同じなら中身も同じ
            let better = self.marks.get(&fingerprint).is_none_or(|held| {
                (&theirs.set_at, status_rank(theirs.status))
                    > (&held.set_at, status_rank(held.status))
            });
            if better {
                self.marks.insert(fingerprint, theirs);
            }
        }
        for (fingerprint, at) in record.finished {
            if limit.is_future(&at) {
                continue;
            }
            let entry = self.finished.entry(fingerprint).or_default();
            if at > *entry {
                *entry = at;
            }
        }
        self.organization.absorb(record.organization, limit);
    }
}

/// ほかの端末で手で付けた状態を、この端末の記録に合わせる。後から付けた (外した) 方を
/// 採る。`find` は指紋から今の本棚の本のパスを探す。変えたら true。
///
/// 渡す記録 (`remote`) の順序には依らない。同じ本の状態がほかの端末の間で同じ時刻なら、
/// 進んでいる方 (`status_rank`。読了、読書中、未読、外した、の順)、それも同じなら指紋の
/// 小さい方を採る。この端末の状態と同じ時刻なら、この端末の状態のまま (Reader が読書位置を
/// 合わせるときと同じ。ほかの端末だけが相手のときの決め方は、Reader に同じ記録が無い)。
/// この端末に同じ指紋の状態が複数のパスにあれば、そのすべてを同じ規則で更新する。
/// この端末の状態の日時が先すぎる (`limit`。前に時計が狂っていた) ときは、消さずに、日時を今に直して
/// 比べる (直したら変えたことになり、`true`)
pub fn merge_marks(
    marks: &mut Marks,
    remote: &Elsewhere,
    find: impl Fn(&str) -> Option<String>,
    limit: &Limit,
) -> bool {
    let mut changed = false;
    for mark in marks.values_mut() {
        changed |= limit.clamp(&mut mark.set_at);
    }
    let known = paths_by_fingerprint(marks, |mark| &mark.fingerprint);
    // パスごとに、ほかの端末の状態のうち採るもの
    type Best<'a> = (&'a str, u8, &'a str, &'a RemoteMark);
    let mut best: BTreeMap<String, Best> = BTreeMap::new();
    for (fingerprint, theirs) in &remote.marks {
        let paths: Vec<String> = match known.get(fingerprint) {
            Some(paths) => paths.clone(),
            None => match find(fingerprint) {
                Some(path) => vec![path],
                None => continue,
            },
        };
        let candidate: Best = (
            &theirs.set_at,
            status_rank(theirs.status),
            // 小さい指紋が勝つように、大小を逆にして比べる (下の `better`)
            fingerprint,
            theirs,
        );
        for path in paths {
            let better = best.get(&path).is_none_or(|held| {
                (candidate.0, candidate.1, std::cmp::Reverse(candidate.2))
                    > (held.0, held.1, std::cmp::Reverse(held.2))
            });
            if better {
                best.insert(path, candidate);
            }
        }
    }
    for (path, (_, _, fingerprint, theirs)) in best {
        let newer = marks
            .get(&path)
            .is_none_or(|ours| theirs.set_at.as_str() > ours.set_at.as_str());
        // 本棚に付けていない本の「外した」は、何も無いのと同じ
        if !newer || (theirs.status.is_none() && !marks.contains_key(&path)) {
            continue;
        }
        marks.insert(
            path,
            Mark {
                status: theirs.status,
                set_at: theirs.set_at.clone(),
                fingerprint: fingerprint.to_string(),
            },
        );
        changed = true;
    }
    changed
}

/// ほかの端末の読了の控えを、この端末の控えに足す。`find` は [`merge_marks`] と同じ。
/// 変えたら true。同じ指紋の控えが複数のパスにあれば、そのすべてを更新する。日時だけを
/// 比べ (遅い方を採る)、渡す記録の順序には依らない。この端末の控えの日時が先すぎる (`limit`)
/// ときは、消さずに、日時を今に直して比べる (直したら変えたことになり、`true`)
pub fn merge_history(
    history: &mut History,
    remote: &Elsewhere,
    find: impl Fn(&str) -> Option<String>,
    limit: &Limit,
) -> bool {
    let mut changed = false;
    for finished in history.values_mut() {
        changed |= limit.clamp(&mut finished.last_read_at);
    }
    let known = paths_by_fingerprint(history, |finished| &finished.fingerprint);
    for (fingerprint, last_read_at) in &remote.finished {
        let paths: Vec<String> = match known.get(fingerprint) {
            Some(paths) => paths.clone(),
            None => match find(fingerprint) {
                Some(path) => vec![path],
                None => continue,
            },
        };
        for path in paths {
            if history
                .get(&path)
                .is_some_and(|ours| ours.last_read_at.as_str() >= last_read_at.as_str())
            {
                continue;
            }
            history.insert(
                path,
                Finished {
                    last_read_at: last_read_at.clone(),
                    fingerprint: fingerprint.clone(),
                },
            );
            changed = true;
        }
    }
    changed
}

/// 同じ大きさのファイルの中身を、少しずつ読んで比べる。
fn files_equal(
    first: &mut fs::File,
    second: &mut fs::File,
    mut remaining: u64,
) -> std::io::Result<bool> {
    let mut first_bytes = [0; 8192];
    let mut second_bytes = [0; 8192];
    while remaining != 0 {
        let len = remaining.min(first_bytes.len() as u64) as usize;
        first.read_exact(&mut first_bytes[..len])?;
        second.read_exact(&mut second_bytes[..len])?;
        if first_bytes[..len] != second_bytes[..len] {
            return Ok(false);
        }
        remaining -= len as u64;
    }
    Ok(true)
}

/// この端末の記録を指紋でまとめる。元の本棚の値は書き出す間だけ借りる。
/// 指紋のない本はほかの端末で分からないので入れない。
pub(crate) fn library_record<'a>(
    marks: &Marks,
    history: &History,
    organization: &'a Records,
) -> LibraryRecord<SyncedForWrite<'a>> {
    let mut record = LibraryRecord {
        version: LIBRARY_FORMAT_VERSION,
        marks: BTreeMap::new(),
        finished: BTreeMap::new(),
        organization: organization.synced_for_write(),
    };
    for mark in marks.values() {
        if !fingerprint::is_valid(&mark.fingerprint) {
            continue;
        }
        let theirs = RemoteMark {
            status: mark.status,
            set_at: mark.set_at.clone(),
        };
        // 同じ本を 2 通りのパスで覚えていれば、後から付けた方
        match record.marks.get(&mark.fingerprint) {
            Some(known) if known.set_at >= theirs.set_at => {}
            _ => {
                record.marks.insert(mark.fingerprint.clone(), theirs);
            }
        }
    }
    for finished in history.values() {
        if !fingerprint::is_valid(&finished.fingerprint) {
            continue;
        }
        let at = record
            .finished
            .entry(finished.fingerprint.clone())
            .or_default();
        if finished.last_read_at > *at {
            *at = finished.last_read_at.clone();
        }
    }
    record
}

#[cfg(test)]
mod tests {
    // 今の時刻の限度で行う版 (テストの書き方をそろえる)。限度を決める試験は shared_vectors_tests と
    // future_tests にある
    fn merge_states(snapshot: &mut Snapshot, remote: Vec<RemoteState>) {
        super::merge_states(snapshot, remote, &Limit::now());
    }

    fn elsewhere_of(records: &[LibraryRecord]) -> Elsewhere {
        let limit = Limit::now();
        let mut elsewhere = Elsewhere::default();
        for record in records {
            elsewhere.add(record.clone(), &limit);
        }
        elsewhere
    }

    fn merge_marks(
        marks: &mut Marks,
        remote: &[LibraryRecord],
        find: impl Fn(&str) -> Option<String>,
    ) -> bool {
        super::merge_marks(marks, &elsewhere_of(remote), find, &Limit::now())
    }

    fn merge_history(
        history: &mut History,
        remote: &[LibraryRecord],
        find: impl Fn(&str) -> Option<String>,
    ) -> bool {
        super::merge_history(history, &elsewhere_of(remote), find, &Limit::now())
    }

    use super::*;

    const FP: &str = "v1:2:00000000000000aa";
    const FP_B: &str = "v1:3:00000000000000bb";
    const T1: &str = "2026-01-01T00:00:00.000Z";
    const T2: &str = "2026-01-02T00:00:00.000Z";
    const T3: &str = "2026-01-03T00:00:00.000Z";

    fn folder() -> (tempfile::TempDir, PathBuf, Sync) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Sync");
        fs::create_dir_all(&folder).unwrap();
        let shared = dir.path().join("shared");
        fs::create_dir_all(&shared).unwrap();
        let settings = set_folder(&shared, Some(&folder)).unwrap();
        let sync = Sync::from_settings(&settings).unwrap();
        (dir, shared, sync)
    }

    /// 同期フォルダの中の、この端末のフォルダがほかの場所へのリンクにすり替えられていたら、
    /// リンク先には何も書かず、権限も変えない
    #[cfg(unix)]
    #[test]
    fn a_link_planted_in_this_computers_folder_is_not_followed() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, shared, sync) = folder();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o755)).unwrap();
        let library_dir = sync.library_dir(&sync.device);
        fs::remove_dir_all(&library_dir).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &library_dir).unwrap();

        assert!(sync
            .write_library(&LibraryRecord::<Synced>::default())
            .is_err());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        let mode = fs::metadata(&elsewhere).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        let picked = sync.root.parent().unwrap().to_path_buf();
        assert!(matches!(
            set_folder(&shared, Some(&picked)),
            Err(FolderError::Io(_))
        ));
    }

    /// ほかの端末の Reader の読書の記録は、端末の名前の順に読む。この端末の分は含めず、新しい版・
    /// 壊れたものは空として読む。読むだけで、何も書かない
    #[test]
    fn the_reading_logs_of_the_other_devices_are_read_in_the_order_of_their_names() {
        let (_dir, _shared, sync) = folder();
        let put = |device: &str, json: &str| {
            let dir = sync.device_dir(device).join(READER_DIR);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(crate::reading_log::FILE_NAME), json).unwrap();
        };
        let fp = "v1:6:da01564fe7117561";
        let book = format!(
            r#"{{"version":1,"books":{{"{fp}":{{"title":"猫","days":{{"2026-03-01":{{"seconds":60}}}}}}}}}}"#
        );
        put("1111111111111111", &book);
        put("0000000000000001", &book);
        put("2222222222222222", "{ broken");
        put(
            "3333333333333333",
            r#"{"version":99,"books":"a new shape"}"#,
        );
        // この端末の分 (同期のフォルダにあるコピー) は、共有フォルダの記録と二重にならないよう読まない
        put(&sync.device, &book);

        let mut logs = Vec::new();
        sync.for_each_reading_log(|device, log| {
            logs.push(crate::reading_log::Source {
                device: device.to_string(),
                log,
            })
        });
        let names: Vec<&str> = logs.iter().map(|source| source.device.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "0000000000000001",
                "1111111111111111",
                "2222222222222222",
                "3333333333333333"
            ]
        );
        assert_eq!(logs[0].log.books[fp].days["2026-03-01"].seconds, 60);
        assert!(logs[2].log.books.is_empty() && logs[3].log.books.is_empty());
        // 新しい版のファイルは、そのまま
        assert_eq!(
            fs::read_to_string(
                sync.device_dir("3333333333333333")
                    .join(READER_DIR)
                    .join(crate::reading_log::FILE_NAME)
            )
            .unwrap(),
            r#"{"version":99,"books":"a new shape"}"#
        );
    }

    /// ほかの端末の Reader が書くのと同じ形で、1 冊の記録を置く
    fn put_reader_book(sync: &Sync, device: &str, fingerprint: &str, json: &str) {
        let dir = sync.reader_books_dir(device);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(book_file_name(fingerprint)), json).unwrap();
    }

    fn entry(paths: &[&str], fingerprint: &str, progress: f64, at: &str) -> Entry {
        Entry {
            paths: paths.iter().map(|path| path.to_string()).collect(),
            fingerprint: fingerprint.into(),
            progress,
            finished: false,
            last_read_at: at.into(),
        }
    }

    fn mark(status: Option<Status>, at: &str, fingerprint: &str) -> Mark {
        Mark {
            status,
            set_at: at.into(),
            fingerprint: fingerprint.into(),
        }
    }

    #[test]
    fn a_folder_is_shared_with_the_reader_and_this_computer_named_once() {
        let (dir, shared, sync) = folder();
        let settings = load_settings(&shared);
        assert!(is_device_id(&settings.device_id));
        assert!(sync.library_dir(&settings.device_id).is_dir());

        // Reader が書いた設定もそのまま読める
        let reader_written = dir.path().join("reader-shared");
        fs::create_dir_all(&reader_written).unwrap();
        fs::write(
            reader_written.join(SETTINGS_FILE),
            format!(
                r#"{{"version":1,"folder":{:?},"deviceId":"0123456789abcdef"}}"#,
                settings.folder
            ),
        )
        .unwrap();
        let read = load_settings(&reader_written);
        assert_eq!(read.device_id, "0123456789abcdef");
        assert!(Sync::from_settings(&read).is_some());

        let off = set_folder(&shared, None).unwrap();
        assert!(Sync::from_settings(&off).is_none());
        assert_eq!(off.device_id, settings.device_id);
        assert!(matches!(
            set_folder(&shared, Some(Path::new("relative"))),
            Err(FolderError::NotAFolder)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn settings_that_cannot_be_read_now_are_not_written_over() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, shared, _sync) = folder();
        let before = load_settings(&shared);
        let file = shared.join(SETTINGS_FILE);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        // root はどのファイルも読めるので、確かめられない
        if fs::read(&file).is_err() {
            let other = dir.path().join("Other");
            fs::create_dir_all(&other).unwrap();
            assert!(matches!(
                set_folder(&shared, Some(&other)),
                Err(FolderError::Io(_))
            ));
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(load_settings(&shared), before);
    }

    /// ほかの端末のフォルダの中の `reader`・`books`・`library`、同期のフォルダの `devices` が
    /// リンクにすり替えられていたら、その先は読まない (リンクでなければ読む)
    #[cfg(unix)]
    #[test]
    fn folders_that_are_links_below_another_computers_folder_are_not_read() {
        use std::os::unix::fs::symlink;
        let (dir, _shared, sync) = folder();
        let elsewhere = dir.path().join("elsewhere");
        let reader_json = format!(
            r#"{{"fingerprint":"{FP}","state":{{"progress":0.5,"finished":false,"lastReadAt":"{T1}"}}}}"#
        );
        let log_json = r#"{"version":1,"books":{"v1:6:da01564fe7117561":{"title":"猫","days":{"2026-03-01":{"seconds":60}}}}}"#;
        let marks_json = format!(r#"{{"version":2,"finished":{{"{FP}":"{T1}"}}}}"#);
        let read_all = |sync: &Sync| {
            let states = sync.reader_states(&Limit::unlimited()).len();
            let files = sync.reader_book_files().len();
            let mut logs = 0;
            sync.for_each_reading_log(|_, log| logs += log.books.len());
            let mut records = 0;
            sync.for_each_library_record(|record| records += record.finished.len());
            (states, files, logs, records)
        };

        // リンクでなければ、どれも読める
        let device = "000000000000000a";
        put_reader_book(&sync, device, FP, &reader_json);
        fs::write(
            sync.device_dir(device)
                .join(READER_DIR)
                .join(crate::reading_log::FILE_NAME),
            log_json,
        )
        .unwrap();
        fs::create_dir_all(sync.library_dir(device)).unwrap();
        fs::write(sync.library_dir(device).join(MARKS_FILE), &marks_json).unwrap();
        assert_eq!(read_all(&sync), (1, 1, 1, 1));

        // 同じ中身を、リンクの先に移して、元の場所をリンクにする。どの層でも、読まない
        let swap = |place: PathBuf, name: &str| {
            let target = elsewhere.join(name);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::rename(&place, &target).unwrap();
            symlink(&target, &place).unwrap();
            (place, target)
        };
        let device_dir = sync.device_dir(device);
        let mut swapped = vec![
            swap(sync.library_dir(device), "library"),
            swap(device_dir.join(READER_DIR).join(BOOKS_DIR), "books"),
        ];
        let (library_state, ..) = (read_all(&sync), ());
        assert_eq!(library_state, (0, 0, 1, 0), "library と books を外した");
        swapped.push(swap(device_dir.join(READER_DIR), "reader"));
        assert_eq!(read_all(&sync), (0, 0, 0, 0));
        assert_eq!(sync.reader_books_stamp(), {
            let mut stamp = sync.root.to_string_lossy().into_owned();
            stamp.push_str(&format!(",{device}:0"));
            stamp
        });

        // 戻せば、また読める (リンクの先に置いたものを元に戻す)
        for (place, target) in swapped.into_iter().rev() {
            fs::remove_file(&place).unwrap();
            fs::rename(&target, &place).unwrap();
        }
        assert_eq!(read_all(&sync), (1, 1, 1, 1));

        // devices そのものがリンクなら、どの端末も見えない
        let devices = sync.root.join(DEVICES_DIR);
        let moved = elsewhere.join("devices");
        fs::rename(&devices, &moved).unwrap();
        symlink(&moved, &devices).unwrap();
        assert!(sync.other_devices().is_empty());
        assert_eq!(read_all(&sync), (0, 0, 0, 0));
    }

    #[test]
    fn reads_the_latest_position_each_other_computer_recorded() {
        let (_dir, _shared, sync) = folder();
        put_reader_book(
            &sync,
            "000000000000000a",
            FP,
            &format!(
                r#"{{"fingerprint":"{FP}","state":{{"path":"","progress":0.3,"finished":false,"lastReadAt":"{T1}"}}}}"#
            ),
        );
        put_reader_book(
            &sync,
            "000000000000000b",
            FP,
            &format!(
                r#"{{"fingerprint":"{FP}","state":{{"progress":7,"finished":true,"lastReadAt":"{T2}"}}}}"#
            ),
        );
        // 名前と中身の本が違うものは使わない
        put_reader_book(
            &sync,
            "000000000000000b",
            FP_B,
            &format!(r#"{{"fingerprint":"{FP}","state":{{"lastReadAt":"{T3}"}}}}"#),
        );
        let states = sync.reader_states(&Limit::now());
        assert_eq!(
            states,
            [RemoteState {
                fingerprint: FP.into(),
                progress: 1.0,
                finished: true,
                last_read_at: T2.into(),
            }]
        );

        // この端末のフォルダは読まない
        put_reader_book(
            &sync,
            &sync.device.clone(),
            FP_B,
            &format!(r#"{{"fingerprint":"{FP_B}","state":{{"lastReadAt":"{T3}"}}}}"#),
        );
        assert_eq!(sync.reader_states(&Limit::now()).len(), 1);
    }

    #[test]
    fn the_stamp_changes_when_another_computer_writes() {
        let (_dir, _shared, sync) = folder();
        let before = sync.stamp();
        put_reader_book(&sync, "000000000000000a", FP, r#"{"fingerprint":"x"}"#);
        assert_ne!(sync.stamp(), before);
    }

    #[test]
    fn positions_read_elsewhere_are_laid_over_this_computers() {
        let mut snapshot = Snapshot {
            entries: vec![entry(&["/b/a.epub"], FP, 0.2, T2)],
        };
        merge_states(
            &mut snapshot,
            vec![
                RemoteState {
                    fingerprint: FP.into(),
                    progress: 0.1,
                    finished: false,
                    last_read_at: T1.into(),
                },
                RemoteState {
                    fingerprint: FP_B.into(),
                    progress: 0.9,
                    finished: false,
                    last_read_at: T3.into(),
                },
            ],
        );
        assert_eq!(
            snapshot.entries[0],
            entry(&["/b/a.epub"], FP, 0.2, T2),
            "read here later"
        );
        assert_eq!(snapshot.entries[1], entry(&[], FP_B, 0.9, T3));
    }

    /// 同じ本の記録がいくつ渡されても、項目は 1 つで、選ばれるのは規則どおりの記録。渡す順序には
    /// 依らない (`reader_states` が 1 冊 1 つに絞って渡すことに頼らない)
    #[test]
    fn several_records_of_one_book_make_one_entry_in_any_order() {
        let remote = |progress: f64, finished: bool, at: &str| RemoteState {
            fingerprint: FP.into(),
            progress,
            finished,
            last_read_at: at.into(),
        };
        // (渡す記録, この端末の記録, 採られる (進み具合, 読了, 日時))
        type Case = (
            Vec<RemoteState>,
            Option<(f64, &'static str)>,
            (f64, bool, &'static str),
        );
        let cases: Vec<Case> = vec![
            // この端末に無い本: いちばん新しい記録
            (
                vec![
                    remote(0.2, false, T1),
                    remote(0.5, false, T3),
                    remote(0.9, false, T2),
                ],
                None,
                (0.5, false, T3),
            ),
            // 日時が同じなら読了が先、次に進み具合の大きい方
            (
                vec![
                    remote(0.9, false, T2),
                    remote(0.3, true, T2),
                    remote(0.4, true, T2),
                ],
                None,
                (0.4, true, T2),
            ),
            (
                vec![remote(0.2, false, T2), remote(0.6, false, T2)],
                None,
                (0.6, false, T2),
            ),
            // この端末の記録が新しければ、そのまま
            (
                vec![remote(0.1, false, T1), remote(0.9, false, T2)],
                Some((0.2, T3)),
                (0.2, false, T3),
            ),
            // 日時も進み具合も同じなら、この端末の記録のまま (項目は 1 つ。パスも残る)
            (
                vec![remote(0.2, false, T2), remote(0.2, false, T2)],
                Some((0.2, T2)),
                (0.2, false, T2),
            ),
            // この端末より新しい記録が混ざっていれば、そのうちの新しい方
            (
                vec![
                    remote(0.9, false, T1),
                    remote(0.3, false, T3),
                    remote(0.4, false, T3),
                ],
                Some((0.2, T2)),
                (0.4, false, T3),
            ),
        ];
        for (remotes, local, (progress, finished, at)) in cases {
            for order in crate::shared_format::orders(remotes.len(), true) {
                let mut snapshot = Snapshot {
                    entries: local
                        .iter()
                        .map(|&(progress, at)| entry(&["/b/a.epub"], FP, progress, at))
                        .collect(),
                };
                let ordered = order.iter().map(|&i| remotes[i].clone()).collect();
                merge_states(&mut snapshot, ordered);
                let got: Vec<&Entry> = snapshot
                    .entries
                    .iter()
                    .filter(|entry| entry.fingerprint == FP)
                    .collect();
                assert_eq!(got.len(), 1, "order {order:?}: one entry for one book");
                assert_eq!(
                    (
                        got[0].progress,
                        got[0].finished,
                        got[0].last_read_at.as_str()
                    ),
                    (progress, finished, at),
                    "order {order:?}"
                );
                assert_eq!(got[0].paths.len(), local.iter().count(), "order {order:?}");
            }
        }
    }

    /// この端末の記録に同じ指紋が 2 つ (同じ本を 2 つの場所に置いている) あっても、どちらも
    /// 規則どおりに更新され、記録の並びには依らない
    #[test]
    fn every_local_entry_of_one_fingerprint_follows_the_rule() {
        let remote = || {
            vec![RemoteState {
                fingerprint: FP.into(),
                progress: 0.8,
                finished: false,
                last_read_at: T2.into(),
            }]
        };
        let a = || entry(&["/b/a.epub"], FP, 0.2, T1);
        let b = || entry(&["/c/a.epub"], FP, 0.9, T3);
        for entries in [vec![a(), b()], vec![b(), a()]] {
            let mut snapshot = Snapshot { entries };
            merge_states(&mut snapshot, remote());
            assert_eq!(snapshot.entries.len(), 2, "新しい項目は足さない");
            for e in &snapshot.entries {
                let expected = if e.paths[0] == "/b/a.epub" {
                    entry(&["/b/a.epub"], FP, 0.8, T2)
                } else {
                    b()
                };
                assert_eq!(*e, expected);
            }
        }
    }

    fn remote_marks(status: Option<Status>, at: &str, fingerprint: &str) -> LibraryRecord {
        LibraryRecord {
            marks: BTreeMap::from([(
                fingerprint.to_string(),
                RemoteMark {
                    status,
                    set_at: at.into(),
                },
            )]),
            ..LibraryRecord::default()
        }
    }

    /// ほかの端末の間で同じ時刻の状態は、渡す順に依らず、進んでいる方 (読了 > 読書中 > 未読 >
    /// 外した) を採る。この端末の状態と同じ時刻なら、この端末のまま
    #[test]
    fn marks_at_the_same_time_elsewhere_are_settled_whatever_the_order() {
        let remotes = [
            remote_marks(Some(Status::Reading), T2, FP),
            remote_marks(Some(Status::Finished), T2, FP),
            remote_marks(None, T2, FP),
            remote_marks(Some(Status::Unread), T2, FP),
        ];
        let find = |_: &str| Some("/b/a.epub".to_string());
        for order in crate::shared_format::orders(remotes.len(), true) {
            let ordered: Vec<LibraryRecord> = order.iter().map(|&i| remotes[i].clone()).collect();
            // この端末に状態が無い: 進んでいる方
            let mut marks = Marks::new();
            assert!(merge_marks(&mut marks, &ordered, find));
            assert_eq!(
                marks["/b/a.epub"].status,
                Some(Status::Finished),
                "order {order:?}"
            );
            // 前から時刻が古い: ほかの端末の状態が勝つ
            let mut marks = Marks::new();
            marks.insert("/b/a.epub".into(), mark(Some(Status::Unread), T1, FP));
            assert!(merge_marks(&mut marks, &ordered, find));
            assert_eq!(marks["/b/a.epub"].status, Some(Status::Finished));
            assert_eq!(marks["/b/a.epub"].set_at, T2);
            // 同じ時刻の状態がこの端末にある: そのまま
            let mut marks = Marks::new();
            marks.insert("/b/a.epub".into(), mark(Some(Status::Unread), T2, FP));
            assert!(!merge_marks(&mut marks, &ordered, find), "order {order:?}");
            assert_eq!(marks["/b/a.epub"].status, Some(Status::Unread));
        }
    }

    /// この端末の状態に同じ指紋が 2 つあれば、どちらも更新する (どれか 1 つに決めない)
    #[test]
    fn marks_and_history_of_one_fingerprint_at_two_paths_are_both_updated() {
        let mut marks = Marks::new();
        marks.insert("/b/a.epub".into(), mark(Some(Status::Reading), T1, FP));
        marks.insert("/c/a.epub".into(), mark(Some(Status::Reading), T3, FP));
        let record = remote_marks(Some(Status::Finished), T2, FP);
        let never =
            |_: &str| -> Option<String> { panic!("指紋が分かっているので探さない") };
        assert!(merge_marks(&mut marks, &[record], never));
        assert_eq!(marks["/b/a.epub"].status, Some(Status::Finished));
        assert_eq!(marks["/c/a.epub"].status, Some(Status::Reading));
        assert_eq!(marks["/c/a.epub"].set_at, T3);

        let mut history = History::new();
        for (path, at) in [("/b/a.epub", T1), ("/c/a.epub", T3)] {
            history.insert(
                path.into(),
                Finished {
                    last_read_at: at.into(),
                    fingerprint: FP.into(),
                },
            );
        }
        let record = LibraryRecord {
            finished: BTreeMap::from([(FP.to_string(), T2.to_string())]),
            ..LibraryRecord::default()
        };
        assert!(merge_history(&mut history, &[record], never));
        assert_eq!(history["/b/a.epub"].last_read_at, T2);
        assert_eq!(history["/c/a.epub"].last_read_at, T3);
    }

    /// ほかの端末の Reader が同じ時刻に付けたしおりは、端末の名前の小さい方の版を先に渡す
    /// (Reader の `merge_remote` と同じ。この端末のものが先、次にほかの端末の名前の昇順)
    #[test]
    fn reader_marks_come_in_the_order_of_the_device_names() {
        let (_dir, _shared, sync) = folder();
        for (device, note) in [("000000000000000b", "b"), ("000000000000000a", "a")] {
            put_reader_book(
                &sync,
                device,
                FP,
                &format!(
                    r#"{{"fingerprint":"{FP}","annotations":{{"bookmarks":[{{"id":"bm-1","note":"{note}","updatedAt":"{T1}"}}],"deleted":[]}}}}"#
                ),
            );
        }
        let found = sync.reader_marks(FP);
        let shared = tempfile::tempdir().unwrap();
        let marks = crate::annotations::load(shared.path(), &[], Some(FP), found);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].note, "a");
    }

    #[test]
    fn marks_set_elsewhere_follow_the_later_one() {
        let mut marks = Marks::new();
        marks.insert("/b/a.epub".into(), mark(Some(Status::Reading), T2, FP));
        let remote = LibraryRecord {
            marks: BTreeMap::from([
                (
                    FP.to_string(),
                    RemoteMark {
                        status: None,
                        set_at: T3.into(),
                    },
                ),
                (
                    FP_B.to_string(),
                    RemoteMark {
                        status: Some(Status::Finished),
                        set_at: T1.into(),
                    },
                ),
                (
                    "v1:4:00000000000000cc".to_string(),
                    RemoteMark {
                        status: None,
                        set_at: T1.into(),
                    },
                ),
            ]),
            ..LibraryRecord::default()
        };
        let find = |fingerprint: &str| match fingerprint {
            FP_B => Some("/b/b.epub".to_string()),
            "v1:4:00000000000000cc" => Some("/b/c.epub".to_string()),
            _ => None,
        };
        assert!(merge_marks(&mut marks, std::slice::from_ref(&remote), find));
        assert_eq!(
            marks["/b/a.epub"],
            mark(None, T3, FP),
            "taken off later elsewhere"
        );
        assert_eq!(marks["/b/b.epub"], mark(Some(Status::Finished), T1, FP_B));
        assert!(!marks.contains_key("/b/c.epub"), "nothing to take off here");
        // 2 度目は何も変わらない
        assert!(!merge_marks(&mut marks, &[remote], find));
    }

    #[test]
    fn finished_books_elsewhere_are_kept_here_too() {
        let mut history = History::new();
        let remote = LibraryRecord {
            finished: BTreeMap::from([(FP.to_string(), T1.to_string())]),
            ..LibraryRecord::default()
        };
        assert!(merge_history(
            &mut history,
            std::slice::from_ref(&remote),
            |_| Some("/b/a.epub".into())
        ));
        assert_eq!(history["/b/a.epub"].last_read_at, T1);
        assert!(!merge_history(&mut history, &[remote], |_| None));
    }

    #[test]
    fn this_computers_record_is_written_by_fingerprint_and_only_when_it_changed() {
        let (_dir, _shared, sync) = folder();
        let mut marks = Marks::new();
        marks.insert("/b/a.epub".into(), mark(Some(Status::Finished), T1, FP));
        marks.insert(
            "/b/no-fingerprint.epub".into(),
            mark(Some(Status::Reading), T1, ""),
        );
        let mut history = History::new();
        history.insert(
            "/b/b.epub".into(),
            Finished {
                last_read_at: T2.into(),
                fingerprint: FP_B.into(),
            },
        );
        let organization = Records::default();
        let record = library_record(&marks, &history, &organization);
        assert_eq!(record.marks.keys().collect::<Vec<_>>(), [FP]);
        assert_eq!(record.finished[FP_B], T2);

        sync.write_library(&record).unwrap();
        let file = sync.library_dir(&sync.device).join(MARKS_FILE);
        let raw = fs::read_to_string(&file).unwrap();
        assert!(!raw.contains("/b/"), "no paths: {raw}");
        let before = fs::metadata(&file).unwrap().modified().unwrap();
        sync.write_library(&record).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before);

        // ほかの端末から見ると、こう読める
        let other = Sync {
            root: sync.root.clone(),
            device: "000000000000000f".into(),
        };
        let expected: LibraryRecord =
            serde_json::from_value(serde_json::to_value(record).unwrap()).unwrap();
        assert_eq!(other.library_records(), [expected]);
    }

    #[test]
    fn marks_made_in_the_reader_elsewhere_are_found_by_fingerprint() {
        let (_dir, _shared, sync) = folder();
        put_reader_book(
            &sync,
            "000000000000000a",
            FP,
            &format!(
                r#"{{"fingerprint":"{FP}","annotations":{{"bookmarks":[{{"id":"bm-1","note":"メモ","updatedAt":"{T1}"}}],"deleted":[]}}}}"#
            ),
        );
        let found = sync.reader_marks(FP);
        assert_eq!(found.len(), 1);
        assert!(sync.reader_marks(FP_B).is_empty());
        assert!(sync.reader_marks("not a fingerprint").is_empty());
    }

    // ---- 遠い将来の日時と、多数の端末 ----

    const NOW: &str = "2026-01-10T00:00:00.000Z";
    const GAP: &str = "2099-01-01T00:00:00.000Z";
    /// `NOW` の後、24 時間以内
    const LATER: &str = "2026-01-10T12:00:00.000Z";
    const FAR: &str = "9999-12-31T23:59:59.999Z";

    fn limit_at(now: &str) -> Limit {
        Limit::from_now_text(now).unwrap()
    }

    fn finished_record(entries: &[(&str, &str)]) -> LibraryRecord {
        LibraryRecord {
            finished: entries
                .iter()
                .map(|(fingerprint, at)| (fingerprint.to_string(), at.to_string()))
                .collect(),
            ..LibraryRecord::default()
        }
    }

    /// 日時が先すぎる状態・読了の控えは、ほかの端末のものを使わない。この端末のものは、消さずに、日時を
    /// 今に直して比べる (今より後の使える記録は、それに勝てる)。時間が追いつけば使われる。1 台ずつ足しても、
    /// 足す順に依らない
    #[test]
    fn marks_and_finished_dated_too_far_ahead_are_left_out_in_any_order() {
        let find = |_: &str| Some("/b/a.epub".to_string());
        let remotes = [
            remote_marks(Some(Status::Reading), T2, FP),
            remote_marks(Some(Status::Finished), FAR, FP),
            remote_marks(Some(Status::Unread), GAP, FP),
        ];
        for order in crate::shared_format::orders(remotes.len(), true) {
            let limit = limit_at(NOW);
            let mut elsewhere = Elsewhere::default();
            for &i in &order {
                elsewhere.add(remotes[i].clone(), &limit);
            }
            let mut marks = Marks::new();
            assert!(super::merge_marks(&mut marks, &elsewhere, find, &limit));
            assert_eq!(marks["/b/a.epub"].status, Some(Status::Reading));
            assert_eq!(marks["/b/a.epub"].set_at, T2);
            assert_eq!(limit.earliest_future().as_deref(), Some(GAP));

            // この端末の先すぎる状態は、消さずに日時が今になり、今より前のほかの端末の状態には勝つ
            let mut marks = Marks::from([(
                "/b/a.epub".to_string(),
                mark(Some(Status::Finished), FAR, FP),
            )]);
            assert!(super::merge_marks(&mut marks, &elsewhere, find, &limit));
            assert_eq!(marks["/b/a.epub"].status, Some(Status::Finished));
            assert_eq!(marks["/b/a.epub"].set_at, NOW);
            // 今より後 (24 時間以内) のほかの端末の状態には負ける
            let mut later_remote = Elsewhere::default();
            later_remote.add(remote_marks(Some(Status::Reading), LATER, FP), &limit);
            let mut marks = Marks::from([(
                "/b/a.epub".to_string(),
                mark(Some(Status::Finished), FAR, FP),
            )]);
            assert!(super::merge_marks(&mut marks, &later_remote, find, &limit));
            assert_eq!(marks["/b/a.epub"].status, Some(Status::Reading));
            assert_eq!(marks["/b/a.epub"].set_at, LATER);
            // ほかの端末に使える状態が無くても、消さずに日時だけが今になる
            let mut alone = Elsewhere::default();
            alone.add(remote_marks(Some(Status::Reading), FAR, FP), &limit);
            let mut marks = Marks::from([(
                "/b/a.epub".to_string(),
                mark(Some(Status::Finished), FAR, FP),
            )]);
            assert!(super::merge_marks(&mut marks, &alone, find, &limit));
            assert_eq!(marks["/b/a.epub"].status, Some(Status::Finished));
            assert_eq!(marks["/b/a.epub"].set_at, NOW);
            assert!(!super::merge_marks(&mut marks, &alone, find, &limit));

            // 時間が追いつけば (今が 2099 年なら)、使われる
            let later = limit_at(GAP);
            let mut elsewhere = Elsewhere::default();
            for &i in &order {
                elsewhere.add(remotes[i].clone(), &later);
            }
            let mut marks = Marks::new();
            assert!(super::merge_marks(&mut marks, &elsewhere, find, &later));
            assert_eq!(marks["/b/a.epub"].status, Some(Status::Unread));
            assert_eq!(later.earliest_future().as_deref(), Some(FAR));
        }

        let history_of = |at: &str| {
            History::from([(
                "/b/a.epub".to_string(),
                Finished {
                    last_read_at: at.into(),
                    fingerprint: FP.into(),
                },
            )])
        };
        let limit = limit_at(NOW);
        let mut elsewhere = Elsewhere::default();
        elsewhere.add(finished_record(&[(FP, FAR)]), &limit);
        elsewhere.add(finished_record(&[(FP, T2)]), &limit);
        let mut history = history_of(T1);
        assert!(super::merge_history(&mut history, &elsewhere, find, &limit));
        assert_eq!(history["/b/a.epub"].last_read_at, T2);
        // この端末の先すぎる控えは、消さずに日時が今になり、今より前のほかの端末の控えには勝つ
        let mut history = history_of(GAP);
        assert!(super::merge_history(&mut history, &elsewhere, find, &limit));
        assert_eq!(history["/b/a.epub"].last_read_at, NOW);
        assert!(!super::merge_history(
            &mut history,
            &elsewhere,
            find,
            &limit
        ));
    }

    #[test]
    fn positions_dated_too_far_ahead_are_not_taken_and_not_held_against_us() {
        let state = |at: &str, progress: f64| RemoteState {
            fingerprint: FP.into(),
            progress,
            finished: false,
            last_read_at: at.into(),
        };
        let limit = limit_at(NOW);
        let mut snapshot = Snapshot {
            entries: vec![entry(&["/b/a.epub"], FP, 0.2, T2)],
        };
        super::merge_states(&mut snapshot, vec![state(FAR, 0.9)], &limit);
        assert_eq!(snapshot.entries[0], entry(&["/b/a.epub"], FP, 0.2, T2));
        // この端末の記録の日時が先すぎれば、消さずに今として比べる。今より前の記録には勝ち、
        // 今より後の使える記録には負ける
        let mut snapshot = Snapshot {
            entries: vec![entry(&["/b/a.epub"], FP, 0.9, GAP)],
        };
        super::merge_states(&mut snapshot, vec![state(T1, 0.1)], &limit);
        assert_eq!(snapshot.entries[0], entry(&["/b/a.epub"], FP, 0.9, NOW));
        let mut snapshot = Snapshot {
            entries: vec![entry(&["/b/a.epub"], FP, 0.9, GAP)],
        };
        super::merge_states(&mut snapshot, vec![state(LATER, 0.1)], &limit);
        assert_eq!(snapshot.entries[0], entry(&["/b/a.epub"], FP, 0.1, LATER));
        // 本ごとに 1 つに畳むときも、先すぎるものは使わず、使えるものが残る (どの順でも)
        for states in [
            vec![state(FAR, 0.9), state(T1, 0.1)],
            vec![state(T1, 0.1), state(FAR, 0.9)],
        ] {
            assert_eq!(latest_states(states, &limit), [state(T1, 0.1)]);
        }
        // 時間が追いつけば使う
        assert_eq!(
            latest_states(vec![state(GAP, 0.7), state(T1, 0.1)], &limit_at(GAP)),
            [state(GAP, 0.7)]
        );
    }

    /// ほかの端末の記録を 1 台ずつ読む取り込み (しおり・メモ・マーカー、このアプリの記録、読書の記録) は、
    /// 読む大きさの合計が上限を超えたら、残りの端末を読まない (端末の名前の順)
    #[test]
    fn the_total_size_read_from_other_computers_is_limited() {
        let (dir, _shared, _sync) = folder();
        let root = dir.path().join("Sync");
        let device = |id: &str| {
            Sync::from_settings(&Settings {
                folder: root.to_string_lossy().into_owned(),
                device_id: id.into(),
                ..Settings::default()
            })
            .unwrap()
        };
        let observer = device("00000000000000ff");
        let big = "x".repeat(2000);
        for (i, name) in ["aa", "bb", "cc"].iter().enumerate() {
            let id = format!("{:016x}", i + 1);
            let sync = device(&id);
            // このアプリの記録 (marks.json)
            let mut record = LibraryRecord::<Synced>::default();
            record.marks.insert(
                format!("v1:{}:00000000000000aa", name.len()),
                RemoteMark {
                    status: Some(Status::Reading),
                    set_at: format!("2026-01-0{}T00:00:00.000Z", i + 1),
                },
            );
            record.finished.insert(FP.into(), big.clone());
            sync.write_library(&record).unwrap();
            // Reader の本の記録 (しおり) と、読書の記録
            put_reader_book(
                &observer,
                &id,
                FP,
                &format!(
                    r#"{{"version":1,"fingerprint":"{FP}","annotations":{{"bookmarks":[{{"id":"{name}","updatedAt":"{T2}","note":"{big}"}}]}}}}"#
                ),
            );
            let log = observer.device_dir(&id).join(READER_DIR);
            fs::create_dir_all(&log).unwrap();
            fs::write(
                log.join(crate::reading_log::FILE_NAME),
                format!(r#"{{"version":1,"books":{{"{FP}":{{"title":"{big}"}}}}}}"#),
            )
            .unwrap();
        }
        let size = |file: PathBuf| fs::metadata(file).unwrap().len();
        let marks_size = size(observer.library_dir("0000000000000001").join(MARKS_FILE));
        let book_size = size(
            observer
                .reader_books_dir("0000000000000001")
                .join(book_file_name(FP)),
        );
        let log_size = size(
            observer
                .device_dir("0000000000000001")
                .join(READER_DIR)
                .join(crate::reading_log::FILE_NAME),
        );
        let count = |total: u64| {
            let mut records = 0;
            observer.for_each_library_record_within(total, |_| records += 1);
            let mut marks = Vec::new();
            observer.for_each_reader_marks_within(FP, total, |found| marks.push(found));
            let mut logs = 0;
            observer.for_each_reading_log_within(total, None, |_, log| {
                logs += usize::from(!log.books.is_empty())
            });
            (records, marks.len(), logs)
        };
        let largest = marks_size.max(book_size).max(log_size);
        let smallest = marks_size.min(book_size).min(log_size);
        // 十分な上限なら 3 台とも読む
        assert_eq!(count(largest * 3 + 100), (3, 3, 3));
        // 2 台分と少しの上限: 3 台目は読まない (端末の名前の順なので、読むのは 1 台目と 2 台目)
        assert_eq!(count(largest * 2 + 10), (2, 2, 2));
        // 1 台分に満たなければ、どれも読まない
        assert_eq!(count(smallest - 1), (0, 0, 0));
        // 上限を超えて読まなかった記録は、そのまま残っている
        assert!(observer
            .library_dir("0000000000000003")
            .join(MARKS_FILE)
            .exists());
        // 上限の値は、端末の数の上限ぶんの 1 MiB 台の記録を読める大きさ
        const {
            assert!(MAX_OTHERS_TOTAL_BYTES >= MAX_DEVICES as u64 * 1024 * 1024);
            assert!(MAX_LIBRARY_TOTAL_BYTES >= MAX_OTHERS_TOTAL_BYTES);
        }
    }

    /// ほかの端末の読書位置を本ごとに畳むとき、先すぎるものは使わない (ファイルから)
    #[test]
    fn reader_positions_on_other_computers_are_folded_and_far_future_ones_left_out() {
        let (_dir, _shared, sync) = folder();
        let book = |progress: f64, at: &str| {
            format!(
                r#"{{"version":1,"fingerprint":"{FP}","state":{{"progress":{progress},"lastReadAt":"{at}"}}}}"#
            )
        };
        put_reader_book(&sync, "0000000000000001", FP, &book(0.9, GAP));
        put_reader_book(&sync, "0000000000000002", FP, &book(0.3, T2));
        put_reader_book(&sync, "0000000000000003", FP, &book(0.5, T1));
        let found = sync.reader_states(&limit_at(NOW));
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].progress, found[0].last_read_at.as_str()),
            (0.3, T2)
        );
        let found = sync.reader_states(&limit_at(GAP));
        assert_eq!(found[0].progress, 0.9);
    }
}

/// Hayate Reader と共有する形 (shared-format/)
#[cfg(test)]
mod shared_format_tests {
    use super::*;

    #[test]
    fn writes_the_shared_sync_settings() {
        crate::shared_format::assert_writes::<Settings>("sync.json");
        let stored: Settings = crate::shared_format::read("sync.json");
        assert_eq!(stored.folder, "/home/user/Sync");
        let settings = usable(stored);
        assert_eq!(settings.device_id, "0123456789abcdef");
        // 見本のフォルダは Linux の書き方で、Windows ではドライブが無く絶対パスではないため、
        // 使えないフォルダとして空になる
        #[cfg(unix)]
        assert_eq!(settings.folder, "/home/user/Sync");
    }

    #[test]
    fn writes_the_record_other_computers_read() {
        crate::shared_format::assert_writes::<LibraryRecord>("sync-library-marks.json");
        let record: LibraryRecord = crate::shared_format::read("sync-library-marks.json");
        assert_eq!(
            record.marks["v1:6:da01564fe7117561"].status,
            Some(Status::Finished)
        );
        assert_eq!(record.marks["v1:0:a8c7f832281a39c5"].status, None);
    }

    #[test]
    fn reads_the_record_of_a_book_the_reader_writes() {
        let book: SyncedBookState = crate::shared_format::read("sync-reader-book.json");
        assert_eq!(book.fingerprint, "v1:6:da01564fe7117561");
        let state = book.state.unwrap();
        assert_eq!(state.progress, 0.4);
        assert!(!state.finished);
        assert_eq!(state.last_read_at, "2026-01-02T03:04:05.678Z");
        let book: SyncedBookMarks = crate::shared_format::read("sync-reader-book.json");
        assert_eq!(book.fingerprint, "v1:6:da01564fe7117561");
        let dir = tempfile::tempdir().unwrap();
        let marks =
            crate::annotations::load(dir.path(), &[], None, vec![book.annotations.unwrap()]);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0].note, "書き出し");
    }
}

/// 計算の見本 (shared-format/vectors/) に従う。Hayate Reader の sync.rs も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::reading_state::Entry;
    use crate::shared_format::{array, device_ids, number, orders, string, vectors};
    use serde_json::{json, Value};

    #[test]
    fn names_and_limits_are_the_shared_ones() {
        let c = vectors("constants");
        let limit = |name: &str| number(&c["limits"][name], name);
        assert_eq!(
            SETTINGS_FILE,
            string(&c["files"]["syncSettings"], "syncSettings")
        );
        assert_eq!(SYNC_DIR, string(&c["syncFolder"]["root"], "root"));
        assert_eq!(DEVICES_DIR, string(&c["syncFolder"]["devices"], "devices"));
        assert_eq!(
            READER_DIR,
            string(&c["syncFolder"]["readerApp"], "readerApp")
        );
        assert_eq!(BOOKS_DIR, string(&c["syncFolder"]["books"], "books"));
        assert_eq!(
            MAX_SETTINGS_BYTES,
            limit("syncSettingsBytes"),
            "syncSettingsBytes"
        );
        assert_eq!(MAX_BOOK_BYTES, limit("syncBookBytes"), "syncBookBytes");
        assert_eq!(
            MAX_OTHERS_TOTAL_BYTES,
            limit("syncBooksTotalBytes"),
            "syncBooksTotalBytes"
        );
        assert_eq!(
            MAX_LIBRARY_TOTAL_BYTES,
            limit("syncLibraryTotalBytes"),
            "syncLibraryTotalBytes"
        );
        assert_eq!(
            crate::reading_marks::FUTURE_LIMIT_MS,
            limit("futureSeconds") as i64 * 1000,
            "futureSeconds"
        );
        assert_eq!(
            MAX_FOLDER_BYTES as u64,
            limit("syncFolderBytes"),
            "syncFolderBytes"
        );
        assert_eq!(MAX_DEVICES as u64, limit("syncDevices"), "syncDevices");
        assert_eq!(
            u64::from(FORMAT_VERSION),
            number(&c["formatVersions"]["sync"], "sync")
        );
    }

    #[test]
    fn names_the_file_of_a_book_the_shared_way() {
        let file = vectors("names");
        for case in array(&file["syncFiles"], "syncFiles") {
            let fingerprint = string(&case["fingerprint"], "fingerprint");
            assert_eq!(
                book_file_name(fingerprint),
                string(&case["file"], "file"),
                "names.json: book_file_name({fingerprint:?})"
            );
        }
    }

    #[test]
    fn reads_device_ids_and_settings_the_shared_way() {
        let file = vectors("sync-settings");
        for case in array(&file["deviceIds"], "deviceIds") {
            let id = string(&case["id"], "id");
            assert_eq!(
                is_device_id(id),
                case["valid"].as_bool().unwrap(),
                "sync-settings.json: is_device_id({id:?})"
            );
        }
        // フォルダの絶対パスは POSIX の書き方なので、Windows では確かめない
        if !cfg!(unix) {
            return;
        }
        for case in array(&file["folders"], "folders") {
            let folder = string(&case["folder"], "folder");
            assert_eq!(
                is_usable_folder(folder),
                case["usable"].as_bool().unwrap(),
                "sync-settings.json: is_usable_folder({folder:?})"
            );
        }
        for case in array(&file["settings"], "settings") {
            let name = string(&case["name"], "name");
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join(SETTINGS_FILE), case["json"].to_string()).unwrap();
            let settings = load_settings(dir.path());
            assert_eq!(
                (settings.folder.as_str(), settings.device_id.as_str()),
                (
                    string(&case["folder"], "folder"),
                    string(&case["deviceId"], "deviceId")
                ),
                "sync-settings.json: {name}"
            );
        }
    }

    #[test]
    fn reads_the_other_devices_the_shared_way() {
        let file = vectors("sync-settings");
        let ids = |value: &Value| -> Vec<String> {
            if value.is_array() {
                array(value, "ids")
                    .iter()
                    .map(|id| string(id, "id").to_string())
                    .collect()
            } else {
                device_ids(value)
            }
        };
        for case in array(&file["otherDevices"], "otherDevices") {
            let name = string(&case["name"], "name");
            let dir = tempfile::tempdir().unwrap();
            let devices = dir.path().join(SYNC_DIR).join(DEVICES_DIR);
            let dirs = if case["ids"].is_null() {
                ids(&case["dirs"])
            } else {
                ids(&case["ids"])
            };
            for id in &dirs {
                fs::create_dir_all(devices.join(id)).unwrap();
            }
            for id in case["files"].as_array().into_iter().flatten() {
                fs::write(devices.join(string(id, "id")), b"").unwrap();
            }
            let sync = Sync {
                root: dir.path().join(SYNC_DIR),
                device: string(&case["own"], "own").to_string(),
            };
            assert_eq!(
                sync.other_devices(),
                ids(&case["expected"]),
                "sync-settings.json: {name}"
            );
        }
    }

    const OWN: &str = "00000000000000ff";
    const STRAY: &str = "00000000000000ee";
    const PATH: &str = "/shared-vectors/book.epub";

    fn book_json(fingerprint: &str, state: &Value) -> String {
        if state["noState"].as_bool() == Some(true) {
            return json!({
                "version": 1, "fingerprint": fingerprint, "title": "猫",
                "annotations": { "bookmarks": [{ "id": "b1", "updatedAt": "2026-01-01T00:00:00.000Z" }] }
            })
            .to_string();
        }
        json!({
            "version": 1, "fingerprint": fingerprint, "title": "猫",
            "state": {
                "chapterIndex": 1, "progress": state["progress"],
                "finished": state["finished"], "lastReadAt": state["lastReadAt"]
            }
        })
        .to_string()
    }

    fn put(root: &Path, device: &str, name: &str, content: &str) {
        let dir = root
            .join(SYNC_DIR)
            .join(DEVICES_DIR)
            .join(device)
            .join(READER_DIR)
            .join(BOOKS_DIR);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(name), content).unwrap();
    }

    #[test]
    fn merges_reading_positions_the_way_the_shared_vectors_say() {
        let file = vectors("sync-state");
        let fingerprint = string(&file["fingerprint"], "fingerprint");
        let own_name = format!("{}.json", fingerprint::hash_hex(fingerprint.as_bytes()));
        for case in array(&file["cases"], "cases") {
            let name = string(&case["name"], "name");
            let now = case["now"]
                .as_str()
                .unwrap_or_else(|| string(&file["now"], "now"));
            let remotes = array(&case["devices"], "devices");
            for order in orders(remotes.len(), case["anyOrder"].as_bool().unwrap()) {
                let limit = Limit::from_now_text(now).unwrap();
                let context =
                    format!("sync-state.json: {name} (remotes on devices in order {order:?})");
                let folder = tempfile::tempdir().unwrap();
                for (device, &which) in order.iter().enumerate() {
                    let id = format!("{:016x}", device + 1);
                    put(
                        folder.path(),
                        &id,
                        &own_name,
                        &book_json(fingerprint, &remotes[which]),
                    );
                }
                if !case["own"].is_null() {
                    put(
                        folder.path(),
                        OWN,
                        &own_name,
                        &book_json(fingerprint, &case["own"]),
                    );
                }
                for extra in case["files"].as_array().into_iter().flatten() {
                    let file_name = match (extra["name"].as_str(), extra["nameOf"].as_str()) {
                        (Some(name), _) => name.to_string(),
                        (_, Some(of)) => format!("{}.json", fingerprint::hash_hex(of.as_bytes())),
                        _ => panic!("{context}: a file needs name or nameOf"),
                    };
                    let content = match extra["raw"].as_str() {
                        Some(raw) => raw.to_string(),
                        None => book_json(
                            extra["fingerprint"].as_str().unwrap_or(fingerprint),
                            &extra["state"],
                        ),
                    };
                    put(folder.path(), STRAY, &file_name, &content);
                }
                let mut snapshot = Snapshot::default();
                if !case["local"].is_null() {
                    let local = &case["local"];
                    snapshot.entries.push(Entry {
                        paths: vec![PATH.into()],
                        fingerprint: fingerprint.into(),
                        progress: local["progress"].as_f64().unwrap(),
                        finished: local["finished"].as_bool().unwrap(),
                        last_read_at: string(&local["lastReadAt"], "lastReadAt").into(),
                    });
                }
                let sync = Sync::from_settings(&Settings {
                    folder: folder.path().to_string_lossy().into_owned(),
                    device_id: OWN.into(),
                    ..Settings::default()
                })
                .unwrap();
                super::merge_states(&mut snapshot, sync.reader_states(&limit), &limit);
                let got: Vec<&Entry> = snapshot
                    .entries
                    .iter()
                    .filter(|entry| entry.fingerprint == fingerprint)
                    .collect();
                let expected = &case["expected"];
                match got.as_slice() {
                    [] => assert!(
                        expected.is_null(),
                        "{context}: no state, expected {expected}"
                    ),
                    [entry] => {
                        assert!(!expected.is_null(), "{context}: unexpected state {entry:?}");
                        assert_eq!(
                            (entry.last_read_at.as_str(), entry.progress, entry.finished),
                            (
                                string(&expected["lastReadAt"], "lastReadAt"),
                                expected["progress"].as_f64().unwrap(),
                                expected["finished"].as_bool().unwrap()
                            ),
                            "{context}"
                        );
                    }
                    many => panic!("{context}: {} entries for one book", many.len()),
                }
            }
        }
    }
}

/// 自分より新しい版のファイル (shared-format/vectors/newer-version.json)
#[cfg(test)]
mod newer_version_tests {
    use super::*;
    use crate::shared_format::newer_file;

    fn folder() -> (tempfile::TempDir, PathBuf, PathBuf, Sync) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Sync");
        fs::create_dir_all(&folder).unwrap();
        let shared = dir.path().join("shared");
        fs::create_dir_all(&shared).unwrap();
        let settings = set_folder(&shared, Some(&folder)).unwrap();
        let sync = Sync::from_settings(&settings).unwrap();
        (dir, folder, shared, sync)
    }

    #[test]
    fn files_from_a_newer_version_are_neither_read_nor_written() {
        let (_dir, folder, shared, sync) = folder();
        let other = "fedcba9876543210";
        let fingerprint = "v1:6:da01564fe7117561";

        // ほかの端末の新しい版の記録は取り込まない
        let theirs_library = sync.library_dir(other);
        fs::create_dir_all(&theirs_library).unwrap();
        fs::write(
            theirs_library.join(MARKS_FILE),
            newer_file("syncLibraryMarks"),
        )
        .unwrap();
        let theirs_books = sync.reader_books_dir(other);
        fs::create_dir_all(&theirs_books).unwrap();
        fs::write(
            theirs_books.join(book_file_name(fingerprint)),
            newer_file("syncBook"),
        )
        .unwrap();
        assert!(sync.library_records().is_empty());
        assert!(sync.reader_marks(fingerprint).is_empty());
        assert!(sync.reader_states(&Limit::now()).is_empty());

        // この端末のフォルダに新しい版のファイルがあれば、置き換えない
        let own = sync.own_library_dir().unwrap().join(MARKS_FILE);
        fs::write(&own, newer_file("syncLibraryMarks")).unwrap();
        let err = sync
            .write_library(&LibraryRecord::<Synced>::default())
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(
            fs::read_to_string(&own).unwrap(),
            newer_file("syncLibraryMarks")
        );

        // 設定: 読むときは無いのと同じ、変える操作は断る
        let settings = shared.join(SETTINGS_FILE);
        fs::write(&settings, newer_file("syncSettings")).unwrap();
        assert_eq!(load_settings(&shared), Settings::default());
        match set_folder(&shared, Some(&folder)) {
            Err(FolderError::Io(err)) => assert_eq!(err.kind(), std::io::ErrorKind::Unsupported),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            fs::read_to_string(&settings).unwrap(),
            newer_file("syncSettings")
        );
        assert!(!fs::read_dir(&shared)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains("broken")));
    }
}
