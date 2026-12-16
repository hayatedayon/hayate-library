//! 設定・ライブラリの登録と切り替え・端末間の同期のフォルダ・ライセンス。

use std::path::{Path, PathBuf};

use crate::book_files::{self, Priority};
use crate::error::UserError;
use crate::settings::{Library, LibrarySource};
use crate::{
    db, db_file_name, ingest_reading_state, internal, licenses, settings, sync,
    thumbnails_dir_name, AppState, CommandResult,
};

pub(crate) struct SettingsView {
    pub(crate) library_path: String,
    pub(crate) source: LibrarySource,
    pub(crate) exists: bool,
    pub(crate) default_library_path: String,
    /// 縮小した表紙をディスクに残すか
    pub(crate) cache_thumbnails: bool,
}

pub(crate) fn get_settings(state: &AppState) -> CommandResult<SettingsView> {
    let (path, source) = state.settings.current();
    Ok(SettingsView {
        exists: path.is_dir(),
        library_path: path.display().to_string(),
        source,
        default_library_path: state.settings.default_path().display().to_string(),
        cache_thumbnails: state.settings.cache_thumbnails(),
    })
}

/// 縮小した表紙をディスクに残すかを変える。オフにしたときは、残してあるものを消す
pub(crate) fn set_cache_thumbnails(state: &AppState, enabled: bool) -> CommandResult<()> {
    state
        .settings
        .save_cache_thumbnails(enabled)
        .map_err(internal)?;
    // 設定を変えてからライブラリを受け取る。切り替えと重なっても、切り替えた側が差し替えた
    // 後で設定を当て直すので (use_library)、どちらかが新しいライブラリに今の設定を当てる
    state.library().thumbnails.set_enabled(enabled);
    Ok(())
}

/// 同じ本の複数のファイルから代表を選ぶ優先 (設定ファイルに保存したもの)
pub(crate) fn get_format_priority(state: &AppState) -> Priority {
    state.settings.format_priority()
}

/// 優先を保存する。代表の選び直しは、画面を閉じるときに 1 回だけ ([`apply_format_priority`])
pub(crate) fn set_format_priority(state: &AppState, priority: &Priority) -> CommandResult<()> {
    state
        .settings
        .save_format_priority(priority)
        .map_err(internal)
}

/// 保存した優先で、今のライブラリの本の代表を選び直す。DB の中だけで済み (フォルダは読まない)、
/// 前に選び直したときと同じ優先なら何もしない。代表が替わった本の数を返す
pub(crate) fn apply_format_priority(state: &AppState) -> CommandResult<usize> {
    let library = state.library();
    apply_priority_to(state, &library)
}

pub(crate) fn apply_priority_to(
    state: &AppState,
    library: &crate::OpenLibrary,
) -> CommandResult<usize> {
    let priority = state.settings.format_priority();
    let conn = library.ingest_db.lock().map_err(internal)?;
    book_files::apply_priority(&conn, &priority)
        .map(|changes| changes.len())
        .map_err(internal)
}

pub(crate) struct SaveResult {
    /// 見つかった本の数 (覗いた範囲で)
    pub(crate) books_found: usize,
}

pub(crate) struct LibraryView {
    pub(crate) id: String,
    pub(crate) path: String,
    /// 利用者が付けた名前。空なら付けていない
    pub(crate) name: String,
    /// フォルダが今あるか (NAS をつないでいないときは false)
    pub(crate) exists: bool,
    pub(crate) current: bool,
}

/// 登録したライブラリの一覧
pub(crate) fn list_libraries(state: &AppState) -> CommandResult<Vec<LibraryView>> {
    let current = state.settings.current_library().map(|library| library.id);
    Ok(state
        .settings
        .libraries()
        .into_iter()
        .map(|library| LibraryView {
            exists: library.path.is_dir(),
            path: library.path.display().to_string(),
            name: library.name,
            current: current.as_deref() == Some(library.id.as_str()),
            id: library.id,
        })
        .collect())
}

/// ライブラリを登録して、それに切り替える。すでに登録済みの場所なら切り替えるだけ
pub(crate) fn add_library(state: &AppState, library_path: &str) -> CommandResult<SaveResult> {
    let saved = with_settings_lock(state, || {
        let validated = settings::validate_library_path(library_path, state.settings.home())?;
        let id = state
            .settings
            .add_library(&validated.normalized)
            .map_err(internal)?;
        let library = Library {
            id,
            path: validated.normalized.clone(),
            name: String::new(),
        };
        state.use_library(Some(&library), Some(&validated.real))?;
        Ok(SaveResult {
            books_found: validated.books_found,
        })
    })?;
    ingest_after_switching(state);
    Ok(saved)
}

