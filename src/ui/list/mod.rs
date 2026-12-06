//! 本の一覧。
//!
//! 一覧は [`PAGE_SIZE`] 件ずつ読み込み、見えている行が読み込んだ分の終わりに近づいたら
//! 続きを読む。表示を切り替える (検索・並べ替え・シリーズを開く) たびに `seq` を増やし、
//! 切り替えた後に届いた古い結果は捨てる。これが無いと、検索語を続けて打ったときに
//! 前の結果が後から上書きしてしまう。
//!
//! 画面に渡すのは 1 行に `columns` 枚ずつ並べた行で、[`GridModel`] が読み込んだ本から
//! その場で作る。ListView は見えている行のカードだけを作る。行の高さはそろえてあるので、
//! 画面はスクロール位置から見えている行を知らせてくる (`visible_rows_changed`)。その行と
//! 前後の少しの表紙だけを読み、離れた行の表紙は手放す (images.rs)。
//!
//! シリーズを開くときは、開く前の一覧を `parent` に取っておく。戻るときに読み込み直さずに、
//! スクロール位置と選んでいたカードまで元に戻せる。

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use slint::{ComponentHandle, Model};

use super::preferences::Preferences;
use super::{Controller, Library, Organization, ViewMode};
use crate::library::{BookSummary, Facets, SeriesGroup, Volume};

mod cards;
mod controls;
mod covers;
mod libraries;
mod load;
mod model;
mod pages;
mod selection;
mod series;

pub use libraries::library_short_names;
pub use model::{format_index, reading_of, tint_for, GridModel};
use pages::ItemPages;

/// 読書状態の絞り込みの値。Rust の library::query の Status と同じ
const STATUSES: [Option<&str>; 4] = [None, Some("unread"), Some("reading"), Some("finished")];

/// 一覧の 1 件を識別する鍵 (並び替えや絞り込みの再読み込み後に選択・位置を復元するための基準)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ItemKey {
    Book(i64),
    Series(String),
}

/// 一覧の 1 件。本 1 冊か、シリーズでまとめたもの
pub enum Item {
    Book(BookSummary),
    Group(SeriesGroup),
}

impl Item {
    /// 表紙や題名に使う本。シリーズでは最初の巻
    fn book(&self) -> &BookSummary {
        match self {
            Item::Book(book) => book,
            Item::Group(group) => &group.book,
        }
    }

    /// 本またはシリーズの識別子
    pub(super) fn key(&self) -> ItemKey {
        match self {
            Item::Book(book) => ItemKey::Book(book.id),
            Item::Group(SeriesGroup {
                series_key: Some(key),
                ..
            }) => ItemKey::Series(key.clone()),
            Item::Group(group) => ItemKey::Book(group.book.id),
        }
    }

    /// 表紙を出す本の ID。表紙の無い本は None
    fn cover_id(&self) -> Option<i64> {
        let book = self.book();
        book.has_cover.then_some(book.id)
    }
}

/// 絞り込み
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Filters {
    /// すべて持つ本だけを出す (AND)
    tags: Vec<String>,
    author: Option<String>,
    publisher: Option<String>,
    /// [`STATUSES`] の番号
    status: usize,
    favorite: bool,
    min_rating: Option<u8>,
    collection: Option<String>,
    /// どの本棚にも入っていない本
    unorganized: bool,
    /// 重複候補 (同じファイルまたは同じ題名・著者)
    duplicates: bool,
}

impl Filters {
    fn count(&self) -> usize {
        self.tags.len()
            + usize::from(self.author.is_some())
            + usize::from(self.publisher.is_some())
            + usize::from(self.status != 0)
            + usize::from(self.favorite)
            + usize::from(self.min_rating.is_some())
            + usize::from(self.collection.is_some())
            + usize::from(self.unorganized)
            + usize::from(self.duplicates)
    }
}

/// 開いているシリーズ
struct Series {
    key: String,
    name: String,
}

/// シリーズを開く前の一覧
struct ParentView {
    library: Option<Weak<crate::OpenLibrary>>,
    items: ItemPages,
    total: usize,
    content_y: f32,
    selected: i32,
}

/// 重複候補のキャッシュ。読めなかったファイルがあった場合は絞り込みを外したときに捨てて再試行する
#[derive(Clone, Debug, PartialEq, Eq)]
struct DuplicateCache {
    ids: Vec<i64>,
    incomplete: bool,
}

pub(super) enum DuplicateLoadOutcome {
    Ignored,
    Loaded { reload: bool },
    Failed { error: crate::error::UserError },
}

