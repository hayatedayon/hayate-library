//! 一覧の読み込み (ページごとの読み込み・続きの読み込み・入れ替え) と、一覧のまわりの表示。

use std::rc::Rc;
use std::sync::{Arc, Weak};

use slint::{ComponentHandle, Model, ModelRc, SharedString};

use super::super::{background, CardRow, Controller, Library};
use super::covers::KEEP_ROWS;
use super::pages::{ItemPages, PAGE_SIZE};
use super::*;
use crate::error::UserError;
use crate::library::QueryParams;

/// 読み込んだ分の終わりまで、あと何行になったら続きを読むか
const LOAD_MORE_ROWS: usize = 4;

pub(super) fn query_for(list: &ListState, offset: i64) -> (QueryParams, bool, u64) {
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
        unorganized: filters.unorganized,
        book_ids: filters.duplicates.then(|| {
            list.duplicate_ids
                .as_ref()
                .map(|cache| cache.ids.clone())
                .unwrap_or_default()
        }),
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

impl ListState {
    /// 現在の表示範囲に掛かる欠損ページの再取得計画を作り、離れた古いページを上限内に追い出す
    pub(super) fn plan_visible_page_refetches(
        &mut self,
    ) -> (Vec<(usize, QueryParams, bool, u64)>, bool) {
        if self.loaded_seq != self.seq || self.items.is_empty() {
            return (Vec::new(), false);
        }
        let keep = keep_item_range(self);
        self.items.touch_range(keep.clone());
        let evicted = self.items.evict_outside(keep.clone());
        let missing = self.items.missing_pages(keep);
        let mut requests = Vec::with_capacity(missing.len());
        for page in missing {
            if self.items.mark_loading(page) {
                let (query, grouped, seq) = query_for(self, (page * PAGE_SIZE) as i64);
                requests.push((page, query, grouped, seq));
            }
        }
        (requests, evicted)
    }

    /// ページ再取得の結果を世代確認のうえ反映する。世代が古ければ破棄する
    pub(super) fn apply_refetched_page(
        &mut self,
        seq: u64,
        page: usize,
        items: Vec<Item>,
    ) -> (Option<std::ops::Range<usize>>, bool) {
        if seq != self.seq {
            return (None, false);
        }
        let restored = self.items.insert_refetched(page, items);
        let keep = keep_item_range(self);
        let evicted = self.items.evict_outside(keep);
        (restored, evicted)
    }
}

impl Controller {
    /// 一覧を読み込み直す (`append` なら、表示中の一覧の続きを読んで末尾に加える)。
    /// 読み込み直したら `then` を呼ぶ
    pub(in crate::ui) fn load_books(self: &Rc<Self>, append: bool, then: Option<Then>) {
        let (query, grouped, seq, library, cleared_selection) = {
            let mut list = self.list.borrow_mut();
            let mut cleared_selection = false;
            let library = if !append {
                list.seq += 1;
                cleared_selection = list.cancel_select_all();
                list.parent = None;
                let seq = list.seq;
                list.then = then.map(|then| (seq, then));
                let next_library = self.state.library();
                if list.library.as_ref().is_some_and(|prev| {
                    prev.upgrade()
                        .is_none_or(|lib| !Arc::ptr_eq(&lib, &next_library))
                }) {
                    cleared_selection |= list.selection_mode
                        || !list.selected_keys.is_empty()
                        || list.selection_busy();
                    list.selection_mode = false;
                    list.selected_keys.clear();
                    list.batch_busy = false;
                }
                next_library
            } else {
                let Some(library) = list.library.as_ref().and_then(Weak::upgrade) else {
                    return;
                };
                list.loading_more = true;
                library
            };
            let offset = if append { list.items.len() as i64 } else { 0 };
            let (query, grouped, seq) = query_for(&list, offset);
            (query, grouped, seq, library, cleared_selection)
        };
        if cleared_selection {
            self.sync_selection_ui();
        }
        background(
            &self.state,
            move |_| {
                let loaded = if grouped {
                    crate::list_series_groups_in(&library, query).map(Loaded::Groups)
                } else {
                    crate::list_books_in(&library, query).map(Loaded::Books)
                };
                loaded.map(|loaded| (library, loaded))
            },
            move |c, result| c.books_loaded(seq, append, result),
        );
    }

    fn books_loaded(
        self: &Rc<Self>,
        seq: u64,
        append: bool,
        result: Result<(Arc<crate::OpenLibrary>, Loaded), UserError>,
    ) {
        let mut appended_from = 0;
        let mut evicted = false;
        let mut cleared_selection = false;
        let then = {
            let mut list = self.list.borrow_mut();
            if append {
                list.loading_more = false;
            }
            if seq != list.seq {
                return;
            }
            let (loaded_library, loaded) = match result {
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
                    list.replaced_library = list.library.clone();
                } else {
                    list.items = next;
                    list.replaced = ItemPages::default();
                    list.replaced_total = 0;
                    list.replaced_library = None;
                }
                cleared_selection = list.set_displayed_library(&loaded_library);
                list.loaded_seq = seq;
            }
            if let Some(total) = total {
                list.total = usize::try_from(total).unwrap_or(0);
            }
            then
        };
        if cleared_selection {
            self.sync_selection_ui();
        }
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
            list.replaced_library = None;
        }
        self.maybe_load_more();
    }

    /// 見えている行とその前後に掛かるページが手元になければ DB から読み直し、離れた古いページは手放す
    pub(super) fn ensure_visible_pages(self: &Rc<Self>) {
        let (requests, evicted, library) = {
            let mut list = self.list.borrow_mut();
            let (requests, evicted) = list.plan_visible_page_refetches();
            let library = list.library.as_ref().and_then(Weak::upgrade);
            (requests, evicted, library)
        };
        if evicted {
            crate::memory::release_freed();
        }
        let Some(library) = library else {
            return;
        };
        for (page, query, grouped, seq) in requests {
            let library = Arc::clone(&library);
            background(
                &self.state,
                move |_| {
                    if grouped {
                        crate::list_series_groups_in(&library, query).map(Loaded::Groups)
                    } else {
                        crate::list_books_in(&library, query).map(Loaded::Books)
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
            list.apply_refetched_page(seq, page, items)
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use rusqlite::params;

    use super::super::pages::MAX_CACHED_PAGES;
    use super::*;
    use crate::library::{list_books, ListQuery};
    use crate::ui::preferences::Preferences;

    fn test_list() -> ListState {
        let dir = tempfile::tempdir().unwrap();
        ListState::new(&Preferences::load(dir.path()))
    }

    fn setup_books_db(count: usize) -> rusqlite::Connection {
        let mut conn = crate::db::open(Path::new(":memory:")).unwrap();
        let tx = conn.transaction().unwrap();
        for i in 0..count {
            let path = format!("Author/Book {i:04}");
            let epub = format!("Author/Book {i:04}/book.epub");
            let title = format!("Book {i:04}");
            tx.execute(
                "INSERT INTO books (path, epub_path, title, authors, group_key, group_series)
                 VALUES (?1, ?2, ?3, 'Author', '', '')",
                params![path, epub, title],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        crate::test_support::register_files(&conn);
        conn
    }

    fn fetch_page(conn: &rusqlite::Connection, query: QueryParams) -> (usize, Vec<Item>) {
        let parsed = ListQuery::new(query);
        let result = list_books(conn, &parsed).unwrap();
        let total = usize::try_from(result.total.unwrap_or(0)).unwrap_or(0);
        let items = result.books.into_iter().map(Item::Book).collect();
        (total, items)
    }

    fn reload_first_page(list: &mut ListState, conn: &rusqlite::Connection) {
        list.seq += 1;
        list.parent = None;
        let (query, _, seq) = query_for(list, 0);
        let (total, items) = fetch_page(conn, query);
        list.items = ItemPages::from_first_page(items);
        list.total = total;
        list.loaded_seq = seq;
        list.visible = (0, 0);
    }

    fn scroll_and_load_all(list: &mut ListState, conn: &rusqlite::Connection) {
        list.columns = 5;
        while list.items.len() < list.total {
            let last_row = list.items.len().saturating_sub(1) / list.columns;
            list.visible = (last_row, last_row);
            let offset = list.items.len() as i64;
            let (query, _, seq) = query_for(list, offset);
            let (_, items) = fetch_page(conn, query);
            assert_eq!(seq, list.seq);
            list.items.append_page(items);
            let keep = keep_item_range(list);
            list.items.evict_outside(keep);
            assert!(list.items.cached_page_count() <= MAX_CACHED_PAGES);
        }
    }

    /// 末尾から先頭へ、先頭から末尾へ往復スクロールしながら全件の ID を集める
    fn collect_all_ids_by_scrolling(list: &mut ListState, conn: &rusqlite::Connection) -> Vec<i64> {
        let mut ids = Vec::with_capacity(list.total);
        let total_pages = list.total.div_ceil(PAGE_SIZE);
        for page in 0..total_pages {
            let row = (page * PAGE_SIZE) / list.columns;
            list.visible = (row, row + 1);
            let (requests, _) = list.plan_visible_page_refetches();
            for (missing_page, query, _, seq) in requests {
                let (_, items) = fetch_page(conn, query);
                let _ = list.apply_refetched_page(seq, missing_page, items);
                assert!(list.items.cached_page_count() <= MAX_CACHED_PAGES);
            }
            let start = page * PAGE_SIZE;
            let end = (start + PAGE_SIZE).min(list.total);
            for index in start..end {
                let item = list
                    .items
                    .get(index)
                    .unwrap_or_else(|| panic!("index {index} must be loaded"));
                ids.push(item.book().id);
            }
        }
        ids
    }

    #[test]
    fn reloads_without_duplicates_or_gaps_after_reading_in_last_read_order() {
        let count = (MAX_CACHED_PAGES + 1) * PAGE_SIZE; // 1,700 冊
        let conn = setup_books_db(count);
        // 初期状態: 0 番が最も新しく、1699 番が最も古い
        for i in 0..count {
            let epub = format!("Author/Book {i:04}/book.epub");
            let minute = (count - i) as u32;
            let ts = format!(
                "2026-01-{:02}T{:02}:{:02}:00Z",
                1 + minute / 1440,
                (minute / 60) % 24,
                minute % 60
            );
            conn.execute(
                "INSERT INTO reading_state (epub_path, progress, finished, last_read_at)
                 VALUES (?1, 0.5, 0, ?2)",
                params![epub, ts],
            )
            .unwrap();
        }

        let mut list = test_list();
        list.group_series = false;
        list.sort = ("last_read_at", "desc");
        reload_first_page(&mut list, &conn);
        scroll_and_load_all(&mut list, &conn);
        // 末尾までスクロールしたので先頭ページはキャッシュから外れている
        assert!(list.items.get(0).is_none());

        // 末尾側の本を Reader で読んだ状態を反映
        let tail_epub = format!("Author/Book {:04}/book.epub", count - 1);
        let tail_id: i64 = conn
            .query_row(
                "SELECT id FROM books WHERE epub_path = ?1",
                params![tail_epub],
                |row| row.get(0),
            )
            .unwrap();
        conn.execute(
            "UPDATE reading_state SET last_read_at = '2026-12-01T00:00:00Z' WHERE epub_path = ?1",
            params![tail_epub],
        )
        .unwrap();

        assert!(list.needs_reload_on_reading_change());
        let old_seq = list.seq;
        // 読書状態取り込み時は世代を進めて一覧を読み直す
        reload_first_page(&mut list, &conn);
        assert!(list.seq > old_seq);
        // 古い世代のページ再取得結果が届いても無視される
        assert!(list
            .apply_refetched_page(old_seq, 0, Vec::new())
            .0
            .is_none());

        // 末尾まで読んでから先頭へ往復しても重複・欠落が起きない
        scroll_and_load_all(&mut list, &conn);
        let ids = collect_all_ids_by_scrolling(&mut list, &conn);
        assert_eq!(ids.len(), count);
        assert_eq!(ids[0], tail_id);
        let unique: HashSet<i64> = ids.iter().copied().collect();
        assert_eq!(unique.len(), count);
    }

    #[test]
    fn reloads_without_duplicates_or_gaps_under_reading_status_filter() {
        let count = (MAX_CACHED_PAGES + 1) * PAGE_SIZE; // 1,700 冊 (すべて未読)
        let conn = setup_books_db(count);

        let mut list = test_list();
        list.group_series = false;
        list.sort = ("title", "asc");
        list.filters.status = 1; // unread
        reload_first_page(&mut list, &conn);
        scroll_and_load_all(&mut list, &conn);
        assert!(list.items.get(0).is_none());

        // 末尾側の 1 冊を読了にする
        let finished_epub = format!("Author/Book {:04}/book.epub", count - 1);
        let finished_id: i64 = conn
            .query_row(
                "SELECT id FROM books WHERE epub_path = ?1",
                params![finished_epub],
                |row| row.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO reading_state (epub_path, progress, finished, last_read_at)
             VALUES (?1, 1.0, 1, '2026-12-01T00:00:00Z')",
            params![finished_epub],
        )
        .unwrap();

        assert!(list.needs_reload_on_reading_change());
        reload_first_page(&mut list, &conn);
        assert_eq!(list.total, count - 1);

        scroll_and_load_all(&mut list, &conn);
        let ids = collect_all_ids_by_scrolling(&mut list, &conn);
        assert_eq!(ids.len(), count - 1);
        assert!(!ids.contains(&finished_id));
        let unique: HashSet<i64> = ids.iter().copied().collect();
        assert_eq!(unique.len(), count - 1);
    }

    #[test]
    fn keeps_card_updates_when_order_and_filter_do_not_depend_on_reading_state() {
        let mut list = test_list();
        list.sort = ("title", "asc");
        list.filters = Filters::default();
        assert!(!list.needs_reload_on_reading_change());
    }

    #[test]
    fn refetches_missing_parent_page_after_returning_from_series() {
        let count = (MAX_CACHED_PAGES + 1) * PAGE_SIZE; // 1,700 冊
        let conn = setup_books_db(count);

        let mut list = test_list();
        list.group_series = false;
        list.sort = ("title", "asc");
        reload_first_page(&mut list, &conn);
        scroll_and_load_all(&mut list, &conn);
        // ページ 0 がキャッシュから外れている
        assert!(list.items.get(0).is_none());

        // 先頭付近に戻ってページ 0 の再取得を開始したまま保留する
        list.visible = (0, 1);
        let (pending_requests, _) = list.plan_visible_page_refetches();
        assert_eq!(pending_requests.len(), 1);
        let (pending_page, pending_query, _, old_seq) =
            pending_requests.into_iter().next().unwrap();
        assert_eq!(pending_page, 0);

        // 再取得の完了を待たずにシリーズを開き、親一覧を退避する
        list.seq += 1;
        list.replaced = std::mem::take(&mut list.items);
        list.replaced_total = list.total;
        list.loaded_seq = list.seq;
        list.save_parent(0.0, 0);

        // 古い世代のページ 0 の取得結果が届いても、世代不一致で破棄される
        let (_, stale_items) = fetch_page(&conn, pending_query);
        assert!(list
            .apply_refetched_page(old_seq, pending_page, stale_items)
            .0
            .is_none());

        // シリーズから親一覧へ戻る
        let parent = list.parent.take().unwrap();
        list.restore_parent(parent);
        assert!(list.items.get(0).is_none());

        // 前の世代の取得中フラグが消えているので、欠けていたページ 0 が現世代で再要求される
        let (retry_requests, _) = list.plan_visible_page_refetches();
        assert_eq!(retry_requests.len(), 1);
        let (retry_page, retry_query, _, current_seq) = retry_requests.into_iter().next().unwrap();
        assert_eq!(retry_page, 0);
        assert_eq!(current_seq, list.seq);

        let (_, fresh_items) = fetch_page(&conn, retry_query);
        let restored = list
            .apply_refetched_page(current_seq, retry_page, fresh_items)
            .0;
        assert_eq!(restored, Some(0..PAGE_SIZE));
        assert!(list.items.get(0).is_some());
    }

    #[test]
    fn finds_book_and_series_index_by_key_after_reload() {
        let mut pages = ItemPages::default();
        let make_book = |id: i64| crate::library::BookSummary {
            id,
            title: format!("Book {id}"),
            authors: String::new(),
            creators: Vec::new(),
            publisher: String::new(),
            series: String::new(),
            series_index: None,
            tags: Vec::new(),
            published_date: String::new(),
            has_cover: false,
            format: "epub".into(),
            reading: None,
        };
        pages.append_page(vec![
            Item::Book(make_book(10)),
            Item::Group(crate::library::SeriesGroup {
                series: Some("Series A".into()),
                series_key: Some("series-a".into()),
                book_count: 3,
                book: make_book(20),
            }),
        ]);
        assert_eq!(pages.find_index_by_key(&ItemKey::Book(10)), Some(0));
        assert_eq!(
            pages.find_index_by_key(&ItemKey::Series("series-a".into())),
            Some(1)
        );
        assert_eq!(pages.find_index_by_key(&ItemKey::Book(999)), None);
    }
}
