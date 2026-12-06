//! 一覧・詳細・統計・絞り込みの候補の問い合わせ。どれも画面の読み取り用の接続で読むだけで、
//! 読書状態の取り込みは行わない ([`crate::ingest_reading_state`] の説明)。

use crate::error::UserError;
use crate::{
    annotations, internal, library, moved_books, reading_log, reading_marks, AppState,
    CommandResult,
};

pub(crate) fn list_books(
    state: &AppState,
    query: library::QueryParams,
) -> CommandResult<library::BookList> {
    list_books_in(&state.library(), query)
}

pub(crate) fn list_books_in(
    library: &crate::OpenLibrary,
    query: library::QueryParams,
) -> CommandResult<library::BookList> {
    let query = library::ListQuery::new(query);
    library::list_books(&*library.reader()?, &query).map_err(internal)
}

pub(crate) fn list_series_groups_in(
    library: &crate::OpenLibrary,
    query: library::QueryParams,
) -> CommandResult<library::GroupList> {
    // シリーズでまとめるときは、まとまり全体を出すのでシリーズの指定は受けない
    let query = library::ListQuery::new(library::QueryParams {
        series_key: None,
        ..query
    });
    library::list_series_groups(&*library.reader()?, &query).map_err(internal)
}

/// 絞り込みに出すタグ・著者・出版社の候補。多い順に MAX_FACETS 件まで
pub(crate) fn list_filters(state: &AppState) -> CommandResult<library::Facets> {
    library::list_filters(&*state.library().reader()?).map_err(internal)
}

/// 詳細の画面に並べる情報を 1 度の読み込みでまとめて返す。
/// `epub_path`・指紋・`reading-marks.json`・同期の設定を 1 回ずつしか読まない
pub(crate) struct BookDetailView {
    pub book: library::BookDetail,
    pub reader_available: bool,
    pub marks: Vec<annotations::Mark>,
    pub reading: BookReading,
}

pub(crate) fn get_book_view(state: &AppState, id: i64) -> CommandResult<BookDetailView> {
    let library = state.library();
    let (mut book, epub, fingerprint) = {
        let conn = library.reader()?;
        let mut book = library::get_book(&conn, id)
            .map_err(internal)?
            .ok_or(UserError::new("bookNotFound"))?;
        let epub = library::epub_path(&conn, id).map_err(internal)?;
        book.organization =
            crate::organization::for_book_path(&conn, epub.as_deref()).map_err(internal)?;
        book.next_volume = library::next_volume(&conn, id).map_err(internal)?;
        let fingerprint = epub
            .as_deref()
            .and_then(|path| moved_books::fingerprint_of(&conn, library.path(), path));
        (book, epub, fingerprint)
    };
    let reading_marks = reading_marks::load(&state.reading_marks_file);
    let book_mark = epub.as_deref().and_then(|path| reading_marks.get(path));
    book.reading_mark = book_mark.and_then(|mark| mark.status);
    let sync = state.current_sync();

    let marks = match epub.as_deref() {
        Some(epub) => load_marks_for(state, sync.as_ref(), epub, fingerprint.as_deref()),
        None => Vec::new(),
    };
    let reading = match epub.as_deref() {
        Some(epub) => {
            let key = fingerprint.clone().unwrap_or_else(|| manual_key(epub));
            let mut manual = Vec::new();
            if let Some(mark) = book_mark {
                if mark.status == Some(reading_marks::Status::Finished) {
                    if let Some(day) = reading_log::local_day_of(&mark.set_at, &chrono::Local) {
                        manual.push(reading_log::Manual {
                            fingerprint: key.clone(),
                            title: book.summary.title.clone(),
                            at: mark.set_at.clone(),
                            day,
                        });
                    }
                }
            }
            let merged = merged_reading_with_sync(state, sync.as_ref(), &manual, Some(&key));
            merged
                .get(&key)
                .map(|totals| BookReading {
                    seconds: totals.seconds,
                    finishes: totals.finishes.clone(),
                })
                .unwrap_or_default()
        }
        None => BookReading::default(),
    };
    Ok(BookDetailView {
        book,
        reader_available: crate::reader_app_available(state),
        marks,
        reading,
    })
}