pub struct ListState {
    /// いま表示している一覧を読み込んだライブラリへの弱参照。
    /// 切り替え途中の一覧に対する一括操作を防ぎつつ、ライブラリ削除時の DB クローズを妨げない
    library: Option<Weak<crate::OpenLibrary>>,
    items: ItemPages,
    total: usize,
    query: String,
    sort: (&'static str, &'static str),
    group_series: bool,
    filters: Filters,
    series: Option<Series>,
    parent: Option<ParentView>,
    /// 一覧を読み込み直すたびに増やす
    seq: u64,
    /// 最初のページを表示し終えた一覧の seq。読み込み直している間は続きを読まない
    loaded_seq: u64,
    loading_more: bool,
    /// シリーズの「続きを読む」を問い合わせるたびに増やす
    continue_seq: u64,
    continue_volume: Option<Volume>,
    /// 絞り込みの候補。開いたときに 1 度だけ取りに行き、スキャンの後に捨てる
    filter_choices: Option<Facets>,
    filters_open: bool,
    /// 重複候補の本の ID。絞り込みで初めて必要になったときに求め、スキャン・ライブラリ切替で捨てる
    duplicate_ids: Option<DuplicateCache>,
    duplicate_seq: u64,
    /// 複数選択モードと選択中の項目
    selection_mode: bool,
    selected_keys: HashSet<ItemKey>,
    select_all_seq: u64,
    /// 進行中の全件選択の世代番号。確定またはキャンセルまで一括変更を無効にする
    select_all_pending: Option<u64>,
    batch_busy: bool,
    columns: usize,
    /// 行のモデルを作ってから ListView が並べ始めた行 (見えている先頭の行) のうち、いちばん下の
    /// もの。一覧を入れ替えるときに、モデルを作り直すかを決める ([`Controller::reset_rows`])
    deepest_row: usize,
    /// 見えている行 (最初と最後)
    visible: (usize, usize),
    /// 読み込み直したときに置き換わった前の一覧。読み込みの後の手続き (`then`) の間だけ持つ
    replaced: ItemPages,
    replaced_total: usize,
    replaced_library: Option<Weak<crate::OpenLibrary>>,
    /// 読み込み直した後に呼ぶ手続きと、その読み込みの seq
    then: Option<(u64, Then)>,
}

/// 読み込み直した後に呼ぶ手続き
type Then = Box<dyn FnOnce(&Rc<Controller>)>;

impl ListState {
    pub fn new(preferences: &Preferences) -> Self {
        ListState {
            library: None,
            items: ItemPages::default(),
            total: 0,
            query: String::new(),
            sort: preferences.sort(),
            group_series: preferences.group_series,
            filters: Filters::default(),
            series: None,
            parent: None,
            seq: 0,
            loaded_seq: 0,
            loading_more: false,
            continue_seq: 0,
            continue_volume: None,
            filter_choices: None,
            filters_open: false,
            duplicate_ids: None,
            duplicate_seq: 0,
            selection_mode: false,
            selected_keys: HashSet::new(),
            select_all_seq: 0,
            select_all_pending: None,
            batch_busy: false,
            columns: 1,
            deepest_row: 0,
            visible: (0, 0),
            replaced: ItemPages::default(),
            replaced_total: 0,
            replaced_library: None,
            then: None,
        }
    }

    fn row_count(&self) -> usize {
        self.items.len().div_ceil(self.columns.max(1))
    }

    fn grouped(&self) -> bool {
        self.group_series && self.series.is_none()
    }

    /// 今の一覧の検索・絞り込み・並び順 (書誌の書き出しに使う。シリーズの中だけには絞らず、
    /// 件数も決めない)
    pub fn export_query(&self) -> crate::library::QueryParams {
        let filters = &self.filters;
        crate::library::QueryParams {
            q: (!self.query.is_empty()).then(|| self.query.clone()),
            tags: Some(filters.tags.clone()),
            author: filters.author.clone(),
            publisher: filters.publisher.clone(),
            status: STATUSES[filters.status].map(str::to_string),
            favorite: filters.favorite,
            min_rating: filters.min_rating,
            collection: filters.collection.clone(),
            unorganized: filters.unorganized,
            book_ids: filters.duplicates.then(|| {
                self.duplicate_ids
                    .as_ref()
                    .map(|cache| cache.ids.clone())
                    .unwrap_or_default()
            }),
            sort: Some(self.sort.0.to_string()),
            order: Some(self.sort.1.to_string()),
            ..Default::default()
        }
    }

    /// 検索か絞り込みで一覧を狭めているか
    fn narrowed(&self) -> bool {
        !self.query.is_empty() || self.filters.count() > 0
    }

    pub(super) fn is_selected(&self, item: &Item) -> bool {
        self.selection_mode && self.selected_keys.contains(&item.key())
    }

