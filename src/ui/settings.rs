//! 設定: 登録したライブラリ、表示言語、縮小した表紙を残すか、端末間の同期、ライセンス。
//!
//! ライブラリは複数登録でき、一覧から切り替えられる。キャッシュはライブラリごとに分かれて
//! いるので、切り替えても走査し直さずに表示できる。入力欄は新しいライブラリを足すための
//! もので、すでに登録した場所を入れたときは切り替えになる。
//!
//! 初回起動 (ライブラリの場所をまだ保存していないとき) は first-run として開き、場所を
//! 保存するまで閉じられないようにする。
//!
//! フォルダは OS のダイアログ (rfd) で選ぶ。Linux では xdg-desktop-portal を使う。

use std::path::PathBuf;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::version_report;
use super::{
    background, error_status, no_status, status, Controller, FormatItem, LibraryEntry,
    LicenseChunk, Messages, Prefs, StatusKind, Theme,
};
use crate::book_files::Priority;
use crate::settings::LibrarySource;
use crate::SettingsView;

/// ライセンスの条文を分ける行数。1 つのかたまりを組むのが重くならない大きさ
const LICENSE_CHUNK_LINES: usize = 60;

#[derive(Default)]
pub struct SettingsState {
    /// 登録したライブラリ
    pub libraries: Vec<LibraryEntry>,
    first_run: bool,
    /// 読み込んだライセンスの条文 (はじめて開いたときに 1 回だけ読む)
    licenses: Option<Vec<LicenseChunk>>,
    generation: i32,
    /// 優先の設定の、いま画面に出している順 (保存したもの)
    priority: Priority,
    /// 開いてから優先を変えた。閉じるときに、代表を 1 回だけ選び直す
    priority_changed: bool,
}

impl Controller {
    pub(super) fn wire_settings(self: &Rc<Self>) {
        let prefs = self.window.global::<Prefs>();
        let label = concat!("Hayate Library ", env!("CARGO_PKG_VERSION"));
        prefs.set_version_label(label.into());
        background(
            &self.state,
            |_| {
                version_report::report_line(
                    label,
                    &version_report::os_name(),
                    std::env::consts::ARCH,
                )
            },
            |c, report| c.window.global::<Prefs>().set_version_report(report.into()),
        );
        let weak = Rc::downgrade(self);
        let this = move || weak.upgrade();

        let c = this.clone();
        prefs.on_close(move || {
            if let Some(controller) = c() {
                controller.close_settings();
            }
        });
        let c = this.clone();
        prefs.on_language_selected(move |index| {
            if let Some(controller) = c() {
                controller.language_selected(index);
            }
        });
        let c = this.clone();
        prefs.on_theme_selected(move |index| {
            if let Some(controller) = c() {
                controller.theme_selected(index);
            }
        });
        let c = this.clone();
        prefs.on_cache_toggled(move |enabled| {
            if let Some(controller) = c() {
                controller.toggle_cache_thumbnails(enabled);
            }
        });
        let c = this.clone();
        prefs.on_choose_sync(move || {
            if let Some(controller) = c() {
                controller.choose_sync_folder();
            }
        });
        let c = this.clone();
        prefs.on_stop_sync(move || {
            if let Some(controller) = c() {
                controller.change_sync(None);
            }
        });
        let c = this.clone();
        prefs.on_switch_library(move |id| {
            if let Some(controller) = c() {
                controller.switch_library(id.to_string());
            }
        });
        let c = this.clone();
        prefs.on_remove_library(move |id| {
            if let Some(controller) = c() {
                controller.remove_library(id.to_string());
            }
        });
        let c = this.clone();
        prefs.on_rename_library(move |id, name| {
            if let Some(controller) = c() {
                controller.rename_library(id.to_string(), name.to_string());
            }
        });
        let c = this.clone();
        prefs.on_browse(move || {
            if let Some(controller) = c() {
                controller.browse_library_folder();
            }
        });
        let c = this.clone();
        prefs.on_save(move || {
            if let Some(controller) = c() {
                controller.save_library();
            }
        });
        let c = this.clone();
        prefs.on_format_moved(move |index, delta| {
            if let Some(controller) = c() {
                controller.move_format(index, delta);
            }
        });
        let c = this.clone();
        prefs.on_extension_moved(move |item, index, delta| {
            if let Some(controller) = c() {
                controller.move_extension(item, index, delta);
            }
        });
        let c = this.clone();
        prefs.on_open_licenses(move || {
            if let Some(controller) = c() {
                controller.open_licenses();
            }
        });
        let c = this;
        prefs.on_close_licenses(move || {
            if let Some(controller) = c() {
                controller.window.global::<Prefs>().set_licenses_open(false);
            }
        });
    }