pub(crate) fn get_book(state: &AppState, id: i64) -> CommandResult<library::BookDetail> {
    let library = state.library();
    let conn = library.reader()?;
    let mut book = library::get_book(&conn, id)
        .map_err(internal)?
        .ok_or(UserError::new("bookNotFound"))?;
    let epub = library::epub_path(&conn, id).map_err(internal)?;
    if let Some(epub) = &epub {
        // 表示のためだけに読む (ファイルは丸ごと置き換えて書くので、書きかけは読まない)
        book.reading_mark = reading_marks::load(&state.reading_marks_file)
            .get(epub)
            .and_then(|mark| mark.status);
    }
    book.organization =
        crate::organization::for_book_path(&conn, epub.as_deref()).map_err(internal)?;
    book.next_volume = library::next_volume(&conn, id).map_err(internal)?;
    Ok(book)
}

/// Hayate Reader でこの本に付けたしおり・メモ・マーカー。Reader の共有ファイルから、
/// この本の分だけを、本の中の位置の順に読む。Reader を使っていなければ空
#[cfg(test)]
pub(crate) fn get_marks(state: &AppState, id: i64) -> CommandResult<Vec<annotations::Mark>> {
    let library = state.library();
    let (epub, fingerprint) = {
        let conn = library.reader()?;
        let epub = library::epub_path(&conn, id)
            .map_err(internal)?
            .ok_or(UserError::new("bookNotFound"))?;
        // 本が移動していれば、Reader の記録は前の場所のまま。指紋で探す
        let fingerprint = moved_books::fingerprint_of(&conn, library.path(), &epub);
        (epub, fingerprint)
    };
    let sync = state.current_sync();
    Ok(load_marks_for(
        state,
        sync.as_ref(),
        &epub,
        fingerprint.as_deref(),
    ))
}

fn load_marks_for(
    state: &AppState,
    sync: Option<&crate::sync::Sync>,
    epub: &str,
    fingerprint: Option<&str>,
) -> Vec<annotations::Mark> {
    // Reader が記録するのは、渡されたパスとシンボリックリンクを解決したパス
    let mut paths = vec![epub.to_string()];
    if let Ok(real) = std::fs::canonicalize(epub) {
        let real = real.to_string_lossy().into_owned();
        if real != epub {
            paths.push(real);
        }
    }
    // ほかの端末の Reader で付けたものも並べる
    annotations::load_with(&state.shared_dir, &paths, fingerprint, |merger| {
        if let (Some(sync), Some(fingerprint)) = (sync, fingerprint) {
            sync.for_each_reader_marks(fingerprint, |marks| merger.add(marks));
        }
    })
}

/// 本 1 冊の、読んだ時間の合計と、読み終えた日 (日付の古い順)
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct BookReading {
    pub seconds: u64,
    pub finishes: Vec<reading_log::Finish>,
}

/// 読書の記録を足し合わせる。元は、ほかの端末の記録 (同期しているとき) と、この端末の Reader の
/// 記録 (共有フォルダ)。端末の名前の順に 1 台ずつ足して、足したものはすぐ手放す (ほかの端末の分の
/// 読む大きさの合計には上限がある。`sync::MAX_LIBRARY_TOTAL_BYTES`)。この端末の名前の `local` は、
/// 16 桁の 16 進の端末の名前より後に並ぶので、最後に足す。読み終えた日時が今 + 24 時間より後の
/// ものは、ほかの端末の記録なら足さず、この端末の記録なら今の日時に直して足す (`reading_marks::Limit`)
fn merged_reading(
    state: &AppState,
    manual: &[reading_log::Manual],
    only: Option<&str>,
) -> std::collections::BTreeMap<String, reading_log::Totals> {
    let sync = state.current_sync();
    merged_reading_with_sync(state, sync.as_ref(), manual, only)
}

fn merged_reading_with_sync(
    state: &AppState,
    sync: Option<&crate::sync::Sync>,
    manual: &[reading_log::Manual],
    only: Option<&str>,
) -> std::collections::BTreeMap<String, reading_log::Totals> {
    let limit = reading_marks::Limit::now();
    let mut merger = reading_log::Merger::new(only, &limit);
    if let Some(sync) = sync {
        sync.for_each_reading_log_for(only, |_, log| merger.add(log));
    }
    let local_file = state.shared_dir.join(reading_log::FILE_NAME);
    let local = match only {
        Some(target) => reading_log::load_book(&local_file, target),
        None => reading_log::load(&local_file),
    };
    merger.add_local(local);
    merger.finish(manual)
}