    /// 一括操作ボタンを無効にすべき状態 (読書状態の保存中、または全件選択の取得中)
    pub(super) fn selection_busy(&self) -> bool {
        self.batch_busy || self.select_all_pending.is_some()
    }

    /// 進行中の全件選択を無効化し、取得中だったかを返す
    pub(super) fn cancel_select_all(&mut self) -> bool {
        self.select_all_seq += 1;
        self.select_all_pending.take().is_some()
    }

    /// 全件選択の開始を記録する。すでに一括保存や全件選択が進行中、または一覧のライブラリが
    /// 現在のライブラリと一致しない場合は None を返す
    pub(super) fn begin_select_all(
        &mut self,
        current: &Arc<crate::OpenLibrary>,
    ) -> Option<(Arc<crate::OpenLibrary>, u64, u64)> {
        if self.selection_busy() {
            return None;
        }
        let library = self.active_library(current)?;
        self.selection_mode = true;
        self.select_all_seq += 1;
        let select_seq = self.select_all_seq;
        self.select_all_pending = Some(select_seq);
        Some((library, self.seq, select_seq))
    }

    /// 全件選択の結果を反映する。選択表示の同期が必要か、カード行の再描画が必要かを返す
    pub(super) fn finish_select_all(
        &mut self,
        current: &Arc<crate::OpenLibrary>,
        expected: &Arc<crate::OpenLibrary>,
        list_seq: u64,
        select_seq: u64,
        targets: Option<Vec<crate::organization::BatchTarget>>,
    ) -> (bool, bool) {
        let cleared_pending = self.select_all_pending == Some(select_seq);
        if cleared_pending {
            self.select_all_pending = None;
        }
        let Some(targets) = targets else {
            return (cleared_pending, false);
        };
        if self.select_all_seq != select_seq
            || self.seq != list_seq
            || !self.selection_mode
            || !Arc::ptr_eq(current, expected)
            || self
                .active_library(current)
                .is_none_or(|active| !Arc::ptr_eq(&active, expected))
        {
            return (cleared_pending, false);
        }
        self.selected_keys.clear();
        for target in targets {
            self.selected_keys
                .insert(selection::from_batch_target(target));
        }
        (true, true)
    }

    /// 選択中の項目だけを解除し、進行中の全件選択を無効化する (選択モード自体は保つ)
    pub(super) fn clear_selected_items(&mut self) -> bool {
        let had = !self.selected_keys.is_empty();
        self.selected_keys.clear();
        let had_pending = self.cancel_select_all();
        had || had_pending
    }

    /// 検索語を更新する。変化が無ければ None、変わったときは直前に選択項目があったかを返す
    pub(super) fn set_query(&mut self, query: String) -> Option<bool> {
        if self.query == query {
            return None;
        }
        self.query = query;
        Some(self.clear_selected_items())
    }

    /// 絞り込み条件を更新する。条件もシリーズ開閉も変わらなければ None、変わったときは
    /// 直前に選択項目があったかを返す
    pub(super) fn update_filters(&mut self, change: impl FnOnce(&mut Filters)) -> Option<bool> {
        let prev = self.filters.clone();
        let had_series = self.series.is_some();
        change(&mut self.filters);
        if !self.filters.duplicates {
            self.drop_incomplete_duplicates();
        }
        // シリーズの中を見ているときは、絞り込みは一覧全体に掛ける
        self.series = None;
        if self.filters == prev && !had_series {
            return None;
        }
        Some(self.clear_selected_items())
    }

    /// 重複候補の絞り込みを切り替え、選択中の項目を解除する
    pub(super) fn toggle_duplicates(&mut self) -> (bool, bool, bool) {
        self.filters.duplicates = !self.filters.duplicates;
        self.series = None;
        if !self.filters.duplicates {
            self.drop_incomplete_duplicates();
        }
        let had_selection = self.clear_selected_items();
        (
            self.filters.duplicates,
            self.duplicate_ids.is_some(),
            had_selection,
        )
    }

    pub(super) fn is_duplicates_pending(&self) -> bool {
        self.filters.duplicates && self.duplicate_ids.is_none()
    }

    /// 表示中の一覧が現在のライブラリと検索・絞り込み条件に追いついており、
    /// カードの選択を受け付けてよいか
    pub(super) fn can_select_displayed_cards(&self, current: &Arc<crate::OpenLibrary>) -> bool {
        self.active_library(current).is_some()
            && self.loaded_seq == self.seq
            && !self.is_duplicates_pending()
    }

