//! 複数選択モードとシリーズ単位の一括操作 (本棚への追加・解除、読書状態の一括変更)。

use std::rc::Rc;
use std::sync::Arc;

use slint::{ComponentHandle, Model};

use super::super::shelf::NOTICE_LINGER;
use super::super::{background, background_long, error_status, Controller, Library, Organization};
use super::{ItemKey, ListState};
use crate::library::{ListQuery, QueryParams};
use crate::organization::{BatchSelection, BatchTarget, Edit};
use crate::reading_marks::Status as MarkStatus;

pub(super) fn to_batch_selection(list: &ListState) -> BatchSelection {
    let mut books = Vec::new();
    let mut series = Vec::new();
    for key in &list.selected_keys {
        match key {
            ItemKey::Book(id) => books.push(*id),
            ItemKey::Series(key) => series.push(key.clone()),
        }
    }
    let series_filter = (!series.is_empty() && list.narrowed()).then(|| {
        let mut query = super::load::query_for(list, 0).0;
        query.series_key = None;
        query.limit = None;
        query.offset = None;
        Box::new(query)
    });
    BatchSelection {
        books,
        series,
        series_filter,
    }
}

fn from_batch_target(target: BatchTarget) -> ItemKey {
    match target {
        BatchTarget::Book(id) => ItemKey::Book(id),
        BatchTarget::Series(series) => ItemKey::Series(series),
    }
}

fn parse_batch_status(index: i32) -> Option<MarkStatus> {
    match index {
        0 => Some(MarkStatus::Finished),
        1 => Some(MarkStatus::Reading),
        2 => Some(MarkStatus::Unread),
        _ => None,
    }
}

impl Controller {
    pub(super) fn sync_selection_ui(&self) {
        let (mode, count, busy) = {
            let list = self.list.borrow();
            (
                list.selection_mode,
                list.selected_keys.len() as i32,
                list.batch_busy,
            )
        };
        let library = self.window.global::<Library>();
        library.set_selection_mode(mode);
        library.set_selected_count(count);
        library.set_batch_busy(busy);
    }

    pub(in crate::ui) fn clear_selection(self: &Rc<Self>) {
        let had = {
            let mut list = self.list.borrow_mut();
            let had = list.selection_mode || !list.selected_keys.is_empty();
            list.selection_mode = false;
            list.selected_keys.clear();
            list.select_all_seq += 1;
            list.batch_busy = false;
            had
        };
        if had {
            self.sync_selection_ui();
            self.grid.borrow().refresh_materialized_rows();
        }
    }

    pub(super) fn toggle_selection_mode(self: &Rc<Self>) {
        let current = self.state.library();
        let active = {
            let mut list = self.list.borrow_mut();
            if !list.selection_mode && list.active_library(&current).is_none() {
                return;
            }
            list.selection_mode = !list.selection_mode;
            list.select_all_seq += 1;
            if !list.selection_mode {
                list.selected_keys.clear();
            }
            list.selection_mode
        };
        if active {
            self.load_collections();
        }
        self.sync_selection_ui();
        self.grid.borrow().refresh_materialized_rows();
    }

    pub(super) fn toggle_card_selection(self: &Rc<Self>, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let current = self.state.library();
        let toggled = {
            let mut list = self.list.borrow_mut();
            if !list.can_select_displayed_cards(&current) {
                return;
            }
            let Some(key) = list.items.get(index).map(super::Item::key) else {
                return;
            };
            list.select_all_seq += 1;
            if !list.selected_keys.remove(&key) {
                list.selected_keys.insert(key);
            }
            true
        };
        if toggled {
            self.sync_selection_ui();
            self.grid.borrow().card_changed(index);
        }
    }

    /// 現在の検索・絞り込み条件 (シリーズ内ならそのシリーズ内の絞り込み結果) に一致する
    /// 全項目をページキャッシュの上限に関わらず DB から取得して選択する
    pub(super) fn select_all_items(self: &Rc<Self>) {
        let Some((query, grouped)) = ({
            let list = self.list.borrow();
            (!list.is_duplicates_pending()).then(|| {
                let (query, grouped, _) = super::load::query_for(&list, 0);
                (query, grouped)
            })
        }) else {
            return;
        };
        self.select_items_matching(query, grouped);
    }

