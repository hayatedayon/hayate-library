//! 詳細・絞り込み・設定で共通に使う本棚の選択肢と、正本への変更。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{
    background, background_long, error_status, no_status, CollectionChoice, Controller, Detail,
    Organization, Prefs,
};
use crate::organization::{self, BookOrganization, Collection, Edit};
use crate::OpenLibrary;

/// 次の操作が来ている間は、同じ端末の同期ファイルを何度も書き出さない。
const SYNC_DELAY: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct OrganizationEdits {
    pending: RefCell<VecDeque<PendingEdit>>,
    closing: Cell<bool>,
    sync_pending: Cell<bool>,
    sync_running: Cell<bool>,
    sync_timer: slint::Timer,
}

struct PendingEdit {
    edit: Edit,
    library: Arc<OpenLibrary>,
    book: Option<i64>,
    generation: i32,
}

type EditContext = (Option<i64>, i32, bool);

struct SavedEdits {
    results: Vec<crate::CommandResult<()>>,
    sync: bool,
    catalog: Vec<Collection>,
    details: Option<BookOrganization>,
}

fn strings(values: impl Iterator<Item = SharedString>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(values.collect::<Vec<_>>()))
}

fn choices(collections: &[Collection], memberships: &[String]) -> Vec<CollectionChoice> {
    let mut counts = HashMap::new();
    for collection in collections {
        *counts.entry(&collection.name).or_insert(0u32) += 1;
    }
    collections
        .iter()
        .map(|collection| {
            let label = if counts[&collection.name] > 1 {
                format!("{} ({})", collection.name, &collection.id[..8])
            } else {
                collection.name.clone()
            };
            CollectionChoice {
                id: collection.id.as_str().into(),
                name: collection.name.as_str().into(),
                label: label.into(),
                member: memberships.contains(&collection.id),
            }
        })
        .collect()
}

impl Controller {
    pub(super) fn wire_organization(self: &Rc<Self>) {
        let detail = self.window.global::<Detail>();
        let prefs = self.window.global::<Prefs>();
        let weak = Rc::downgrade(self);
        let this = move || weak.upgrade();

        let c = this.clone();
        let book = move || {
            let c = c()?;
            let id = c.current_book_id()?;
            Some((c, id))
        };
        let current = book.clone();
        detail.on_toggle_favorite(move || {
            if let Some((c, id)) = current() {
                c.edit_organization(Edit::ToggleFavorite(id), Some(id));
            }
        });
        let current = book.clone();
        detail.on_rate(move |stars| {
            if let Some((c, id)) = current() {
                let rating = u8::try_from(stars)
                    .ok()
                    .filter(|stars| (1..=5).contains(stars));
                c.edit_organization(Edit::Rating(id, rating), Some(id));
            }
        });
        let current = book.clone();
        detail.on_change_membership(move |collection, series| {
            if let Some((c, id)) = current() {
                c.edit_organization(
                    Edit::Membership {
                        book: id,
                        collection: collection.to_string(),
                        series,
                    },
                    Some(id),
                );
            }
        });
        let current = book.clone();
        detail.on_create_collection(move |name| {
            if let Some((c, id)) = current() {
                c.edit_organization(
                    Edit::Create {
                        book: id,
                        name: name.to_string(),
                    },
                    Some(id),
                );
            }
        });
        let c = this.clone();
        prefs.on_rename_collection(move |id, name| {
            if let Some(c) = c() {
                c.edit_organization(Edit::Rename(id.to_string(), name.to_string()), None);
            }
        });
        prefs.on_delete_collection(move |id| {
            if let Some(c) = this() {
                c.edit_organization(Edit::Delete(id.to_string()), None);
            }
        });
    }

    pub(in crate::ui) fn load_collections(self: &Rc<Self>) {
        let library = self.state.library();
        let current = Arc::clone(&library);
        background(
            &self.state,
            move |_| organization::collections(&*library.reader()?).map_err(crate::internal),
            move |c, result| {
                if !Arc::ptr_eq(&c.state.library(), &current) {
                    return;
                }
                match result {
                    Ok(catalog) => c.show_collections(&catalog),
                    Err(err) => eprintln!("hayate-library: 本棚を読めません: {err}"),
                }
            },
        );
    }

    fn show_collections(self: &Rc<Self>, catalog: &[Collection]) {
        let global = self.window.global::<Organization>();
        let values = choices(catalog, &[]);
        if global.get_catalog().iter().eq(values.iter().cloned()) {
            return;
        }
        global.set_names(strings(values.iter().map(|item| item.label.clone())));
        global.set_catalog(ModelRc::new(VecModel::from(values)));
        self.refresh_collection_filter();
    }

    pub(super) fn show_book_organization(&self, book: &BookOrganization) {
        let detail = self.window.global::<Detail>();
        detail.set_favorite(book.favorite);
        detail.set_rating(i32::from(book.rating.unwrap_or(0)));
        let values = choices(&book.collections, &book.memberships);
        detail.set_joined(strings(
            values
                .iter()
                .filter(|item| item.member)
                .map(|item| item.label.clone()),
        ));
        if detail
            .get_collection_choices()
            .iter()
            .ne(values.iter().cloned())
        {
            detail.set_collection_names(strings(values.iter().map(|item| item.label.clone())));
            detail.set_collection_choices(ModelRc::new(VecModel::from(values)));
        }
    }

    pub(in crate::ui) fn edit_organization(self: &Rc<Self>, edit: Edit, book: Option<i64>) {
        self.edit_organization_in(self.state.library(), edit, book);
    }

