//! 一覧の読み込み (ページごとの読み込み・続きの読み込み・入れ替え) と、一覧のまわりの表示。

use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString};

use super::super::{background, CardRow, Controller, Library};
use super::covers::KEEP_ROWS;
use super::pages::{ItemPages, PAGE_SIZE};
use super::*;
use crate::error::UserError;
use crate::library::QueryParams;

/// 読み込んだ分の終わりまで、あと何行になったら続きを読むか
const LOAD_MORE_ROWS: usize = 4;

fn query_for(list: &ListState, offset: i64) -> (QueryParams, bool, u64) {
    let filters = &list.filters;
    let query = QueryParams {
        q: (!list.query.is_empty()).then(|| list.query.clone()),
        series_key: list.series.as_ref().map(|series| series.key.clone()),
        tags: Some(filters.tags.clone()),
        author: filters.author.clone(),
        publisher: filters.publisher.clone(),
        status: STATUSES[filters.status].map(str::to_string),
        sort: Some(list.sort.0.to_string()),
        order: Some(list.sort.1.to_string()),
        limit: Some(PAGE_SIZE as i64),
        offset: Some(offset),
        favorite: filters.favorite,
        min_rating: filters.min_rating,
        collection: filters.collection.clone(),
    };
    (query, list.grouped(), list.seq)
}

fn keep_item_range(list: &ListState) -> std::ops::Range<usize> {
    let columns = list.columns.max(1);
    let (first, last) = list.visible;
    let len = list.items.len();
    first
        .saturating_sub(KEEP_ROWS)
        .saturating_mul(columns)
        .min(len)..(last + KEEP_ROWS + 1).saturating_mul(columns).min(len)
}

impl Controller {
    /// 一覧を読み込み直す (`append` なら、表示中の一覧の続きを読んで末尾に加える)。
    /// 読み込み直したら `then` を呼ぶ
    pub(in crate::ui) fn load_books(self: &Rc<Self>, append: bool, then: Option<Then>) {
        let (query, grouped, seq) = {
            let mut list = self.list.borrow_mut();
            if !append {
                list.seq += 1;
                list.parent = None;
                let seq = list.seq;
                list.then = then.map(|then| (seq, then));
            } else {
                list.loading_more = true;
            }
            let offset = if append { list.items.len() as i64 } else { 0 };
            query_for(&list, offset)
        };
        background(
            &self.state,
            move |state| {
                if grouped {
                    crate::list_series_groups(state, query).map(Loaded::Groups)
                } else {
                    crate::list_books(state, query).map(Loaded::Books)
                }
            },
            move |c, result| c.books_loaded(seq, append, result),
        );
    }

    fn books_loaded(self: &Rc<Self>, seq: u64, append: bool, result: Result<Loaded, UserError>) {
        let mut appended_from = 0;
        let mut evicted = false;
        let then = {
            let mut list = self.list.borrow_mut();
            if append {
                list.loading_more = false;
            }
            if seq != list.seq {
                return;
            }
            let loaded = match result {
                Ok(loaded) => loaded,
                Err(err) => {
                    eprintln!("hayate-library: 一覧を読み込めません: {err}");
                    if !append && list.parent.is_none() {
                        // シリーズを開けなかったときは、開く前の一覧のまま
                        list.series = None;
                    }
                    list.then = None;
                    return;
                }
            };
            let (total, items): (Option<i64>, Vec<Item>) = match loaded {
                Loaded::Books(list) => {
                    (list.total, list.books.into_iter().map(Item::Book).collect())
                }
                Loaded::Groups(list) => (
                    list.total,
                    list.groups.into_iter().map(Item::Group).collect(),
                ),
            };
            let then = list
                .then
                .take_if(|(then_seq, _)| *then_seq == seq)
                .map(|(_, then)| then);
            // 件数は最初のページでだけ数えて返ってくる (続きのページでは None)
            if append {
                appended_from = list.items.append_page(items);
                let keep = keep_item_range(&list);
                evicted = list.items.evict_outside(keep);
            } else {
                let next = ItemPages::from_first_page(items);
                if then.is_some() {
                    list.replaced = std::mem::replace(&mut list.items, next);
                    list.replaced_total = list.total;
                } else {
                    list.items = next;
                    list.replaced = ItemPages::default();
                    list.replaced_total = 0;
                }
                list.loaded_seq = seq;
            }
            if let Some(total) = total {
                list.total = usize::try_from(total).unwrap_or(0);
            }
            then
        };
        if evicted {
            crate::memory::release_freed();
        }
        if append {
            // 見えているカードは作り直さない
            let grid = Rc::clone(&self.grid.borrow());
            grid.appended(appended_from);
        } else {
            self.reset_rows();
        }
        if !append {
            self.window.global::<Library>().set_selected_index(-1);
            self.update_series_continue();
        }
        self.update_list_bar();
        self.update_empty_state();
        self.update_covers();
        if let Some(then) = then {
            then(self);
        }
        {
            let mut list = self.list.borrow_mut();
            list.replaced = ItemPages::default();
            list.replaced_total = 0;
        }
        self.maybe_load_more();
    }

