//! ライブラリの走査と、ヘッダーの統計。
//!
//! 走査そのものは crate の `scan_library` が別のスレッドで行う。ここは始めて、終わるまで
//! 進み具合を 1 秒ごとに見に行く。
//!
//! 起動時にも、ライブラリに足された本を拾うために裏でスキャンする (quiet)。変更の無い本は
//! 読まない差分スキャンなので軽い。このときは何か変わったときと、ライブラリが見つからない
//! ときだけ知らせ、一覧も変わったときだけ読み直す。

use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;

use super::{background, background_long, error_status, no_status, Controller, Library, ScanLine};

/// 進み具合を見に行く間隔
const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);
/// 終わった後、結果の表示を消すまでの時間
const DONE_LINGER: Duration = Duration::from_secs(5);
/// 起動時のスキャンでも知らせる失敗。ライブラリの場所の問題は、利用者が直せる
const NOTEWORTHY_ERRORS: [&str; 2] = ["libraryUnavailable", "libraryLooksEmpty"];

#[derive(Default)]
pub struct ScanState {
    running: bool,
    progress: slint::Timer,
    linger: slint::Timer,
}

impl Controller {
    /// `quiet` なら、進み具合を出さずに裏でスキャンする (起動時)
    pub(super) fn start_scan(self: &Rc<Self>, quiet: bool) {
        {
            let mut scan = self.scan.borrow_mut();
            if scan.running {
                return;
            }
            scan.running = true;
            scan.linger.stop();
        }
        let library = self.window.global::<Library>();
        library.set_scanning(true);
        if !quiet {
            library.set_scan_line(ScanLine {
                shown: true,
                phase: 0,
                error: no_status(),
                ..ScanLine::default()
            });
        }

        let weak = Rc::downgrade(self);
        self.scan.borrow().progress.start(
            slint::TimerMode::Repeated,
            PROGRESS_INTERVAL,
            move || {
                let Some(controller) = weak.upgrade() else {
                    return;
                };
                let status = controller.state.scan_status();
                if quiet || !status.scanning {
                    return;
                }
                if let Some(progress) = status.progress {
                    controller
                        .window
                        .global::<Library>()
                        .set_scan_line(ScanLine {
                            shown: true,
                            phase: 1,
                            scanned: progress.scanned as i32,
                            total: progress.total as i32,
                            error: no_status(),
                            ..ScanLine::default()
                        });
                }
            },
        );

        background_long(&self.state, crate::scan_library, move |c, result| {
            {
                let mut scan = c.scan.borrow_mut();
                scan.running = false;
                scan.progress.stop();
            }
            let library = c.window.global::<Library>();
            library.set_scanning(false);
            // 走査のあとのメモ・マーカーの取り込み (本が増減していれば、本との結び付きを結び直す)
            c.ingest();
            match result {
                Ok(result) => {
                    let changed = result.updated > 0 || result.removed > 0;
                    if !quiet || changed {
                        library.set_scan_line(ScanLine {
                            shown: true,
                            phase: 2,
                            scanned: result.scanned as i32,
                            total: result.total as i32,
                            updated: result.updated as i32,
                            removed: result.removed as i32,
                            errors: result.errors as i32,
                            error: no_status(),
                        });
                        c.hide_scan_line_later();
                        // 本が増減したので、表紙と絞り込みの候補も取り直す
                        c.forget_covers();
                        c.invalidate_filter_choices();
                        c.reload();
                        c.load_stats();
                    }
                }
                Err(err) => {
                    if !quiet || NOTEWORTHY_ERRORS.contains(&err.code) {
                        library.set_scan_line(ScanLine {
                            shown: true,
                            phase: 3,
                            error: error_status(&err),
                            ..ScanLine::default()
                        });
                    } else {
                        eprintln!("hayate-library: 裏でのスキャンに失敗しました: {err}");
                    }
                }
            }
        });
    }

    /// 知らせの × を押した。完了のタイマーも止める
    pub(super) fn dismiss_scan_line(self: &Rc<Self>) {
        self.scan.borrow().linger.stop();
        let library = self.window.global::<Library>();
        let mut line = library.get_scan_line();
        line.shown = false;
        library.set_scan_line(line);
    }

    fn hide_scan_line_later(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.scan
            .borrow()
            .linger
            .start(slint::TimerMode::SingleShot, DONE_LINGER, move || {
                if let Some(controller) = weak.upgrade() {
                    let library = controller.window.global::<Library>();
                    let mut line = library.get_scan_line();
                    line.shown = false;
                    library.set_scan_line(line);
                }
            });
    }

    /// 冊数・著者数・シリーズ数
    pub(super) fn load_stats(self: &Rc<Self>) {
        // 読みかけの本も、統計と同じときに変わる
        self.load_shelf();
        background(
            &self.state,
            |state| crate::get_stats(state),
            |c, stats| {
                let library = c.window.global::<Library>();
                match stats {
                    Ok(stats) => {
                        library.set_total_books(stats.total_books as i32);
                        library.set_total_authors(stats.total_authors as i32);
                        library.set_total_series(stats.total_series as i32);
                        library.set_stats_error(no_status());
                        library.set_stats_loaded(true);
                    }
                    Err(err) => {
                        library.set_stats_loaded(false);
                        library.set_stats_error(error_status(&err));
                    }
                }
            },
        );
    }
}