    /// 表示中の一覧のライブラリを更新する。別のライブラリへ切り替わった場合は
    /// 旧ライブラリの選択状態も同時に破棄し、画面の選択表示を直す必要があれば true を返す
    pub(super) fn set_displayed_library(&mut self, next: &Arc<crate::OpenLibrary>) -> bool {
        let same = self
            .library
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|prev| Arc::ptr_eq(&prev, next));
        self.library = Some(Arc::downgrade(next));
        if !same {
            let had =
                self.selection_mode || !self.selected_keys.is_empty() || self.selection_busy();
            self.selection_mode = false;
            self.selected_keys.clear();
            self.cancel_select_all();
            self.batch_busy = false;
            return had;
        }
        false
    }

    /// 表示中の一覧が現在のライブラリと一致するときだけ、そのライブラリを返す。
    /// 切り替えが裏で先に完了して一覧がまだ古い間は None を返し、別ライブラリの本への誤適用を防ぐ
    pub(super) fn active_library(
        &self,
        current: &Arc<crate::OpenLibrary>,
    ) -> Option<Arc<crate::OpenLibrary>> {
        let displayed = self.library.as_ref()?.upgrade()?;
        Arc::ptr_eq(&displayed, current).then_some(displayed)
    }

    pub(super) fn drop_incomplete_duplicates(&mut self) {
        if self
            .duplicate_ids
            .as_ref()
            .is_some_and(|cache| cache.incomplete)
        {
            self.duplicate_ids = None;
        }
    }

    /// 重複候補の取得結果を世代確認のうえ反映する。失敗時はキャッシュせず絞り込みを解除して再試行可能にする
    pub(super) fn apply_duplicate_ids_result(
        &mut self,
        seq: u64,
        result: crate::CommandResult<crate::duplicates::DuplicateIds>,
    ) -> DuplicateLoadOutcome {
        if self.duplicate_seq != seq {
            return DuplicateLoadOutcome::Ignored;
        }
        match result {
            Ok(found) => {
                self.duplicate_ids = Some(DuplicateCache {
                    ids: found.ids,
                    incomplete: found.unreadable > 0,
                });
                let reload = self.filters.duplicates;
                if reload {
                    self.clear_selected_items();
                }
                DuplicateLoadOutcome::Loaded { reload }
            }
            Err(error) => {
                self.duplicate_ids = None;
                self.filters.duplicates = false;
                self.clear_selected_items();
                DuplicateLoadOutcome::Failed { error }
            }
        }
    }

    /// 読書状態・整理情報の取り込みで一覧の並びや所属が変わりうるか
    pub(super) fn needs_reload_on_reading_change(&self) -> bool {
        self.sort.0 == "last_read_at"
            || self.filters.status != 0
            || self.filters.favorite
            || self.filters.min_rating.is_some()
            || self.filters.collection.is_some()
            || self.filters.unorganized
    }

    /// 置き換えた親一覧を退避する。前の世代で残っていた再読み込み中の印は消しておく
    pub(super) fn save_parent(&mut self, content_y: f32, selected: i32) {
        let mut items = std::mem::take(&mut self.replaced);
        items.clear_loading();
        let total = self.replaced_total;
        let library = self.replaced_library.take();
        self.parent = Some(ParentView {
            library,
            items,
            total,
            content_y,
            selected,
        });
    }

    /// 退避した親一覧が現在のライブラリに属しており、そのまま復元してよいか
    fn can_restore_parent(parent: &ParentView, current: &Arc<crate::OpenLibrary>) -> bool {
        parent
            .library
            .as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|lib| Arc::ptr_eq(&lib, current))
    }

    /// 退避しておいた親一覧を復元する。世代を進めて古いシリーズ・ページ取得結果を無効にし、
    /// 前の世代の取得中フラグを消して欠けたページを再要求できるようにする
    fn restore_parent(&mut self, mut parent: ParentView) {
        self.seq += 1;
        self.loaded_seq = self.seq;
        parent.items.clear_loading();
        self.library = parent.library;
        self.items = parent.items;
        self.total = parent.total;
    }
}

/// 読み込んだ一覧
enum Loaded {
    Books(crate::library::BookList),
    Groups(crate::library::GroupList),
}

