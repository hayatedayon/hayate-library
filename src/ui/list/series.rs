//! シリーズを開く・閉じる (開く前の一覧は `parent` に取っておいて、閉じるときに戻す)。

use std::rc::Rc;

use slint::ComponentHandle;

use super::super::{Controller, Library};
use super::*;
use crate::library::SeriesGroup;

impl Controller {
    pub(super) fn card_activated(self: &Rc<Self>, index: i32) {
        enum Target {
            Book(i64),
            Series(Series),
        }
        let target = {
            let list = self.list.borrow();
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
        let content_y = self.window.global::<Library>().get_content_y();
        self.list.borrow_mut().series = Some(series);
        // 読み込めたら、置き換わった前の一覧を取っておく (読み込みは parent を消すので、
        // その後に入れる)。読み込めなければ、開く前の一覧のまま
        self.load_books(
            false,
            Some(Box::new(move |c: &Rc<Controller>| {
                {
                    let mut list = c.list.borrow_mut();
                    let items = std::mem::take(&mut list.replaced);
                    let total = list.replaced_total;
                    list.parent = Some(ParentView {
                        items,
                        total,
                        content_y,
                        selected: index,
                    });
                }
                c.scroll_to_top();
                c.sync_visible_rows();
                c.update_covers();
            })),
        );
    }

    pub(in crate::ui) fn close_series(self: &Rc<Self>) {
        let (parent, reload) = {
            let mut list = self.list.borrow_mut();
            if list.series.is_none() {
                return;
            }
            list.series = None;
            let parent = list.parent.take();
            // 「最近読んだ」順のときは、シリーズを開いている間に読んだ本で並びが変わっている
            // ことがある。取っておいた一覧をそのまま戻すと古い並びのままなので、読み込み直す
            let reload = parent.is_none() || list.sort.0 == "last_read_at";
            (parent, reload)
        };
        self.update_series_continue();
        if reload {
            self.scroll_to_top();
            self.reload();
            return;
        }
        let Some(parent) = parent else { return };
        {
            let mut list = self.list.borrow_mut();
            // 読み込み中のシリーズの結果が届いても表示しない
            list.seq += 1;
            list.loaded_seq = list.seq;
            list.items = parent.items;
            list.total = parent.total;
        }
        self.reset_rows();
        let library = self.window.global::<Library>();
        library.set_empty(0);
        self.update_list_bar();
        library.set_content_y(parent.content_y);
        library.set_selected_index(parent.selected);
        self.sync_visible_rows();
        self.ensure_visible_pages();
        self.update_covers();
        self.maybe_load_more();
        // ListView は、覚えている位置 (シリーズの先頭) から 1 行より遠いスクロール位置を、
        // 並べ始める行の境目にそろえてしまう。並べた後にもう一度同じ位置を入れると、
        // そこからは近いので、そのままの位置に並ぶ
        let weak = Rc::downgrade(self);
        let content_y = parent.content_y;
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
