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
    get_book_view_with(state, id, &mut |_| {})
}

/// [`get_book_view`] の本体。指紋が本棚に無い本は、ファイルを読んで指紋を作る (遅い場所では長い)。
/// その間、画面の読み取り用の接続の鍵を持っていると、一覧のページを読めない。そこで、鍵の中では
/// 本棚から引くだけにし、鍵を放してから指紋を作る。`before_fingerprint` は、指紋を作るために
/// 本のファイルを読む直前に、そのパスで呼ぶ (テストが、指紋を作る途中で止めるための差し込み口)
fn get_book_view_with(
    state: &AppState,
    id: i64,
    before_fingerprint: &mut dyn FnMut(&str),
) -> CommandResult<BookDetailView> {
    let library = state.library();
    let (mut book, epub, stored, visible_marks) = {
        let conn = library.reader()?;
        let mut book = library::get_book(&conn, id)
            .map_err(internal)?
            .ok_or(UserError::new("bookNotFound"))?;
        let epub = library::epub_path(&conn, id).map_err(internal)?;
        book.organization =
            crate::organization::for_book_path(&conn, epub.as_deref()).map_err(internal)?;
        book.next_volume = library::next_volume(&conn, id).map_err(internal)?;
        book.other_files =
            crate::book_files::other_files(&conn, id, &state.settings.format_priority())
                .map_err(internal)?;
        let stored = epub
            .as_deref()
            .and_then(|path| moved_books::stored_fingerprint(&conn, path));
        let visible_marks = visible_marks(state, &library, &conn);
        (book, epub, stored, visible_marks)
    };
    let fingerprint = epub.as_deref().and_then(|path| {
        moved_books::complete_fingerprint(&library, path, stored.as_ref(), before_fingerprint)
    });
    let book_mark = epub.as_deref().and_then(|path| visible_marks.get(path));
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
        book.reading_mark = visible_marks(state, &library, &conn)
            .get(epub)
            .and_then(|mark| mark.status);
    }
    book.organization =
        crate::organization::for_book_path(&conn, epub.as_deref()).map_err(internal)?;
    book.next_volume = library::next_volume(&conn, id).map_err(internal)?;
    book.other_files = crate::book_files::other_files(&conn, id, &state.settings.format_priority())
        .map_err(internal)?;
    Ok(book)
}

/// Hayate Reader でこの本に付けたしおり・メモ・マーカー。Reader の共有ファイルから、
/// この本の分だけを、本の中の位置の順に読む。Reader を使っていなければ空
#[cfg(test)]
pub(crate) fn get_marks(state: &AppState, id: i64) -> CommandResult<Vec<annotations::Mark>> {
    let library = state.library();
    let (epub, stored) = {
        let conn = library.reader()?;
        let epub = library::epub_path(&conn, id)
            .map_err(internal)?
            .ok_or(UserError::new("bookNotFound"))?;
        let stored = moved_books::stored_fingerprint(&conn, &epub);
        (epub, stored)
    };
    // 本が移動していれば、Reader の記録は前の場所のまま。指紋で探す
    let fingerprint =
        moved_books::complete_fingerprint(&library, &epub, stored.as_ref(), &mut |_| {});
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
    merged_reading_with_hook(state, sync, manual, only, &mut || {})
}

