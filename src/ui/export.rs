//! 書誌の書き出し (設定の「書誌を書き出す」)。
//!
//! 保存の場所は OS のダイアログ (rfd。Linux は xdg-desktop-portal) で利用者が選ぶ。選ぶ前に
//! ファイルは作らない。書くのは別のスレッドで、画面は固まらない (本は 1 冊ずつ読んで書くので
//! メモリも増えない。export.rs)。

use std::path::PathBuf;
use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use super::{background, error_status, no_status, status, Controller, Messages, Prefs, StatusKind};
use crate::export::Format;

/// 動作確認用 (dev-tools のビルドだけ)。ダイアログを出さず、このフォルダに既定の名前で書く
#[cfg(feature = "dev-tools")]
const EXPORT_DIR_ENV: &str = "HAYATE_EXPORT_DIR";

impl Controller {
    pub(super) fn wire_export(self: &Rc<Self>) {
        let prefs = self.window.global::<Prefs>();
        let weak = Rc::downgrade(self);
        prefs.on_export_csv(move || {
            if let Some(controller) = weak.upgrade() {
                controller.start_export(Format::Csv);
            }
        });
        let weak = Rc::downgrade(self);
        prefs.on_export_json(move || {
            if let Some(controller) = weak.upgrade() {
                controller.start_export(Format::Json);
            }
        });
    }

    /// 保存の場所を選んでもらい、今の一覧を書き出す
    fn start_export(self: &Rc<Self>, format: Format) {
        let prefs = self.window.global::<Prefs>();
        if prefs.get_export_busy() {
            return;
        }
        prefs.set_export_busy(true);
        prefs.set_export_status(no_status());
        let query = self.list.borrow().export_query();
        let title = self
            .window
            .global::<Messages>()
            .invoke_export_picker_title();
        self.pick_save_file(title, format, move |c, dest| {
            let prefs = c.window.global::<Prefs>();
            let Some(dest) = dest else {
                // 選ばなかった
                prefs.set_export_busy(false);
                return;
            };
            prefs.set_export_status(status(StatusKind::Busy, "exporting"));
            background(
                &c.state,
                move |state| crate::export::export_books(state, query, &dest, format),
                |c, result| {
                    let prefs = c.window.global::<Prefs>();
                    prefs.set_export_busy(false);
                    prefs.set_export_status(match result {
                        Ok(count) => {
                            let mut done = status(StatusKind::Ok, "exported");
                            done.detail = count.to_string().into();
                            done
                        }
                        Err(err) => error_status(&err),
                    });
                },
            );
        });
    }

    /// OS の保存のダイアログ。選ばなかったときは None
    fn pick_save_file(
        self: &Rc<Self>,
        title: SharedString,
        format: Format,
        done: impl FnOnce(&Rc<Controller>, Option<PathBuf>) + 'static,
    ) {
        #[cfg(feature = "dev-tools")]
        if let Some(dir) = std::env::var_os(EXPORT_DIR_ENV).filter(|dir| !dir.is_empty()) {
            done(
                self,
                Some(PathBuf::from(dir).join(format.default_file_name())),
            );
            return;
        }
        let weak = Rc::downgrade(self);
        let spawned = slint::spawn_local(async move {
            let picked = rfd::AsyncFileDialog::new()
                .set_title(title.as_str())
                .set_file_name(format.default_file_name())
                .add_filter(format.extension().to_uppercase(), &[format.extension()])
                .save_file()
                .await
                .map(|file| file.path().to_path_buf());
            if let Some(controller) = weak.upgrade() {
                done(&controller, picked);
            }
        });
        if let Err(err) = spawned {
            eprintln!("hayate-library: 保存のダイアログを開けません: {err}");
            self.window.global::<Prefs>().set_export_busy(false);
        }
    }
}
