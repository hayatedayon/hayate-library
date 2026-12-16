//! 画面からの操作と、正本から SQLite に作る一覧用のキャッシュ。

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension};

use crate::book_organization::{self as storage, Change, Records};
use crate::error::UserError;
use crate::{internal, library, moved_books, reading_marks, sync};
use crate::{AppState, CommandResult, OpenLibrary};

#[derive(Clone, Debug)]
pub(crate) struct Collection {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Default)]
pub(crate) struct BookOrganization {
    pub favorite: bool,
    pub rating: Option<u8>,
    pub collections: Vec<Collection>,
    pub memberships: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BatchTarget {
    Book(i64),
    Series(String),
}

/// 複数選択の一括操作対象。絞り込み条件はシリーズごとではなく選択全体で 1 つだけ共有する
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchSelection {
    pub books: Vec<i64>,
    pub series: Vec<String>,
    pub series_filter: Option<Box<crate::library::QueryParams>>,
}

impl BatchSelection {
    pub(crate) fn is_empty(&self) -> bool {
        self.books.is_empty() && self.series.is_empty()
    }
}

pub(crate) enum Edit {
    ToggleFavorite(i64),
    Rating(i64, Option<u8>),
    Membership {
        book: i64,
        collection: String,
        series: bool,
    },
    BatchMembership {
        targets: BatchSelection,
        collection: String,
        add: bool,
    },
    Create {
        name: String,
        book: i64,
    },
    Rename(String, String),
    Delete(String),
}

pub(crate) fn collections(conn: &Connection) -> rusqlite::Result<Vec<Collection>> {
    conn.prepare("SELECT id, name FROM collections ORDER BY name COLLATE NOCASE, name, id")?
        .query_map([], |row| {
            Ok(Collection {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?
        .collect()
}

pub(crate) fn for_book(conn: &Connection, id: i64) -> rusqlite::Result<BookOrganization> {
    let path = library::epub_path(conn, id)?;
    for_book_path(conn, path.as_deref())
}

/// すでに引いてある `epub_path` で本の整理を読む (詳細読み込みで `epub_path` を二重に引かないため)
pub(crate) fn for_book_path(
    conn: &Connection,
    path: Option<&str>,
) -> rusqlite::Result<BookOrganization> {
    let Some(path) = path else {
        return Ok(BookOrganization::default());
    };
    let (favorite, rating) = conn
        .query_row(
            "SELECT favorite, rating FROM book_organization WHERE epub_path = ?1",
            [path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or_default();
    let memberships = conn
        .prepare_cached("SELECT collection_id FROM collection_books WHERE epub_path = ?1")?
        .query_map([path], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(BookOrganization {
        favorite,
        rating,
        collections: collections(conn)?,
        memberships,
    })
}

pub(crate) fn cache_matches(conn: &Connection, stamp: Option<&str>) -> rusqlite::Result<bool> {
    let Some(stamp) = stamp else {
        return Ok(false);
    };
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'organization_cache_stamp' AND value = ?1)",
        [stamp],
        |row| row.get(0),
    )
}

#[derive(Default)]
struct Changed {
    books: BTreeSet<String>,
    collections: BTreeSet<String>,
}

pub(crate) fn refresh_cache(
    conn: &Connection,
    records: &Records,
    stamp: Option<&str>,
) -> rusqlite::Result<()> {
    update_cache(conn, records, stamp, None)
}

pub(crate) fn relink(
    state: &AppState,
    shelf: &moved_books::Shelf<'_>,
    records: &mut Records,
) -> bool {
    // 登録済みのライブラリの場所を先に実体パスへ解決しておき、本ごとに canonicalize し直さない
    let roots: Vec<std::path::PathBuf> = state
        .settings
        .libraries()
        .into_iter()
        .map(|entry| std::fs::canonicalize(&entry.path).unwrap_or(entry.path))
        .collect();
    records.relink(shelf, |path| {
        roots.iter().any(|root| {
            path.starts_with(root) && crate::files::resolve_library_file(root, path).is_some()
        })
    })
}

/// 本棚に、代表でないファイルがあるか (同じ本が複数のファイルを持っているか)
fn has_other_files(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM book_files
                        JOIN books ON books.id = book_files.book_id
                        WHERE book_files.path <> books.epub_path)",
        [],
        |row| row.get(0),
    )
}

/// キャッシュが元の正本と一致しているときは、変更した行だけを同じトランザクションで更新する。
/// スキャンや別のライブラリの変更などで一致しない場合は、正本から作り直す。
fn update_cache(
    conn: &Connection,
    records: &Records,
    stamp: Option<&str>,
    changed: Option<Changed>,
) -> rusqlite::Result<()> {
    // 本が複数のファイルを持つときは、どのファイルの記録もその本の記録として読み、代表の
    // ファイルに寄せて入れる。1 冊ぶんの行を作るには同じ本のほかの記録も要るので、差分ではなく
    // 作り直す (記録のファイルは書き換えない)
    let with_other_files = has_other_files(conn)?;
    let changed = if with_other_files { None } else { changed };
    let tx = conn.unchecked_transaction()?;
    if changed.is_none() {
        tx.execute_batch(
            "DELETE FROM book_organization; DELETE FROM collections; DELETE FROM collection_books;",
        )?;
    }
    let collections = changed
        .as_ref()
        .map(|changed| changed.collections.iter())
        .into_iter()
        .flatten()
        .chain(
            changed
                .is_none()
                .then(|| records.collections.keys())
                .into_iter()
                .flatten(),
        );
    let books = changed
        .as_ref()
        .map(|changed| changed.books.iter())
        .into_iter()
        .flatten()
        .chain(
            changed
                .is_none()
                .then(|| records.books.keys())
                .into_iter()
                .flatten(),
        );
    {
        let mut collection = tx.prepare(
            "INSERT INTO collections (id, name) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name",
        )?;
        for id in collections {
            if let Some(name) = &records.collections[id].value {
                collection.execute(params![id, name])?;
            } else if changed.is_some() {
                tx.execute("DELETE FROM collections WHERE id = ?1", [id])?;
                tx.execute(
                    "DELETE FROM collection_books WHERE collection_id = ?1",
                    [id],
                )?;
            }
        }
        let mut clear_book = tx.prepare("DELETE FROM book_organization WHERE epub_path = ?1")?;
        let mut clear_memberships =
            tx.prepare("DELETE FROM collection_books WHERE epub_path = ?1")?;
        let mut book = tx.prepare(
            "INSERT INTO book_organization (epub_path, favorite, rating)
             SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM books WHERE epub_path = ?1)",
        )?;
        let mut membership =
            tx.prepare("INSERT INTO collection_books (collection_id, epub_path) VALUES (?1, ?2)")?;
        // 本ごとの記録の鍵。代表のファイルの鍵が先、残りはパスの昇順 (記録の並びに依らない)
        let mut keys_by_book: Vec<(String, Vec<&String>)> = Vec::new();
        if with_other_files {
            let mut grouped: std::collections::BTreeMap<String, Vec<&String>> =
                std::collections::BTreeMap::new();
            for path in books {
                let target =
                    moved_books::representative_of(&tx, path).unwrap_or_else(|| path.clone());
                grouped.entry(target).or_default().push(path);
            }
            for (target, mut keys) in grouped {
                keys.sort_by(|a, b| ((*a != &target), a).cmp(&((*b != &target), b)));
                keys_by_book.push((target, keys));
            }
        } else {
            keys_by_book.extend(books.map(|path| (path.clone(), vec![path])));
        }
        for (path, keys) in &keys_by_book {
            if changed.is_some() {
                clear_book.execute([path])?;
                clear_memberships.execute([path])?;
            }
            let mut favorite = false;
            let mut rating = None;
            let mut joined_ids: BTreeSet<&String> = BTreeSet::new();
            for key in keys {
                let changes = &records.books[*key].changes;
                favorite |= changes
                    .favorite
                    .as_ref()
                    .and_then(|change| change.value)
                    .unwrap_or(false);
                rating = rating.or(changes.rating.as_ref().and_then(|change| change.value));
                joined_ids.extend(changes.memberships.iter().filter_map(|(id, change)| {
                    (change.value == Some(true)
                        && records
                            .collections
                            .get(id)
                            .is_some_and(|collection| collection.value.is_some()))
                    .then_some(id)
                }));
            }
            if (favorite || rating.is_some() || !joined_ids.is_empty())
                && book.execute(params![path, favorite, rating])? > 0
            {
                for id in joined_ids {
                    membership.execute(params![id, path])?;
                }
            }
        }
    }
    if let Some(stamp) = stamp {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('organization_cache_stamp', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [stamp],
        )?;
    } else {
        tx.execute(
            "DELETE FROM meta WHERE key = 'organization_cache_stamp'",
            [],
        )?;
    }
    tx.commit()
}

fn name(value: &str) -> CommandResult<String> {
    let value = value.trim();
    if !storage::valid_name(value) {
        return Err(UserError::new("invalidCollectionName"));
    }
    Ok(value.to_string())
}

fn paths(conn: &Connection, id: i64, series: bool) -> CommandResult<Vec<String>> {
    let mut paths = if series {
        conn.prepare(
            "SELECT epub_path FROM books WHERE group_key <> '' AND group_key =
             (SELECT group_key FROM books WHERE id = ?1) ORDER BY epub_path",
        )
        .and_then(|mut stmt| stmt.query_map([id], |row| row.get(0))?.collect())
        .map_err(internal)?
    } else {
        Vec::new()
    };
    if paths.is_empty() {
        paths.push(
            library::epub_path(conn, id)
                .map_err(internal)?
                .ok_or(UserError::new("bookNotFound"))?,
        );
    }
    if paths.iter().any(|path| !storage::valid_path(path)) {
        return Err(UserError::new("organizationNotSaved"));
    }
    paths.dedup();
    Ok(paths)
}

/// 複数の本・シリーズの選択を、選択全体でまとめて重複のない `epub_path` 一覧へ展開する
pub(crate) fn resolve_target_paths(
    conn: &Connection,
    selection: &BatchSelection,
) -> CommandResult<Vec<String>> {
    let mut out = Vec::new();
    if !selection.books.is_empty() {
        let mut book_stmt = conn
            .prepare_cached("SELECT epub_path FROM books WHERE id = ?1")
            .map_err(internal)?;
        for &id in &selection.books {
            if let Some(path) = book_stmt
                .query_row([id], |row| row.get::<_, String>(0))
                .optional()
                .map_err(internal)?
            {
                out.push(path);
            }
        }
    }

    let series_keys: HashSet<&str> = selection
        .series
        .iter()
        .map(String::as_str)
        .filter(|key| !key.is_empty())
        .collect();
    if !series_keys.is_empty() {
        if let Some(query) = &selection.series_filter {
            let mut params = query.as_ref().clone();
            params.series_key = None;
            let list_query = crate::library::ListQuery::new(params);
            out.extend(
                library::list_series_book_paths(conn, &list_query, &series_keys)
                    .map_err(internal)?,
            );
        } else if series_keys.len() <= 64 {
            let mut series_stmt = conn
                .prepare_cached(
                    "SELECT epub_path FROM books WHERE group_key = ?1 ORDER BY epub_path",
                )
                .map_err(internal)?;
            for key in series_keys {
                let rows = series_stmt
                    .query_map([key], |row| row.get::<_, String>(0))
                    .map_err(internal)?;
                for row in rows {
                    out.push(row.map_err(internal)?);
                }
            }
        } else {
            let mut stmt = conn
                .prepare_cached("SELECT group_key, epub_path FROM books WHERE group_key <> ''")
                .map_err(internal)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(internal)?;
            for row in rows {
                let (group_key, path) = row.map_err(internal)?;
                if series_keys.contains(group_key.as_str()) {
                    out.push(path);
                }
            }
        }
    }

    out.sort();
    out.dedup();
    if out.is_empty() {
        return Err(UserError::new("bookNotFound"));
    }
    if out.iter().any(|path| !storage::valid_path(path)) {
        return Err(UserError::new("organizationNotSaved"));
    }
    Ok(out)
}

fn active_collection<'a>(records: &'a Records, id: &str) -> CommandResult<&'a Change<String>> {
    records
        .collections
        .get(id)
        .filter(|change| change.value.is_some())
        .ok_or(UserError::new("collectionNotFound"))
}

fn save_error(error: std::io::Error) -> UserError {
    eprintln!("hayate-library: 本の整理を保存できません: {error}");
    UserError::new("organizationNotSaved")
}

/// 渡された操作を順に適用し、成功分を一度の原子的な置き換えで確定する。
pub(crate) fn edit_batch(
    state: &AppState,
    current: &Arc<OpenLibrary>,
    edits: Vec<Edit>,
) -> CommandResult<Vec<CommandResult<()>>> {
    let mut loaded = state.records();
    if !Arc::ptr_eq(current, &state.library()) {
        return Err(UserError::new("bookNotFound"));
    }
    let conn = current.ingest_db.lock().map_err(internal)?;
    let file = state.data_dir().join(storage::FILE_NAME);
    let (stamp, mut records) = loaded.take(&file).map_err(save_error)?;
    let cache_current = cache_matches(&conn, stamp.as_deref()).map_err(internal)?;
    let now = reading_marks::now_iso();
    let mut changed = Changed::default();
    let results: Vec<_> = edits
        .into_iter()
        .map(|edit| apply(&conn, current, &mut records, &mut changed, &now, edit))
        .collect();
    if results.iter().any(Result::is_ok) {
        if !cache_current {
            relink(
                state,
                &moved_books::Shelf::new(&conn, current.path()),
                &mut records,
            );
        }
        storage::save(&file, &mut records).map_err(save_error)?;
        let stamp = storage::file_stamp(&file);
        let result = update_cache(
            &conn,
            &records,
            stamp.as_deref(),
            cache_current.then_some(changed),
        );
        loaded.remember(stamp, records);
        result.map_err(internal)?;
    } else {
        loaded.remember(stamp, records);
    }
    Ok(results)
}

enum MembershipOp {
    Toggle(String),
    Set(String, bool),
}

fn apply(
    conn: &Connection,
    current: &OpenLibrary,
    records: &mut Records,
    changed: &mut Changed,
    now: &str,
    edit: Edit,
) -> CommandResult<()> {
    let targets = match edit {
        Edit::ToggleFavorite(id) | Edit::Rating(id, _) | Edit::Create { book: id, .. } => {
            paths(conn, id, false)?
        }
        Edit::Membership { book, series, .. } => paths(conn, book, series)?,
        Edit::BatchMembership { ref targets, .. } => resolve_target_paths(conn, targets)?,
        _ => Vec::new(),
    };
    if matches!(&edit, Edit::Rating(_, Some(v)) if !(1..=5).contains(v)) {
        return Err(UserError::new("organizationNotSaved"));
    }
    let membership = match edit {
        Edit::Create { ref name, .. } => {
            let name = self::name(name)?;
            let id = loop {
                let id = format!("{}{}", sync::new_device_id(), sync::new_device_id());
                if !records.collections.contains_key(&id) {
                    break id;
                }
            };
            records
                .collections
                .insert(id.clone(), Change::new(Some(name), now, None));
            changed.collections.insert(id.clone());
            Some(MembershipOp::Set(id, true))
        }
        Edit::Rename(ref id, ref value) => {
            let previous = active_collection(records, id)?;
            let change = Change::new(Some(name(value)?), now, Some(previous));
            records.collections.insert(id.clone(), change);
            changed.collections.insert(id.clone());
            None
        }
        Edit::Delete(ref id) => {
            let previous = active_collection(records, id)?;
            let change = Change::new(None, now, Some(previous));
            records.collections.insert(id.clone(), change);
            changed.collections.insert(id.clone());
            None
        }
        Edit::Membership {
            ref collection,
            series,
            ..
        } => {
            active_collection(records, collection)?;
            Some(if series {
                MembershipOp::Set(collection.clone(), true)
            } else {
                MembershipOp::Toggle(collection.clone())
            })
        }
        Edit::BatchMembership {
            ref collection,
            add,
            ..
        } => {
            active_collection(records, collection)?;
            Some(MembershipOp::Set(collection.clone(), add))
        }
        _ => None,
    };

    let shelf = moved_books::Shelf::new(conn, current.path());
    for path in targets {
        let fingerprint = shelf.fingerprint_of(&path);
        changed.books.insert(path.clone());
        let book = records.books.entry(path).or_default();
        if let Some(fingerprint) = fingerprint {
            book.fingerprint = fingerprint;
        }
        match edit {
            Edit::ToggleFavorite(_) => {
                let slot = &mut book.changes.favorite;
                let favorite = slot.as_ref().and_then(|change| change.value).is_some();
                *slot = Some(Change::new((!favorite).then_some(true), now, slot.as_ref()));
            }
            Edit::Rating(_, value) => {
                let slot = &mut book.changes.rating;
                *slot = Some(Change::new(value, now, slot.as_ref()));
            }
            _ => {}
        }
        if let Some(op) = &membership {
            let (id, add) = match op {
                MembershipOp::Toggle(id) => {
                    let previous = book.changes.memberships.get(id);
                    (id, previous.and_then(|change| change.value).is_none())
                }
                MembershipOp::Set(id, add) => (id, *add),
            };
            let previous = book.changes.memberships.get(id);
            let change = Change::new(add.then_some(true), now, previous);
            book.changes.memberships.insert(id.clone(), change);
        }
    }
    Ok(())
}

#[cfg(test)]
fn edit(state: &AppState, current: &Arc<OpenLibrary>, edit: Edit) -> CommandResult<()> {
    edit_batch(state, current, vec![edit])?.remove(0)?;
    crate::ingest_reading_state(state)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{ListQuery, QueryParams};
    use crate::test_support::{add_book, Env};

    #[test]
    fn a_batch_keeps_every_toggle_in_order_and_updates_only_affected_books() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let alpha = env.id("Alpha");
        let beta = env.id("Beta");
        let lib = env.state.library();
        edit(&env.state, &lib, Edit::Rating(beta, Some(4))).unwrap();
        let conn = lib.ingest_db.lock().unwrap();
        conn.execute_batch(
            "CREATE TEMP TRIGGER keep_other_ratings BEFORE DELETE ON book_organization
             WHEN OLD.rating = 4 BEGIN SELECT RAISE(ABORT, 'unrelated book'); END;",
        )
        .unwrap();
        drop(conn);

        let mut edits: Vec<_> = (0..10).map(|_| Edit::ToggleFavorite(alpha)).collect();
        edits.push(Edit::Rating(alpha, Some(6)));
        edits.push(Edit::Rating(alpha, Some(5)));
        let results = edit_batch(&env.state, &lib, edits).unwrap();
        assert!(results[..10].iter().all(Result::is_ok));
        assert!(results[10].is_err());
        assert!(results[11].is_ok());

        let file = env.state.data_dir().join(storage::FILE_NAME);
        let records = storage::load_for_update(&file).unwrap();
        let saved = &records.books[&env.epub("Alpha")].changes;
        let first =
            chrono::DateTime::parse_from_rfc3339(&saved.rating.as_ref().unwrap().updated_at)
                .unwrap();
        let last =
            chrono::DateTime::parse_from_rfc3339(&saved.favorite.as_ref().unwrap().updated_at)
                .unwrap();
        assert_eq!((last - first).num_milliseconds(), 9);
        assert_eq!(saved.favorite.as_ref().unwrap().value, None);
        assert_eq!(saved.rating.as_ref().unwrap().value, Some(5));
        let conn = lib.reader().unwrap();
        assert_eq!(for_book(&conn, alpha).unwrap().rating, Some(5));
        assert_eq!(for_book(&conn, beta).unwrap().rating, Some(4));
    }