    // --------------------------------------------------
    // 起動
    // --------------------------------------------------

    /// 起動したときの読み込み。ライブラリの場所をまだ保存していなければ初回起動とみなし、
    /// 最初に場所を設定してもらう
    ///
    /// 前回から Hayate Reader やほかの端末で読んだ分の取り込みは、一覧を出してから始める
    /// (一覧は DB のキャッシュにある前回の読書状態で出し、取り込みで変わったカードだけを
    /// 後から差し替える)。同期のフォルダに本が多い・遅いディスクにあると取り込みは数秒から
    /// 数十秒かかるので、一覧の表示を待たせない
    pub(super) fn start_loading(self: &Rc<Self>) {
        background(
            &self.state,
            |state| crate::get_settings(state),
            |c, settings| {
                let settings = settings.ok();
                let first_run = settings
                    .as_ref()
                    .is_some_and(|settings| settings.source == LibrarySource::Default);
                if first_run {
                    c.open_settings_with(true, settings.as_ref());
                }
                c.load_stats();
                c.load_libraries();
                c.check_reader_app();
                // アプリの更新でキャッシュが作り直されたときなど、本が 1 冊も無ければ進捗を
                // 見せてスキャンする。本があれば、足された本を拾うために裏で差分スキャンする
                let scan = settings.is_some_and(|settings| !first_run && settings.exists);
                c.load_books(
                    false,
                    Some(Box::new(move |c: &Rc<Controller>| {
                        c.ingest();
                        if scan {
                            let quiet = c.list_total() > 0;
                            c.start_scan(quiet);
                        }
                    })),
                );
            },
        );
    }

    // --------------------------------------------------
    // 設定の画面
    // --------------------------------------------------

    pub(super) fn open_settings(self: &Rc<Self>, first_run: bool) {
        self.open_settings_with(first_run, None);
    }

    /// 設定の画面を開く。`info` があれば、設定を問い合わせ直さずに使う
    fn open_settings_with(self: &Rc<Self>, first_run: bool, info: Option<&SettingsView>) {
        let prefs = self.window.global::<Prefs>();
        let generation = {
            let mut settings = self.settings.borrow_mut();
            settings.first_run = first_run;
            settings.generation += 1;
            settings.generation
        };
        prefs.set_status(no_status());
        prefs.set_cache_status(no_status());
        prefs.set_sync_status(no_status());
        prefs.set_first_run(first_run);
        self.show_language_choices();
        prefs.set_theme_index(self.preferences.borrow().theme as i32);
        self.show_format_priority(crate::get_format_priority(&self.state));
        prefs.set_format_status(no_status());
        prefs.set_generation(generation);
        prefs.set_open(true);
        prefs.set_organization_status(no_status());
        self.load_collections();
        self.load_sync_folder();
        self.load_libraries();
        match info {
            Some(info) => self.show_settings(info),
            None => background(
                &self.state,
                |state| crate::get_settings(state),
                |c, info| match info {
                    Ok(info) => c.show_settings(&info),
                    Err(err) => c.window.global::<Prefs>().set_status(error_status(&err)),
                },
            ),
        }
    }

    fn show_settings(&self, info: &SettingsView) {
        let prefs = self.window.global::<Prefs>();
        let first_run = self.settings.borrow().first_run;
        prefs.set_cache_thumbnails(info.cache_thumbnails);
        if first_run {
            // 既定の場所にフォルダがあれば、そのまま保存できるよう入れておく
            prefs.set_path_text(if info.exists {
                info.library_path.as_str().into()
            } else {
                SharedString::new()
            });
            prefs.set_path_placeholder(info.default_library_path.as_str().into());
            prefs.set_source_note(if info.exists { 3 } else { 0 });
            prefs.set_folder_missing(false);
        } else if info.source == LibrarySource::Default {
            // 保存したライブラリが無く、既定の場所を見ている。その場所を入れておき、保存すれば
            // 登録になる
            prefs.set_path_text(info.library_path.as_str().into());
            prefs.set_path_placeholder(SharedString::new());
            prefs.set_source_note(2);
            prefs.set_folder_missing(!info.exists);
        } else {
            // この欄はライブラリを足すためのもの。今のライブラリは上の一覧にあるので、欄は空に
            // しておく (今の場所が入っていると、今の設定を直す欄に見える)
            prefs.set_path_text(SharedString::new());
            prefs.set_path_placeholder(info.default_library_path.as_str().into());
            prefs.set_source_note(0);
            prefs.set_folder_missing(false);
        }
    }