    /// 開いているシリーズの全巻 (現在の絞り込み条件にかかわらずシリーズキーに属する全巻) を
    /// 選択状態にして一括操作バーを開く
    pub(super) fn select_series_all(self: &Rc<Self>) {
        let series_key = {
            let list = self.list.borrow();
            list.series.as_ref().map(|series| series.key.clone())
        };
        let Some(series_key) = series_key else {
            return;
        };
        let query = QueryParams {
            series_key: Some(series_key),
            ..QueryParams::default()
        };
        self.select_items_matching(query, false);
    }

    fn select_items_matching(self: &Rc<Self>, query: QueryParams, grouped: bool) {
        let current = self.state.library();
        let Some((library, list_seq, select_seq)) = ({
            let mut list = self.list.borrow_mut();
            list.active_library(&current).map(|library| {
                list.selection_mode = true;
                list.select_all_seq += 1;
                (library, list.seq, list.select_all_seq)
            })
        }) else {
            return;
        };
        let expected = Arc::clone(&library);
        self.load_collections();
        background(
            &self.state,
            move |_| -> crate::CommandResult<Vec<BatchTarget>> {
                let conn = library.reader()?;
                let list_query = ListQuery::new(query);
                crate::library::list_item_keys(&conn, &list_query, grouped).map_err(crate::internal)
            },
            move |c, result| {
                let current = c.state.library();
                if !Arc::ptr_eq(&current, &expected) {
                    return;
                }
                let Ok(targets) = result else {
                    if let Err(err) = result {
                        eprintln!("hayate-library: 全件選択の対象を取得できません: {err}");
                    }
                    return;
                };
                {
                    let mut list = c.list.borrow_mut();
                    if list.select_all_seq != select_seq
                        || list.seq != list_seq
                        || !list.selection_mode
                        || list
                            .active_library(&current)
                            .is_none_or(|active| !Arc::ptr_eq(&active, &expected))
                    {
                        return;
                    }
                    list.selected_keys.clear();
                    for target in targets {
                        list.selected_keys.insert(from_batch_target(target));
                    }
                }
                c.sync_selection_ui();
                c.grid.borrow().refresh_materialized_rows();
            },
        );
    }

    pub(super) fn deselect_all_items(self: &Rc<Self>) {
        self.list.borrow_mut().clear_selected_items();
        self.sync_selection_ui();
        self.grid.borrow().refresh_materialized_rows();
    }

    pub(super) fn batch_collection(self: &Rc<Self>, collection_index: i32, add: bool) {
        let catalog = self.window.global::<Organization>().get_catalog();
        let Some(choice) = usize::try_from(collection_index)
            .ok()
            .and_then(|index| catalog.row_data(index))
        else {
            return;
        };
        let current = self.state.library();
        let (library, targets) = {
            let list = self.list.borrow();
            let Some(library) = list.active_library(&current) else {
                return;
            };
            (library, to_batch_selection(&list))
        };
        if targets.is_empty() {
            return;
        }
        self.edit_organization_in(
            library,
            Edit::BatchMembership {
                targets,
                collection: choice.id.to_string(),
                add,
            },
            None,
        );
    }

    pub(super) fn batch_reading_status(self: &Rc<Self>, status_index: i32) {
        let current = self.state.library();
        let Some((library, targets)) = ({
            let mut list = self.list.borrow_mut();
            if list.batch_busy || list.selected_keys.is_empty() {
                return;
            }
            list.active_library(&current).map(|library| {
                list.batch_busy = true;
                (library, to_batch_selection(&list))
            })
        }) else {
            return;
        };
        let expected = Arc::clone(&library);
        self.sync_selection_ui();
        let status = parse_batch_status(status_index);
        background_long(
            &self.state,
            move |state| crate::ingest::set_reading_marks(state, &library, &targets, status),
            move |c, result| {
                {
                    c.list.borrow_mut().batch_busy = false;
                }
                c.sync_selection_ui();
                if let Err(err) = result {
                    eprintln!("hayate-library: 読書状態を一括保存できません: {err}");
                    if Arc::ptr_eq(&c.state.library(), &expected) {
                        c.show_open_status(error_status(&err), Some(NOTICE_LINGER));
                    }
                    return;
                }
                if !Arc::ptr_eq(&c.state.library(), &expected) {
                    return;
                }
                if !c.reload_for_reading_change() {
                    c.refresh_readings();
                }
                c.update_series_continue();
                c.load_shelf();
                c.reload_detail();
            },
        );
    }
}