impl Controller {
    pub(super) fn wire_list(self: &Rc<Self>) {
        let library = self.window.global::<Library>();
        let weak = Rc::downgrade(self);
        let this = move || weak.upgrade();

        let c = this.clone();
        library.on_search_edited(move |text| {
            if let Some(controller) = c() {
                controller.search_edited(text.to_string());
            }
        });
        let c = this.clone();
        library.on_sort_selected(move |index| {
            if let Some(controller) = c() {
                controller.sort_selected(index);
            }
        });
        let c = this.clone();
        library.on_view_selected(move |index| {
            if let Some(controller) = c() {
                controller.view_selected(index);
            }
        });
        let c = this.clone();
        library.on_library_selected(move |index| {
            if let Some(controller) = c() {
                controller.library_selected(index);
            }
        });
        let c = this.clone();
        library.on_toggle_group_series(move || {
            if let Some(controller) = c() {
                controller.toggle_group_series();
            }
        });
        let c = this.clone();
        library.on_toggle_filters(move || {
            if let Some(controller) = c() {
                controller.toggle_filters();
            }
        });
        let c = this.clone();
        library.on_status_filter_selected(move |index| {
            if let Some(controller) = c() {
                controller.change_filters(|filters| {
                    filters.status = usize::try_from(index).unwrap_or(0).min(STATUSES.len() - 1);
                });
            }
        });
        let c = this.clone();
        library.on_favorite_filter_toggled(move || {
            if let Some(controller) = c() {
                controller.change_filters(|filters| filters.favorite = !filters.favorite);
            }
        });
        let c = this.clone();
        library.on_rating_filter_selected(move |index| {
            if let Some(controller) = c() {
                let value = u8::try_from(index)
                    .ok()
                    .filter(|value| (1..=5).contains(value));
                controller.change_filters(|filters| filters.min_rating = value);
            }
        });
        let c = this.clone();
        library.on_collection_filter_selected(move |index| {
            if let Some(controller) = c() {
                let catalog = controller.window.global::<Organization>().get_catalog();
                let id = usize::try_from(index)
                    .ok()
                    .and_then(|index| index.checked_sub(1))
                    .and_then(|index| catalog.row_data(index))
                    .map(|choice| choice.id.to_string());
                controller.change_filters(|filters| {
                    filters.collection = id;
                    if filters.collection.is_some() {
                        filters.unorganized = false;
                    }
                });
            }
        });
        let c = this.clone();
        library.on_unorganized_filter_toggled(move || {
            if let Some(controller) = c() {
                controller.change_filters(|filters| {
                    filters.unorganized = !filters.unorganized;
                    if filters.unorganized {
                        filters.collection = None;
                    }
                });
            }
        });
        let c = this.clone();
        library.on_duplicates_filter_toggled(move || {
            if let Some(controller) = c() {
                controller.toggle_duplicates_filter();
            }
        });
        let c = this.clone();
        library.on_author_selected(move |index| {
            if let Some(controller) = c() {
                let name = controller.choice_name(index, |facets| &facets.authors);
                controller.change_filters(|filters| filters.author = name);
            }
        });
        let c = this.clone();
        library.on_publisher_selected(move |index| {
            if let Some(controller) = c() {
                let name = controller.choice_name(index, |facets| &facets.publishers);
                controller.change_filters(|filters| filters.publisher = name);
            }
        });
        let c = this.clone();
        library.on_tag_toggled(move |tag| {
            if let Some(controller) = c() {
                let tag = tag.to_string();
                controller.change_filters(|filters| {
                    if let Some(at) = filters.tags.iter().position(|t| *t == tag) {
                        filters.tags.remove(at);
                    } else {
                        filters.tags.push(tag);
                    }
                });
            }
        });
        let c = this.clone();
        library.on_clear_filters(move || {
            if let Some(controller) = c() {
                controller.change_filters(|filters| *filters = Filters::default());
            }
        });
        let c = this.clone();
        library.on_scan(move || {
            if let Some(controller) = c() {
                controller.start_scan(false);
            }
        });
        let c = this.clone();
        library.on_dismiss_scan_line(move || {
            if let Some(controller) = c() {
                controller.dismiss_scan_line();
            }
        });
        let c = this.clone();
        library.on_open_settings(move || {
            if let Some(controller) = c() {
                controller.open_settings(false);
            }
        });
        let c = this.clone();
        library.on_card_activated(move |index| {
            if let Some(controller) = c() {
                controller.card_activated(index);
            }
        });
        let c = this.clone();
        library.on_back_from_series(move || {
            if let Some(controller) = c() {
                controller.close_series();
            }
        });
        let c = this.clone();
        library.on_continue_series(move || {
            if let Some(controller) = c() {
                let volume = controller.list.borrow().continue_volume.clone();
                if let Some(volume) = volume {
                    controller.open_detail(volume.id);
                }
            }
        });
        let c = this.clone();
        library.on_visible_rows_changed(move |first, last| {
            if let Some(controller) = c() {
                let first = usize::try_from(first).unwrap_or(0);
                let last = usize::try_from(last).unwrap_or(0).max(first);
                let changed = {
                    let mut list = controller.list.borrow_mut();
                    let changed = list.visible != (first, last);
                    list.visible = (first, last);
                    list.deepest_row = list.deepest_row.max(first);
                    changed
                };
                if changed {
                    controller.ensure_visible_pages();
                    controller.update_covers();
                    controller.maybe_load_more();
                }
            }
        });
        let c = this.clone();
        library.on_layout_changed(move || {
            if let Some(controller) = c() {
                controller.layout_changed();
            }
        });
        let c = this.clone();
        library.on_toggle_selection_mode(move || {
            if let Some(controller) = c() {
                controller.toggle_selection_mode();
            }
        });
        let c = this.clone();
        library.on_select_all_items(move || {
            if let Some(controller) = c() {
                controller.select_all_items();
            }
        });
        let c = this.clone();
        library.on_clear_selection(move || {
            if let Some(controller) = c() {
                controller.deselect_all_items();
            }
        });
        let c = this.clone();
        library.on_select_series_all(move || {
            if let Some(controller) = c() {
                controller.select_series_all();
            }
        });
        let c = this.clone();
        library.on_batch_collection(move |index, add| {
            if let Some(controller) = c() {
                controller.batch_collection(index, add);
            }
        });
        let c = this.clone();
        library.on_batch_reading_status(move |index| {
            if let Some(controller) = c() {
                controller.batch_reading_status(index);
            }
        });
        let c = this;
        library.on_navigate(move |key| c().is_some_and(|controller| controller.navigate(&key)));
    }
}