    /// 閉じられる状態なら閉じる。初回の設定が済むまでは何もしない
    fn close_settings(self: &Rc<Self>) {
        if self.settings.borrow().first_run {
            return;
        }
        let prefs = self.window.global::<Prefs>();
        prefs.set_open(false);
        prefs.set_status(no_status());
        prefs.set_cache_status(no_status());
        prefs.set_format_status(no_status());
        self.apply_format_priority();
    }

    // --------------------------------------------------
    // 同じ本の複数の形式の優先
    // --------------------------------------------------

    /// 優先を画面に出す。項目の順と、拡張子が複数ある項目の中の順
    fn show_format_priority(&self, priority: Priority) {
        let items: Vec<FormatItem> = priority
            .kinds
            .iter()
            .map(|kind| FormatItem {
                key: kind.key().into(),
                extensions: if crate::book_files::default_extensions(*kind).len() > 1 {
                    ModelRc::new(VecModel::from(
                        priority
                            .extensions_of(*kind)
                            .into_iter()
                            .map(SharedString::from)
                            .collect::<Vec<_>>(),
                    ))
                } else {
                    ModelRc::default()
                },
            })
            .collect();
        let prefs = self.window.global::<Prefs>();
        // 項目の数が同じなら、行を作り直さず中身だけ入れ替える。押したボタンが消えると、
        // キーボードの焦点が失われ、Esc で設定を閉じられなくなる
        let current = prefs.get_format_items();
        match current.as_any().downcast_ref::<VecModel<FormatItem>>() {
            Some(model) if model.row_count() == items.len() => {
                for (row, mut item) in items.into_iter().enumerate() {
                    // 項目の中の拡張子の行も同じ。数が同じなら、今の行の中身だけ入れ替える
                    if let Some(old) = model.row_data(row) {
                        let same = old
                            .extensions
                            .as_any()
                            .downcast_ref::<VecModel<SharedString>>();
                        if let Some(inner) = same {
                            if inner.row_count() == item.extensions.row_count() {
                                for (at, name) in item.extensions.iter().enumerate() {
                                    inner.set_row_data(at, name);
                                }
                                item.extensions = old.extensions.clone();
                            }
                        }
                    }
                    model.set_row_data(row, item);
                }
            }
            _ => prefs.set_format_items(ModelRc::new(VecModel::from(items))),
        }
        self.settings.borrow_mut().priority = priority;
    }

    /// 項目を動かす
    fn move_format(self: &Rc<Self>, index: i32, delta: i32) {
        let mut priority = self.settings.borrow().priority.clone();
        let (Ok(index), Ok(delta)) = (usize::try_from(index), isize::try_from(delta)) else {
            return;
        };
        if priority.move_kind(index, delta) {
            self.save_format_priority(priority);
        }
    }

    /// 項目の中の拡張子を動かす
    fn move_extension(self: &Rc<Self>, item: i32, index: i32, delta: i32) {
        let mut priority = self.settings.borrow().priority.clone();
        let (Ok(item), Ok(index), Ok(delta)) = (
            usize::try_from(item),
            usize::try_from(index),
            isize::try_from(delta),
        ) else {
            return;
        };
        let Some(kind) = priority.kinds.get(item).copied() else {
            return;
        };
        if priority.move_extension(kind, index, delta) {
            self.save_format_priority(priority);
        }
    }

    /// 動かした順を、すぐ画面に出して保存する。保存できなければ、前の順に戻して知らせる。
    /// 代表の選び直しは、画面を閉じるときに 1 回だけ ([`Controller::apply_format_priority`])
    fn save_format_priority(self: &Rc<Self>, priority: Priority) {
        let before = self.settings.borrow().priority.clone();
        self.show_format_priority(priority.clone());
        self.window.global::<Prefs>().set_format_status(no_status());
        self.settings.borrow_mut().priority_changed = true;
        background(
            &self.state,
            move |state| crate::set_format_priority(state, &priority),
            move |c, result| {
                if let Err(err) = result {
                    c.show_format_priority(before);
                    c.window
                        .global::<Prefs>()
                        .set_format_status(error_status(&err));
                }
            },
        );
    }