/// 本棚で手で『読了』にした本 (読み終えた日として足す)。付けた日時のこの端末のローカルの日付で
/// 数える。本の指紋は本棚に残してあるものか、付けたときに控えたもの。無ければパスで結ぶ
fn manual_finishes(
    state: &AppState,
    conn: &rusqlite::Connection,
    only_path: Option<&str>,
) -> Vec<reading_log::Manual> {
    use rusqlite::OptionalExtension;
    let Ok(mut select) =
        conn.prepare_cached("SELECT title, fingerprint FROM books WHERE epub_path = ?1")
    else {
        return Vec::new();
    };
    reading_marks::load(&state.reading_marks_file)
        .into_iter()
        .filter(|(path, mark)| {
            mark.status == Some(reading_marks::Status::Finished)
                && only_path.is_none_or(|only| only == path)
        })
        .filter_map(|(path, mark)| {
            let (title, stored): (String, Option<String>) = select
                .query_row([&path], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .ok()??;
            let day = reading_log::local_day_of(&mark.set_at, &chrono::Local)?;
            let fingerprint = stored
                .filter(|fingerprint| !fingerprint.is_empty())
                .or_else(|| Some(mark.fingerprint.clone()).filter(|fp| !fp.is_empty()))
                .unwrap_or_else(|| manual_key(&path));
            Some(reading_log::Manual {
                fingerprint,
                title,
                at: mark.set_at,
                day,
            })
        })
        .collect()
}

/// 指紋の無い本の、手で付けた『読了』の鍵
fn manual_key(path: &str) -> String {
    format!("path:{path}")
}

/// 詳細に出す、この本を読んだ時間の合計と読み終えた日。Reader の記録 (この端末とほかの端末) と、
/// 本棚で手で付けた『読了』から
#[cfg(test)]
pub(crate) fn get_book_reading(state: &AppState, id: i64) -> CommandResult<BookReading> {
    let library = state.library();
    let conn = library.reader()?;
    let epub = library::epub_path(&conn, id)
        .map_err(internal)?
        .ok_or(UserError::new("bookNotFound"))?;
    // 本が移動していても、Reader の記録は指紋で結ぶ
    let fingerprint = moved_books::fingerprint_of(&conn, library.path(), &epub);
    let mut manual = manual_finishes(state, &conn, Some(&epub));
    // 手で付けた分の鍵は、指紋が分かればそれに、分からなければパスに合わせる
    let key = fingerprint.clone().unwrap_or_else(|| manual_key(&epub));
    for mark in &mut manual {
        mark.fingerprint.clone_from(&key);
    }
    let merged = merged_reading(state, &manual, Some(&key));
    Ok(merged
        .get(&key)
        .map(|totals| BookReading {
            seconds: totals.seconds,
            finishes: totals.finishes.clone(),
        })
        .unwrap_or_default())
}

/// 統計の画面に出す、読み終えた冊数と読んだ時間の元
pub(crate) fn get_reading_stats(state: &AppState) -> CommandResult<reading_log::Summary> {
    let library = state.library();
    let conn = library.reader()?;
    let manual = manual_finishes(state, &conn, None);
    let merged = merged_reading(state, &manual, None);
    Ok(reading_log::summarize(&merged))
}

/// 本ごとの、読み終えた日 (古い順)。書誌の書き出し (export.rs) に使う。本のパスで引く。
/// Reader の記録 (この端末とほかの端末) と、本棚で手で付けた『読了』を足し合わせたもので、詳細の
/// 読み終えた日と同じ。記録は指紋で結ぶので、本棚に指紋を残してある本はそれで引き、
/// まだ無い本は、同じ大きさの本から探す (`moved_books::Shelf::find`。読み終えた本の分だけ)
pub(crate) fn finished_days_by_path(
    state: &AppState,
    library: &crate::OpenLibrary,
    conn: &rusqlite::Connection,
) -> std::collections::HashMap<String, Vec<String>> {
    use std::collections::HashMap;
    let manual = manual_finishes(state, conn, None);
    let merged = merged_reading(state, &manual, None);
    let wanted: Vec<_> = merged
        .iter()
        .filter(|(_, totals)| !totals.finishes.is_empty())
        .collect();
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    if wanted.is_empty() {
        return found;
    }
    // 指紋を残してある本。読み終えた記録のある指紋だけを引く
    let mut by_fingerprint: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(mut select) =
        conn.prepare("SELECT fingerprint, epub_path FROM books WHERE fingerprint IS NOT NULL")
    {
        if let Ok(rows) = select.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?))) {
            for (fingerprint, path) in rows.flatten() {
                if merged.contains_key(&fingerprint) {
                    by_fingerprint.entry(fingerprint).or_default().push(path);
                }
            }
        }
    }
    let shelf = moved_books::Shelf::new(conn, library.path());
    for (key, totals) in wanted {
        let paths = match key.strip_prefix("path:") {
            Some(path) => vec![path.to_string()],
            None => by_fingerprint
                .get(key)
                .cloned()
                .unwrap_or_else(|| shelf.find(key).into_iter().collect()),
        };
        for path in paths {
            found
                .entry(path)
                .or_default()
                .extend(totals.finishes.iter().map(|finish| finish.day.clone()));
        }
    }
    for days in found.values_mut() {
        days.sort();
        days.dedup();
    }
    found
}

