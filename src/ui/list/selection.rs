//! 複数選択モードとシリーズ単位の一括操作 (本棚への追加・解除、読書状態の一括変更)。

use std::rc::Rc;

use slint::{ComponentHandle, Model};

use super::super::{background, background_long, Controller, Library, Organization};
use super::{ItemKey, ListState};
use crate::organization::{BatchTarget, Edit};
use crate::reading_marks::Status as MarkStatus;

fn to_batch_targets(list: &ListState) -> Vec<BatchTarget> {
    list.selected_keys
        .iter()
        .map(|key| match key {
            ItemKey::Book(id) => BatchTarget::Book(*id),
            ItemKey::Series(series) => BatchTarget::Series(series.clone()),
        })
        .collect()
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
            list.batch_busy = false;
            had
        };
        if had {
            self.sync_selection_ui();
            self.grid.borrow().refresh_materialized_rows();
        }
    }

    pub(super) fn toggle_selection_mode(self: &Rc<Self>) {
        let active = {
            let mut list = self.list.borrow_mut();
            list.selection_mode = !list.selection_mode;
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
        let toggled = {
            let mut list = self.list.borrow_mut();
            let Some(key) = list.items.get(index).map(super::Item::key) else {
                return;
            };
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

    pub(super) fn select_all_items(self: &Rc<Self>) {
        let series_key = {
            let list = self.list.borrow();
            list.series.as_ref().map(|series| series.key.clone())
        };
        if let Some(series_key) = series_key {
            self.select_series_books(series_key);
            return;
        }
        {
            let mut list = self.list.borrow_mut();
            let keys = list.items.loaded_keys();
            list.selection_mode = true;
            list.selected_keys.extend(keys);
        }
        self.load_collections();
        self.sync_selection_ui();
        self.grid.borrow().refresh_materialized_rows();
    }

    pub(super) fn deselect_all_items(self: &Rc<Self>) {
        {
            self.list.borrow_mut().selected_keys.clear();
        }
        self.sync_selection_ui();
        self.grid.borrow().refresh_materialized_rows();
    }

    /// 開いているシリーズの全巻を選択状態にして一括操作バーを開く
    pub(super) fn select_series_all(self: &Rc<Self>) {
        let series_key = {
            let list = self.list.borrow();
            list.series.as_ref().map(|series| series.key.clone())
        };
        let Some(series_key) = series_key else {
            return;
        };
        self.load_collections();
        self.select_series_books(series_key);
    }

    fn select_series_books(self: &Rc<Self>, series_key: String) {
        let expected = series_key.clone();
        background(
            &self.state,
            move |state| -> crate::CommandResult<Vec<i64>> {
                let library = state.library();
                let conn = library.reader()?;
                let mut stmt = conn
                    .prepare("SELECT id FROM books WHERE group_key = ?1 ORDER BY id")
                    .map_err(crate::internal)?;
                let ids: Vec<i64> = stmt
                    .query_map([&series_key], |row| row.get(0))
                    .map_err(crate::internal)?
                    .collect::<Result<_, _>>()
                    .map_err(crate::internal)?;
                Ok(ids)
            },
            move |c, result| {
                let Ok(ids) = result else {
                    return;
                };
                {
                    let mut list = c.list.borrow_mut();
                    if list.series.as_ref().map(|s| s.key.as_str()) != Some(expected.as_str()) {
                        return;
                    }
                    list.selection_mode = true;
                    list.selected_keys.clear();
                    for id in ids {
                        list.selected_keys.insert(ItemKey::Book(id));
                    }
                }
                c.sync_selection_ui();
                c.grid.borrow().refresh_materialized_rows();
            },
        );
    }

    pub(super) fn batch_collection(self: &Rc<Self>, collection_index: i32, add: bool) {
        let catalog = self.window.global::<Organization>().get_catalog();
        let Some(choice) = usize::try_from(collection_index)
            .ok()
            .and_then(|index| catalog.row_data(index))
        else {
            return;
        };
        let targets = to_batch_targets(&self.list.borrow());
        if targets.is_empty() {
            return;
        }
        self.edit_organization(
            Edit::BatchMembership {
                targets,
                collection: choice.id.to_string(),
                add,
            },
            None,
        );
    }

    pub(super) fn batch_reading_status(self: &Rc<Self>, status_index: i32) {
        let targets = {
            let mut list = self.list.borrow_mut();
            if list.batch_busy || list.selected_keys.is_empty() {
                return;
            }
            list.batch_busy = true;
            to_batch_targets(&list)
        };
        self.sync_selection_ui();
        let status = parse_batch_status(status_index);
        background_long(
            &self.state,
            move |state| crate::ingest::set_reading_marks(state, &targets, status),
            move |c, result| {
                {
                    c.list.borrow_mut().batch_busy = false;
                }
                c.sync_selection_ui();
                if let Err(err) = result {
                    eprintln!("hayate-library: 読書状態を一括保存できません: {err}");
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
