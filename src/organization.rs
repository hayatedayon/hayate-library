//! 画面からの操作と、正本から SQLite に作る一覧用のキャッシュ。

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension};

use crate::book_organization::{self as storage, BookChanges, Change, Records};
use crate::error::UserError;
use crate::reading_marks::Limit;
use crate::{book_files, internal, library, moved_books, reading_marks, sync};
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

/// 1 冊の本のどのファイルの記録も、その本の記録として読むための鍵 (記録のパス) の並び。
/// 代表のファイルが先、残りはパスの昇順 (記録の並びに依らない)。複数のファイルを持つ本が
/// 無ければ、`path` だけ (本棚は引かない)
pub(crate) fn record_keys(conn: &Connection, multi: bool, path: &str) -> Vec<String> {
    if !multi {
        return vec![path.to_string()];
    }
    let representative =
        moved_books::representative_of(conn, path).unwrap_or_else(|| path.to_string());
    let mut keys: Vec<String> = conn
        .prepare_cached(
            "SELECT book_files.path FROM book_files JOIN books ON books.id = book_files.book_id
             WHERE books.epub_path = ?1 ORDER BY book_files.path",
        )
        .and_then(|mut stmt| {
            stmt.query_map([&representative], |row| row.get(0))?
                .collect()
        })
        .unwrap_or_default();
    keys.retain(|key| *key != representative);
    keys.insert(0, representative);
    keys
}

/// 複数のファイルを持つ本の記録の鍵を、先にまとめて引いておく ([`record_keys`] と同じ並び)。
/// 全冊の記録を作り直すときに、本ごとに問い合わせない (2 万冊で 4 万回になる) ための写し。
/// 複数のファイルを持つ本が無ければ空で、`keys` はパスだけを返す
pub(crate) struct RecordKeys {
    /// ファイルのパス → その本の代表のパス (複数のファイルを持つ本のファイルだけ)。同じパスが
    /// 2 冊の本にあれば、番号の小さい本を採る ([`moved_books::representative_of`] と同じ)
    representative: std::collections::HashMap<String, String>,
    /// 代表のパス → 鍵の並び (代表が先、残りはパスの昇順)
    keys: std::collections::HashMap<String, Vec<String>>,
}

impl RecordKeys {
    pub(crate) fn load(conn: &Connection, multi: bool) -> Self {
        let mut index = Self {
            representative: std::collections::HashMap::new(),
            keys: std::collections::HashMap::new(),
        };
        if !multi {
            return index;
        }
        let rows: rusqlite::Result<Vec<(String, String)>> = conn
            .prepare(
                "SELECT book_files.path, books.epub_path
                 FROM book_files JOIN books ON books.id = book_files.book_id
                 WHERE book_files.book_id IN
                   (SELECT book_id FROM book_files GROUP BY book_id HAVING COUNT(*) > 1)
                 ORDER BY book_files.book_id",
            )
            .and_then(|mut stmt| {
                stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect()
            });
        for (path, representative) in rows.unwrap_or_default() {
            index
                .representative
                .entry(path.clone())
                .or_insert_with(|| representative.clone());
            index.keys.entry(representative).or_default().push(path);
        }
        for (representative, keys) in &mut index.keys {
            keys.sort();
            keys.dedup();
            keys.retain(|key| key != representative);
            keys.insert(0, representative.clone());
        }
        index
    }

    /// `path` の本の記録の鍵の並び。[`record_keys`] と同じ
    pub(crate) fn keys(&self, path: &str) -> Vec<String> {
        let representative = self.representative.get(path).map_or(path, String::as_str);
        match self.keys.get(representative) {
            Some(keys) => keys.clone(),
            None => vec![representative.to_string()],
        }
    }
}