/// 切り替えたライブラリのキャッシュに、今の読書状態を映す (画面はこの後で一覧を読み込み直す)。
/// 取り込めなくても切り替えは済んでいる
fn ingest_after_switching(state: &AppState) {
    let _ = ingest_reading_state(state);
}

/// 登録済みのライブラリに切り替える
pub(crate) fn switch_library(state: &AppState, id: &str) -> CommandResult<()> {
    with_settings_lock(state, || {
        if !state.settings.switch_library(id).map_err(internal)? {
            return Err(UserError::new("unknownLibrary"));
        }
        let library = state.settings.current_library();
        state.use_library(library.as_ref(), None)
    })?;
    ingest_after_switching(state);
    Ok(())
}

/// ライブラリの名前を変える (空にすると外す)
pub(crate) fn rename_library(state: &AppState, id: &str, name: &str) -> CommandResult<()> {
    with_settings_lock(state, || {
        if !state.settings.rename_library(id, name).map_err(internal)? {
            return Err(UserError::new("unknownLibrary"));
        }
        Ok(())
    })
}

/// 登録から外し、そのライブラリのキャッシュを消す。本そのものには触らない
pub(crate) fn remove_library(state: &AppState, id: &str) -> CommandResult<()> {
    with_settings_lock(state, || {
        if !settings::is_library_id(id) {
            return Err(UserError::new("unknownLibrary"));
        }
        let was_current = state
            .settings
            .current_library()
            .is_some_and(|library| library.id == id);
        let remaining = state.settings.remove_library(id).map_err(internal)?;
        // 外したキャッシュを開いたままにしないよう、先に切り替える
        if was_current {
            state.use_library(remaining.as_ref(), None)?;
        }
        discard_library_cache(&state.data_dir, id);
        Ok(())
    })?;
    ingest_after_switching(state);
    Ok(())
}

/// スキャンや設定の保存と重ならないようにしてから走らせる
fn with_settings_lock<T>(
    state: &AppState,
    action: impl FnOnce() -> CommandResult<T>,
) -> CommandResult<T> {
    {
        let mut status = state.status()?;
        if status.scanning || status.saving_settings {
            return Err(UserError::new("settingsBusy"));
        }
        status.saving_settings = true;
    }
    let result = action();
    if let Ok(mut status) = state.status.lock() {
        status.saving_settings = false;
    }
    result
}

/// 登録から外したライブラリのキャッシュを消す。消せなくても実害は無いので黙って諦める
fn discard_library_cache(data_dir: &Path, id: &str) {
    let db = data_dir.join(db_file_name(id));
    for suffix in ["", "-wal", "-shm"] {
        let mut path = db.clone().into_os_string();
        path.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(path));
    }
    let _ = std::fs::remove_dir_all(data_dir.join(thumbnails_dir_name(id)));
}

// --------------------------------------------------
// 端末間の同期
// --------------------------------------------------
/// 同期しているフォルダ。同期していなければ空
pub(crate) fn sync_folder(state: &AppState) -> String {
    sync::load_settings(&state.shared_dir).folder
}

/// 同期のフォルダを変える。`folder` は OS のダイアログで選んだもの。None なら同期をやめる
/// (フォルダに書いたものは残す)。新しい同期のフォルダを返す
pub(crate) fn set_sync_folder(state: &AppState, folder: Option<&Path>) -> CommandResult<String> {
    let settings = sync::set_folder(&state.shared_dir, folder).map_err(|err| {
        eprintln!("hayate-library: 同期の設定を保存できません: {err}");
        UserError::new(if folder.is_some() {
            "syncFolderUnusable"
        } else {
            "syncSettingsNotSaved"
        })
    })?;
    // ほかの端末の分が入る・抜けるので、取り込み直してから返す (画面はこの後で一覧を
    // 読み込み直す)
    {
        let library = state.library();
        let conn = library.ingest_db.lock().map_err(internal)?;
        db::invalidate_reading_state(&conn).map_err(internal)?;
    }
    ingest_reading_state(state)?;
    Ok(settings.folder)
}

