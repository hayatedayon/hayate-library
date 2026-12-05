//! 一覧のカードの操作 (キーボードでの移動と、読書状態が変わったカードの差し替え)。

use std::collections::HashMap;
use std::rc::Rc;

use slint::ComponentHandle;

use super::super::{background, nav, Controller, Library};
use super::*;
use crate::library::BookSummary;

impl Controller {
    /// 矢印キーなどで選ぶカードを移る。移ったら true
    pub(super) fn navigate(self: &Rc<Self>, key: &str) -> bool {
        let library = self.window.global::<Library>();
        let (count, columns) = {
            let list = self.list.borrow();
            (list.items.len() as i64, list.columns.max(1) as i64)
        };
        let current = i64::from(library.get_selected_index());
        let next = if key == "first" {
            (count > 0).then_some(0)
        } else {
            nav::next_card_index(key, current, count, columns)
        };
        match next {
            None => key != "up",
            Some(nav::LEAVE_TOP) => {
                library.set_selected_index(-1);
                false
            }
            Some(next) => {
                library.set_selected_index(next as i32);
                self.scroll_into_view(next as usize);
                self.sync_visible_rows();
                self.ensure_visible_pages();
                true
            }
        }
    }

    /// `index` 番目のカードが見えるようにスクロールする
    pub(super) fn scroll_into_view(&self, index: usize) {
        let library = self.window.global::<Library>();
        let columns = self.list.borrow().columns.max(1);
        let row_height = library.get_row_height();
        let top = (index / columns) as f32 * row_height;
        let bottom = top + row_height;
        let view_top = -library.get_content_y();
        let view_height = library.get_visible_height();
        if top < view_top {
            library.set_content_y(-top);
        } else if bottom > view_top + view_height {
            library.set_content_y(-(bottom - view_height).max(0.0));
        }
    }

    /// 一覧に並べた本の情報 (詳細を待たずに開くため)。シリーズでまとめた一覧では、シリーズに
    /// 属さない本がまとまり 1 つとして並んでいる
    pub(in crate::ui) fn book_summary(&self, id: i64) -> Option<BookSummary> {
        let list = self.list.borrow();
        let found = list.items.iter_loaded().find_map(|(_, item)| match item {
            Item::Book(book) if book.id == id => Some(book.clone()),
            Item::Group(group) if group.series.is_none() && group.book.id == id => {
                Some(group.book.clone())
            }
            _ => None,
        });
        found
    }

    /// 読書位置を取り込み直したとき、一覧に並べた本のカードの読書状態を直す。変わった
    /// カードだけを差し替え、スクロール位置・開いたシリーズ・選んだカードはそのまま
    pub(in crate::ui) fn refresh_readings(self: &Rc<Self>) {
        let (seq, ids) = {
            let list = self.list.borrow();
            // メモリに保持しているページの分だけ直す (追い出したページは再表示時に DB から最新を読む)
            let ids: Vec<i64> = list
                .items
                .iter_loaded()
                .map(|(_, item)| match item {
                    Item::Book(book) => book.id,
                    // まとまりのカードは、代わりに出している本の進み具合を描く
                    Item::Group(group) => group.book.id,
                })
                .collect();
            (list.seq, ids)
        };
        if ids.is_empty() {
            return;
        }
        background(
            &self.state,
            move |state| crate::readings(state, &ids),
            move |c, result| {
                let readings = match result {
                    Ok(readings) => readings,
                    Err(err) => {
                        eprintln!("hayate-library: 読書状態を読めません: {err}");
                        return;
                    }
                };
                let changed: Vec<usize> = {
                    let mut list = c.list.borrow_mut();
                    // 読んでいる間に一覧を入れ替えた (入れ替えた一覧は新しい状態で読んである)
                    if list.seq != seq {
                        return;
                    }
                    let readings: HashMap<i64, _> = readings.into_iter().collect();
                    list.items
                        .iter_loaded_mut()
                        .filter_map(|(index, item)| {
                            let book = match item {
                                Item::Book(book) => book,
                                Item::Group(group) => &mut group.book,
                            };
                            let reading = readings.get(&book.id)?;
                            (book.reading != *reading).then(|| {
                                book.reading = reading.clone();
                                index
                            })
                        })
                        .collect()
                };
                let grid = Rc::clone(&c.grid.borrow());
                for index in changed {
                    grid.card_changed(index);
                }
            },
        );
    }

    /// 表示言語を替えたとき、並んでいるカードを今の言語で作り直す (著者の欄の役割の言葉)。一覧を
    /// 読み込み直さないので、スクロール位置と並びはそのまま
    pub(in crate::ui) fn relabel_cards(&self) {
        let grid = Rc::clone(&self.grid.borrow());
        grid.refresh_materialized_rows();
    }

    /// 1 冊の読書状態が変わったとき、その本のカードだけを差し替える。一覧を読み込み直すと
    /// スクロール位置が失われるので、並びや絞り込みは次に読み込み直すまでそのままにする
    pub(in crate::ui) fn refresh_book(&self, book: BookSummary) {
        let index = {
            let mut list = self.list.borrow_mut();
            let Some((index, item)) = list.items.iter_loaded_mut().find(|(_, item)| match item {
                Item::Book(b) => b.id == book.id,
                // シリーズでまとめた一覧では、シリーズに属さない本がまとまり 1 つとして並んでいる
                Item::Group(group) => group.series.is_none() && group.book.id == book.id,
            }) else {
                return;
            };
            match item {
                Item::Book(b) => *b = book,
                Item::Group(group) => group.book = book,
            }
            index
        };
        let grid = Rc::clone(&self.grid.borrow());
        grid.card_changed(index);
    }
}