    /// 優先を変えて代表が替わっても、前の代表のファイルに付けた記録は、その本の記録として効く。
    /// 記録のファイル (共有される正本) は書き換えない
    #[test]
    fn a_record_of_a_file_that_is_no_longer_the_primary_still_belongs_to_the_book() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let lib = env.state.library();
        edit(&env.state, &lib, Edit::ToggleFavorite(id)).unwrap();
        edit(&env.state, &lib, Edit::Rating(id, Some(4))).unwrap();
        let epub = env.epub("Alpha");
        let mobi = epub.replace(".epub", ".mobi");
        {
            let conn = lib.ingest_db.lock().unwrap();
            conn.execute(
                "INSERT INTO book_files (path, book_id, format, file_size, mtime)
                 VALUES (?1, ?2, 'mobi', 5, 1)",
                params![mobi, id],
            )
            .unwrap();
            let changes = crate::book_files::reselect_primaries(
                &conn,
                &[crate::book_files::Kind::Mobi, crate::book_files::Kind::Epub],
            )
            .unwrap();
            assert_eq!(changes.len(), 1);
        }
        crate::ingest_reading_state(&env.state).unwrap();

        let detail = for_book(&lib.reader().unwrap(), id).unwrap();
        assert!(detail.favorite);
        assert_eq!(detail.rating, Some(4));
        let file = env.state.data_dir().join(storage::FILE_NAME);
        let records = storage::load_for_update(&file).unwrap();
        assert!(records.books.contains_key(&epub));
        assert!(!records.books.contains_key(&mobi));
    }

    #[test]
    fn reopening_recovers_the_committed_batch_if_cache_update_was_interrupted() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let lib = env.state.library();
        let conn = lib.ingest_db.lock().unwrap();
        conn.execute_batch(
            "CREATE TEMP TRIGGER stop_cache BEFORE INSERT ON book_organization
             BEGIN SELECT RAISE(ABORT, 'interrupted cache update'); END;",
        )
        .unwrap();
        drop(conn);

        assert!(edit_batch(&env.state, &lib, vec![Edit::ToggleFavorite(id)]).is_err());
        assert!(!for_book(&lib.reader().unwrap(), id).unwrap().favorite);

        let reopened = AppState::open(&env.local, env.home.clone()).unwrap();
        assert!(crate::ingest_reading_state(&reopened).unwrap());
        let lib = reopened.library();
        assert!(for_book(&lib.reader().unwrap(), id).unwrap().favorite);
    }

    #[test]
    fn external_replacement_with_a_newer_version_invalidates_loaded_records() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let lib = env.state.library();
        edit_batch(&env.state, &lib, vec![Edit::ToggleFavorite(id)]).unwrap();
        let file = env.state.data_dir().join(storage::FILE_NAME);
        let newer = br#"{"version":2,"books":{}}"#;
        crate::private_file::write_private_file_atomically(&file, newer).unwrap();
        let result = edit_batch(&env.state, &lib, vec![Edit::ToggleFavorite(id)]);
        assert_eq!(result.unwrap_err().code, "organizationNotSaved");
        assert_eq!(std::fs::read(&file).unwrap(), newer);
    }

    #[test]
    fn filters_combine_and_records_follow_a_moved_book() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let lib = env.state.library();
        edit(&env.state, &lib, Edit::ToggleFavorite(id)).unwrap();
        edit(&env.state, &lib, Edit::Rating(id, Some(4))).unwrap();
        edit(
            &env.state,
            &lib,
            Edit::Create {
                name: "読みたい".into(),
                book: id,
            },
        )
        .unwrap();
        let collection = collections(&lib.reader().unwrap()).unwrap().remove(0);
        edit(
            &env.state,
            &lib,
            Edit::Rename(collection.id.clone(), "読書会".into()),
        )
        .unwrap();

        let folder = alpha.parent().unwrap();
        std::fs::rename(folder, folder.with_file_name("Moved")).unwrap();
        crate::scan_library(&env.state).unwrap();
        let id = env.id("Alpha");
        let conn = lib.reader().unwrap();
        let details = for_book(&conn, id).unwrap();
        assert!(details.favorite);
        assert_eq!(details.rating, Some(4));
        assert_eq!(details.memberships, std::slice::from_ref(&collection.id));
        assert_eq!(details.collections[0].name, "読書会");
        let query = ListQuery::new(QueryParams {
            favorite: true,
            min_rating: Some(4),
            collection: Some(collection.id.clone()),
            status: Some("unread".into()),
            ..QueryParams::default()
        });
        assert_eq!(library::list_books(&conn, &query).unwrap().total, Some(1));
        assert_eq!(
            library::list_series_groups(&conn, &query).unwrap().total,
            Some(1)
        );
        drop(conn);

        edit(
            &env.state,
            &lib,
            Edit::Membership {
                book: id,
                collection: collection.id.clone(),
                series: false,
            },
        )
        .unwrap();
        assert_eq!(
            library::list_books(&lib.reader().unwrap(), &query)
                .unwrap()
                .total,
            Some(0)
        );
        edit(&env.state, &lib, Edit::Delete(collection.id.clone())).unwrap();
        let saved =
            storage::load_for_update(&env.state.data_dir().join(storage::FILE_NAME)).unwrap();
        assert_eq!(saved.collections[&collection.id].value, None);
        assert_eq!(
            saved.books[&env.epub("Alpha")].changes.memberships[&collection.id].value,
            None
        );
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;
    use crate::test_support::{add_book, Env};
    use crate::{db, ingest_reading_state};

    #[test]
    fn syncs_a_book_at_another_path_and_keeps_same_named_collections_distinct() {
        let a = Env::new();
        let b = Env::new();
        for (env, dirname) in [(&a, "Books"), (&b, "Novels")] {
            let root = env.library(dirname);
            add_book(&root, "Alpha", None);
            env.add_and_scan(&root);
            edit(
                &env.state,
                &env.state.library(),
                Edit::Create {
                    name: "読書会".into(),
                    book: env.id("Alpha"),
                },
            )
            .unwrap();
        }
        let la = a.state.library();
        let lb = b.state.library();
        edit(&a.state, &la, Edit::ToggleFavorite(a.id("Alpha"))).unwrap();
        let id = collections(&la.reader().unwrap()).unwrap()[0].id.clone();
        let shared = tempfile::tempdir().unwrap();
        crate::set_sync_folder(&a.state, Some(shared.path())).unwrap();
        crate::set_sync_folder(&b.state, Some(shared.path())).unwrap();

        let b_id = b.id("Alpha");
        let detail = for_book(&lb.reader().unwrap(), b_id).unwrap();
        assert_eq!(detail.collections.len(), 2);
        assert_eq!(detail.memberships.len(), 2);
        assert!(detail.favorite);

        edit(&b.state, &lb, Edit::ToggleFavorite(b.id("Alpha"))).unwrap();
        edit(&b.state, &lb, Edit::Delete(id.clone())).unwrap();
        db::invalidate_reading_state(&la.ingest_db.lock().unwrap()).unwrap();
        ingest_reading_state(&a.state).unwrap();

        let a_id = a.id("Alpha");
        let detail = for_book(&la.reader().unwrap(), a_id).unwrap();
        assert_eq!(detail.collections.len(), 1);
        assert_eq!(detail.memberships.len(), 1);
        assert_ne!(detail.collections[0].id, id);
        assert!(!detail.favorite);
    }

    #[test]
    fn scanning_another_library_does_not_reattach_a_book_that_is_still_at_its_path() {
        let env = Env::new();
        let first = env.library("Books");
        let second = env.library("Novels");
        add_book(&first, "Alpha", None);
        add_book(&second, "Alpha", None);
        env.add_and_scan(&first);
        edit(
            &env.state,
            &env.state.library(),
            Edit::ToggleFavorite(env.id("Alpha")),
        )
        .unwrap();

        env.add_and_scan(&second);
        let id = env.id("Alpha");
        let detail = for_book(&env.state.library().reader().unwrap(), id).unwrap();
        assert!(!detail.favorite);
        crate::switch_library(&env.state, "lib-1").unwrap();
        let id = env.id("Alpha");
        let detail = for_book(&env.state.library().reader().unwrap(), id).unwrap();
        assert!(detail.favorite);
    }

    #[test]
    fn batch_membership_adds_and_removes_books_and_series_and_matches_unorganized_filter() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha 1", Some(("Saga", 1.0)));
        add_book(&root, "Alpha 2", Some(("Saga", 2.0)));
        add_book(&root, "Solo", None);
        add_book(&root, "Untouched", None);
        env.add_and_scan(&root);
        let lib = env.state.library();
        let solo = env.id("Solo");
        let untouched = env.id("Untouched");
        let series_key: String = lib
            .reader()
            .unwrap()
            .query_row(
                "SELECT group_key FROM books WHERE title = 'Alpha 1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!series_key.is_empty());

        edit(
            &env.state,
            &lib,
            Edit::Create {
                name: "Shelf A".into(),
                book: solo,
            },
        )
        .unwrap();
        let col_id = collections(&lib.reader().unwrap()).unwrap()[0].id.clone();

        // シリーズ全巻と単冊をまとめて本棚に追加
        edit(
            &env.state,
            &lib,
            Edit::BatchMembership {
                targets: BatchSelection {
                    books: vec![solo],
                    series: vec![series_key.clone()],
                    series_filter: None,
                },
                collection: col_id.clone(),
                add: true,
            },
        )
        .unwrap();
        let unorganized = library::list_books(
            &lib.reader().unwrap(),
            &crate::library::ListQuery::new(crate::library::QueryParams {
                unorganized: true,
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(unorganized.books.len(), 1);
        assert_eq!(unorganized.books[0].id, untouched);

        // シリーズ全巻をまとめて本棚から外す
        edit(
            &env.state,
            &lib,
            Edit::BatchMembership {
                targets: BatchSelection {
                    series: vec![series_key],
                    ..Default::default()
                },
                collection: col_id,
                add: false,
            },
        )
        .unwrap();
        let unorganized = library::list_books(
            &lib.reader().unwrap(),
            &crate::library::ListQuery::new(crate::library::QueryParams {
                unorganized: true,
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(unorganized.books.len(), 3);
    }

    #[test]
    fn resolve_target_paths_resolves_multiple_filtered_series_with_shared_query() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha 1", Some(("Alpha", 1.0)));
        add_book(&root, "Alpha 2", Some(("Alpha", 2.0)));
        add_book(&root, "Beta 1", Some(("Beta", 1.0)));
        add_book(&root, "Beta 2", Some(("Beta", 2.0)));
        add_book(&root, "Gamma 2", Some(("Gamma", 2.0)));
        env.add_and_scan(&root);

        let alpha_2 = env.id("Alpha 2");
        let beta_1 = env.id("Beta 1");
        let gamma_2 = env.id("Gamma 2");
        let lib = env.state.library();
        let conn = lib.reader().unwrap();
        let group_of = |title: &str| -> String {
            conn.query_row(
                "SELECT group_key FROM books WHERE title = ?1",
                [title],
                |row| row.get(0),
            )
            .unwrap()
        };
        let alpha_key = group_of("Alpha 1");
        let beta_key = group_of("Beta 1");

        // 複数シリーズに対して 1 つの絞り込み条件 (重複候補 ID) を共有してまとめて解決する。
        // 選択していない Gamma や、条件に含まれない Alpha 1 / Beta 2 は含まれない
        let selection = BatchSelection {
            books: Vec::new(),
            series: vec![alpha_key.clone(), beta_key],
            series_filter: Some(Box::new(crate::library::QueryParams {
                book_ids: Some(vec![alpha_2, beta_1, gamma_2]),
                ..Default::default()
            })),
        };
        let paths = resolve_target_paths(&conn, &selection).unwrap();
        let expected_a2 = library::epub_path(&conn, alpha_2).unwrap().unwrap();
        let expected_b1 = library::epub_path(&conn, beta_1).unwrap().unwrap();
        let mut expected = vec![expected_a2, expected_b1];
        expected.sort();
        assert_eq!(paths, expected);

        // 絞り込みなしで大量のシリーズキーが渡された場合も 1 回の走査で正しく解決できる
        let mut many_series: Vec<String> = (0..70).map(|i| format!("missing-series-{i}")).collect();
        many_series.push(alpha_key);
        let bulk = resolve_target_paths(
            &conn,
            &BatchSelection {
                series: many_series,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(bulk.len(), 2);
    }
}