/// 統計の読み終えた 1 回の本を、本棚から探す (押して詳細を開くとき)。指紋で、移動した本も見つける。
/// 本棚に無ければ None
pub(crate) fn find_book(state: &AppState, fingerprint: &str) -> CommandResult<Option<i64>> {
    use rusqlite::OptionalExtension;
    let library = state.library();
    let conn = library.reader()?;
    let path = match fingerprint.strip_prefix("path:") {
        Some(path) => Some(path.to_string()),
        None => moved_books::Shelf::new(&conn, library.path()).find(fingerprint),
    };
    let Some(path) = path else {
        return Ok(None);
    };
    conn.query_row(
        "SELECT id FROM books WHERE epub_path = ?1",
        [&path],
        |row| row.get(0),
    )
    .optional()
    .map_err(internal)
}

/// シリーズで次に読む巻 (library::continue_in_series)。シリーズを開いたときの
/// 「続きを読む」に使う
pub(crate) fn continue_series(
    state: &AppState,
    series_key: &str,
) -> CommandResult<Option<library::Volume>> {
    library::continue_in_series(&*state.library().reader()?, series_key).map_err(internal)
}

/// 本ごとの読書の進み具合 (library::readings)。読書位置を取り込み直したときに、一覧に
/// 並べた本のカードを直すため
pub(crate) fn readings(
    state: &AppState,
    ids: &[i64],
) -> CommandResult<Vec<(i64, Option<library::Reading>)>> {
    library::readings(&*state.library().reader()?, ids).map_err(internal)
}

