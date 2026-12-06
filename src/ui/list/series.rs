//! シリーズを開く・閉じる (開く前の一覧は `parent` に取っておいて、閉じるときに戻す)。

use std::rc::Rc;

use slint::ComponentHandle;

use super::super::{Controller, Library};
use super::*;
use crate::library::SeriesGroup;

impl Controller {
    pub(super) fn card_activated(self: &Rc<Self>, index: i32) {
        if self.list.borrow().selection_mode {
            self.toggle_card_selection(index);
            return;
        }
        enum Target {
            Book(i64),
            Series(Series),
        }
        let current = self.state.library();
        let target = {
            let list = self.list.borrow();
            if list.active_library(&current).is_none() {
                return;
            }
            let Some(item) = usize::try_from(index).ok().and_then(|i| list.items.get(i)) else {
                return;
            };
            match item {
                Item::Group(SeriesGroup {
                    series: Some(name),
                    series_key: Some(key),
                    ..
                }) => Target::Series(Series {
                    key: key.clone(),
                    name: name.clone(),
                }),
                item => Target::Book(item.book().id),
            }
        };
        match target {
            Target::Book(id) => self.open_detail(id),
            Target::Series(series) => self.open_series(series, index),
        }
    }

    fn open_series(self: &Rc<Self>, series: Series, index: i32) {
        self.clear_selection();
        let content_y = self.window.global::<Library>().get_content_y();
        self.list.borrow_mut().series = Some(series);
        // 読み込めたら、置き換わった前の一覧を取っておく (読み込みは parent を消すので、
        // その後に入れる)。読み込めなければ、開く前の一覧のまま
        self.load_books(
            false,
            Some(Box::new(move |c: &Rc<Controller>| {
                {
                    c.list.borrow_mut().save_parent(content_y, index);
                }
                c.scroll_to_top();
                c.sync_visible_rows();
                c.update_covers();
            })),
        );
    }

    pub(in crate::ui) fn close_series(self: &Rc<Self>) {
        self.clear_selection();
        let current = self.state.library();
        let (parent, reload) = {
            let mut list = self.list.borrow_mut();
            if list.series.is_none() {
                return;
            }
            list.series = None;
            let parent = list.parent.take();
            // 「最近読んだ」順や読書状態・整理情報の絞り込みでは、シリーズを開いている間の変更で
            // 並びや絞り込み結果が変わっていることがある。また、退避した親一覧が別ライブラリの
            // ものであれば復元せず現在のライブラリから読み直す
            let reload = parent
                .as_ref()
                .is_none_or(|p| !ListState::can_restore_parent(p, &current))
                || list.needs_reload_on_reading_change();
            (parent, reload)
        };
        self.update_series_continue();
        if reload {
            self.scroll_to_top();
            self.reload();
            return;
        }
        let Some(parent) = parent else { return };
        let (content_y, selected) = (parent.content_y, parent.selected);
        {
            self.list.borrow_mut().restore_parent(parent);
        }
        self.reset_rows();
        let library = self.window.global::<Library>();
        library.set_empty(0);
        self.update_list_bar();
        library.set_content_y(content_y);
        library.set_selected_index(selected);
        self.sync_visible_rows();
        self.ensure_visible_pages();
        self.update_covers();
        self.maybe_load_more();
        // ListView は、覚えている位置 (シリーズの先頭) から 1 行より遠いスクロール位置を、
        // 並べ始める行の境目にそろえてしまう。並べた後にもう一度同じ位置を入れると、
        // そこからは近いので、そのままの位置に並ぶ
        let weak = Rc::downgrade(self);
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let Some(controller) = weak.upgrade() else {
                return;
            };
            let library = controller.window.global::<Library>();
            if library.get_series_open() {
                return;
            }
            library.set_content_y(content_y);
            controller.sync_visible_rows();
        });
    }
}