/// [`merged_reading_with_sync`] の本体。`after_log` は、ほかの端末の記録を 1 台分読むたびと、
/// この端末の記録を読む直前に呼ぶ (テストが、同期のフォルダを読む途中で止めるための差し込み口)
fn merged_reading_with_hook(
    state: &AppState,
    sync: Option<&crate::sync::Sync>,
    manual: &[reading_log::Manual],
    only: Option<&str>,
    after_log: &mut dyn FnMut(),
) -> std::collections::BTreeMap<String, reading_log::Totals> {
    let limit = reading_marks::Limit::now();
    let mut merger = reading_log::Merger::new(only, &limit);
    if let Some(sync) = sync {
        sync.for_each_reading_log_for(only, |_, log| {
            merger.add(log);
            after_log();
        });
    }
    after_log();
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
    library: &crate::OpenLibrary,
    conn: &rusqlite::Connection,
    only_path: Option<&str>,
) -> Vec<reading_log::Manual> {
    use rusqlite::OptionalExtension;
    let Ok(mut select) = conn.prepare_cached(
        "SELECT books.title, book_files.fingerprint FROM book_files
         JOIN books ON books.id = book_files.book_id WHERE book_files.path = ?1
         ORDER BY book_files.book_id LIMIT 1",
    ) else {
        return Vec::new();
    };
    visible_marks(state, library, conn)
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

/// 手で付けた印を、本の代表のファイルの鍵に寄せた見え方で読む。詳細・統計・書き出しは、
/// 取り込み (ingest) と同じこの見え方を使うので、別のファイルに新しい取り消しがあれば、
/// 古い『読了』は数えない (`moved_books::marks_by_representative`)
fn visible_marks(
    state: &AppState,
    library: &crate::OpenLibrary,
    conn: &rusqlite::Connection,
) -> reading_marks::Marks {
    // 表示のためだけに読む (ファイルは丸ごと置き換えて書くので、書きかけは読まない)
    let marks = reading_marks::load(&state.reading_marks_file);
    let shelf = moved_books::Shelf::new(conn, library.path());
    moved_books::marks_by_representative(&shelf, &marks)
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
    let (epub, stored, mut manual) = {
        let conn = library.reader()?;
        let epub = library::epub_path(&conn, id)
            .map_err(internal)?
            .ok_or(UserError::new("bookNotFound"))?;
        let stored = moved_books::stored_fingerprint(&conn, &epub);
        let manual = manual_finishes(state, &library, &conn, Some(&epub));
        (epub, stored, manual)
    };
    // 本が移動していても、Reader の記録は指紋で結ぶ
    let fingerprint =
        moved_books::complete_fingerprint(&library, &epub, stored.as_ref(), &mut |_| {});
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
///
/// 同期のフォルダの読書の記録は、遅い場所では読むのに長くかかる (上限は 512 MiB)。手で付けた
/// 『読了』を本棚から引いたら、画面の読み取り用の接続の鍵を放してから読む
pub(crate) fn get_reading_stats(state: &AppState) -> CommandResult<reading_log::Summary> {
    get_reading_stats_with(state, &mut || {})
}

/// [`get_reading_stats`] の本体。`after_log` は [`merged_reading_with_hook`] の差し込み口
fn get_reading_stats_with(
    state: &AppState,
    after_log: &mut dyn FnMut(),
) -> CommandResult<reading_log::Summary> {
    let library = state.library();
    let manual = {
        let conn = library.reader()?;
        manual_finishes(state, &library, &conn, None)
    };
    let sync = state.current_sync();
    let merged = merged_reading_with_hook(state, sync.as_ref(), &manual, None, after_log);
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
    let manual = manual_finishes(state, library, conn, None);
    let merged = merged_reading(state, &manual, None);
    let wanted: Vec<_> = merged
        .iter()
        .filter(|(_, totals)| !totals.finishes.is_empty())
        .collect();
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    if wanted.is_empty() {
        return found;
    }
    // 指紋を残してあるファイル。読み終えた記録のある指紋だけを引く。パスは、そのファイルのある
    // 本の代表のパスに写す (書き出しは本の代表のパスで引くので、代表でないファイルの読了日も落とさない)
    let mut by_fingerprint: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(mut select) = conn.prepare(
        "SELECT book_files.fingerprint, books.epub_path FROM book_files
         JOIN books ON books.id = book_files.book_id WHERE book_files.fingerprint IS NOT NULL",
    ) {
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
        let paths: Vec<String> = match key.strip_prefix("path:") {
            Some(path) => vec![path.to_string()],
            None => by_fingerprint
                .get(key)
                .cloned()
                .unwrap_or_else(|| shelf.find(key).into_iter().collect()),
        };
        for path in paths {
            let path = shelf.representative_of(&path).unwrap_or(path);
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
    find_book_with(state, fingerprint, &mut |_| {})
}

/// [`find_book`] の本体。指紋で探すときは、同じ大きさの本のうち指紋の無いものを読むので、
/// 画面の読み取り用の接続の鍵を持たずに読む。`before_fingerprint` は、本のファイルを読む
/// 直前に、そのパスで呼ぶ (テストが、指紋を作る途中で止めるための差し込み口)
fn find_book_with(
    state: &AppState,
    fingerprint: &str,
    before_fingerprint: &mut dyn FnMut(&str),
) -> CommandResult<Option<i64>> {
    use rusqlite::OptionalExtension;
    let library = state.library();
    let path = match fingerprint.strip_prefix("path:") {
        Some(path) => Some(path.to_string()),
        None => moved_books::find_outside_lock(&library, fingerprint, before_fingerprint),
    };
    let Some(path) = path else {
        return Ok(None);
    };
    let conn = library.reader()?;
    conn.query_row(
        "SELECT book_id FROM book_files WHERE path = ?1 ORDER BY book_id LIMIT 1",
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

    /// 詳細・統計・書き出しは、取り込みと同じ『いちばん新しい印』の見え方を通る。代表でないファイルに
    /// だけ付けた『読了』も数え、別のファイルの新しい取り消しがあれば数えない
    #[test]
    fn detail_stats_and_export_see_the_newest_mark_across_the_files_of_a_book() {
        use crate::reading_marks::{self, Status};
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let epub = env.epub("Alpha");
        let mobi = epub.replace(".epub", ".mobi");
        let library = env.state.library();
        library
            .ingest_db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO book_files (book_id, path, format, file_size, mtime)
                 VALUES (?1, ?2, 'mobi', 5, 1)",
                rusqlite::params![id, mobi],
            )
            .unwrap();
        let file = &env.state.reading_marks_file;
        let stats = || get_reading_stats(&env.state).unwrap().finishes.len();

        // 代表でない MOBI の鍵にだけ『読了』がある
        reading_marks::set(
            file,
            &mobi,
            &[],
            Some(Status::Finished),
            String::new(),
            "2026-01-01T00:00:00.000Z",
        )
        .unwrap();
        assert_eq!(
            get_book(&env.state, id).unwrap().reading_mark,
            Some(Status::Finished)
        );
        assert_eq!(
            get_book_view(&env.state, id).unwrap().book.reading_mark,
            Some(Status::Finished)
        );
        assert_eq!(stats(), 1);
        let conn = library.reader().unwrap();
        let days = finished_days_by_path(&env.state, &library, &conn);
        assert_eq!(days.get(&epub).map(Vec::len), Some(1), "{days:?}");
        assert!(!days.contains_key(&mobi));
        drop(conn);

        // 代表の鍵に、あとから付けた取り消し: 古い『読了』は数えない (2 冊とも数えない)
        reading_marks::set(
            file,
            &epub,
            std::slice::from_ref(&mobi),
            None,
            String::new(),
            "2026-01-02T00:00:00.000Z",
        )
        .unwrap();
        assert_eq!(get_book(&env.state, id).unwrap().reading_mark, None);
        assert_eq!(
            get_book_view(&env.state, id).unwrap().book.reading_mark,
            None
        );
        assert_eq!(stats(), 0);
        let conn = library.reader().unwrap();
        assert!(finished_days_by_path(&env.state, &library, &conn).is_empty());
    }

    /// 代表でないファイルも、指紋でもパスでも本として見つかる (統計の記録は、どのファイルの
    /// ものでもよい)。指紋は読み取り専用の引きで残してあるものも、これから作るものも使う
    #[test]
    fn a_file_that_is_not_the_primary_is_found_as_its_book() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let epub = env.epub("Alpha");
        let mobi = std::path::Path::new(&epub).with_extension("mobi");
        std::fs::write(&mobi, b"kindle-book").unwrap();
        let mobi_path = mobi.to_string_lossy().into_owned();
        {
            let library = env.state.library();
            library
                .ingest_db
                .lock()
                .unwrap()
                .execute(
                    "INSERT INTO book_files (book_id, path, format, file_size, mtime)
                     VALUES (?1, ?2, 'mobi', 11, 1)",
                    rusqlite::params![id, mobi_path],
                )
                .unwrap();
        }
        assert_eq!(
            find_book(&env.state, &format!("path:{mobi_path}")).unwrap(),
            Some(id)
        );
        // 指紋の作り置きが無くても、大きさの合うファイルを読んで探し、作った指紋は残す
        let fingerprint = crate::fingerprint::of_file(&mobi).unwrap();
        assert_eq!(find_book(&env.state, &fingerprint).unwrap(), Some(id));
        let library = env.state.library();
        let stored =
            crate::moved_books::stored_fingerprint(&library.reader().unwrap(), &mobi_path).unwrap();
        assert_eq!(stored.fingerprint.as_deref(), Some(fingerprint.as_str()));
        // 代表の行の指紋は、代表のファイルを読むまで付かない
        assert_eq!(
            crate::moved_books::stored_fingerprint(&library.reader().unwrap(), &epub)
                .unwrap()
                .fingerprint,
            None
        );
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

    /// 別のスレッドから一覧を引いて、返ってきた冊数を返す。画面の読み取り用の接続の鍵を
    /// 持ったままの呼び出しの途中から呼ぶと、ここで返ってこない
    fn list_from_another_thread(library: &std::sync::Arc<crate::OpenLibrary>) -> usize {
        let (sender, receiver) = std::sync::mpsc::channel();
        let library = std::sync::Arc::clone(library);
        std::thread::spawn(move || {
            let list = list_books_in(&library, QueryParams::default()).unwrap();
            let _ = sender.send(list.books.len());
        });
        receiver
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("途中で、一覧の問い合わせが待たされている")
    }

    /// 本棚の指紋の列
    fn stored_fingerprint(library: &crate::OpenLibrary, id: i64) -> Option<String> {
        library
            .reader()
            .unwrap()
            .query_row("SELECT fingerprint FROM books WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn own_fingerprint(env: &Env, title: &str) -> String {
        crate::fingerprint::of_file(std::path::Path::new(&env.epub(title))).unwrap()
    }

    #[test]
    fn the_list_is_readable_while_the_detail_builds_a_fingerprint() {
        let env = Env::new();
        let root = env.library("Books");
        for title in ["Alpha", "Beta", "Gamma"] {
            add_book(&root, title, None);
        }
        env.add_and_scan(&root);
        let library = env.state.library();
        let id = env.id("Alpha");
        assert_eq!(stored_fingerprint(&library, id), None);

        let mut stopped = Vec::new();
        let view = get_book_view_with(&env.state, id, &mut |path| {
            stopped.push(path.to_string());
            assert_eq!(list_from_another_thread(&library), 3);
        })
        .unwrap();
        assert_eq!(stopped, vec![env.epub("Alpha")]);
        assert_eq!(view.book.summary.id, id);
        // 作った指紋は、本棚に残る
        assert_eq!(
            stored_fingerprint(&library, id),
            Some(own_fingerprint(&env, "Alpha"))
        );
    }

    #[test]
    fn the_detail_shows_the_same_whether_or_not_the_fingerprint_was_built_before() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        write_reading_log(
            &env,
            "Alpha",
            &[("2026-01-02T03:04:05.678Z", "2026-01-02")],
            &[("2026-01-01", 900)],
        );
        let library = env.state.library();
        let id = env.id("Alpha");

        // 指紋が無いときは、読んで作る。読書の記録は指紋で結ぶので、記録が出ていれば同じ指紋
        let mut read = 0;
        let built = get_book_view_with(&env.state, id, &mut |_| read += 1).unwrap();
        assert_eq!(read, 1);
        assert_eq!(built.reading.seconds, 900);
        assert_eq!(built.reading.finishes.len(), 1);
        assert_eq!(
            stored_fingerprint(&library, id),
            Some(own_fingerprint(&env, "Alpha"))
        );

        // 作り置きがあるときは、読み直さずに、同じものを返す
        let mut read = 0;
        let kept = get_book_view_with(&env.state, id, &mut |_| read += 1).unwrap();
        assert_eq!(read, 0);
        assert_eq!(kept.reading, built.reading);
        assert_eq!(kept.marks, built.marks);
        assert_eq!(kept.book.reading_mark, built.book.reading_mark);
        assert_eq!(kept.book.next_volume, built.book.next_volume);
        assert_eq!(kept.reader_available, built.reader_available);
        // 個別の問い合わせとも同じ
        assert_eq!(kept.reading, get_book_reading(&env.state, id).unwrap());
        assert_eq!(kept.marks, get_marks(&env.state, id).unwrap());
    }

    #[test]
    fn a_fingerprint_is_not_kept_for_a_book_replaced_while_the_detail_builds_it() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        write_reading_log(&env, "Alpha", &[], &[("2026-01-01", 900)]);
        let library = env.state.library();
        let id = env.id("Alpha");

        let view = get_book_view_with(&env.state, id, &mut |_| {
            // 読んでいる間に、走査が本のファイルの変更に気づいて、更新時刻と大きさを書き直した
            library
                .ingest_db
                .lock()
                .unwrap()
                .execute(
                    "UPDATE books SET epub_mtime = epub_mtime + 1, file_size = file_size + 1 WHERE id = ?1",
                    [id],
                )
                .unwrap();
        })
        .unwrap();
        // 画面に出す値は、読んだファイルの指紋で決まる (前と同じ)
        assert_eq!(view.reading.seconds, 900);
        // 前のファイルの指紋を、変わった後の本に残さない
        assert_eq!(stored_fingerprint(&library, id), None);
    }

    #[test]
    fn the_detail_does_not_wait_for_a_busy_import_to_keep_the_fingerprint() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        write_reading_log(&env, "Alpha", &[], &[("2026-01-01", 900)]);
        let library = env.state.library();
        let id = env.id("Alpha");

        // 取り込みが取り込み用の接続を使っている間も、詳細は待たずに返る。指紋は残さない
        let busy = library.ingest_db.lock().unwrap();
        let view = get_book_view(&env.state, id).unwrap();
        drop(busy);
        assert_eq!(view.reading.seconds, 900);
        assert_eq!(stored_fingerprint(&library, id), None);
        // 次に開いたときに、作って残す
        get_book_view(&env.state, id).unwrap();
        assert_eq!(
            stored_fingerprint(&library, id),
            Some(own_fingerprint(&env, "Alpha"))
        );
    }

    /// ほかの端末 `device` の Reader の読書の記録を、同期のフォルダに置く
    fn write_remote_reading_log(folder: &std::path::Path, device: &str, title: &str, fp: &str) {
        let dir = folder
            .join("hayate-sync/devices")
            .join(device)
            .join("reader");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(reading_log::FILE_NAME),
            serde_json::json!({
                "version": 1,
                "books": { fp: {
                    "title": title,
                    "finishes": [{ "at": "2026-02-03T04:05:06.000Z", "day": "2026-02-03" }],
                    "days": { "2026-02-01": { "seconds": 300 } }
                } }
            })
            .to_string(),
        )
        .unwrap();
    }

    /// 同期のフォルダに、ほかの端末が 2 台あり、手で付けた『読了』もある本棚
    fn env_with_synced_reading() -> Env {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let folder = env.home.join("Sync");
        std::fs::create_dir_all(&folder).unwrap();
        crate::set_sync_folder(&env.state, Some(&folder)).unwrap();
        let alpha = own_fingerprint(&env, "Alpha");
        write_remote_reading_log(&folder, "0000000000000001", "Alpha", &alpha);
        write_remote_reading_log(&folder, "0000000000000002", "Alpha", &alpha);
        write_reading_log(
            &env,
            "Beta",
            &[("2026-04-05T06:07:08.000Z", "2026-04-05")],
            &[],
        );
        crate::set_reading_mark(
            &env.state,
            env.id("Beta"),
            Some(reading_marks::Status::Finished),
        )
        .unwrap();
        env
    }

    #[test]
    fn the_list_is_readable_while_the_stats_read_the_sync_folder() {
        let env = env_with_synced_reading();
        let library = env.state.library();

        let mut stopped = 0;
        let summary = get_reading_stats_with(&env.state, &mut || {
            stopped += 1;
            // ほかの端末の記録を読む途中 (1 台ずつ読む) と、この端末の記録を読む前で止める
            assert_eq!(list_from_another_thread(&library), 2);
        })
        .unwrap();
        assert_eq!(stopped, 3);
        assert!(!summary.finishes.is_empty());
    }

    #[test]
    fn the_stats_show_what_they_showed_when_the_connection_was_held() {
        let env = env_with_synced_reading();
        let library = env.state.library();

        // 前の作り: 接続の鍵を持ったまま、手で付けた『読了』と、同期のフォルダの記録を足し合わせる
        let before = {
            let conn = library.reader().unwrap();
            let manual = manual_finishes(&env.state, &library, &conn, None);
            let merged = merged_reading(&env.state, &manual, None);
            reading_log::summarize(&merged)
        };
        let after = get_reading_stats(&env.state).unwrap();
        assert_eq!(after, before);
        // Alpha は 2 台の端末に同じ時刻の記録があり、1 回に数える。Beta は Reader の記録 1 回と、
        // 手で付けた『読了』の 1 回
        assert_eq!(
            after.finishes.iter().filter(|f| f.title == "Alpha").count(),
            1
        );
        assert_eq!(
            after.finishes.iter().filter(|f| f.title == "Beta").count(),
            2
        );
        assert_eq!(after.days["2026-02-01"].seconds, 600);
    }

    #[test]
    fn the_list_is_readable_while_a_finished_book_in_the_stats_is_found() {
        let env = Env::new();
        let root = env.library("Books");
        // 題名の長さが同じなので、本のファイルの大きさも同じ (指紋の候補が 3 冊になる)
        for title in ["Alpha", "Delta", "Gamma"] {
            add_book(&root, title, None);
        }
        env.add_and_scan(&root);
        let library = env.state.library();
        let wanted = own_fingerprint(&env, "Gamma");

        let mut stopped = Vec::new();
        let found = find_book_with(&env.state, &wanted, &mut |path| {
            stopped.push(path.to_string());
            assert_eq!(list_from_another_thread(&library), 3);
        })
        .unwrap();
        assert_eq!(found, Some(env.id("Gamma")));
        // パスの昇順に、当たるまで読む
        assert_eq!(
            stopped,
            vec![env.epub("Alpha"), env.epub("Delta"), env.epub("Gamma")]
        );
        // 読んだ分の指紋は、本棚に残る
        for title in ["Alpha", "Delta", "Gamma"] {
            assert_eq!(
                stored_fingerprint(&library, env.id(title)),
                Some(own_fingerprint(&env, title))
            );
        }
        // 作り置きがあれば読まずに、同じ結果になる。前の作り (Shelf::find) とも同じ
        let mut again = 0;
        assert_eq!(
            find_book_with(&env.state, &wanted, &mut |_| again += 1).unwrap(),
            found
        );
        assert_eq!(again, 0);
        let gamma = env.epub("Gamma");
        let conn = library.reader().unwrap();
        let old = moved_books::Shelf::new(&conn, library.path()).find(&wanted);
        assert_eq!(old, Some(gamma));
    }

    #[test]
    fn a_fingerprint_of_the_same_size_but_no_book_finds_nothing_and_builds_the_rest() {
        let env = Env::new();
        let root = env.library("Books");
        for title in ["Alpha", "Delta"] {
            add_book(&root, title, None);
        }
        env.add_and_scan(&root);
        let size = std::fs::metadata(env.epub("Alpha")).unwrap().len();
        let wanted = format!("v1:{size:x}:0123456789abcdef");
        let mut read = 0;
        assert_eq!(
            find_book_with(&env.state, &wanted, &mut |_| read += 1).unwrap(),
            None
        );
        assert_eq!(read, 2);
    }
}