pub(crate) fn get_stats(state: &AppState) -> CommandResult<library::Stats> {
    library::get_stats(&*state.library().reader()?).map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::ingest_reading_state;
    use crate::library::QueryParams;
    use crate::test_support::{add_book, Env};

    /// 本の fingerprint (Reader の記録が結ぶ鍵) に、時間と読み終えた日を書いた共有ファイルを置く
    fn write_reading_log(env: &Env, title: &str, finishes: &[(&str, &str)], days: &[(&str, u64)]) {
        let path = env.epub(title);
        let fingerprint = crate::fingerprint::of_file(std::path::Path::new(&path)).unwrap();
        let dir = env.shared_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let finishes: Vec<_> = finishes
            .iter()
            .map(|(at, day)| serde_json::json!({ "at": at, "day": day }))
            .collect();
        let days: serde_json::Map<String, serde_json::Value> = days
            .iter()
            .map(|(day, seconds)| {
                (
                    (*day).to_string(),
                    serde_json::json!({ "seconds": seconds }),
                )
            })
            .collect();
        std::fs::write(
            dir.join(reading_log::FILE_NAME),
            serde_json::json!({
                "version": 1,
                "books": { fingerprint: { "title": title, "finishes": finishes, "days": days } }
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn a_book_shows_the_time_read_and_the_days_it_was_finished() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        write_reading_log(
            &env,
            "Alpha",
            &[
                ("2026-01-02T03:04:05.678Z", "2026-01-02"),
                ("2026-03-01T14:59:59.000Z", "2026-03-01"),
            ],
            &[("2026-01-01", 1800), ("2026-01-02", 600)],
        );
        let alpha = get_book_reading(&env.state, env.id("Alpha")).unwrap();
        assert_eq!(alpha.seconds, 2400);
        assert_eq!(
            alpha
                .finishes
                .iter()
                .map(|f| f.day.as_str())
                .collect::<Vec<_>>(),
            vec!["2026-01-02", "2026-03-01"]
        );
        // 記録の無い本は空
        assert_eq!(
            get_book_reading(&env.state, env.id("Beta")).unwrap(),
            BookReading::default()
        );
        assert_eq!(
            get_book_reading(&env.state, 999_999).err().unwrap().code,
            "bookNotFound"
        );
    }

    #[test]
    fn a_finish_set_by_hand_counts_unless_the_reader_finished_it_that_day() {
        use crate::reading_marks::Status;
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let now = reading_marks::now_iso();
        let today = reading_log::local_day_of(&now, &chrono::Local).unwrap();
        // Alpha は Reader の記録がある。今読み終えたことにして、本棚でも『読了』にする
        write_reading_log(&env, "Alpha", &[(&now, &today)], &[]);
        crate::set_reading_mark(&env.state, env.id("Alpha"), Some(Status::Finished)).unwrap();
        crate::set_reading_mark(&env.state, env.id("Beta"), Some(Status::Finished)).unwrap();

        let alpha = get_book_reading(&env.state, env.id("Alpha")).unwrap();
        assert_eq!(alpha.finishes.len(), 1);
        let beta = get_book_reading(&env.state, env.id("Beta")).unwrap();
        assert_eq!(beta.finishes.len(), 1);
        assert_eq!(beta.finishes[0].day, today);
        // 手で付けた分は、読んだ時間を足さない
        assert_eq!(beta.seconds, 0);

        let summary = get_reading_stats(&env.state).unwrap();
        assert_eq!(summary.finishes.len(), 2);
        // 取り消すと、数えない
        crate::set_reading_mark(&env.state, env.id("Beta"), Some(Status::Unread)).unwrap();
        assert_eq!(get_reading_stats(&env.state).unwrap().finishes.len(), 1);
    }

    #[test]
    fn a_book_in_the_stats_is_found_again_by_its_fingerprint() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let path = env.epub("Alpha");
        let fingerprint = crate::fingerprint::of_file(std::path::Path::new(&path)).unwrap();
        assert_eq!(
            find_book(&env.state, &fingerprint).unwrap(),
            Some(env.id("Alpha"))
        );
        assert_eq!(
            find_book(&env.state, "v1:6:da01564fe7117561").unwrap(),
            None
        );
        assert_eq!(
            find_book(&env.state, &format!("path:{path}")).unwrap(),
            Some(env.id("Alpha"))
        );
        assert_eq!(find_book(&env.state, "path:/nowhere.epub").unwrap(), None);
    }

    #[test]
    fn shows_the_next_volume_and_where_to_continue_a_series() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Saga 1", Some(("Saga", 1.0)));
        add_book(&root, "Saga 2", Some(("Saga", 2.0)));
        add_book(&root, "Other", None);
        env.add_and_scan(&root);

        let first = get_book(&env.state, env.id("Saga 1")).unwrap();
        assert_eq!(first.next_volume.unwrap().title, "Saga 2");
        assert!(get_book(&env.state, env.id("Saga 2"))
            .unwrap()
            .next_volume
            .is_none());
        assert!(get_book(&env.state, env.id("Other"))
            .unwrap()
            .next_volume
            .is_none());
        assert_eq!(
            get_book(&env.state, 999_999).err().unwrap().code,
            "bookNotFound"
        );

        let groups = list_series_groups_in(&env.state.library(), QueryParams::default()).unwrap();
        let saga = groups
            .groups
            .iter()
            .find(|group| group.book_count == 2)
            .unwrap();
        let key = saga.series_key.clone().unwrap();
        env.write_reader_state(&[("Saga 1", 1.0, true)]);
        ingest_reading_state(&env.state).unwrap();
        assert_eq!(
            continue_series(&env.state, &key).unwrap().unwrap().title,
            "Saga 2"
        );
    }

    #[test]
    fn lists_no_marks_for_a_book_never_opened_in_the_reader() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        assert!(get_marks(&env.state, env.id("Alpha")).unwrap().is_empty());
        assert_eq!(
            get_marks(&env.state, 999_999).err().unwrap().code,
            "bookNotFound"
        );
    }

    #[test]
    fn book_view_matches_individual_queries() {
        use crate::reading_marks::Status;
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Saga 1", Some(("Saga", 1.0)));
        add_book(&root, "Saga 2", Some(("Saga", 2.0)));
        env.add_and_scan(&root);
        write_reading_log(
            &env,
            "Saga 1",
            &[("2026-01-02T03:04:05.678Z", "2026-01-02")],
            &[("2026-01-01", 900)],
        );
        let id = env.id("Saga 1");
        crate::set_reading_mark(&env.state, id, Some(Status::Finished)).unwrap();

        let view = get_book_view(&env.state, id).unwrap();
        let book = get_book(&env.state, id).unwrap();
        let marks = get_marks(&env.state, id).unwrap();
        let reading = get_book_reading(&env.state, id).unwrap();
        assert_eq!(view.book.summary.id, book.summary.id);
        assert_eq!(view.book.reading_mark, book.reading_mark);
        assert_eq!(view.book.next_volume, book.next_volume);
        assert_eq!(view.marks, marks);
        assert_eq!(view.reading, reading);
        assert_eq!(
            get_book_view(&env.state, 999_999).err().unwrap().code,
            "bookNotFound"
        );
    }
}