    /// 見えている行とその前後に掛かるページが手元になければ DB から読み直し、離れた古いページは手放す
    pub(super) fn ensure_visible_pages(self: &Rc<Self>) {
        let (requests, evicted) = {
            let mut list = self.list.borrow_mut();
            if list.loaded_seq != list.seq || list.items.is_empty() {
                return;
            }
            let keep = keep_item_range(&list);
            list.items.touch_range(keep.clone());
            let evicted = list.items.evict_outside(keep.clone());
            let missing = list.items.missing_pages(keep);
            let mut requests = Vec::with_capacity(missing.len());
            for page in missing {
                if list.items.mark_loading(page) {
                    let (query, grouped, seq) = query_for(&list, (page * PAGE_SIZE) as i64);
                    requests.push((page, query, grouped, seq));
                }
            }
            (requests, evicted)
        };
        if evicted {
            crate::memory::release_freed();
        }
        for (page, query, grouped, seq) in requests {
            background(
                &self.state,
                move |state| {
                    if grouped {
                        crate::list_series_groups(state, query).map(Loaded::Groups)
                    } else {
                        crate::list_books(state, query).map(Loaded::Books)
                    }
                },
                move |c, result| c.page_refetched(seq, page, result),
            );
        }
    }

    fn page_refetched(self: &Rc<Self>, seq: u64, page: usize, result: Result<Loaded, UserError>) {
        let (restored, evicted) = {
            let mut list = self.list.borrow_mut();
            if seq != list.seq {
                return;
            }
            let items: Vec<Item> = match result {
                Ok(Loaded::Books(books)) => books.books.into_iter().map(Item::Book).collect(),
                Ok(Loaded::Groups(groups)) => groups.groups.into_iter().map(Item::Group).collect(),
                Err(err) => {
                    eprintln!("hayate-library: 一覧のページを読み込めません: {err}");
                    list.items.finish_loading(page);
                    return;
                }
            };
            let restored = list.items.insert_refetched(page, items);
            let keep = keep_item_range(&list);
            let evicted = list.items.evict_outside(keep);
            (restored, evicted)
        };
        if evicted {
            crate::memory::release_freed();
        }
        if let Some(range) = restored {
            let grid = Rc::clone(&self.grid.borrow());
            grid.refresh_range(range);
            self.update_covers();
        }
    }

    /// 見えている行が読み込んだ分の終わりに近ければ、続きを読む
    pub(super) fn maybe_load_more(self: &Rc<Self>) {
        let near = {
            let list = self.list.borrow();
            !list.loading_more
                && list.loaded_seq == list.seq
                && list.items.len() < list.total
                && list.visible.1 + LOAD_MORE_ROWS >= list.row_count()
        };
        if near {
            self.load_books(true, None);
        }
    }

    /// 条件に合う本 (まとまり) の数
    pub(in crate::ui) fn list_total(&self) -> usize {
        self.list.borrow().total
    }

    /// シリーズを閉じる (読み込み直す前に。ライブラリを変えたとき)
    pub(in crate::ui) fn clear_series(&self) {
        let mut list = self.list.borrow_mut();
        list.series = None;
        list.parent = None;
    }

    /// 一覧の先頭までスクロールを戻す
    pub(in crate::ui) fn scroll_to_top(&self) {
        self.window.global::<Library>().set_content_y(0.0);
        self.list.borrow_mut().visible = (0, 0);
    }