    pub(in crate::ui) fn edit_organization_in(
        self: &Rc<Self>,
        library: Arc<OpenLibrary>,
        edit: Edit,
        book: Option<i64>,
    ) {
        let queue = &self.organization_edits;
        if queue.closing.get() {
            return;
        }
        queue.sync_timer.stop();
        let detail = self.window.global::<Detail>();
        detail.set_organization_status(no_status());
        self.window
            .global::<Prefs>()
            .set_organization_status(no_status());
        queue.pending.borrow_mut().push_back(PendingEdit {
            edit,
            book,
            generation: detail.get_generation(),
            library,
        });
        if !self.window.global::<Organization>().get_busy() {
            self.save_organization();
        }
    }

    fn save_organization(self: &Rc<Self>) {
        let global = self.window.global::<Organization>();
        let mut pending = self.organization_edits.pending.borrow_mut();
        let Some(first) = pending.pop_front() else {
            drop(pending);
            global.set_busy(false);
            self.finish_organization_edits();
            return;
        };

        // 先の保存中に届いた操作も入力順に適用し、一緒に確定する。
        let expected = Arc::clone(&first.library);
        let mut batch = vec![first];
        while pending
            .front()
            .is_some_and(|next| Arc::ptr_eq(&next.library, &expected))
        {
            batch.extend(pending.pop_front());
        }
        drop(pending);
        global.set_busy(true);
        let (edits, contexts): (Vec<_>, Vec<_>) = batch
            .into_iter()
            .map(|item| {
                let create = matches!(item.edit, Edit::Create { .. });
                (item.edit, (item.book, item.generation, create))
            })
            .unzip();
        let library = Arc::clone(&expected);
        let book = contexts.last().and_then(|(book, _, _)| *book);
        background(
            &self.state,
            move |state| {
                let results = organization::edit_batch(state, &library, edits)?;
                let changed = results.iter().any(Result::is_ok);
                let sync = changed && state.current_sync().is_some();
                let conn = library.reader()?;
                let catalog = organization::collections(&conn).map_err(crate::internal)?;
                let details = book
                    .map(|id| organization::for_book(&conn, id))
                    .transpose()
                    .map_err(crate::internal)?;
                Ok(SavedEdits {
                    results,
                    sync,
                    catalog,
                    details,
                })
            },
            move |c, result| {
                if result.as_ref().is_ok_and(|saved| saved.sync) {
                    c.organization_edits.sync_pending.set(true);
                }
                if Arc::ptr_eq(&c.state.library(), &expected) {
                    c.show_organization_result(contexts, result);
                }
                c.save_organization();
            },
        );
    }

    fn show_organization_result(
        self: &Rc<Self>,
        contexts: Vec<EditContext>,
        result: crate::CommandResult<SavedEdits>,
    ) {
        let detail = self.window.global::<Detail>();
        let current = (self.current_book_id(), detail.get_generation());
        let results = match result {
            Ok(SavedEdits {
                results,
                catalog,
                details,
                ..
            }) => {
                if results.iter().any(Result::is_ok) {
                    self.show_collections(&catalog);
                    if let Some(details) = details.filter(|_| {
                        contexts
                            .last()
                            .is_some_and(|&(book, generation, _)| (book, generation) == current)
                    }) {
                        self.show_book_organization(&details);
                    } else {
                        self.reload_detail();
                    }
                    self.reload_organization_filter();
                }
                results
            }
            Err(error) => vec![Err(error); contexts.len()],
        };
        for ((book, generation, create), result) in contexts.into_iter().zip(results) {
            match result {
                Ok(()) if create && (book, generation) == current => {
                    detail.set_collection_created(detail.get_collection_created().wrapping_add(1));
                }
                Ok(()) => {}
                Err(err) if book.is_none() => self
                    .window
                    .global::<Prefs>()
                    .set_organization_status(error_status(&err)),
                Err(err) if (book, generation) == current => {
                    detail.set_organization_status(error_status(&err));
                }
                Err(err) => eprintln!("hayate-library: 本の整理を保存できません: {err}"),
            }
        }
    }

    /// 保存が動いているなら、最後の入力まで確定してからウィンドウを閉じる。
    pub(super) fn close_after_organization_edits(self: &Rc<Self>) -> bool {
        let queue = &self.organization_edits;
        if !self.window.global::<Organization>().get_busy()
            && !queue.sync_pending.get()
            && !queue.sync_running.get()
        {
            return false;
        }
        queue.closing.set(true);
        queue.sync_timer.stop();
        self.finish_organization_edits();
        true
    }

    fn finish_organization_edits(self: &Rc<Self>) {
        let queue = &self.organization_edits;
        if self.window.global::<Organization>().get_busy() || queue.sync_running.get() {
            return;
        }
        if queue.closing.get() {
            if queue.sync_pending.get() {
                self.sync_organization();
            } else {
                let _ = self.window.hide();
            }
        } else if queue.sync_pending.get() {
            let weak = Rc::downgrade(self);
            queue
                .sync_timer
                .start(slint::TimerMode::SingleShot, SYNC_DELAY, move || {
                    if let Some(controller) = weak.upgrade() {
                        controller.sync_organization();
                    }
                });
        }
    }

    fn sync_organization(self: &Rc<Self>) {
        let queue = &self.organization_edits;
        queue.sync_pending.set(false);
        queue.sync_running.set(true);
        background_long(
            &self.state,
            |state| crate::ingest_reading_state(state),
            |c, result| {
                c.organization_edits.sync_running.set(false);
                match result {
                    Ok(true) => c.reading_states_changed(),
                    Ok(false) => {}
                    Err(err) => eprintln!("hayate-library: 本の整理を同期できません: {err}"),
                }
                c.finish_organization_edits();
            },
        );
    }
}
