//! ヘッダーの操作 (検索・並べ替え・見せ方・シリーズでまとめる・絞り込み)。

use std::rc::Rc;
use std::sync::Arc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::super::preferences::{self};
use super::super::shelf::NOTICE_LINGER;
use super::super::{
    background, background_long, error_status, Choice, Controller, Library, Messages, Theme,
};
use super::*;
use crate::library::Facets;

/// 検索欄の入力が止まってから引くまでの時間
const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);

impl Controller {
    /// 保存しておいた並べ替え・見せ方・シリーズでまとめるかを画面に映す
    pub(in crate::ui) fn show_preferences(&self) {
        let preferences = self.preferences.borrow();
        let library = self.window.global::<Library>();
        library.set_sort_index(preferences.sort as i32);
        library.set_view_index(preferences.view as i32);
        library.set_view(view_mode(preferences.view));
        library.set_group_series(preferences.group_series);
        self.window
            .global::<Theme>()
            .set_mode(preferences.theme as i32);
    }

    /// 保存しておいた見せ方を映した後で、1 行の枚数を数え直す。ウィンドウは見せ方を映す前に
    /// 出してあり、一覧の部品の最初の `layout-changed` は前の (既定の) 見せ方で数えた枚数を
    /// Rust に渡す。リストは 1 行に 1 枚なのに、既定の枚数で行を作ると、数冊おきにしか並ばない
    pub(in crate::ui) fn apply_saved_view(self: &Rc<Self>) {
        self.show_preferences();
        self.layout_changed();
    }

    pub(super) fn search_edited(self: &Rc<Self>, text: String) {
        self.remember_search_text(&text);
        let weak = Rc::downgrade(self);
        self.search_timer
            .start(slint::TimerMode::SingleShot, SEARCH_DEBOUNCE, move || {
                let Some(controller) = weak.upgrade() else {
                    return;
                };
                // 対象がしおり・メモ・マーカーなら、本の一覧には触らない
                if controller.mark_target() == 1 {
                    controller.search_marks(text.clone());
                } else {
                    controller.apply_book_query(text.clone());
                }
            });
    }

    /// 検索欄の文字を、本の一覧の検索語にする。変わっていなければ読み込み直さない
    pub(in crate::ui) fn apply_book_query(self: &Rc<Self>, text: String) {
        let query = text.trim().to_string();
        {
            let mut list = self.list.borrow_mut();
            if list.query == query {
                return;
            }
            list.query = query;
        }
        self.scroll_to_top();
        self.reload();
    }

    pub(super) fn sort_selected(self: &Rc<Self>, index: i32) {
        let index = usize::try_from(index)
            .unwrap_or(0)
            .min(preferences::SORTS.len() - 1);
        {
            let mut preferences = self.preferences.borrow_mut();
            preferences.sort = index;
            preferences.save();
            self.list.borrow_mut().sort = preferences.sort();
        }
        self.window.global::<Library>().set_sort_index(index as i32);
        self.scroll_to_top();
        self.reload();
    }

    pub(super) fn view_selected(self: &Rc<Self>, index: i32) {
        let index = usize::try_from(index)
            .unwrap_or(1)
            .min(preferences::VIEWS.len() - 1);
        {
            let mut preferences = self.preferences.borrow_mut();
            preferences.view = index;
            preferences.save();
        }
        let library = self.window.global::<Library>();
        // 見えている先頭のカードが、見せ方を変えた後も見えるようにする
        let first = {
            let list = self.list.borrow();
            list.visible.0 * list.columns.max(1)
        };
        library.set_view_index(index as i32);
        library.set_view(view_mode(index));
        // 行の高さが変わるので、スクロール位置を新しい行の境目に移してから表紙を 1 度だけ頼む
        self.apply_layout();
        // 行の高さが変わった。ListView が覚えている位置は前の高さで数えたものなので、捨てさせる
        // (replace_rows)。この後のスクロール位置は行の境目なので、並べ直してもずれない
        self.replace_rows();
        let columns = self.list.borrow().columns.max(1);
        library.set_content_y(-((first / columns) as f32) * library.get_row_height());
        self.sync_visible_rows();
        self.ensure_visible_pages();
        self.update_covers();
        self.maybe_load_more();
    }