    /// 閉じるときに、保存した優先で本の代表を選び直す (DB の中だけ。フォルダは読まない)。
    /// 替わった本があれば、一覧と開いている詳細を出し直し、本ごとの記録を代表に寄せ直す
    fn apply_format_priority(self: &Rc<Self>) {
        if !std::mem::take(&mut self.settings.borrow_mut().priority_changed) {
            return;
        }
        background(
            &self.state,
            |state| crate::apply_format_priority(state),
            |c, result| match result {
                Ok(0) => {}
                Ok(_) => {
                    c.reload();
                    c.refresh_detail();
                    c.ingest();
                }
                Err(err) => eprintln!("hayate-library: 代表を選び直せません: {err}"),
            },
        );
    }

    /// テーマを選んだ。すぐに効かせて残す
    fn theme_selected(&self, index: i32) {
        let theme = {
            let mut preferences = self.preferences.borrow_mut();
            preferences.theme = usize::try_from(index)
                .unwrap_or(0)
                .min(super::preferences::THEMES.len() - 1);
            preferences.save();
            preferences.theme as i32
        };
        self.window.global::<Prefs>().set_theme_index(theme);
        self.window.global::<Theme>().set_mode(theme);
    }

    fn language_selected(self: &Rc<Self>, index: i32) {
        let language = {
            let mut preferences = self.preferences.borrow_mut();
            // 選択肢は、システムの言語に従うものと i18n::LANGUAGES
            preferences.language = usize::try_from(index)
                .unwrap_or(0)
                .min(super::i18n::LANGUAGES.len());
            preferences.save();
            preferences.language()
        };
        super::i18n::apply(language);
        // Rust で組み立てた文言 (表示言語と絞り込みの選択肢の先頭・しおりの日付・カードと「続きを読む」の著者の役割) も今の言語で作り直す
        self.show_language_choices();
        self.render_filters();
        self.relabel_cards();
        self.load_shelf();
        self.refresh_detail();
    }

    /// 表示言語の選択肢と、選んでいるもの。先頭の「システムの設定に従う」は今の言語で書く
    fn show_language_choices(&self) {
        let prefs = self.window.global::<Prefs>();
        let choices: Vec<SharedString> = std::iter::once(
            self.window
                .global::<Messages>()
                .invoke_use_system_language(),
        )
        .chain(
            super::i18n::LANGUAGES
                .iter()
                .map(|language| language.name.into()),
        )
        .collect();
        let index = self.preferences.borrow().language as i32;
        prefs.set_language_choices(ModelRc::new(VecModel::from(choices)));
        prefs.set_language_index(index);
    }

    /// 縮小した表紙を残すかを変える。オフにしたときは保存済みのものを消すので、何が起きたかを伝える
    fn toggle_cache_thumbnails(self: &Rc<Self>, enabled: bool) {
        let prefs = self.window.global::<Prefs>();
        prefs.set_cache_busy(true);
        background(
            &self.state,
            move |state| crate::set_cache_thumbnails(state, enabled),
            move |c, result| {
                let prefs = c.window.global::<Prefs>();
                prefs.set_cache_busy(false);
                match result {
                    Ok(()) => prefs.set_cache_status(status(
                        StatusKind::Ok,
                        if enabled {
                            "cacheSaved"
                        } else {
                            "cacheCleared"
                        },
                    )),
                    Err(err) => {
                        // 保存できなかったので、表示を元に戻す
                        prefs.set_cache_thumbnails(!enabled);
                        prefs.set_cache_status(error_status(&err));
                    }
                }
            },
        );
    }

    // --------------------------------------------------
    // 端末間の同期
    // --------------------------------------------------

    /// 同期の設定を取り直して表示する。Hayate Reader の側で変えられていることもある
    fn load_sync_folder(self: &Rc<Self>) {
        background(
            &self.state,
            |state| crate::sync_folder(state),
            |c, folder| c.window.global::<Prefs>().set_sync_folder(folder.into()),
        );
    }

    /// OS のダイアログで同期のフォルダを選ぶ
    fn choose_sync_folder(self: &Rc<Self>) {
        let title = self.window.global::<Messages>().invoke_sync_picker_title();
        self.window.global::<Prefs>().set_sync_busy(true);
        self.pick_folder(title, |c, folder| match folder {
            Some(folder) => c.change_sync(Some(folder)),
            None => c.window.global::<Prefs>().set_sync_busy(false),
        });
    }

