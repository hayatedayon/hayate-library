//! 一覧のカードの表紙。見えている行と前後の少しの表紙を頼み、離れた行の表紙は手放す。

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use slint::ComponentHandle;

use super::super::images;
use super::super::{Controller, Library};
use crate::cover_store;

/// 見えている行の前後で、表紙を読んでおく行の数
const PRELOAD_ROWS: usize = 2;
/// 見えている行の前後で、表紙を手放さずに持っておく行の数
pub(super) const KEEP_ROWS: usize = 6;

impl Controller {
    /// 並べ方 (1 行の枚数・カードの幅) を状態と表紙キャッシュに映す。列数が変わったら true
    pub(super) fn apply_layout(&self) -> bool {
        let library = self.window.global::<Library>();
        let columns = usize::try_from(library.get_columns()).unwrap_or(1).max(1);
        // 表紙の枠の大きさ (画面の画素)。この大きさちょうどで展開して、1 画素ずつ描く
        let scale = self.scale();
        if library.get_scale_factor() != scale {
            // 枠の大きさを画面の画素にそろえるための拡大率 (ui/state.slint の snap)
            library.set_scale_factor(scale);
        }
        let size = (
            (library.get_cover_width() * scale).round() as u32,
            (library.get_cover_height() * scale).round() as u32,
        );
        let reset = {
            let mut list = self.list.borrow_mut();
            let changed = list.columns != columns;
            list.columns = columns;
            changed
        };
        // 枠の大きさだけが変わったときは、カードはそのまま (前の大きさの表紙を、今の大きさの
        // ものが届くまで出しておく)
        self.images.borrow_mut().set_size(size);
        reset
    }

    /// 並べ方 (1 行の枚数・カードの幅) が変わった
    pub(super) fn layout_changed(self: &Rc<Self>) {
        if self.apply_layout() {
            self.reset_rows();
        }
        self.sync_visible_rows();
        self.ensure_visible_pages();
        self.update_covers();
        self.maybe_load_more();
    }

    /// 見えている行を、スクロール位置と行の高さから計算し直す (行の高さが変わったとき。
    /// 画面はスクロールしたときにしか知らせてこない)
    pub(super) fn sync_visible_rows(&self) {
        let library = self.window.global::<Library>();
        let row_height = library.get_row_height().max(1.0);
        let top = (-library.get_content_y()).max(0.0);
        let first = (top / row_height) as usize;
        let last = ((top + library.get_visible_height()) / row_height) as usize;
        let mut list = self.list.borrow_mut();
        list.visible = (first, last.max(first));
        list.deepest_row = list.deepest_row.max(first);
    }

    /// 見えている行と前後の少しの表紙を頼み、離れた行の表紙を手放す
    pub(in crate::ui) fn update_covers(&self) {
        let (want, keep, keep_range) = {
            let list = self.list.borrow();
            let columns = list.columns.max(1);
            let (first, last) = list.visible;
            let len = list.items.len();
            let rows = |from: usize, to: usize| {
                from.saturating_mul(columns).min(len)..(to + 1).saturating_mul(columns).min(len)
            };
            let push_ids = |range: std::ops::Range<usize>, out: &mut Vec<i64>| {
                out.extend(
                    list.items
                        .range_loaded(range)
                        .filter_map(|(_, item)| item.cover_id()),
                );
            };
            // 見えている行を先に、次に下 (スクロールしていく先)、最後に上の先読みの行
            let want_rows = (last - first + 1) + PRELOAD_ROWS * 2;
            let mut want = Vec::with_capacity(want_rows.saturating_mul(columns).min(len));
            push_ids(rows(first, last), &mut want);
            push_ids(rows(last + 1, last + PRELOAD_ROWS), &mut want);
            if first > 0 {
                push_ids(
                    rows(first.saturating_sub(PRELOAD_ROWS), first - 1),
                    &mut want,
                );
            }
            let keep_range = first.saturating_sub(KEEP_ROWS)..=last + KEEP_ROWS;
            let keep: HashSet<i64> = list
                .items
                .range_loaded(rows(*keep_range.start(), *keep_range.end()))
                .filter_map(|(_, item)| item.cover_id())
                .collect();
            (want, keep, keep_range)
        };
        {
            let grid = Rc::clone(&self.grid.borrow());
            grid.keep_rows(keep_range);
        }
        let (missing, size, wanted) = {
            let mut images = self.images.borrow_mut();
            if images.size() == (0, 0) {
                return;
            }
            let missing = images.keep_only(keep, &want);
            (missing, images.size(), images.wanted())
        };
        // 表紙のスレッドは後から頼んだものほど先に作るので、頼みたい順の逆に積む
        for id in missing.into_iter().rev() {
            let state = Arc::clone(&self.state);
            let wanted = wanted.clone();
            cover_store::submit(move || {
                // 作る前に通り過ぎていれば、画面のスレッドも起こさずに終える
                // (keep_only がすでに pending から落としている)
                if !wanted.contains(id) {
                    return;
                }
                // 作るときのライブラリで作る (頼んだ後で切り替えていれば、前のライブラリの
                // 表紙を、同じ ID の本の表紙として出さない)
                cover_store::card_cover_with(
                    &state.library(),
                    id,
                    size.0,
                    size.1,
                    images::decode_to_fit_pixels,
                    images::fit_pixels,
                    |pixels| deliver_cover(id, size, pixels),
                );
            });
        }
    }

    fn cover_arrived(&self, id: i64, size: images::Size, pixels: Option<images::Pixels>) {
        if !self.images.borrow_mut().arrived(id, size, pixels) {
            return;
        }
        // 保持している行の範囲だけを走査して、その本のカードだけを差し替える
        // (範囲外の行は GridModel::keep_rows が手放しており、次に表示するときに新しく作る)
        let indexes: Vec<usize> = {
            let list = self.list.borrow();
            let columns = list.columns.max(1);
            let (first, last) = list.visible;
            let len = list.items.len();
            let start = first
                .saturating_sub(KEEP_ROWS)
                .saturating_mul(columns)
                .min(len);
            let end = (last + KEEP_ROWS + 1).saturating_mul(columns).min(len);
            list.items
                .range_loaded(start..end)
                .filter(|(_, item)| item.cover_id() == Some(id))
                .map(|(index, _)| index)
                .collect()
        };
        let grid = Rc::clone(&self.grid.borrow());
        for index in indexes {
            grid.card_changed(index);
        }
    }

    /// 表紙が変わったかもしれないとき (スキャンの後・ライブラリを変えたとき)
    pub(in crate::ui) fn forget_covers(&self) {
        self.images.borrow_mut().clear();
        let grid = Rc::clone(&self.grid.borrow());
        grid.reset();
    }
}

/// 表紙のスレッドから、画面のスレッドに表紙を渡す
fn deliver_cover(id: i64, size: images::Size, pixels: Option<images::Pixels>) {
    let _ = slint::invoke_from_event_loop(move || {
        super::super::with_controller(|c| c.cover_arrived(id, size, pixels));
    });
}