    pub(super) fn toggle_group_series(self: &Rc<Self>) {
        let group = {
            let mut preferences = self.preferences.borrow_mut();
            preferences.group_series = !preferences.group_series;
            preferences.save();
            preferences.group_series
        };
        {
            let mut list = self.list.borrow_mut();
            list.group_series = group;
            list.series = None;
        }
        self.clear_selection();
        self.window.global::<Library>().set_group_series(group);
        self.scroll_to_top();
        self.reload();
    }

    pub(super) fn toggle_filters(self: &Rc<Self>) {
        let open = {
            let mut list = self.list.borrow_mut();
            list.filters_open = !list.filters_open;
            list.filters_open
        };
        self.window.global::<Library>().set_filters_open(open);
        if !open {
            return;
        }
        self.load_collections();
        if self.list.borrow().filter_choices.is_some() {
            self.render_filters();
            return;
        }
        background(
            &self.state,
            |state| crate::list_filters(state),
            |c, choices| {
                let choices = choices.unwrap_or_else(|err| {
                    eprintln!("hayate-library: 絞り込みの候補を読めません: {err}");
                    Facets::default()
                });
                c.list.borrow_mut().filter_choices = Some(choices);
                c.render_filters();
            },
        );
    }

    /// スキャンでライブラリが変わったら、絞り込みの候補を取り直す
    pub(in crate::ui) fn invalidate_filter_choices(self: &Rc<Self>) {
        self.clear_selection();
        let (open, duplicates_active) = {
            let mut list = self.list.borrow_mut();
            list.filter_choices = None;
            list.duplicate_ids = None;
            list.duplicate_seq += 1;
            (list.filters_open, list.filters.duplicates)
        };
        if open {
            // 開き直して取り直す
            self.list.borrow_mut().filters_open = false;
            self.toggle_filters();
        }
        if duplicates_active {
            self.load_duplicate_ids();
        }
    }

    pub(super) fn toggle_duplicates_filter(self: &Rc<Self>) {
        let (enable, cached) = {
            let mut list = self.list.borrow_mut();
            list.filters.duplicates = !list.filters.duplicates;
            list.series = None;
            if !list.filters.duplicates {
                list.drop_incomplete_duplicates();
            }
            (list.filters.duplicates, list.duplicate_ids.is_some())
        };
        self.render_filters();
        self.scroll_to_top();
        if !enable || cached {
            self.reload();
        } else {
            self.load_duplicate_ids();
        }
    }

    fn load_duplicate_ids(self: &Rc<Self>) {
        let library = self.state.library();
        let expected = Arc::clone(&library);
        let seq = {
            let mut list = self.list.borrow_mut();
            list.duplicate_seq += 1;
            list.duplicate_seq
        };
        self.clear_open_status();
        background_long(
            &self.state,
            move |_| crate::duplicates::duplicate_book_ids_for(&library),
            move |c, result| {
                if !Arc::ptr_eq(&c.state.library(), &expected) {
                    return;
                }
                let outcome = c.list.borrow_mut().apply_duplicate_ids_result(seq, result);
                match outcome {
                    DuplicateLoadOutcome::Ignored => {}
                    DuplicateLoadOutcome::Loaded { reload } => {
                        if reload {
                            c.reload();
                        }
                    }
                    DuplicateLoadOutcome::Failed { error } => {
                        eprintln!("hayate-library: 重複候補を探せません: {error}");
                        c.render_filters();
                        c.show_open_status(error_status(&error), Some(NOTICE_LINGER));
                        c.reload();
                    }
                }
            },
        );
    }