    /// 同期のフォルダを変える (None ならやめる)。読書状態にほかの端末の分が入る・抜けるので、
    /// 一覧も出し直す
    fn change_sync(self: &Rc<Self>, folder: Option<PathBuf>) {
        let prefs = self.window.global::<Prefs>();
        prefs.set_sync_busy(true);
        prefs.set_sync_status(no_status());
        background(
            &self.state,
            move |state| crate::set_sync_folder(state, folder.as_deref()),
            |c, result| {
                let prefs = c.window.global::<Prefs>();
                prefs.set_sync_busy(false);
                match result {
                    Ok(folder) => {
                        prefs.set_sync_folder(folder.into());
                        c.reload();
                        c.load_stats();
                        // ほかの端末の分が入る・抜ける
                        c.ingest();
                    }
                    Err(err) => prefs.set_sync_status(error_status(&err)),
                }
            },
        );
    }

    // --------------------------------------------------
    // ライブラリ
    // --------------------------------------------------

    /// 登録したライブラリを取り直して表示する
    pub(super) fn load_libraries(self: &Rc<Self>) {
        background(
            &self.state,
            |state| crate::list_libraries(state),
            |c, libraries| {
                let libraries = libraries.unwrap_or_else(|err| {
                    eprintln!("hayate-library: ライブラリの一覧を読めません: {err}");
                    Vec::new()
                });
                let paths: Vec<&str> = libraries.iter().map(|l| l.path.as_str()).collect();
                let default_names = super::list::library_short_names(&paths);
                let libraries: Vec<LibraryEntry> = libraries
                    .into_iter()
                    .zip(default_names)
                    .map(|(library, default_name)| LibraryEntry {
                        id: library.id.into(),
                        path: library.path.into(),
                        name: library.name.into(),
                        default_name: default_name.into(),
                        exists: library.exists,
                        current: library.current,
                    })
                    .collect();
                c.window
                    .global::<Prefs>()
                    .set_libraries(ModelRc::new(VecModel::from(libraries.clone())));
                c.show_libraries(&libraries);
                c.settings.borrow_mut().libraries = libraries;
            },
        );
    }

    /// 表示するライブラリを切り替える。走査済みなら、そのまま前の結果が出る
    pub(super) fn switch_library(self: &Rc<Self>, id: String) {
        self.clear_selection();
        let prefs = self.window.global::<Prefs>();
        prefs.set_status(status(StatusKind::Busy, "switching"));
        background(
            &self.state,
            move |state| crate::switch_library(state, &id),
            |c, result| {
                let prefs = c.window.global::<Prefs>();
                match result {
                    Ok(()) => {
                        prefs.set_status(no_status());
                        c.library_changed();
                    }
                    Err(err) => prefs.set_status(error_status(&err)),
                }
            },
        );
    }

    /// 登録から外す。本そのものは消さない
    /// ライブラリの名前を変える。設定の行は作り直さず (入力中のほかの欄のフォーカスを
    /// 失わないように) その 1 行だけを差し替え、ヘッダーの切り替えに映す
    fn rename_library(self: &Rc<Self>, id: String, name: String) {
        background(
            &self.state,
            move |state| {
                crate::rename_library(state, &id, &name)?;
                Ok((id, crate::settings::normalize_library_name(&name)))
            },
            |c, result: Result<(String, String), crate::error::UserError>| {
                let (id, name) = match result {
                    Ok(renamed) => renamed,
                    Err(err) => {
                        c.window.global::<Prefs>().set_status(error_status(&err));
                        return;
                    }
                };
                let libraries = {
                    let mut settings = c.settings.borrow_mut();
                    for library in settings
                        .libraries
                        .iter_mut()
                        .filter(|l| l.id == id.as_str())
                    {
                        library.name = name.as_str().into();
                    }
                    settings.libraries.clone()
                };
                let rows = c.window.global::<Prefs>().get_libraries();
                if let Some(index) = libraries.iter().position(|l| l.id == id.as_str()) {
                    rows.set_row_data(index, libraries[index].clone());
                }
                c.show_libraries(&libraries);
            },
        );
    }

    fn remove_library(self: &Rc<Self>, id: String) {
        self.clear_selection();
        background(
            &self.state,
            move |state| crate::remove_library(state, &id),
            |c, result| match result {
                Ok(()) => c.library_changed(),
                Err(err) => c.window.global::<Prefs>().set_status(error_status(&err)),
            },
        );
    }

    /// ライブラリが変わったので、一覧をすべて入れ替える
    fn library_changed(self: &Rc<Self>) {
        self.load_collections();
        self.forget_covers();
        self.clear_series();
        self.scroll_to_top();
        self.invalidate_filter_choices();
        self.load_libraries();
        self.reload();
        self.load_stats();
        // メモ・マーカーは、切り替えたライブラリのキャッシュを引き直し、取り込みも始める
        self.refresh_mark_search();
        self.ingest();
    }