pub fn view_mode(index: usize) -> ViewMode {
    match index {
        0 => ViewMode::Large,
        2 => ViewMode::Small,
        3 => ViewMode::List,
        _ => ViewMode::Medium,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duplicates::DuplicateIds;
    use crate::error::UserError;

    fn test_list() -> ListState {
        let dir = tempfile::tempdir().unwrap();
        ListState::new(&Preferences::load(dir.path()))
    }

    #[test]
    fn duplicate_filter_failure_is_not_cached_and_can_be_retried() {
        let mut list = test_list();
        list.filters.duplicates = true;
        list.duplicate_seq = 1;

        // 一時的な失敗 (NAS 未接続など) は「候補なし」としてキャッシュせず、絞り込みを外す
        let failed = list.apply_duplicate_ids_result(1, Err(UserError::new("libraryUnavailable")));
        assert!(matches!(failed, DuplicateLoadOutcome::Failed { .. }));
        assert!(list.duplicate_ids.is_none());
        assert!(!list.filters.duplicates);

        // 再試行が成功したら結果をキャッシュする
        list.filters.duplicates = true;
        list.duplicate_seq = 2;
        let loaded = list.apply_duplicate_ids_result(
            2,
            Ok(DuplicateIds {
                ids: vec![1, 2],
                unreadable: 0,
            }),
        );
        assert!(matches!(
            loaded,
            DuplicateLoadOutcome::Loaded { reload: true }
        ));
        assert_eq!(
            list.duplicate_ids,
            Some(DuplicateCache {
                ids: vec![1, 2],
                incomplete: false,
            })
        );

        // 古い世代の結果は無視する
        let stale = list.apply_duplicate_ids_result(1, Err(UserError::new("libraryUnavailable")));
        assert!(matches!(stale, DuplicateLoadOutcome::Ignored));
        assert_eq!(list.duplicate_ids.as_ref().unwrap().ids, vec![1, 2]);
    }

    #[test]
    fn incomplete_duplicate_cache_is_dropped_when_filter_clears() {
        let mut list = test_list();
        list.filters.duplicates = true;
        list.duplicate_seq = 1;

        let loaded = list.apply_duplicate_ids_result(
            1,
            Ok(DuplicateIds {
                ids: vec![3],
                unreadable: 2,
            }),
        );
        assert!(matches!(
            loaded,
            DuplicateLoadOutcome::Loaded { reload: true }
        ));
        assert!(list.duplicate_ids.as_ref().is_some_and(|c| c.incomplete));

        list.drop_incomplete_duplicates();
        assert!(list.duplicate_ids.is_none());
    }

    #[test]
    fn active_library_rejects_mismatched_library_during_switch() {
        use crate::test_support::{add_book, Env};

        let env = Env::new();
        let root_a = env.library("LibraryA");
        add_book(&root_a, "Book A", None);
        env.add_and_scan(&root_a);
        let lib_a = env.state.library();

        let mut list = test_list();
        // 一覧をまだ読み込んでいない間は操作を受け付けない
        assert!(list.active_library(&lib_a).is_none());

        // ライブラリ A の一覧を表示した後は A を返す
        list.library = Some(Arc::downgrade(&lib_a));
        assert!(list
            .active_library(&lib_a)
            .is_some_and(|lib| Arc::ptr_eq(&lib, &lib_a)));

        // 裏でライブラリ B へ切り替わった直後 (一覧はまだ A のまま) は None を返す
        let root_b = env.library("LibraryB");
        add_book(&root_b, "Book B", None);
        env.add_and_scan(&root_b);
        let lib_b = env.state.library();
        assert!(list.active_library(&lib_b).is_none());

        // B の一覧を読み込み終えると B を返す
        list.library = Some(Arc::downgrade(&lib_b));
        assert!(list
            .active_library(&lib_b)
            .is_some_and(|lib| Arc::ptr_eq(&lib, &lib_b)));
    }

    #[test]
    fn set_displayed_library_clears_selection_when_library_changes() {
        use crate::test_support::{add_book, Env};

        let env = Env::new();
        let root_a = env.library("LibraryA");
        add_book(&root_a, "Book A", None);
        env.add_and_scan(&root_a);
        let lib_a = env.state.library();

        let mut list = test_list();
        let strong_before = Arc::strong_count(&lib_a);
        let weak_before = Arc::weak_count(&lib_a);
        assert!(!list.set_displayed_library(&lib_a));
        // 弱参照で保持するため、ライブラリ削除時に DB 接続を閉じられる
        assert!(Arc::strong_count(&lib_a) <= strong_before);
        assert_eq!(Arc::weak_count(&lib_a), weak_before + 1);
        list.selection_mode = true;
        list.selected_keys.insert(ItemKey::Book(1));

        // 同じライブラリの再読み込み (検索や絞り込みなど) では選択を保つ
        assert!(!list.set_displayed_library(&lib_a));
        assert!(list.selection_mode);
        assert!(list.selected_keys.contains(&ItemKey::Book(1)));

        // 別のライブラリの一覧に差し替わるときは、旧ライブラリの選択を同時に破棄する
        let root_b = env.library("LibraryB");
        add_book(&root_b, "Book B", None);
        env.add_and_scan(&root_b);
        let lib_b = env.state.library();

        assert!(list.set_displayed_library(&lib_b));
        assert!(!list.selection_mode);
        assert!(list.selected_keys.is_empty());
        assert!(list
            .active_library(&lib_b)
            .is_some_and(|lib| Arc::ptr_eq(&lib, &lib_b)));
    }

    #[test]
    fn parent_from_previous_library_is_not_restored_after_switch() {
        use crate::test_support::{add_book, Env};

        let env = Env::new();
        let root_a = env.library("LibraryA");
        add_book(&root_a, "Book A", None);
        env.add_and_scan(&root_a);
        let lib_a = env.state.library();

        let root_b = env.library("LibraryB");
        add_book(&root_b, "Book B", None);
        env.add_and_scan(&root_b);
        let lib_b = env.state.library();

        let mut list = test_list();
        list.replaced_library = Some(Arc::downgrade(&lib_a));
        list.save_parent(0.0, 0);
        let parent = list.parent.take().unwrap();

        // 同じライブラリ A のままなら親一覧を復元してよい
        assert!(ListState::can_restore_parent(&parent, &lib_a));
        // ライブラリ B へ切り替わっている場合は親一覧を復元せず読み直す必要がある
        assert!(!ListState::can_restore_parent(&parent, &lib_b));
    }

    #[test]
    fn search_and_filter_changes_clear_selection_and_share_single_series_filter() {
        let mut list = test_list();
        list.selection_mode = true;
        list.query = "風の旅人 2".into();
        list.filters.duplicates = true;
        list.duplicate_ids = Some(DuplicateCache {
            ids: vec![10, 20, 30],
            incomplete: false,
        });
        list.selected_keys.insert(ItemKey::Series("s1".into()));
        list.selected_keys.insert(ItemKey::Series("s2".into()));
        list.selected_keys.insert(ItemKey::Book(99));

        // 複数シリーズを選んでも絞り込み条件は 1 つだけ共有される
        let batch = selection::to_batch_selection(&list);
        assert_eq!(batch.books, vec![99]);
        assert_eq!(batch.series.len(), 2);
        let filter = batch.series_filter.expect("絞り込み条件が付く");
        assert_eq!(filter.q.as_deref(), Some("風の旅人 2"));
        assert_eq!(filter.book_ids, Some(vec![10, 20, 30]));
        assert!(filter.series_key.is_none());

        // 検索語を解除すると選択がクリアされ、進行中の全件選択も無効化される
        let seq_before = list.select_all_seq;
        assert_eq!(list.set_query(String::new()), Some(true));
        assert!(list.selection_mode, "選択モード自体は維持する");
        assert!(list.selected_keys.is_empty());
        assert_eq!(list.select_all_seq, seq_before + 1);
        assert_eq!(list.set_query(String::new()), None);

        // 本だけを選んでいるときは重複候補 ID を含む series_filter を複製しない
        list.selected_keys.insert(ItemKey::Book(99));
        let books_only = selection::to_batch_selection(&list);
        assert!(books_only.series_filter.is_none());

        // 絞り込み変更・重複候補切替でも選択が解除される
        let seq_before = list.select_all_seq;
        assert_eq!(list.update_filters(|f| f.unorganized = true), Some(true));
        assert!(list.selected_keys.is_empty());
        assert_eq!(list.select_all_seq, seq_before + 1);
        assert_eq!(list.update_filters(|f| f.unorganized = true), None);

        list.selected_keys.insert(ItemKey::Series("s1".into()));
        let seq_before = list.select_all_seq;
        let (enabled, _, had) = list.toggle_duplicates();
        assert!(!enabled);
        assert!(had);
        assert!(list.selected_keys.is_empty());
        assert_eq!(list.select_all_seq, seq_before + 1);
    }

    #[test]
    fn can_select_displayed_cards_rejects_pending_reload_and_duplicate_load() {
        use crate::test_support::{add_book, Env};

        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let lib = env.state.library();

        let mut list = test_list();
        list.library = Some(Arc::downgrade(&lib));
        list.seq = 2;
        list.loaded_seq = 2;
        assert!(list.can_select_displayed_cards(&lib));

        // 検索変更などで再読み込み中は古い一覧のカード選択を拒否する
        list.seq = 3;
        assert!(!list.can_select_displayed_cards(&lib));
        list.loaded_seq = 3;
        assert!(list.can_select_displayed_cards(&lib));

        // 重複候補の取得完了前も選択を拒否する
        list.filters.duplicates = true;
        assert!(list.is_duplicates_pending());
        assert!(!list.can_select_displayed_cards(&lib));

        list.duplicate_ids = Some(DuplicateCache {
            ids: vec![1],
            incomplete: false,
        });
        assert!(!list.is_duplicates_pending());
        assert!(list.can_select_displayed_cards(&lib));
    }

    #[test]
    fn select_all_marks_selection_busy_until_resolved_or_cancelled() {
        use crate::organization::BatchTarget;
        use crate::test_support::{add_book, Env};

        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let lib = env.state.library();

        let mut list = test_list();
        list.library = Some(Arc::downgrade(&lib));
        list.selection_mode = true;
        list.selected_keys.insert(ItemKey::Book(1));
        assert!(!list.selection_busy());

        // 一部選択した状態で「すべて選択」を始めると、結果が確定するまで busy になる
        let (started_lib, list_seq, select_seq) = list.begin_select_all(&lib).unwrap();
        assert!(Arc::ptr_eq(&started_lib, &lib));
        assert!(list.selection_busy());
        assert!(list.begin_select_all(&lib).is_none());

        // 結果が確定すると全件へ置き換わり busy が解除される
        let (sync_ui, refresh_rows) = list.finish_select_all(
            &lib,
            &started_lib,
            list_seq,
            select_seq,
            Some(vec![BatchTarget::Book(1), BatchTarget::Book(2)]),
        );
        assert!(sync_ui);
        assert!(refresh_rows);
        assert!(!list.selection_busy());
        assert_eq!(list.selected_keys.len(), 2);

        // 取得に失敗した場合も busy が残らない
        let (started_lib, list_seq, select_seq) = list.begin_select_all(&lib).unwrap();
        assert!(list.selection_busy());
        let (sync_ui, refresh_rows) =
            list.finish_select_all(&lib, &started_lib, list_seq, select_seq, None);
        assert!(sync_ui);
        assert!(!refresh_rows);
        assert!(!list.selection_busy());

        // 取得中に検索語を変えてキャンセルすると即座に busy が解け、古い結果も無視される
        let (started_lib, list_seq, select_seq) = list.begin_select_all(&lib).unwrap();
        assert!(list.selection_busy());
        assert_eq!(list.set_query("Alpha".into()), Some(true));
        assert!(!list.selection_busy());
        assert!(list.selected_keys.is_empty());
        let (sync_ui, refresh_rows) = list.finish_select_all(
            &lib,
            &started_lib,
            list_seq,
            select_seq,
            Some(vec![BatchTarget::Book(1), BatchTarget::Book(2)]),
        );
        assert!(!sync_ui);
        assert!(!refresh_rows);
        assert!(list.selected_keys.is_empty());
    }
}