/// 本の記録を、鍵の並びのとおりに重ねた、見えている記録。お気に入り・評価・コレクション
/// 入れごとに、どのファイルの記録でも、いちばん新しい日時のものを採る (外した記録も記録なので、
/// 新しければ古い記録に勝つ)。日時が同じなら、`Change::update` の全順序 (外した記録、値の大きい記録の順) で決まり、鍵の並びには依らない
pub(crate) fn visible_changes(records: &Records, keys: &[String]) -> BookChanges {
    let mut merged = BookChanges::default();
    for key in keys {
        if let Some(record) = records.books.get(key) {
            merged.merge(&record.changes, &Limit::unlimited());
        }
    }
    merged
}

/// キャッシュが元の正本と一致しているときは、変更した行だけを同じトランザクションで更新する。
/// スキャンや別のライブラリの変更などで一致しない場合は、正本から作り直す。
fn update_cache(
    conn: &Connection,
    records: &Records,
    stamp: Option<&str>,
    changed: Option<Changed>,
) -> rusqlite::Result<()> {
    // 複数のファイルを持つ本があるときだけ、同じ本の記録をまとめて読む (無ければ引かない)
    let multi = book_files::any_book_has_other_files(conn);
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
        // 本ごとに 1 行。変えた本だけを引き直すときも、同じ本のほかのファイルの記録を重ねる
        let mut done: BTreeSet<String> = BTreeSet::new();
        // 全冊の作り直しでは、鍵を先にまとめて引く (本ごとに問い合わせない)
        let index = changed.is_none().then(|| RecordKeys::load(&tx, multi));
        for path in books {
            let keys = match &index {
                Some(index) => index.keys(path),
                None => record_keys(&tx, multi, path),
            };
            let representative = keys[0].clone();
            if !done.insert(representative.clone()) {
                continue;
            }
            if changed.is_some() {
                clear_book.execute([&representative])?;
                clear_memberships.execute([&representative])?;
            }
            let merged_owned;
            let changes = if let [only] = keys.as_slice() {
                records.books.get(only).map(|record| &record.changes)
            } else {
                merged_owned = visible_changes(records, &keys);
                Some(&merged_owned)
            };
            let Some(changes) = changes else {
                continue;
            };
            let favorite = changes
                .favorite
                .as_ref()
                .and_then(|change| change.value)
                .unwrap_or(false);
            let rating = changes.rating.as_ref().and_then(|change| change.value);
            let joined_ids: Vec<&String> = changes
                .memberships
                .iter()
                .filter_map(|(id, change)| {
                    (change.value == Some(true)
                        && records
                            .collections
                            .get(id)
                            .is_some_and(|collection| collection.value.is_some()))
                    .then_some(id)
                })
                .collect();
            if (favorite || rating.is_some() || !joined_ids.is_empty())
                && book.execute(params![representative, favorite, rating])? > 0
            {
                for id in joined_ids {
                    membership.execute(params![id, representative])?;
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
    let multi = shelf.has_other_files();
    for path in targets {
        let fingerprint = shelf.fingerprint_of(&path);
        // 同じ本のどのファイルの記録も重ねた、いま見えている記録。切り替えは見えている値から決め、
        // 日時は、どのファイルの記録よりも後にする (新しい取り消しが古い記録に負けない)
        let keys = record_keys(conn, multi, &path);
        let visible = visible_changes(records, &keys);
        changed.books.insert(path.clone());
        let book = records.books.entry(path).or_default();
        if let Some(fingerprint) = fingerprint {
            book.fingerprint = fingerprint;
        }
        match edit {
            Edit::ToggleFavorite(_) => {
                let favorite = visible
                    .favorite
                    .as_ref()
                    .and_then(|change| change.value)
                    .is_some();
                book.changes.favorite = Some(Change::new(
                    (!favorite).then_some(true),
                    now,
                    visible.favorite.as_ref(),
                ));
            }
            Edit::Rating(_, value) => {
                book.changes.rating = Some(Change::new(value, now, visible.rating.as_ref()));
            }
            _ => {}
        }
        if let Some(op) = &membership {
            let (id, add) = match op {
                MembershipOp::Toggle(id) => {
                    let previous = visible.memberships.get(id);
                    (id, previous.and_then(|change| change.value).is_none())
                }
                MembershipOp::Set(id, add) => (id, *add),
            };
            let previous = visible.memberships.get(id);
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
                &crate::book_files::Priority::with_kinds(&[
                    crate::book_files::Kind::Mobi,
                    crate::book_files::Kind::Epub,
                ]),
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

    /// 本に MOBI のファイルを足す (走査はまだ複数のファイルを見つけないので、行を直接足す)
    fn add_mobi(lib: &OpenLibrary, id: i64, epub: &str) -> String {
        let mobi = epub.replace(".epub", ".mobi");
        lib.ingest_db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO book_files (book_id, path, format, file_size, mtime)
                 VALUES (?2, ?1, 'mobi', 5, 1)",
                params![mobi, id],
            )
            .unwrap();
        mobi
    }

    /// この端末の優先を変えて、代表を選び直す
    fn prefer(env: &Env, lib: &OpenLibrary, order: &[crate::book_files::Kind]) {
        crate::book_files::reselect_primaries(
            &lib.ingest_db.lock().unwrap(),
            &crate::book_files::Priority::with_kinds(order),
        )
        .unwrap();
        crate::ingest_reading_state(&env.state).unwrap();
    }

    const MOBI_FIRST: [crate::book_files::Kind; 2] =
        [crate::book_files::Kind::Mobi, crate::book_files::Kind::Epub];

    /// 外したこと (お気に入りの解除・評価の解除・コレクションから外す) は、別のファイルに残った
    /// 古い記録に負けない。優先を行き来しても、新しい取り消しが残る。外した記録は、外した側の
    /// ファイルの鍵にだけ書き、もう一方の鍵は書き換えない
    #[test]
    fn a_removal_is_not_defeated_by_an_older_record_on_another_file() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let lib = env.state.library();
        let epub = env.epub("Alpha");
        let mobi = add_mobi(&lib, id, &epub);
        edit(&env.state, &lib, Edit::ToggleFavorite(id)).unwrap();
        edit(&env.state, &lib, Edit::Rating(id, Some(4))).unwrap();
        let collection = {
            edit(
                &env.state,
                &lib,
                Edit::Create {
                    book: id,
                    name: "棚".into(),
                },
            )
            .unwrap();
            for_book(&lib.reader().unwrap(), id).unwrap().memberships[0].clone()
        };

        // MOBI を優先して、取り消す。ここからの記録は MOBI の鍵に書く
        prefer(&env, &lib, &MOBI_FIRST);
        let shown = for_book(&lib.reader().unwrap(), id).unwrap();
        assert!(shown.favorite);
        assert_eq!(shown.rating, Some(4));
        edit(&env.state, &lib, Edit::ToggleFavorite(id)).unwrap();
        edit(&env.state, &lib, Edit::Rating(id, None)).unwrap();
        edit(
            &env.state,
            &lib,
            Edit::Membership {
                book: id,
                collection: collection.clone(),
                series: false,
            },
        )
        .unwrap();
        let shown = for_book(&lib.reader().unwrap(), id).unwrap();
        assert!(!shown.favorite);
        assert_eq!(shown.rating, None);
        assert!(shown.memberships.is_empty());

        // EPUB の優先に戻しても、EPUB の鍵に残った古い記録は効かない
        prefer(&env, &lib, &crate::book_files::DEFAULT_ORDER);
        let shown = for_book(&lib.reader().unwrap(), id).unwrap();
        assert!(!shown.favorite);
        assert_eq!(shown.rating, None);
        assert!(shown.memberships.is_empty());

        // 記録のファイルは、EPUB の鍵の古い記録を書き換えていない
        let file = env.state.data_dir().join(storage::FILE_NAME);
        let records = storage::load_for_update(&file).unwrap();
        let old = &records.books[&epub].changes;
        assert_eq!(old.favorite.as_ref().unwrap().value, Some(true));
        assert_eq!(old.rating.as_ref().unwrap().value, Some(4));
        assert!(records.books[&mobi].changes.favorite.is_some());

        // もう一度付けると、また効く (取り消しより後の日時になる)
        edit(&env.state, &lib, Edit::ToggleFavorite(id)).unwrap();
        assert!(for_book(&lib.reader().unwrap(), id).unwrap().favorite);
    }

    /// 同じ記録のファイルを、優先の違う 2 台が読んでも、どちらも同じ内容に見える。
    /// 日時の新しい記録を採り、日時が同じなら取り消しが勝つ。日時の無い (古い) 記録がいちばん古い
    #[test]
    fn two_devices_with_different_priorities_see_the_same_record() {
        use crate::book_organization::{BookRecord, Change};
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let lib = env.state.library();
        let epub = env.epub("Alpha");
        let mobi = add_mobi(&lib, id, &epub);
        fn change<T>(value: Option<T>, at: &str) -> Change<T> {
            Change {
                value,
                updated_at: at.to_string(),
            }
        }
        let mut records = storage::Records::default();
        let mut on_epub = BookRecord::default();
        on_epub.changes.favorite = Some(change(Some(true), "2026-01-01T00:00:00.000Z"));
        on_epub.changes.rating = Some(change(Some(3), "2026-01-03T00:00:00.000Z"));
        let mut on_mobi = BookRecord::default();
        on_mobi.changes.favorite = Some(change(None, "2026-01-02T00:00:00.000Z"));
        // 日時の無い評価は、いちばん古い
        on_mobi.changes.rating = Some(change(Some(5), ""));
        records.books.insert(epub.clone(), on_epub);
        records.books.insert(mobi.clone(), on_mobi);
        let file = env.state.data_dir().join(storage::FILE_NAME);
        storage::save(&file, &mut records).unwrap();

        let mut seen = Vec::new();
        for order in [&crate::book_files::DEFAULT_ORDER[..], &MOBI_FIRST[..]] {
            prefer(&env, &lib, order);
            let shown = for_book(&lib.reader().unwrap(), id).unwrap();
            seen.push((shown.favorite, shown.rating));
        }
        assert_eq!(seen, [(false, Some(3)), (false, Some(3))]);
        // 見るだけでは、記録を 1 つの鍵に寄せ直さない (どちらのファイルの鍵も残り、値は変わらない)
        let after = storage::load_for_update(&file).unwrap();
        assert_eq!(after.books.keys().cloned().collect::<Vec<_>>(), {
            let mut keys = vec![epub.clone(), mobi.clone()];
            keys.sort();
            keys
        });
        let on_epub = &after.books[&epub].changes;
        assert_eq!(on_epub.favorite.as_ref().unwrap().value, Some(true));
        assert_eq!(on_epub.rating.as_ref().unwrap().value, Some(3));
        assert_eq!(
            after.books[&mobi].changes.favorite.as_ref().unwrap().value,
            None
        );
    }

    /// 先にまとめて引いた鍵は、本ごとに問い合わせた鍵と、どのパスでも同じ並びになる
    /// (複数のファイルを持つ本の代表・代表でないファイル、1 つのファイルの本、本棚に無いパス)
    #[test]
    fn the_keys_loaded_at_once_equal_the_keys_asked_one_book_at_a_time() {
        let env = Env::new();
        let root = env.library("Books");
        for title in ["Alpha", "Beta", "Gamma"] {
            add_book(&root, title, None);
        }
        env.add_and_scan(&root);
        let lib = env.state.library();
        let alpha = env.epub("Alpha");
        let gamma = env.epub("Gamma");
        let alpha_mobi = add_mobi(&lib, env.id("Alpha"), &alpha);
        let alpha_pdf = alpha.replace(".epub", ".pdf");
        lib.ingest_db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO book_files (book_id, path, format, file_size, mtime)
                 VALUES (?1, ?2, 'pdf', 5, 1)",
                params![env.id("Alpha"), alpha_pdf],
            )
            .unwrap();
        // Gamma の代表を、後から足したファイルにする。代表でない側のパスからも、同じ並びになる
        let gamma_mobi = add_mobi(&lib, env.id("Gamma"), &gamma);
        prefer(&env, &lib, &MOBI_FIRST);
        // 一覧を引く接続を借りる前に、本のパスを引いておく (同じ接続を二重に借りない)
        let beta = env.epub("Beta");
        let conn = lib.reader().unwrap();
        let multi = book_files::any_book_has_other_files(&conn);
        assert!(multi);
        let index = RecordKeys::load(&conn, multi);
        for path in [
            &alpha,
            &alpha_mobi,
            &alpha_pdf,
            &gamma,
            &gamma_mobi,
            &beta,
            &"/nowhere/else.epub".to_string(),
        ] {
            assert_eq!(index.keys(path), record_keys(&conn, multi, path), "{path}");
        }
        // 代表が先で、残りはパスの昇順
        let keys = index.keys(&alpha_pdf);
        assert_eq!(keys[0], alpha_mobi);
        let mut rest = [alpha_pdf.clone(), alpha.clone()];
        rest.sort();
        assert_eq!(keys[1..], rest[..]);
        // 複数のファイルを持つ本が無ければ、パスだけ
        let none = RecordKeys::load(&conn, false);
        assert_eq!(none.keys(&alpha), std::slice::from_ref(&alpha));
    }

    /// 同じ日時の記録が 2 つのファイルにあっても、どちらを代表にしている端末も同じに見える
    /// (外した記録 → 大きい値)。評価・お気に入り・コレクションの全部
    #[test]
    fn equal_stamps_in_two_files_look_the_same_from_either_primary() {
        use crate::book_organization::{BookRecord, Change};
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let lib = env.state.library();
        let epub = env.epub("Alpha");
        let mobi = add_mobi(&lib, id, &epub);
        fn change<T>(value: Option<T>) -> Change<T> {
            Change {
                value,
                updated_at: "2026-01-01T00:00:00.000Z".to_string(),
            }
        }
        let mut records = storage::Records::default();
        let mut on_epub = BookRecord::default();
        on_epub.changes.favorite = Some(change(Some(true)));
        on_epub.changes.rating = Some(change(Some(3)));
        let mut on_mobi = BookRecord::default();
        on_mobi.changes.favorite = Some(change(None));
        on_mobi.changes.rating = Some(change(Some(5)));
        records.books.insert(epub, on_epub);
        records.books.insert(mobi, on_mobi);
        let file = env.state.data_dir().join(storage::FILE_NAME);
        storage::save(&file, &mut records).unwrap();

        let mut seen = Vec::new();
        for order in [&crate::book_files::DEFAULT_ORDER[..], &MOBI_FIRST[..]] {
            prefer(&env, &lib, order);
            let shown = for_book(&lib.reader().unwrap(), id).unwrap();
            seen.push((shown.favorite, shown.rating));
        }
        assert_eq!(seen, [(false, Some(5)), (false, Some(5))]);
    }

    /// 複数のファイルを持つ本があっても、1 回の操作で組織のキャッシュ全体は作り直さない
    #[test]
    fn one_toggle_does_not_rebuild_the_whole_cache_when_a_book_has_several_files() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let alpha = env.id("Alpha");
        let beta = env.id("Beta");
        let lib = env.state.library();
        add_mobi(&lib, alpha, &env.epub("Alpha"));
        edit(&env.state, &lib, Edit::Rating(beta, Some(4))).unwrap();
        lib.ingest_db
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER keep_other_ratings BEFORE DELETE ON book_organization
                 WHEN OLD.rating = 4 BEGIN SELECT RAISE(ABORT, 'unrelated book'); END;",
            )
            .unwrap();
        edit(&env.state, &lib, Edit::ToggleFavorite(alpha)).unwrap();
        let conn = lib.reader().unwrap();
        assert!(for_book(&conn, alpha).unwrap().favorite);
        assert_eq!(for_book(&conn, beta).unwrap().rating, Some(4));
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
