//! 登録したライブラリと、表紙を残すかの設定の保存。場所の検証は [`path`]。
//!
//! 画面で保存した場所 (<データディレクトリ>/settings.json) があればそれを使い、
//! 無ければ OS ごとの既定の場所を使う。
//!
//! ライブラリは複数登録でき、それぞれに id (lib-1, lib-2, …) を持たせる。
//! キャッシュは id ごとに分けてあるので、切り替えても走査し直さずに済む。

mod path;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::private_file;
pub use path::validate_library_path;

/// settings.json の版。形を変えたら (欄を足すだけでも) 上げる。これより新しい版のファイルは、
/// このビルドは読まず (既定値で動く)、書き直さない (crate::private_file)
const FORMAT_VERSION: u32 = 1;
/// 設定ファイルとして読む最大サイズ。これより大きいものは壊れているとみなす
const MAX_SETTINGS_BYTES: u64 = 64 * 1024;
/// 受け付けるパスの長さの上限
const MAX_PATH_BYTES: usize = 4096;
/// ライブラリの名前の長さの上限 (文字数)
pub const MAX_LIBRARY_NAME_CHARS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LibrarySource {
    Settings,
    Default,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredSettings {
    #[serde(default)]
    version: u32,
    /// 登録したライブラリ
    libraries: Option<Vec<StoredLibrary>>,
    current_library_id: Option<String>,
    /// 縮小した表紙をディスクに残すか。無ければ既定 (残す)
    cache_thumbnails: Option<bool>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoredLibrary {
    id: String,
    path: String,
    /// 利用者が付けた名前。無ければ画面はフォルダの名前を出す
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
}

/// 登録したライブラリ 1 件
#[derive(Clone, Debug, PartialEq)]
pub struct Library {
    /// lib-1, lib-2, … キャッシュのファイル名に使うので、この形だけを受け付ける
    pub id: String,
    pub path: PathBuf,
    /// 利用者が付けた名前 ([`normalize_library_name`] を通したもの)。空なら付けていない
    pub name: String,
}

/// ライブラリの名前を整える。前後の空白を除き、制御文字を空白にし、
/// [`MAX_LIBRARY_NAME_CHARS`] 文字で切る。画面には文字として出すだけ
pub fn normalize_library_name(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned
        .trim()
        .chars()
        .take(MAX_LIBRARY_NAME_CHARS)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// 登録したライブラリと、今選んでいるもの
#[derive(Clone, Default)]
struct Libraries {
    entries: Vec<Library>,
    current: Option<String>,
}

impl Libraries {
    fn current(&self) -> Option<&Library> {
        let id = self.current.as_deref()?;
        self.entries.iter().find(|library| library.id == id)
    }

    /// 次に使う id。今ある中でいちばん大きい番号の次
    fn next_id(&self) -> String {
        let highest = self
            .entries
            .iter()
            .filter_map(|library| library.id.strip_prefix("lib-"))
            .filter_map(|n| n.parse::<u32>().ok())
            .max()
            .unwrap_or(0);
        format!("lib-{}", highest + 1)
    }
}

/// キャッシュのファイル名に使うので、決まった形の id しか受け付けない
pub fn is_library_id(value: &str) -> bool {
    value
        .strip_prefix("lib-")
        .is_some_and(|n| !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// 縮小した表紙をディスクに残すかの既定。作り直しの手間が無いほうが速いので、既定は残す
pub const DEFAULT_CACHE_THUMBNAILS: bool = true;

pub struct Settings {
    file: PathBuf,
    home: PathBuf,
    libraries: Mutex<Libraries>,
    cache_thumbnails: Mutex<bool>,
    /// 起動したときにファイルを読めた (または無かった)。読めなかったときは既定値で動くが、
    /// ファイルには書かない (既定値で上書きすると、登録したライブラリがすべて消える)
    writable: bool,
}

impl Settings {
    /// 設定ファイルを読む。無い・壊れている・不正な値なら既定値を使う。壊れていれば脇へ
    /// 移し、今読めなければ既定値で動いてファイルには書かない (crate::private_file)
    pub fn load(file: PathBuf, home: PathBuf) -> Self {
        let (stored, writable) = match read_stored(&file) {
            Ok(stored) => (stored, true),
            Err(err) => {
                eprintln!("hayate-library: 設定を読めません: {err}");
                (StoredSettings::default(), false)
            }
        };
        let mut entries: Vec<Library> = stored
            .libraries
            .unwrap_or_default()
            .into_iter()
            .filter(|library| is_library_id(&library.id) && is_acceptable_path(&library.path))
            .map(|library| Library {
                id: library.id,
                path: PathBuf::from(library.path),
                name: normalize_library_name(&library.name),
            })
            .collect();
        entries.dedup_by(|a, b| a.id == b.id);

        // 選んでいたものが無くなっていたら、残っている先頭に戻す
        let current = stored
            .current_library_id
            .filter(|id| entries.iter().any(|library| &library.id == id))
            .or_else(|| entries.first().map(|library| library.id.clone()));

        Settings {
            file,
            home,
            libraries: Mutex::new(Libraries { entries, current }),
            cache_thumbnails: Mutex::new(
                stored.cache_thumbnails.unwrap_or(DEFAULT_CACHE_THUMBNAILS),
            ),
            writable,
        }
    }

    /// 登録したライブラリ
    pub fn libraries(&self) -> Vec<Library> {
        self.libraries
            .lock()
            .map(|guard| guard.entries.clone())
            .unwrap_or_default()
    }

    /// 今選んでいるライブラリ。1 つも登録していなければ None
    pub fn current_library(&self) -> Option<Library> {
        self.libraries
            .lock()
            .ok()
            .and_then(|guard| guard.current().cloned())
    }

    /// 検証済みの場所を登録して、それに切り替える。
    /// すでに同じ場所が登録されていれば、それに切り替えるだけ。返すのはその id
    pub fn add_library(&self, normalized: &Path) -> std::io::Result<String> {
        normalized
            .to_str()
            .filter(|s| is_acceptable_path(s))
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path"))?;

        self.update(|libraries| {
            let id = match libraries.entries.iter().find(|l| l.path == normalized) {
                Some(found) => found.id.clone(),
                None => {
                    let id = libraries.next_id();
                    libraries.entries.push(Library {
                        id: id.clone(),
                        path: normalized.to_path_buf(),
                        name: String::new(),
                    });
                    id
                }
            };
            libraries.current = Some(id.clone());
            Some(id)
        })
        .map(|id| id.unwrap_or_default())
    }

    /// 登録済みのライブラリに切り替える。知らない id なら false
    pub fn switch_library(&self, id: &str) -> std::io::Result<bool> {
        self.update(|libraries| {
            let known = libraries.entries.iter().any(|library| library.id == id);
            known.then(|| libraries.current = Some(id.to_string()))
        })
        .map(|switched| switched.is_some())
    }

    /// ライブラリの名前を変える (空にすると外す)。知らない id なら false
    pub fn rename_library(&self, id: &str, name: &str) -> std::io::Result<bool> {
        self.update(|libraries| {
            let library = libraries
                .entries
                .iter_mut()
                .find(|library| library.id == id)?;
            library.name = normalize_library_name(name);
            Some(())
        })
        .map(|renamed| renamed.is_some())
    }

    /// 登録から外す。外したのが選んでいたものなら、残りの先頭に切り替える。
    /// 返すのは、外した後に選んでいるライブラリ
    pub fn remove_library(&self, id: &str) -> std::io::Result<Option<Library>> {
        self.update(|libraries| {
            libraries.entries.retain(|library| library.id != id);
            if libraries.current.as_deref() == Some(id) {
                libraries.current = libraries.entries.first().map(|library| library.id.clone());
            }
            Some(libraries.current().cloned())
        })
        .map(Option::flatten)
    }

    /// 登録したライブラリを変える。`change` が None を返したら何も変えない。変えたものを
    /// ファイルに書けたときだけ、それを今の設定にする (書けなかったのに変わったままだと、
    /// 次に起動したときと食い違い、開いているキャッシュとも合わなくなる)
    fn update<R>(
        &self,
        change: impl FnOnce(&mut Libraries) -> Option<R>,
    ) -> std::io::Result<Option<R>> {
        let mut guard = self
            .libraries
            .lock()
            .map_err(|_| std::io::Error::other("settings lock"))?;
        let mut next = guard.clone();
        let Some(result) = change(&mut next) else {
            return Ok(None);
        };
        self.write(&next, self.cache_thumbnails())?;
        *guard = next;
        Ok(Some(result))
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn default_path(&self) -> PathBuf {
        default_library_path(&self.home)
    }

    /// 今のライブラリの場所。1 つも登録していなければ、OS ごとの既定の場所
    pub fn current(&self) -> (PathBuf, LibrarySource) {
        match self.current_library() {
            Some(library) => (library.path, LibrarySource::Settings),
            None => (self.default_path(), LibrarySource::Default),
        }
    }

    pub fn cache_thumbnails(&self) -> bool {
        self.cache_thumbnails
            .lock()
            .map(|on| *on)
            .unwrap_or(DEFAULT_CACHE_THUMBNAILS)
    }

    /// 縮小した表紙をディスクに残すかを保存する
    pub fn save_cache_thumbnails(&self, enabled: bool) -> std::io::Result<()> {
        let libraries = self
            .libraries
            .lock()
            .map_err(|_| std::io::Error::other("settings lock"))?;
        self.write(&libraries, enabled)?;
        if let Ok(mut guard) = self.cache_thumbnails.lock() {
            *guard = enabled;
        }
        Ok(())
    }

    /// 設定をまとめて書き出す。片方だけ変えても、もう片方が消えないように
    fn write(&self, libraries: &Libraries, cache_thumbnails: bool) -> std::io::Result<()> {
        if !self.writable {
            return Err(std::io::Error::other(
                "settings.json could not be read at startup, so it is not written over",
            ));
        }
        let stored = StoredSettings {
            version: FORMAT_VERSION,
            libraries: Some(
                libraries
                    .entries
                    .iter()
                    .filter_map(|library| {
                        Some(StoredLibrary {
                            id: library.id.clone(),
                            path: library.path.to_str()?.to_string(),
                            name: library.name.clone(),
                        })
                    })
                    .collect(),
            ),
            current_library_id: libraries.current().map(|library| library.id.clone()),
            cache_thumbnails: Some(cache_thumbnails),
        };
        private_file::write_json(&self.file, &stored)
    }
}

/// ライブラリの既定位置。どの OS でもホームフォルダの下の `Books`
pub fn default_library_path(home: &Path) -> PathBuf {
    home.join("Books")
}

fn is_acceptable_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PATH_BYTES
        && !value.chars().any(char::is_control)
        && Path::new(value).is_absolute()
}

fn read_stored(file: &Path) -> std::io::Result<StoredSettings> {
    private_file::read_versioned_for_update(file, MAX_SETTINGS_BYTES, FORMAT_VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_library_and_keeps_the_name() {
        let data = tempfile::tempdir().unwrap();
        let lib = crate::settings::path::tests::library_with_one_book();
        let home = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");
        let settings = Settings::load(file.clone(), home.path().to_path_buf());
        let id = settings.add_library(lib.path()).unwrap();
        assert!(settings.rename_library(&id, "  漫画\n棚  ").unwrap());
        assert!(!settings.rename_library("lib-99", "x").unwrap());
        let reloaded = Settings::load(file.clone(), home.path().to_path_buf());
        assert_eq!(reloaded.libraries()[0].name, "漫画 棚");
        // 空にすると名前を外す (ファイルにも書かない)
        reloaded.rename_library(&id, "   ").unwrap();
        assert_eq!(
            Settings::load(file.clone(), home.path().to_path_buf()).libraries()[0].name,
            ""
        );
        assert!(!std::fs::read_to_string(&file).unwrap().contains("\"name\""));
    }

    #[cfg(unix)]
    #[test]
    fn settings_that_cannot_be_read_at_startup_are_not_written_over() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let lib = crate::settings::path::tests::library_with_one_book();
        let home = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");
        let settings = Settings::load(file.clone(), home.path().to_path_buf());
        settings.add_library(lib.path()).unwrap();
        let before = std::fs::read(&file).unwrap();

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        // root はどのファイルも読めるので、確かめられない
        if std::fs::read(&file).is_err() {
            let unreadable = Settings::load(file.clone(), home.path().to_path_buf());
            assert!(unreadable.libraries().is_empty());
            assert!(unreadable.add_library(lib.path()).is_err());
            // 書けなかった変更は、今の設定にもしない
            assert!(unreadable.libraries().is_empty());
            assert!(unreadable.current_library().is_none());
            assert!(unreadable.save_cache_thumbnails(false).is_err());
            assert!(unreadable.cache_thumbnails());
        }
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn trims_a_long_name() {
        let long = "あ".repeat(MAX_LIBRARY_NAME_CHARS + 10);
        assert_eq!(
            normalize_library_name(&long).chars().count(),
            MAX_LIBRARY_NAME_CHARS
        );
    }
    use crate::settings::path::tests::library_with_one_book;
    use std::fs;

    #[test]
    fn saves_privately_and_reloads() {
        let data = tempfile::tempdir().unwrap();
        let lib = library_with_one_book();
        let home = tempfile::tempdir().unwrap();
        let file = data.path().join("app").join("settings.json");

        let settings = Settings::load(file.clone(), home.path().to_path_buf());
        assert_eq!(settings.current().1, LibrarySource::Default);

        settings.add_library(lib.path()).unwrap();
        assert_eq!(
            settings.current(),
            (lib.path().to_path_buf(), LibrarySource::Settings)
        );

        let reloaded = Settings::load(file.clone(), home.path().to_path_buf());
        assert_eq!(
            reloaded.current(),
            (lib.path().to_path_buf(), LibrarySource::Settings)
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(file.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn saves_the_thumbnail_setting_without_losing_the_library_path() {
        let data = tempfile::tempdir().unwrap();
        let lib = library_with_one_book();
        let home = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");

        let settings = Settings::load(file.clone(), home.path().to_path_buf());
        assert!(settings.cache_thumbnails(), "既定は残す");

        settings.add_library(lib.path()).unwrap();
        settings.save_cache_thumbnails(false).unwrap();

        let reloaded = Settings::load(file, home.path().to_path_buf());
        assert!(!reloaded.cache_thumbnails());
        assert_eq!(reloaded.current().0, lib.path(), "場所が消えていない");
    }

    #[test]
    fn keeps_several_libraries_and_switches_between_them() {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");
        let first = library_with_one_book();
        let second = library_with_one_book();

        let settings = Settings::load(file.clone(), home.path().to_path_buf());
        let first_id = settings.add_library(first.path()).unwrap();
        let second_id = settings.add_library(second.path()).unwrap();

        assert_eq!(first_id, "lib-1");
        assert_eq!(second_id, "lib-2");
        // 足したライブラリがそのまま選ばれる
        assert_eq!(settings.current().0, second.path());
        assert_eq!(settings.libraries().len(), 2);

        // 同じ場所をもう一度足しても増えず、そこに切り替わるだけ
        assert_eq!(settings.add_library(first.path()).unwrap(), first_id);
        assert_eq!(settings.libraries().len(), 2);
        assert_eq!(settings.current().0, first.path());

        assert!(settings.switch_library(&second_id).unwrap());
        assert!(!settings.switch_library("lib-99").unwrap(), "知らない id");

        let reloaded = Settings::load(file, home.path().to_path_buf());
        assert_eq!(reloaded.libraries().len(), 2);
        assert_eq!(reloaded.current().0, second.path(), "選んでいたものが残る");
    }

    #[test]
    fn removing_the_current_library_falls_back_to_another() {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");
        let first = library_with_one_book();
        let second = library_with_one_book();

        let settings = Settings::load(file.clone(), home.path().to_path_buf());
        settings.add_library(first.path()).unwrap();
        let second_id = settings.add_library(second.path()).unwrap();

        let current = settings.remove_library(&second_id).unwrap();
        assert_eq!(
            current.map(|library| library.path),
            Some(first.path().to_path_buf())
        );

        // 最後の 1 つを外したら、既定の場所に戻る
        settings.remove_library("lib-1").unwrap();
        assert_eq!(settings.current().1, LibrarySource::Default);
        assert!(settings.libraries().is_empty());

        let reloaded = Settings::load(file, home.path().to_path_buf());
        assert!(reloaded.libraries().is_empty());
    }

    #[test]
    fn only_accepts_ids_that_are_safe_as_file_names() {
        assert!(is_library_id("lib-1"));
        assert!(is_library_id("lib-123456789"));
        for invalid in [
            "lib-",
            "lib",
            "lib-a",
            "lib-1/../x",
            "../lib-1",
            "lib-1234567890",
            "",
        ] {
            assert!(!is_library_id(invalid), "{invalid}");
        }
    }

    #[test]
    fn drops_libraries_with_an_unusable_id_or_path() {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");
        // 絶対パスは OS で書き方が違う (Windows の "/ok" はドライブが無く、絶対パスではない)
        let books = home.path().join("books");
        let ok = home.path().join("ok");
        fs::write(
            &file,
            serde_json::json!({
                "libraries": [
                    {"id": "../evil", "path": books},
                    {"id": "lib-2", "path": "relative"},
                    {"id": "lib-3", "path": ok},
                ],
                "currentLibraryId": "../evil",
            })
            .to_string(),
        )
        .unwrap();

        let settings = Settings::load(file, home.path().to_path_buf());
        assert_eq!(settings.libraries().len(), 1);
        // 選んでいたものが弾かれたら、残った先頭に戻る
        assert_eq!(settings.current().0, ok);
    }

    #[test]
    fn ignores_broken_or_invalid_settings_files() {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");
        for content in [
            "{broken",
            r#"{"libraries":[{"id":"lib-1","path":"relative"}]}"#,
            r#"{"libraries":[{"id":"lib-1","path":123}]}"#,
        ] {
            fs::write(&file, content).unwrap();
            let settings = Settings::load(file.clone(), home.path().to_path_buf());
            assert_eq!(settings.current().1, LibrarySource::Default, "{content}");
            assert!(settings.cache_thumbnails(), "{content}");
        }
        // 表紙の設定が無ければ、既定のまま読める
        let books = home.path().join("books");
        fs::write(
            &file,
            serde_json::json!({"libraries": [{"id": "lib-1", "path": books}]}).to_string(),
        )
        .unwrap();
        let settings = Settings::load(file, home.path().to_path_buf());
        assert_eq!(settings.current().1, LibrarySource::Settings);
        assert!(settings.cache_thumbnails());
    }
}

/// 自分より新しい版のファイルは、読まず (既定値で動く)、書き直さない
#[cfg(test)]
mod newer_version_tests {
    use super::*;

    #[test]
    fn a_file_from_a_newer_version_is_not_read_or_written_over() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");
        let body = r#"{"version":99,"libraries":"a new shape","futureField":1}"#;
        std::fs::write(&file, body).unwrap();
        let settings = Settings::load(file.clone(), data.path().to_path_buf());
        let err = settings.save_cache_thumbnails(false).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Other);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), body);
        assert_eq!(std::fs::read_dir(data.path()).unwrap().count(), 1);
    }

    #[test]
    fn the_version_is_written() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("settings.json");
        let settings = Settings::load(file.clone(), data.path().to_path_buf());
        settings.save_cache_thumbnails(false).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(written["version"], FORMAT_VERSION);
    }
}