    /// 一覧の中身を入れ替えたことを ListView に知らせる。
    ///
    /// ListView は `reset` の後も、前の一覧で並べ始めていた行の番号と、その行の y を覚えていて、
    /// そこから並べ直す (Slint 1.18 の `RepeaterLayoutState`)。行の高さが同じならそれで
    /// スクロール位置が保たれる。ただ、新しい一覧の行数がその番号に届かないと、番号だけが
    /// 丸められて y が残り、先頭の行が下にずれて上が空く (一覧をスクロールしてから、行の少ない
    /// シリーズを開いたとき)。そのときはモデルを作り直して、覚えている位置を捨てさせる
    pub(super) fn reset_rows(&self) {
        let stale = {
            let list = self.list.borrow();
            list.row_count() <= list.deepest_row
        };
        if stale {
            self.replace_rows();
        } else {
            let grid = Rc::clone(&self.grid.borrow());
            grid.reset();
        }
    }

    /// 行のモデルを作り直す。ListView は覚えていた位置を捨てて、今のスクロール位置から並べ直す。
    /// ただ、先頭から 2 行より下では並べ始めの行を行の境目にそろえる (その行が上の端に来る
    /// ようにスクロール位置を変える) ので、スクロール位置を保ちたいときは [`Self::reset_rows`]
    pub(in crate::ui) fn replace_rows(&self) {
        let grid = Rc::new(GridModel::new(
            Rc::clone(&self.list),
            Rc::clone(&self.images),
        ));
        *self.grid.borrow_mut() = Rc::clone(&grid);
        {
            let library = self.window.global::<Library>();
            let top = (-library.get_content_y()).max(0.0);
            let first = (top / library.get_row_height().max(1.0)) as usize;
            self.list.borrow_mut().deepest_row = first;
        }
        self.window
            .global::<Library>()
            .set_rows(ModelRc::from(grid as Rc<dyn Model<Data = CardRow>>));
    }

    /// 一覧を先頭から読み込み直す。読みかけの本 (shelf) は検索・並べ替え・絞り込みでは
    /// 変わらないので、ここでは読み直さない (統計・読書状態・言語が変わった側が呼ぶ)
    pub(in crate::ui) fn reload(self: &Rc<Self>) {
        self.load_books(false, None);
    }

    pub(super) fn update_list_bar(&self) {
        let list = self.list.borrow();
        let library = self.window.global::<Library>();
        library.set_item_count(list.items.len() as i32);
        library.set_result_count(list.total as i32);
        library.set_query(list.query.as_str().into());
        library.set_narrowed(list.narrowed());
        library.set_series_open(list.series.is_some());
        library.set_series_name(list.series.as_ref().map_or("", |s| s.name.as_str()).into());
        library.set_series_total(list.total as i32);
    }

    /// 本が 1 冊も無いときに、ライブラリの設定へ案内する
    fn update_empty_state(self: &Rc<Self>) {
        let (empty, no_match) = {
            let list = self.list.borrow();
            // 検索や絞り込みで 0 件なのは、ライブラリが空なのとは違う。外す道を案内する
            (
                list.total == 0 && !list.narrowed(),
                list.total == 0 && list.narrowed(),
            )
        };
        if no_match {
            self.window.global::<Library>().set_empty(3);
            return;
        }
        if !empty {
            self.window.global::<Library>().set_empty(0);
            return;
        }
        background(
            &self.state,
            |state| crate::get_settings(state),
            |c, settings| {
                let library = c.window.global::<Library>();
                match settings {
                    Ok(settings) if !settings.exists => {
                        library.set_missing_path(settings.library_path.into());
                        library.set_empty(2);
                    }
                    _ => library.set_empty(1),
                }
            },
        );
    }

    /// 開いているシリーズの「続きを読む」。読みかけの巻か、読み終えた巻の次の巻があるときだけ出す
    pub(super) fn update_series_continue(self: &Rc<Self>) {
        let (seq, key) = {
            let mut list = self.list.borrow_mut();
            list.continue_seq += 1;
            list.continue_volume = None;
            (
                list.continue_seq,
                list.series.as_ref().map(|s| s.key.clone()),
            )
        };
        self.window
            .global::<Library>()
            .set_continue_title(SharedString::new());
        let Some(key) = key else { return };
        background(
            &self.state,
            move |state| crate::continue_series(state, &key),
            move |c, volume| {
                let volume = match volume {
                    Ok(volume) => volume,
                    Err(err) => {
                        eprintln!("hayate-library: シリーズの続きが分かりません: {err}");
                        None
                    }
                };
                let mut list = c.list.borrow_mut();
                if list.continue_seq != seq || list.series.is_none() {
                    return;
                }
                if let Some(volume) = &volume {
                    c.window
                        .global::<Library>()
                        .set_continue_title(volume.title.as_str().into());
                }
                list.continue_volume = volume;
            },
        );
    }
}