    /// 絞り込みのパネルとボタンを、今の状態に合わせる。言語を変えたときにも呼ぶ
    pub(in crate::ui) fn render_filters(&self) {
        let list = self.list.borrow();
        let library = self.window.global::<Library>();
        let messages = self.window.global::<Messages>();
        let empty = Facets::default();
        let choices = list.filter_choices.as_ref().unwrap_or(&empty);
        let filters = &list.filters;

        library.set_filter_count(filters.count() as i32);
        library.set_status_filter(filters.status as i32);
        library.set_favorite_filter(filters.favorite);
        library.set_min_rating_filter(i32::from(filters.min_rating.unwrap_or(0)));
        library.set_unorganized_filter(filters.unorganized);
        library.set_duplicates_filter(filters.duplicates);
        let catalog = self.window.global::<Organization>().get_catalog();
        let mut collection_names = vec![messages.invoke_all_collections()];
        collection_names.extend(catalog.iter().map(|choice| choice.label));
        library.set_collection_filter_names(ModelRc::new(VecModel::from(collection_names)));
        let index = filters
            .collection
            .as_ref()
            .and_then(|id| catalog.iter().position(|choice| choice.id.as_str() == id));
        library.set_collection_filter_index(index.map_or(0, |index| index as i32 + 1));
        let names = |first: SharedString, facets: &[crate::library::Facet]| {
            let mut names = vec![first];
            names.extend(
                facets
                    .iter()
                    .map(|f| SharedString::from(format!("{} ({})", f.name, f.count))),
            );
            ModelRc::new(VecModel::from(names))
        };
        // 一覧に無い値が選ばれたままにならないよう、選択は必ず選択肢の中から復元する
        let position = |current: &Option<String>, facets: &[crate::library::Facet]| {
            current
                .as_ref()
                .and_then(|name| facets.iter().position(|f| f.name == *name))
                .map_or(0, |at| at as i32 + 1)
        };
        library.set_author_names(names(messages.invoke_all_authors(), &choices.authors));
        library.set_author_index(position(&filters.author, &choices.authors));
        library.set_publisher_names(names(messages.invoke_all_publishers(), &choices.publishers));
        library.set_publisher_index(position(&filters.publisher, &choices.publishers));
        let tags: Vec<Choice> = choices
            .tags
            .iter()
            .map(|tag| Choice {
                name: tag.name.as_str().into(),
                count: tag.count as i32,
                selected: filters.tags.contains(&tag.name),
            })
            .collect();
        library.set_tags(ModelRc::new(VecModel::from(tags)));
    }

    pub(in crate::ui) fn refresh_collection_filter(self: &Rc<Self>) {
        let catalog = self.window.global::<Organization>().get_catalog();
        let selected = self.list.borrow().filters.collection.clone();
        if selected.is_some_and(|id| !catalog.iter().any(|choice| choice.id.as_str() == id)) {
            self.change_filters(|filters| filters.collection = None);
        } else {
            self.render_filters();
        }
    }

    pub(in crate::ui) fn reload_organization_filter(self: &Rc<Self>) {
        let reload = {
            let list = self.list.borrow();
            list.filters.favorite
                || list.filters.min_rating.is_some()
                || list.filters.collection.is_some()
                || list.filters.unorganized
        };
        if reload {
            self.reload();
        }
    }

    /// 読書状態の取り込みで並びや絞り込み結果が変わりうる一覧なら、取得世代を進めて先頭から
    /// 読み直す (読み直したら true)。選択中のカードがあれば本・シリーズの識別子で位置を復元する
    pub(in crate::ui) fn reload_for_reading_change(self: &Rc<Self>) -> bool {
        let selected = self.window.global::<Library>().get_selected_index();
        let (needs_reload, selected_key) = {
            let list = self.list.borrow();
            let key = usize::try_from(selected)
                .ok()
                .and_then(|index| list.items.get(index))
                .map(Item::key);
            (list.needs_reload_on_reading_change(), key)
        };
        if !needs_reload {
            return false;
        }
        self.load_books(
            false,
            Some(Box::new(move |c: &Rc<Controller>| {
                let restored = selected_key
                    .as_ref()
                    .and_then(|key| c.list.borrow().items.find_index_by_key(key));
                if let Some(index) = restored {
                    c.window
                        .global::<Library>()
                        .set_selected_index(index as i32);
                    c.scroll_into_view(index);
                } else {
                    c.scroll_to_top();
                }
                c.sync_visible_rows();
                c.ensure_visible_pages();
                c.update_covers();
            })),
        );
        true
    }

    /// 選択肢の番号 (先頭は「すべて」) を名前にする
    pub(super) fn choice_name(
        &self,
        index: i32,
        facets: impl Fn(&Facets) -> &Vec<crate::library::Facet>,
    ) -> Option<String> {
        let list = self.list.borrow();
        let index = usize::try_from(index).ok()?.checked_sub(1)?;
        list.filter_choices
            .as_ref()
            .and_then(|choices| facets(choices).get(index))
            .map(|facet| facet.name.clone())
    }

    /// 条件が変わったら、パネルの見た目を直して一覧を読み直す
    pub(super) fn change_filters(self: &Rc<Self>, change: impl FnOnce(&mut Filters)) {
        {
            let mut list = self.list.borrow_mut();
            change(&mut list.filters);
            if !list.filters.duplicates {
                list.drop_incomplete_duplicates();
            }
            // シリーズの中を見ているときは、絞り込みは一覧全体に掛ける
            list.series = None;
        }
        self.render_filters();
        self.scroll_to_top();
        self.reload();
    }
}