    /// OS のダイアログでライブラリのフォルダを選ぶ
    fn browse_library_folder(self: &Rc<Self>) {
        let title = self.window.global::<Messages>().invoke_picker_title();
        let prefs = self.window.global::<Prefs>();
        prefs.set_browsing(true);
        self.pick_folder(title, |c, folder| {
            let prefs = c.window.global::<Prefs>();
            prefs.set_browsing(false);
            if let Some(folder) = folder {
                prefs.set_path_text(folder.display().to_string().into());
                prefs.set_status(no_status());
            }
        });
    }

    /// 入れた場所のライブラリを登録して切り替え、スキャンする
    fn save_library(self: &Rc<Self>) {
        let prefs = self.window.global::<Prefs>();
        if prefs.get_saving() {
            return;
        }
        let path = prefs.get_path_text().to_string();
        self.clear_selection();
        prefs.set_saving(true);
        prefs.set_status(status(StatusKind::Busy, "checking"));
        background(
            &self.state,
            move |state| crate::add_library(state, &path),
            |c, result| {
                let prefs = c.window.global::<Prefs>();
                prefs.set_saving(false);
                let result = match result {
                    Ok(result) => result,
                    Err(err) => {
                        prefs.set_status(error_status(&err));
                        return;
                    }
                };
                // 保存できたので、以後は通常の設定画面として閉じられる
                c.settings.borrow_mut().first_run = false;
                prefs.set_first_run(false);
                // 足したライブラリに切り替わっているので、一覧を入れ替える
                c.library_changed();
                if result.books_found == 0 {
                    prefs.set_status(status(StatusKind::Error, "noBooksFound"));
                    return;
                }
                c.close_settings();
                c.start_scan(false);
            },
        );
    }

    /// OS のフォルダ選択ダイアログ。選ばなかったときは None
    fn pick_folder(
        self: &Rc<Self>,
        title: SharedString,
        done: impl FnOnce(&Rc<Controller>, Option<PathBuf>) + 'static,
    ) {
        let weak = Rc::downgrade(self);
        let spawned = slint::spawn_local(async move {
            let picked = rfd::AsyncFileDialog::new()
                .set_title(title.as_str())
                .pick_folder()
                .await
                .map(|folder| folder.path().to_path_buf());
            if let Some(controller) = weak.upgrade() {
                done(&controller, picked);
            }
        });
        if let Err(err) = spawned {
            eprintln!("hayate-library: フォルダを選ぶダイアログを開けません: {err}");
        }
    }

    // --------------------------------------------------
    // ライセンス
    // --------------------------------------------------

    /// ライセンスを設定の上に重ねて開く。条文は数百 KB あるので、はじめて開いたときに
    /// 1 回だけ読む
    fn open_licenses(self: &Rc<Self>) {
        let prefs = self.window.global::<Prefs>();
        prefs.set_licenses_open(true);
        if let Some(chunks) = &self.settings.borrow().licenses {
            prefs.set_license_chunks(ModelRc::new(VecModel::from(chunks.clone())));
            prefs.set_licenses_state(1);
            return;
        }
        prefs.set_licenses_state(0);
        background(
            &self.state,
            |_| {
                let licenses = crate::get_licenses();
                let mut chunks = Vec::new();
                let sections = [
                    (0, Some(licenses.app.to_string())),
                    (1, Some(licenses.third_party.to_string())),
                    (2, licenses.bundled_libraries),
                ];
                for (section, text) in sections {
                    let Some(text) = text else { continue };
                    let lines: Vec<&str> = text.lines().collect();
                    for (at, chunk) in lines.chunks(LICENSE_CHUNK_LINES).enumerate() {
                        chunks.push((section, at == 0, chunk.join("\n")));
                    }
                }
                chunks
            },
            |c, chunks| {
                let chunks: Vec<LicenseChunk> = chunks
                    .into_iter()
                    .map(|(section, first, text)| LicenseChunk {
                        section,
                        first,
                        text: text.into(),
                    })
                    .collect();
                let prefs = c.window.global::<Prefs>();
                prefs.set_license_chunks(ModelRc::new(VecModel::from(chunks.clone())));
                prefs.set_licenses_state(1);
                c.settings.borrow_mut().licenses = Some(chunks);
            },
        );
    }
}
