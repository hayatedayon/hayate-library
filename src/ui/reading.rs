//! 読書状態の取り込み (crate の `ingest_reading_state`) と、その一覧・詳細への反映。
//!
//! 取り込みは一覧や詳細の問い合わせとは別に、起動したとき・ウィンドウにフォーカスが
//! 戻ったとき (Hayate Reader で読んで戻ってきたとき)・[`INGEST_INTERVAL`] ごと (ほかの端末で
//! 読んだ分) に行う。何か変わったら、一覧に並べた本のカードを 1 枚ずつ差し替え、「読みかけの
//! 本」と開いている詳細を読み直す。一覧を読み込み直すと、スクロールした位置と開いた
//! シリーズを失うので、並びや絞り込みは次に読み込み直すまでそのままにする
//! (`Controller::refresh_book` と同じ)。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use super::{background_long, with_controller, Controller};
use crate::error::UserError;

/// 取り込みを見に行く間隔。ファイルの更新時刻を見るだけなので、変わっていなければ軽い
/// (共有ファイル 2 つと、同期のフォルダの端末ごとのフォルダの更新時刻)
const INGEST_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct ReadingState {
    /// 取り込んでいる間は次を始めない
    running: Cell<bool>,
    /// 取り込んでいる間に頼まれた。終わったらもう一度取り込む
    again: Cell<bool>,
    timer: slint::Timer,
}

impl Controller {
    /// 読書状態を取り込む。取り込んでいる最中なら、終わってからもう一度
    pub(super) fn ingest(self: &Rc<Self>) {
        if self.reading.running.replace(true) {
            self.reading.again.set(true);
            return;
        }
        // 同期のフォルダが遅いディスクにあると長くかかるので、画面の操作のスレッドをふさがない
        background_long(
            &self.state,
            |state| {
                // 読書状態は、取り込めたらすぐ画面に映す。メモ・マーカーの取り込み (初めては
                // 十数秒かかる) を待たない
                let result = crate::ingest_reading_state(state);
                let _ = slint::invoke_from_event_loop(move || {
                    with_controller(|c| c.reading_ingested(result));
                });
                crate::ingest_annotations(state)
            },
            |c, marks| {
                c.reading.running.set(false);
                match marks {
                    // 開いている詳細と、メモ・マーカーの結果を読み直す
                    Ok(true) => {
                        c.reload_detail();
                        c.refresh_mark_search();
                    }
                    Ok(false) => {}
                    Err(err) => eprintln!("hayate-library: メモ・マーカーを取り込めません: {err}"),
                }
                if c.reading.again.replace(false) {
                    c.ingest();
                }
            },
        );
    }

    /// 読書状態の取り込みが終わった。変わっていれば、表示を直す
    fn reading_ingested(self: &Rc<Self>, result: Result<bool, UserError>) {
        match result {
            Ok(true) => self.reading_states_changed(),
            Ok(false) => {}
            Err(err) => eprintln!("hayate-library: 読書状態を取り込めません: {err}"),
        }
    }

    /// [`INGEST_INTERVAL`] ごとの取り込みを始める
    pub(super) fn start_ingest_timer(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.reading
            .timer
            .start(slint::TimerMode::Repeated, INGEST_INTERVAL, move || {
                if let Some(controller) = weak.upgrade() {
                    controller.ingest();
                }
            });
    }

    /// 取り込んで読書状態が変わったので、表示を直す。並びや絞り込みの結果が変わりうる一覧は
    /// 取得世代を進めて読み直し、変わらない一覧はカード単位で差し替える
    pub(super) fn reading_states_changed(self: &Rc<Self>) {
        if !self.reload_for_reading_change() {
            self.refresh_readings();
        }
        self.load_collections();
        self.load_shelf();
        self.reload_detail();
    }
}