/// 設定画面の「ライセンス」に出す条文 (`licenses.rs`)
pub(crate) fn get_licenses() -> licenses::Licenses {
    licenses::licenses()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use crate::library::QueryParams;
    use crate::reading_marks::Status as Mark;
    use crate::test_support::{add_book, Env};
    use crate::{get_book, get_book_view, get_stats, list_books, scan_library, set_reading_mark};
    use rusqlite::OptionalExtension;

    /// 優先を保存して選び直すと、フォルダを読み直さずに代表が替わる。詳細の「ほかの形式」は、
    /// 代表でないファイルを優先の順に出し、読書状態のキャッシュは無効になる。同じ優先で選び直しても、
    /// 走査し直しても、何も替わらない
    #[test]
    fn changing_the_priority_changes_the_primary_and_the_other_formats() {
        use crate::book_files::{Kind, Priority};
        let env = Env::new();
        let root = env.library("Books");
        let epub = add_book(&root, "Alpha", None);
        fs::write(epub.with_extension("mobi"), b"mobi").unwrap();
        fs::write(epub.with_extension("pdf"), b"%PDF-1.4").unwrap();
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        // 画面が読むのは get_book_view。get_book (コマンド) も同じ並びを返す
        let other = |env: &Env| -> Vec<(String, String)> {
            let names = |files: Vec<crate::book_files::OtherFile>| -> Vec<(String, String)> {
                files
                    .into_iter()
                    .map(|file| (file.format.to_string(), file.name))
                    .collect()
            };
            let from_view = names(get_book_view(&env.state, id).unwrap().book.other_files);
            assert_eq!(
                from_view,
                names(get_book(&env.state, id).unwrap().other_files)
            );
            from_view
        };
        let format = |env: &Env| get_book(&env.state, id).unwrap().summary.format;
        assert_eq!(format(&env).as_str(), "epub");
        assert_eq!(
            other(&env),
            [
                ("MOBI".to_string(), "book.mobi".to_string()),
                ("PDF".to_string(), "book.pdf".to_string())
            ]
        );
        // 何も変えなければ、選び直しは何もしない
        assert_eq!(apply_format_priority(&env.state).unwrap(), 0);

        // 読書状態を取り込んだ印があるとき、代表が替わると無効になる
        env.state
            .library()
            .ingest_db
            .lock()
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('reading_state_mtime', 'x')",
                [],
            )
            .unwrap();
        set_format_priority(
            &env.state,
            &Priority::with_kinds(&[Kind::Pdf, Kind::Epub, Kind::Mobi]),
        )
        .unwrap();
        assert_eq!(get_format_priority(&env.state).kinds[0], Kind::Pdf);
        assert_eq!(apply_format_priority(&env.state).unwrap(), 1);
        assert_eq!(format(&env).as_str(), "pdf");
        assert_eq!(
            other(&env),
            [
                ("EPUB".to_string(), "book.epub".to_string()),
                ("MOBI".to_string(), "book.mobi".to_string())
            ]
        );
        let stamp: Option<String> = env
            .state
            .library()
            .ingest_db
            .lock()
            .unwrap()
            .query_row(
                "SELECT value FROM meta WHERE key = 'reading_state_mtime'",
                [],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(stamp, None);
        assert_eq!(apply_format_priority(&env.state).unwrap(), 0);
        // 走査し直しても、フォルダは読み直さず、代表も元に戻らない
        let again = env.rescan();
        assert_eq!((again.updated, again.skipped), (0, 1));
        assert_eq!(format(&env).as_str(), "pdf");

        // 既定に戻せば、EPUB に戻る
        set_format_priority(&env.state, &Priority::default()).unwrap();
        assert_eq!(apply_format_priority(&env.state).unwrap(), 1);
        assert_eq!(format(&env).as_str(), "epub");
    }

    /// 設定を保存できなければ、優先は変わらない (設定ファイルが読めなかったとき)
    #[test]
    fn a_priority_that_could_not_be_saved_is_not_applied() {
        use crate::book_files::{Kind, Priority};
        let env = Env::new();
        let file = env.state.data_dir().join("settings.json");
        fs::create_dir_all(&file).unwrap();
        // settings.json の場所がフォルダ: 書けない
        let result = set_format_priority(&env.state, &Priority::with_kinds(&[Kind::Pdf]));
        assert!(result.is_err());
        assert_eq!(get_format_priority(&env.state), Priority::default());
    }

    #[test]
    fn a_library_is_listed_once_it_is_added_and_scanned() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);

        let saved = add_library(&env.state, root.to_str().unwrap()).unwrap();
        assert_eq!(saved.books_found, 2);
        // 登録しただけでは走査しない
        assert!(env.titles().is_empty());

        let progress = scan_library(&env.state).unwrap();
        assert_eq!((progress.total, progress.updated), (2, 2));
        assert_eq!(env.titles(), ["Alpha", "Beta"]);
        let stats = get_stats(&env.state).unwrap();
        assert_eq!((stats.total_books, stats.total_authors), (2, 1));

        let settings = get_settings(&env.state).unwrap();
        assert_eq!(settings.library_path, root.display().to_string());
        assert!(matches!(settings.source, LibrarySource::Settings));
        assert!(settings.exists);
    }

    #[test]
    fn opens_the_default_place_until_a_library_is_added() {
        let env = Env::new();
        let settings = get_settings(&env.state).unwrap();
        assert!(matches!(settings.source, LibrarySource::Default));
        assert_eq!(settings.library_path, settings.default_library_path);
        assert!(!settings.exists);
        assert!(list_libraries(&env.state).unwrap().is_empty());
    }

    #[test]
    fn refuses_a_library_path_that_is_not_a_folder() {
        let env = Env::new();
        let missing = env.home.join("missing");
        let err = add_library(&env.state, missing.to_str().unwrap())
            .err()
            .unwrap();
        assert_eq!(err.code, "folderNotFound");
        assert_eq!(
            add_library(&env.state, "  ").err().unwrap().code,
            "pathEmpty"
        );
        assert!(list_libraries(&env.state).unwrap().is_empty());
    }

    #[test]
    fn each_library_keeps_its_own_cache_across_switches() {
        let env = Env::new();
        let novels = env.library("Novels");
        let comics = env.library("Comics");
        add_book(&novels, "Novel", None);
        add_book(&comics, "Comic", None);
        env.add_and_scan(&novels);
        env.add_and_scan(&comics);
        assert_eq!(env.titles(), ["Comic"]);

        let libraries = list_libraries(&env.state).unwrap();
        assert_eq!(libraries.len(), 2);
        let first = &libraries[0];
        assert_eq!(first.path, novels.display().to_string());
        assert!(!first.current && libraries[1].current);

        // 走査し直さずに、前の走査の結果が出る
        switch_library(&env.state, &first.id).unwrap();
        assert_eq!(env.titles(), ["Novel"]);
        assert_eq!(
            switch_library(&env.state, "lib-99").err().unwrap().code,
            "unknownLibrary"
        );
        assert_eq!(env.titles(), ["Novel"]);
    }

    #[test]
    fn adding_a_library_again_switches_to_it_without_a_second_entry() {
        let env = Env::new();
        let root = env.library("Books");
        let other = env.library("Other");
        env.add_and_scan(&root);
        env.add_and_scan(&other);
        add_library(&env.state, root.to_str().unwrap()).unwrap();
        let libraries = list_libraries(&env.state).unwrap();
        assert_eq!(libraries.len(), 2);
        assert!(libraries[0].current);
    }

    #[test]
    fn removing_a_library_discards_its_cache_but_not_its_books() {
        let env = Env::new();
        let novels = env.library("Novels");
        let comics = env.library("Comics");
        let epub = add_book(&novels, "Novel", None);
        add_book(&comics, "Comic", None);
        env.add_and_scan(&novels);
        env.add_and_scan(&comics);
        switch_library(&env.state, "lib-1").unwrap();
        let data_dir = env.state.data_dir().to_path_buf();
        assert!(data_dir.join(db_file_name("lib-1")).exists());

        remove_library(&env.state, "lib-1").unwrap();
        // 外したのが開いていたものなら、残りに切り替える
        assert_eq!(env.titles(), ["Comic"]);
        let libraries = list_libraries(&env.state).unwrap();
        assert_eq!(libraries.len(), 1);
        assert!(libraries[0].current);
        for suffix in ["", "-wal", "-shm"] {
            let name = format!("{}{suffix}", db_file_name("lib-1"));
            assert!(!data_dir.join(name).exists(), "{suffix}");
        }
        assert!(!data_dir.join(thumbnails_dir_name("lib-1")).exists());
        assert!(epub.exists());
        // 知らない id やファイル名に使えない id は受けない
        assert_eq!(
            remove_library(&env.state, "../lib-2").err().unwrap().code,
            "unknownLibrary"
        );
        assert!(data_dir.join(db_file_name("lib-2")).exists());
    }

    #[test]
    fn names_a_library_and_refuses_an_unknown_one() {
        let env = Env::new();
        let root = env.library("Books");
        env.add_and_scan(&root);
        rename_library(&env.state, "lib-1", "  小説の棚  ").unwrap();
        assert_eq!(list_libraries(&env.state).unwrap()[0].name, "小説の棚");
        assert_eq!(
            rename_library(&env.state, "lib-2", "x").err().unwrap().code,
            "unknownLibrary"
        );
    }

    #[test]
    fn says_a_library_is_missing_when_its_folder_is_gone() {
        let env = Env::new();
        let root = env.library("Books");
        env.add_and_scan(&root);
        fs::remove_dir_all(&root).unwrap();
        assert!(!list_libraries(&env.state).unwrap()[0].exists);
        assert!(!get_settings(&env.state).unwrap().exists);
    }

    #[test]
    fn does_not_change_settings_or_scan_while_the_other_is_running() {
        let env = Env::new();
        let root = env.library("Books");
        env.add_and_scan(&root);

        env.state.status().unwrap().scanning = true;
        let other = env.library("Other");
        assert_eq!(
            add_library(&env.state, other.to_str().unwrap())
                .err()
                .unwrap()
                .code,
            "settingsBusy"
        );
        assert_eq!(
            remove_library(&env.state, "lib-1").err().unwrap().code,
            "settingsBusy"
        );
        assert_eq!(scan_library(&env.state).err().unwrap().code, "scanBusy");
        env.state.status().unwrap().scanning = false;

        env.state.status().unwrap().saving_settings = true;
        assert_eq!(scan_library(&env.state).err().unwrap().code, "scanBusy");
        env.state.status().unwrap().saving_settings = false;

        // 終わった後は、どちらもできる (印が残らない)
        scan_library(&env.state).unwrap();
        assert!(!env.state.scan_status().scanning);
        rename_library(&env.state, "lib-1", "x").unwrap();
        assert!(!env.state.status().unwrap().saving_settings);
    }

    #[test]
    fn keeps_whether_to_cache_covers_across_a_restart() {
        let env = Env::new();
        let root = env.library("Books");
        env.add_and_scan(&root);
        assert!(get_settings(&env.state).unwrap().cache_thumbnails);
        set_cache_thumbnails(&env.state, false).unwrap();
        assert!(!get_settings(&env.state).unwrap().cache_thumbnails);

        let reopened = AppState::open(&env.local, env.home.clone()).unwrap();
        assert!(!get_settings(&reopened).unwrap().cache_thumbnails);
        // 前回のライブラリをそのまま開く
        assert_eq!(
            list_books(&reopened, QueryParams::default())
                .unwrap()
                .books
                .len(),
            0
        );
        assert_eq!(
            get_settings(&reopened).unwrap().library_path,
            root.display().to_string()
        );
    }

    #[test]
    fn shares_the_marks_through_a_sync_folder_without_paths() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        set_reading_mark(&env.state, env.id("Alpha"), Some(Mark::Finished)).unwrap();
        assert_eq!(sync_folder(&env.state), "");

        let folder = env.home.join("Sync");
        fs::create_dir_all(&folder).unwrap();
        let chosen = set_sync_folder(&env.state, Some(&folder)).unwrap();
        assert_eq!(chosen, folder.to_str().unwrap());
        assert_eq!(sync_folder(&env.state), chosen);

        let devices: Vec<_> = fs::read_dir(folder.join("hayate-sync").join("devices"))
            .unwrap()
            .collect();
        assert_eq!(devices.len(), 1);
        let own = devices[0].as_ref().unwrap().path();
        let written = fs::read_to_string(own.join("library").join("marks.json")).unwrap();
        assert!(written.contains("finished"));
        assert!(!written.contains(root.to_str().unwrap()));

        // 選べないフォルダは受けず、今の設定は変えない
        let missing = env.home.join("missing");
        assert_eq!(
            set_sync_folder(&env.state, Some(&missing))
                .err()
                .unwrap()
                .code,
            "syncFolderUnusable"
        );
        assert_eq!(sync_folder(&env.state), chosen);
        assert_eq!(set_sync_folder(&env.state, None).unwrap(), "");
        assert_eq!(sync_folder(&env.state), "");
    }
}
