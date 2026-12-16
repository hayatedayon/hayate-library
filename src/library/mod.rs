//! 一覧・詳細・統計の問い合わせ。
//!
//! 画面から渡された検索条件は [`ListQuery::new`] で決まった範囲と候補に収めてから
//! SQL にする。並べ替えの列は [`SORT_COLUMNS`] の中からしか選べず、値はすべて
//! 名前付きパラメータで渡す。
//!
//! ここが返すのはキャッシュに入っている値だけ。パスを実際のファイルとして使う前の
//! 確認は [`crate::files`] にある。

use std::collections::{HashMap, HashSet};

use rusqlite::{types::Type, Connection, OptionalExtension, Row};

use crate::db::{self, GROUP_COUNT};

mod export;
mod query;
mod series;

pub use export::{export_books, BookExport};
use query::{Filter, READING_JOIN};
pub use query::{ListQuery, QueryParams};
pub use series::{continue_in_series, next_volume};

/// 絞り込みの候補として返す最大件数
const MAX_FACETS: i64 = 200;

#[derive(Clone, Debug)]
pub struct BookSummary {
    pub id: i64,
    pub title: String,
    /// 著者の名前だけ (", " 区切り)。並べ替え・絞り込みの鍵
    pub authors: String,
    /// 著者と役割。表示に使う (`creators::authors_text`)。役割が無ければ空で、`authors` を出す
    pub creators: Vec<crate::creators::Creator>,
    pub publisher: String,
    /// metadata.opf のシリーズ。無ければタイトルから推測したシリーズ
    pub series: String,
    pub series_index: Option<f64>,
    pub tags: Vec<String>,
    pub published_date: String,
    pub has_cover: bool,
    /// 本のファイルの形式。"epub"、"cbz" (コミック)、"txt" (青空文庫形式のテキスト)、"mobi"・"kfx"・"pdf"・"cbt"
    pub format: String,
    /// Hayate Reader が残した読書位置。読んだことがなければ None
    pub reading: Option<Reading>,
}

/// 本棚に出す読書の進み具合 (crate::reading_state 由来)
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    /// 0〜1
    pub progress: f64,
    pub finished: bool,
}

#[derive(Debug)]
pub struct BookDetail {
    pub summary: BookSummary,
    /// metadata.opf 由来の HTML。画面は `ui::html_text::to_text` で文字だけにして出す
    pub description: String,
    /// 本棚で手で付けた読書状態 (crate::reading_marks)。付けていなければ None。
    /// DB には持たないので、`crate::get_book` が埋める
    pub reading_mark: Option<crate::reading_marks::Status>,
    /// シリーズの次の巻。シリーズに属さない本や、最後の巻では None
    pub next_volume: Option<Volume>,
    pub(crate) organization: crate::organization::BookOrganization,
    /// 同じ本の、代表でないファイル (詳細の「ほかの形式」)。優先の順。`crate::get_book` が埋める
    pub other_files: Vec<crate::book_files::OtherFile>,
    /// 代表のファイルの DRM の印 (詳細だけに出す)。見分け方が決まるまでは、どの本も `NotMarked`
    pub drm: crate::book_files::Drm,
}

/// シリーズの中の 1 冊を指すもの。詳細の「次の巻」やシリーズの「続きを読む」に使う
#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub id: i64,
    pub title: String,
    /// まとめたときの巻数 (metadata.opf、無ければタイトルから推測したもの)
    pub series_index: Option<f64>,
}

#[derive(Debug)]
pub struct BookList {
    /// 条件に合う件数。続きのページ (offset が 0 でない) では数え直さず None。
    /// 画面は最初のページで受け取った件数を使い続ける
    pub total: Option<i64>,
    pub books: Vec<BookSummary>,
}

#[derive(Debug)]
pub struct SeriesGroup {
    /// シリーズ名。シリーズに属さない本は None
    pub series: Option<String>,
    /// シリーズを見分けるキー。同じ名前の小説と漫画は別のキーになる。
    /// シリーズの本を一覧するときに ListQuery に渡す
    pub series_key: Option<String>,
    pub book_count: i64,
    /// 表紙や著者の表示に使う本。シリーズでは最初の巻
    pub book: BookSummary,
}

#[derive(Debug)]
pub struct GroupList {
    /// 条件に合うまとまりの数。BookList::total と同じく、続きのページでは None
    pub total: Option<i64>,
    pub groups: Vec<SeriesGroup>,
}

#[derive(Debug)]
pub struct Stats {
    pub total_books: i64,
    pub total_authors: i64,
    pub total_series: i64,
}

const SUMMARY_COLUMNS: &str = "books.id, books.cover_path, books.title, books.authors, \
     books.publisher, books.group_series, books.group_index, books.tags, \
     books.published_date, books.group_key, rs.progress, rs.finished, books.format, \
     books.creators";
/// SUMMARY_COLUMNS の後ろに続けて読む列の、最初の位置
const AFTER_SUMMARY: usize = 14;

fn summary_from_row(row: &Row<'_>) -> rusqlite::Result<BookSummary> {
    let has_cover = row.get_ref(1)?.data_type() != Type::Null;
    let tags = row.get_ref(7)?.as_str()?;
    let creators = row.get_ref(13)?.as_str()?;
    Ok(BookSummary {
        id: row.get(0)?,
        has_cover,
        title: row.get(2)?,
        authors: row.get(3)?,
        creators: crate::creators::from_column(creators),
        publisher: row.get(4)?,
        series: row.get(5)?,
        series_index: row.get(6)?,
        tags: if tags.is_empty() {
            Vec::new()
        } else {
            tags.split(", ")
                .filter(|t| !t.is_empty())
                .map(String::from)
                .collect()
        },
        published_date: row.get(8)?,
        format: row.get(12)?,
        // 読んだことのない本は LEFT JOIN で NULL になる
        reading: row.get::<_, Option<f64>>(10)?.map(|progress| Reading {
            progress,
            finished: row.get(11).unwrap_or(false),
        }),
    })
}

pub fn list_books(conn: &Connection, query: &ListQuery) -> rusqlite::Result<BookList> {
    let filter = query.filter();
    let Filter {
        from,
        count_from,
        where_clause,
        ..
    } = &filter;

    let count_sql = format!("SELECT COUNT(*) FROM {count_from} {where_clause}");
    // SQL に埋め込むのは、固定の候補から選んだ列名と並び順だけ。
    // 並べて読み飛ばすところまでは本の ID だけで済ませ、表示する列はそのページの分だけ読む。
    // 続きのページで OFFSET が大きくなっても、読み飛ばす本の列を読まずに済む
    // (索引だけで並ぶ並べ替えなら、2 万冊の 1 万 5 千冊目からでも 50ms が 1ms ほどになる)
    let list_sql = format!(
        "SELECT {SUMMARY_COLUMNS}
         FROM (SELECT books.id AS id FROM {from} {where_clause}
               ORDER BY {order} LIMIT :limit OFFSET :offset) AS page
         CROSS JOIN books ON books.id = page.id {READING_JOIN}
         ORDER BY {order}",
        order = query.book_order()
    );

    let total = count_first_page(conn, query, &count_sql, &filter)?;

    let mut params = filter.params();
    params.push((":limit", &query.limit));
    params.push((":offset", &query.offset));
    let books = conn
        .prepare(&list_sql)?
        .query_map(params.as_slice(), summary_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(BookList { total, books })
}

/// 最初のページでだけ、条件に合う件数を数える。続きを読むたびに数え直すと、
/// そのたびに条件に合う本を全部たどることになる
fn count_first_page(
    conn: &Connection,
    query: &ListQuery,
    count_sql: &str,
    filter: &Filter,
) -> rusqlite::Result<Option<i64>> {
    if query.offset > 0 {
        return Ok(None);
    }
    conn.query_row(count_sql, filter.params().as_slice(), |row| row.get(0))
        .map(Some)
}

/// シリーズごとにまとめた一覧。シリーズは最初の巻を代表として1件にし、
/// シリーズに属さない本はそのまま1件として返す。検索に一致した本だけを数える
pub fn list_series_groups(conn: &Connection, query: &ListQuery) -> rusqlite::Result<GroupList> {
    let filter = query.filter();
    let Filter {
        count_from,
        where_clause,
        ..
    } = &filter;

    // 絞り込みが無ければ、スキャンのときにまとめておいた book_groups を索引の順に読む。
    // 検索しているときは、一致した本だけをその場でまとめる。まとまりを作る段階では
    // 読書位置での並べ替えを行わないので (外側の group_joins で結ぶ)、count_from を使う
    let (groups, count_sql) = if where_clause.is_empty() {
        (
            "book_groups".to_string(),
            "SELECT COUNT(*) FROM book_groups".to_string(),
        )
    } else {
        (
            format!("({})", db::group_rows_sql(count_from, where_clause)),
            format!("SELECT {GROUP_COUNT} FROM {count_from} {where_clause}"),
        )
    };
    // まとまりを並べて読み飛ばすところまでは、まとまりの列だけで済ませる (list_books と同じ)。
    // CROSS JOIN は、そのページのまとまりを外側に固定する
    let list_sql = format!(
        "SELECT {SUMMARY_COLUMNS}, g.book_count
         FROM (SELECT g.*{last_read} FROM {groups} AS g {joins}
               ORDER BY {inner_order} LIMIT :limit OFFSET :offset) AS g
         CROSS JOIN books ON books.id = g.book_id {READING_JOIN}
         ORDER BY {outer_order}",
        last_read = query.group_last_read_column(),
        joins = query.group_joins(),
        inner_order = query.group_order("gl.last_read"),
        outer_order = query.group_order("g.last_read"),
    );

    let total = count_first_page(conn, query, &count_sql, &filter)?;

    let mut params = filter.params();
    params.push((":limit", &query.limit));
    params.push((":offset", &query.offset));
    let groups = conn
        .prepare(&list_sql)?
        .query_map(params.as_slice(), |row| {
            let book = summary_from_row(row)?;
            let series_key: String = row.get(9)?;
            Ok(SeriesGroup {
                series: (!book.series.is_empty()).then(|| book.series.clone()),
                series_key: (!series_key.is_empty()).then_some(series_key),
                book_count: row.get(AFTER_SUMMARY)?,
                book,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(GroupList { total, groups })
}

/// 現在の検索・絞り込み条件に合う全項目の識別子をページ上限なしで返す (「すべて選択」用)
pub(crate) fn list_item_keys(
    conn: &Connection,
    query: &ListQuery,
    grouped: bool,
) -> rusqlite::Result<Vec<crate::organization::BatchTarget>> {
    use crate::organization::BatchTarget;

    let filter = query.filter();
    let Filter {
        count_from,
        where_clause,
        ..
    } = &filter;

    if !grouped {
        let sql = format!("SELECT books.id FROM {count_from} {where_clause} ORDER BY books.id");
        let params = filter.params();
        return conn
            .prepare(&sql)?
            .query_map(params.as_slice(), |row| Ok(BatchTarget::Book(row.get(0)?)))?
            .collect();
    }

    let sql = if where_clause.is_empty() {
        "SELECT series_key, book_id FROM book_groups".to_string()
    } else {
        format!(
            "SELECT g.series_key, g.book_id FROM ({}) AS g",
            db::group_rows_sql(count_from, where_clause)
        )
    };
    let params = filter.params();
    conn.prepare(&sql)?
        .query_map(params.as_slice(), |row| {
            let series_key: String = row.get(0)?;
            let book_id: i64 = row.get(1)?;
            if series_key.is_empty() {
                Ok(BatchTarget::Book(book_id))
            } else {
                Ok(BatchTarget::Series(series_key))
            }
        })?
        .collect()
}

/// 現在の検索・絞り込み条件に一致し、指定したシリーズキー群に属する本の `epub_path` 一覧を
/// 1 回の問い合わせでまとめて返す
pub(crate) fn list_series_book_paths(
    conn: &Connection,
    query: &ListQuery,
    series_keys: &HashSet<&str>,
) -> rusqlite::Result<Vec<String>> {
    if series_keys.is_empty() {
        return Ok(Vec::new());
    }
    let filter = query.filter();
    let Filter {
        count_from,
        where_clause,
        ..
    } = &filter;
    let condition = if where_clause.is_empty() {
        "WHERE books.group_key <> ''".to_string()
    } else {
        format!("{where_clause} AND books.group_key <> ''")
    };
    let sql = format!("SELECT books.group_key, books.epub_path FROM {count_from} {condition}");
    let params = filter.params();
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params.as_slice(), |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (group_key, path) = row?;
        if series_keys.contains(group_key.as_str()) {
            out.push(path);
        }
    }
    Ok(out)
}

/// 絞り込みの候補 1 件
#[derive(Debug)]
pub struct Facet {
    pub name: String,
    pub count: i64,
}

/// 絞り込みに出せる候補。多い順に並ぶ
#[derive(Debug, Default)]
pub struct Facets {
    pub tags: Vec<Facet>,
    pub authors: Vec<Facet>,
    pub publishers: Vec<Facet>,
}

/// タグ・著者・出版社の候補を、持っている本の多い順に返す
pub fn list_filters(conn: &Connection) -> rusqlite::Result<Facets> {
    Ok(Facets {
        tags: facets(
            conn,
            "SELECT tag, COUNT(*) AS n FROM book_tags GROUP BY tag
             ORDER BY n DESC, tag LIMIT ?1",
        )?,
        authors: facets(
            conn,
            "SELECT authors, COUNT(*) AS n FROM books WHERE authors <> '' GROUP BY authors
             ORDER BY n DESC, authors LIMIT ?1",
        )?,
        publishers: facets(
            conn,
            "SELECT publisher, COUNT(*) AS n FROM books WHERE publisher <> '' GROUP BY publisher
             ORDER BY n DESC, publisher LIMIT ?1",
        )?,
    })
}

fn facets(conn: &Connection, sql: &str) -> rusqlite::Result<Vec<Facet>> {
    conn.prepare(sql)?
        .query_map([MAX_FACETS], |row| {
            Ok(Facet {
                name: row.get(0)?,
                count: row.get(1)?,
            })
        })?
        .collect()
}

pub fn get_book(conn: &Connection, id: i64) -> rusqlite::Result<Option<BookDetail>> {
    conn.query_row(
        &format!(
            "SELECT {SUMMARY_COLUMNS}, COALESCE(d.description, '') FROM books {READING_JOIN} \
             LEFT JOIN book_descriptions d ON d.book_id = books.id WHERE books.id = ?1"
        ),
        [id],
        |row| {
            Ok(BookDetail {
                summary: summary_from_row(row)?,
                description: row.get(AFTER_SUMMARY)?,
                reading_mark: None,
                next_volume: None,
                organization: Default::default(),
                other_files: Vec::new(),
                drm: crate::book_files::Drm::NotMarked,
            })
        },
    )
    .optional()
}

pub fn get_stats(conn: &Connection) -> rusqlite::Result<Stats> {
    conn.query_row(
        "SELECT (SELECT COUNT(*) FROM books),
           (SELECT COUNT(DISTINCT authors) FROM books),
           (SELECT COUNT(*) FROM book_groups WHERE series <> '')",
        [],
        |row| {
            Ok(Stats {
                total_books: row.get(0)?,
                total_authors: row.get(1)?,
                total_series: row.get(2)?,
            })
        },
    )
}

/// 本ごとの読書の進み具合 (読んだことがなければ None)。キャッシュに無い本は含めない。
/// 読書位置を取り込み直したとき、一覧に並べた本のカードを、一覧を読み込み直さずに直すため
pub fn readings(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<(i64, Option<Reading>)>> {
    const CHUNK_SIZE: usize = 256;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut readings = Vec::with_capacity(ids.len());
    let mut found: HashMap<i64, Option<Reading>> =
        HashMap::with_capacity(ids.len().min(CHUNK_SIZE));
    for chunk in ids.chunks(CHUNK_SIZE) {
        found.clear();
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT books.id, rs.progress, rs.finished FROM books {READING_JOIN} \
             WHERE books.id IN ({placeholders})"
        );
        let mut select = conn.prepare_cached(&sql)?;
        let mut rows = select.query(rusqlite::params_from_iter(chunk))?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let reading = row.get::<_, Option<f64>>(1)?.map(|progress| Reading {
                progress,
                finished: row
                    .get::<_, Option<bool>>(2)
                    .ok()
                    .flatten()
                    .unwrap_or(false),
            });
            found.insert(id, reading);
        }
        for &id in chunk {
            if let Some(reading) = found.get(&id) {
                readings.push((id, reading.clone()));
            }
        }
    }
    Ok(readings)
}

/// キャッシュにある全書籍の ID。残してある縮小結果の掃除に使う
pub fn all_book_ids(conn: &Connection) -> rusqlite::Result<HashSet<i64>> {
    conn.prepare("SELECT id FROM books")?
        .query_map([], |row| row.get(0))?
        .collect()
}

/// いちばん最近足された・変わった本から `limit` 冊の ID。差分スキャンは変わった本だけを
/// 書き直すので (scanner::UPSERT_SQL の scanned_at)、今回のスキャンで変わった本が先に来る
pub fn recently_scanned_ids(conn: &Connection, limit: usize) -> rusqlite::Result<Vec<i64>> {
    conn.prepare("SELECT id FROM books ORDER BY scanned_at DESC, id DESC LIMIT ?1")?
        .query_map([limit as i64], |row| row.get(0))?
        .collect()
}

/// 表紙のありか (cover:// プロトコル)
#[derive(Debug, PartialEq)]
pub struct CoverSource {
    /// 表紙の画像。`entry` があるときは、その画像を入れた本のファイル (EPUB・CBZ)
    pub path: String,
    pub entry: Option<String>,
    /// 縮小したものを残すときの鍵。差分スキャンと同じ値を使う (表紙ファイルの更新時刻と
    /// 大きさの印 `cover_stamp`、本のファイルの中の表紙なら本のファイルの mtime)。表紙が
    /// 差し替わればこの値が変わるので、残してある縮小結果 (covers::DiskCache) が作り直される
    pub key: i64,
}

pub fn cover_source(conn: &Connection, id: i64) -> rusqlite::Result<Option<CoverSource>> {
    Ok(conn
        .query_row(
            "SELECT cover_path, cover_entry,
               CASE WHEN cover_entry IS NULL THEN cover_stamp ELSE epub_mtime END
             FROM books WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?
        .and_then(|(path, entry, key)| path.map(|path| CoverSource { path, entry, key })))
}

pub fn epub_path(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT epub_path FROM books WHERE id = ?1", [id], |row| {
        row.get(0)
    })
    .optional()
}

/// 本のファイルと、その形式 ("epub" / "cbz" / "txt" / "mobi" / "kfx" / "pdf" / "cbt")
pub fn book_file(conn: &Connection, id: i64) -> rusqlite::Result<Option<(String, String)>> {
    conn.query_row(
        "SELECT epub_path, format FROM books WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn db_with_books(titles: &[(&str, &str)]) -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("t.db")).unwrap();
        for (i, (title, authors)) in titles.iter().enumerate() {
            conn.execute(
                "INSERT INTO books (path, epub_path, title, authors) VALUES (?1, ?2, ?3, ?4)",
                [
                    format!("/lib/{i}"),
                    format!("/lib/{i}/b.epub"),
                    title.to_string(),
                    authors.to_string(),
                ],
            )
            .unwrap();
        }
        crate::test_support::register_files(&conn);
        (dir, conn)
    }

    fn query(q: Option<&str>) -> ListQuery {
        ListQuery::new(QueryParams {
            q: q.map(String::from),
            ..QueryParams::default()
        })
    }

    fn sorted(sort: &str, order: &str) -> ListQuery {
        ListQuery::new(QueryParams {
            sort: Some(sort.to_string()),
            order: Some(order.to_string()),
            ..QueryParams::default()
        })
    }

    /// 絞り込みだけを指定した検索条件
    fn filtered(params: QueryParams) -> ListQuery {
        ListQuery::new(params)
    }

    /// まとめた一覧の見出し (シリーズ名、シリーズに属さない本はタイトル)
    fn group_names(conn: &Connection, order: &str) -> Vec<String> {
        list_series_groups(conn, &sorted("last_read_at", order))
            .unwrap()
            .groups
            .into_iter()
            .map(|group| group.series.unwrap_or(group.book.title))
            .collect()
    }

    /// 共有ファイルから取り込んだのと同じ形で、1 冊分の読書位置を入れる
    fn set_reading(conn: &Connection, epub_path: &str, progress: f64, finished: bool, at: &str) {
        conn.execute(
            "INSERT OR REPLACE INTO reading_state (epub_path, progress, finished, last_read_at)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![epub_path, progress, finished, at],
        )
        .unwrap();
    }

    fn insert_series_book(conn: &Connection, title: &str, series: &str, index: Option<f64>) {
        conn.execute(
            "INSERT INTO books (path, epub_path, title, authors, series, series_index)
             VALUES (?1, ?2, ?3, 'A', ?4, ?5)",
            rusqlite::params![
                format!("/lib/{title}"),
                format!("/lib/{title}/b.epub"),
                title,
                series,
                index
            ],
        )
        .unwrap();
        crate::test_support::register_files(conn);
    }

    fn titles(list: &BookList) -> Vec<&str> {
        list.books.iter().map(|b| b.title.as_str()).collect()
    }

    #[test]
    fn reads_the_reading_of_the_books_asked_for() {
        let (_dir, conn) = db_with_books(&[("A", "x"), ("B", "y")]);
        set_reading(
            &conn,
            "/lib/0/b.epub",
            0.5,
            false,
            "2026-01-01T00:00:00.000Z",
        );
        let readings = readings(&conn, &[1, 2, 99]).unwrap();
        assert_eq!(readings.len(), 2);
        let (id, reading) = &readings[0];
        assert_eq!(*id, 1);
        let reading = reading.as_ref().unwrap();
        assert_eq!(reading.progress, 0.5);
        assert!(!reading.finished);
        assert_eq!(readings[1].0, 2);
        assert!(readings[1].1.is_none());
    }

    #[test]
    fn the_books_scanned_last_come_first() {
        let (_dir, conn) = db_with_books(&[("古い", "A"), ("新しい", "A"), ("中くらい", "A")]);
        for (title, at) in [
            ("古い", "2026-01-01 00:00:00"),
            ("新しい", "2026-03-01 00:00:00"),
            ("中くらい", "2026-02-01 00:00:00"),
        ] {
            conn.execute(
                "UPDATE books SET scanned_at = ?1 WHERE title = ?2",
                [at, title],
            )
            .unwrap();
        }
        let id_of = |title: &str| -> i64 {
            conn.query_row("SELECT id FROM books WHERE title = ?1", [title], |row| {
                row.get(0)
            })
            .unwrap()
        };
        assert_eq!(
            recently_scanned_ids(&conn, 2).unwrap(),
            [id_of("新しい"), id_of("中くらい")]
        );
    }

    #[test]
    fn counts_only_on_the_first_page() {
        let (_dir, conn) = db_with_books(&[("巻 1", "A"), ("巻 2", "A"), ("巻 3", "B")]);
        set_reading(&conn, "/lib/0/b.epub", 0.5, false, "2026-01-01T00:00:00Z");
        let page = |offset, status: Option<&str>| {
            ListQuery::new(QueryParams {
                limit: Some(2),
                offset: Some(offset),
                status: status.map(String::from),
                ..QueryParams::default()
            })
        };
        let first = list_books(&conn, &page(0, None)).unwrap();
        assert_eq!((first.total, first.books.len()), (Some(3), 2));
        let next = list_books(&conn, &page(2, None)).unwrap();
        assert_eq!((next.total, titles(&next)), (None, vec!["巻 3"]));
        // 読書状態で絞り込むときは、読書位置と結んで数える
        assert_eq!(
            list_books(&conn, &page(0, Some("reading"))).unwrap().total,
            Some(1)
        );
        assert_eq!(
            list_books(&conn, &page(0, Some("unread"))).unwrap().total,
            Some(2)
        );
        assert_eq!(
            list_series_groups(&conn, &page(0, Some("unread")))
                .unwrap()
                .total,
            Some(2)
        );
        assert_eq!(
            list_series_groups(&conn, &page(2, None)).unwrap().total,
            None
        );
    }

    #[test]
    fn sorts_volume_numbers_by_value() {
        let (_dir, conn) =
            db_with_books(&[("巻 1", "A"), ("巻 11", "A"), ("巻 12", "A"), ("巻 2", "A")]);
        let asc = list_books(&conn, &query(None)).unwrap();
        assert_eq!(titles(&asc), ["巻 1", "巻 2", "巻 11", "巻 12"]);

        let desc_query = sorted("title", "desc");
        let desc = list_books(&conn, &desc_query).unwrap();
        assert_eq!(titles(&desc), ["巻 12", "巻 11", "巻 2", "巻 1"]);

        // 著者で並べたときも、同じ著者の中は巻数順になる
        let by_author = sorted("authors", "asc");
        let by_author = list_books(&conn, &by_author).unwrap();
        assert_eq!(titles(&by_author), ["巻 1", "巻 2", "巻 11", "巻 12"]);
    }

    #[test]
    fn groups_books_by_series() {
        let (_dir, conn) = db_with_books(&[]);
        insert_series_book(&conn, "疾風 11", "疾風の旅", Some(11.0));
        insert_series_book(&conn, "疾風 2", "疾風の旅", Some(2.0));
        insert_series_book(&conn, "別冊", "疾風の旅", None);
        insert_series_book(&conn, "疾風 1", "疾風の旅", Some(1.0));
        insert_series_book(&conn, "こころ", "", None);
        insert_series_book(&conn, "四月 1", "四月の庭", Some(1.0));
        db::update_series_groups(&conn).unwrap();

        let grouped = list_series_groups(&conn, &query(None)).unwrap();
        let summary: Vec<_> = grouped
            .groups
            .iter()
            .map(|g| (g.series.as_deref(), g.book_count, g.book.title.as_str()))
            .collect();
        assert_eq!(grouped.total, Some(3));
        assert_eq!(
            summary,
            [
                (None, 1, "こころ"),
                (Some("四月の庭"), 1, "四月 1"),
                // 代表は最初の巻
                (Some("疾風の旅"), 4, "疾風 1"),
            ]
        );

        assert_eq!(get_stats(&conn).unwrap().total_series, 2);

        // 降順ではまとまりの並びが逆になる
        let desc = sorted("title", "desc");
        let desc = list_series_groups(&conn, &desc).unwrap();
        let representatives: Vec<_> = desc.groups.iter().map(|g| g.book.title.as_str()).collect();
        assert_eq!(representatives, ["疾風 1", "四月 1", "こころ"]);

        // ページ分けはまとまりの単位で行う
        let page = ListQuery::new(QueryParams {
            limit: Some(1),
            offset: Some(1),
            ..QueryParams::default()
        });
        let page = list_series_groups(&conn, &page).unwrap();
        assert_eq!(page.groups.len(), 1);
        assert_eq!(page.groups[0].series.as_deref(), Some("四月の庭"));

        // 検索に一致した本だけでまとめる
        let searched = list_series_groups(&conn, &query(Some("風 2"))).unwrap();
        assert_eq!(searched.total, Some(1));
        assert_eq!(
            (
                searched.groups[0].book_count,
                searched.groups[0].book.title.as_str()
            ),
            (1, "疾風 2")
        );

        // シリーズの中は巻数順で、巻数の無い本は最後
        let key = grouped.groups[2].series_key.clone();
        assert!(key.is_some());
        let series = ListQuery::new(QueryParams {
            series_key: key,
            ..QueryParams::default()
        });
        let volumes = list_books(&conn, &series).unwrap();
        assert_eq!(volumes.total, Some(4));
        assert_eq!(titles(&volumes), ["疾風 1", "疾風 2", "疾風 11", "別冊"]);
    }

    #[test]
    fn searches_with_fts_for_three_or_more_characters_and_like_otherwise() {
        let (_dir, conn) =
            db_with_books(&[("吾輩は猫である", "夏目 漱石"), ("こころ", "夏目 漱石")]);
        assert_eq!(
            list_books(&conn, &query(Some("猫であ"))).unwrap().total,
            Some(1)
        );
        assert_eq!(
            list_books(&conn, &query(Some("漱石"))).unwrap().total,
            Some(2)
        );
        assert_eq!(list_books(&conn, &query(None)).unwrap().total, Some(2));
    }

    #[test]
    fn a_short_query_matches_percent_underscore_and_backslash_as_themselves() {
        let (_dir, conn) = db_with_books(&[
            ("100% 読んだ", "A"),
            ("a_b", "B"),
            ("C:\\books", "C"),
            ("plain", "D"),
        ]);
        let found = |text: &str| -> Vec<String> {
            titles(&list_books(&conn, &query(Some(text))).unwrap())
                .into_iter()
                .map(str::to_string)
                .collect()
        };
        // `%` は「何にでも当たる」印ではなく、`%` の入った題名だけに当たる
        assert_eq!(found("%"), ["100% 読んだ"]);
        assert_eq!(found("0%"), ["100% 読んだ"]);
        // `_` は「1 文字に当たる」印ではなく、`_` の入った題名だけに当たる
        assert_eq!(found("_"), ["a_b"]);
        assert_eq!(found("a_"), ["a_b"]);
        // エスケープの文字そのものも、その文字の入った題名だけに当たる
        assert_eq!(found("\\"), ["C:\\books"]);
        assert_eq!(found(":\\"), ["C:\\books"]);
        // ふつうの 1〜2 文字の検索は今までどおり
        assert_eq!(found("pl"), ["plain"]);
        assert_eq!(found("D"), ["plain"]);
    }

    #[test]
    fn fts_syntax_in_the_query_is_treated_as_text() {
        let (_dir, conn) = db_with_books(&[("Book", "A")]);
        for q in ["\" OR title:*", "NEAR(a b)", "title:Book"] {
            assert!(list_books(&conn, &query(Some(q))).is_ok(), "{q}");
        }
    }

    fn tag_book(conn: &Connection, book_id: i64, tags: &[&str]) {
        let tags: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
        db::replace_book_tags(conn, book_id, &tags).unwrap();
    }

    fn book_id(conn: &Connection, title: &str) -> i64 {
        conn.query_row("SELECT id FROM books WHERE title = ?1", [title], |r| {
            r.get(0)
        })
        .unwrap()
    }

    #[test]
    fn filters_by_every_tag_that_was_chosen() {
        let (_dir, conn) = db_with_books(&[("Both", "A"), ("One", "B"), ("None", "C")]);
        tag_book(&conn, book_id(&conn, "Both"), &["SF", "文庫"]);
        tag_book(&conn, book_id(&conn, "One"), &["SF"]);

        let one_tag = filtered(QueryParams {
            tags: Some(vec!["SF".into()]),
            ..QueryParams::default()
        });
        assert_eq!(
            titles(&list_books(&conn, &one_tag).unwrap()),
            ["Both", "One"]
        );

        // 2 つ選んだら、両方を持つ本だけ (AND)
        let both_tags = filtered(QueryParams {
            tags: Some(vec!["SF".into(), "文庫".into()]),
            ..QueryParams::default()
        });
        let list = list_books(&conn, &both_tags).unwrap();
        assert_eq!(titles(&list), ["Both"]);
        assert_eq!(list.total, Some(1));
    }

    #[test]
    fn filters_by_author_and_publisher() {
        let (_dir, conn) = db_with_books(&[("One", "漱石"), ("Two", "鴎外")]);
        conn.execute(
            "UPDATE books SET publisher = '岩波' WHERE title = 'One'",
            [],
        )
        .unwrap();

        let by_author = filtered(QueryParams {
            author: Some("漱石".into()),
            ..QueryParams::default()
        });
        assert_eq!(titles(&list_books(&conn, &by_author).unwrap()), ["One"]);

        let by_publisher = filtered(QueryParams {
            publisher: Some("岩波".into()),
            ..QueryParams::default()
        });
        assert_eq!(titles(&list_books(&conn, &by_publisher).unwrap()), ["One"]);
    }

    #[test]
    fn filters_by_reading_status() {
        let (_dir, conn) = db_with_books(&[("Reading", "A"), ("Finished", "B"), ("Unread", "C")]);
        set_reading(&conn, "/lib/0/b.epub", 0.3, false, "2026-01-01T00:00:00Z");
        set_reading(&conn, "/lib/1/b.epub", 1.0, true, "2026-01-02T00:00:00Z");

        let with_status = |status: &str| {
            filtered(QueryParams {
                status: Some(status.to_string()),
                ..QueryParams::default()
            })
        };
        assert_eq!(
            titles(&list_books(&conn, &with_status("reading")).unwrap()),
            ["Reading"]
        );
        assert_eq!(
            titles(&list_books(&conn, &with_status("finished")).unwrap()),
            ["Finished"]
        );
        assert_eq!(
            titles(&list_books(&conn, &with_status("unread")).unwrap()),
            ["Unread"]
        );
    }

    #[test]
    fn filters_combine_with_the_search_box() {
        let (_dir, conn) = db_with_books(&[("吾輩は猫である", "漱石"), ("坊っちゃん", "漱石")]);
        tag_book(&conn, book_id(&conn, "吾輩は猫である"), &["名作"]);
        tag_book(&conn, book_id(&conn, "坊っちゃん"), &["名作"]);

        let query = filtered(QueryParams {
            q: Some("坊っちゃん".into()),
            tags: Some(vec!["名作".into()]),
            author: Some("漱石".into()),
            ..QueryParams::default()
        });
        assert_eq!(titles(&list_books(&conn, &query).unwrap()), ["坊っちゃん"]);
    }

    #[test]
    fn lists_the_filter_choices_by_how_many_books_have_them() {
        let (_dir, conn) = db_with_books(&[("One", "漱石"), ("Two", "漱石"), ("Three", "鴎外")]);
        conn.execute("UPDATE books SET publisher = '岩波'", [])
            .unwrap();
        tag_book(&conn, book_id(&conn, "One"), &["SF"]);
        tag_book(&conn, book_id(&conn, "Two"), &["SF", "文庫"]);

        let facets = list_filters(&conn).unwrap();
        assert_eq!(facets.tags[0].name, "SF");
        assert_eq!(facets.tags[0].count, 2);
        assert_eq!(facets.tags[1].name, "文庫");
        assert_eq!(facets.authors[0].name, "漱石");
        assert_eq!(facets.authors[0].count, 2);
        assert_eq!(facets.publishers[0].name, "岩波");
        assert_eq!(facets.publishers[0].count, 3);
    }

    #[test]
    fn books_carry_the_reading_position_when_there_is_one() {
        let (_dir, conn) = db_with_books(&[("Read", "A"), ("Unread", "B")]);
        set_reading(&conn, "/lib/0/b.epub", 0.42, false, "2026-01-05T00:00:00Z");

        let list = list_books(&conn, &query(None)).unwrap();
        let read = list.books.iter().find(|b| b.title == "Read").unwrap();
        let unread = list.books.iter().find(|b| b.title == "Unread").unwrap();

        let reading = read
            .reading
            .as_ref()
            .expect("a book that was read has a position");
        assert_eq!(reading.progress, 0.42);
        assert!(!reading.finished);
        assert!(unread.reading.is_none(), "an unread book has no position");
    }

    #[test]
    fn sorts_a_series_by_the_volume_read_most_recently() {
        let (_dir, conn) = db_with_books(&[("単巻", "A")]);
        for (title, index) in [("はやて 1", 1.0), ("はやて 2", 2.0)] {
            insert_series_book(&conn, title, "はやて", Some(index));
        }
        db::update_series_groups(&conn).unwrap();
        // シリーズは 2 巻目を昨日、単巻の本はもっと前に読んだ。
        // 代表 (1 巻) の記録だけを見ると、シリーズが後ろに回ってしまう
        set_reading(
            &conn,
            "/lib/はやて 2/b.epub",
            0.4,
            false,
            "2026-02-01T00:00:00Z",
        );
        set_reading(&conn, "/lib/0/b.epub", 0.9, false, "2026-01-01T00:00:00Z");

        assert_eq!(group_names(&conn, "desc"), ["はやて", "単巻"]);
        // 逆から並べても、まとまりの単位は変わらない
        assert_eq!(group_names(&conn, "asc"), ["単巻", "はやて"]);
    }

    #[test]
    fn keeps_a_series_in_volume_order_even_when_sorting_by_last_read() {
        let (_dir, conn) = db_with_books(&[]);
        for (title, index) in [("はやて 1", 1.0), ("はやて 2", 2.0), ("はやて 3", 3.0)] {
            insert_series_book(&conn, title, "はやて", Some(index));
        }
        db::update_series_groups(&conn).unwrap();
        let key: Option<String> = conn
            .query_row("SELECT group_key FROM books LIMIT 1", [], |row| row.get(0))
            .unwrap();
        // 3 巻を最近、1 巻を前に読んだ
        set_reading(
            &conn,
            "/lib/はやて 3/b.epub",
            0.5,
            false,
            "2026-02-01T00:00:00Z",
        );
        set_reading(
            &conn,
            "/lib/はやて 1/b.epub",
            1.0,
            true,
            "2026-01-01T00:00:00Z",
        );

        let inside = ListQuery::new(QueryParams {
            series_key: key,
            sort: Some("last_read_at".into()),
            order: Some("desc".into()),
            ..QueryParams::default()
        });
        assert_eq!(
            titles(&list_books(&conn, &inside).unwrap()),
            ["はやて 1", "はやて 2", "はやて 3"],
            "シリーズの中は巻数順"
        );
    }

    #[test]
    fn sorts_by_when_the_book_was_last_read() {
        let (_dir, conn) = db_with_books(&[("Older", "A"), ("Newer", "B"), ("Never", "C")]);
        set_reading(&conn, "/lib/0/b.epub", 0.2, false, "2026-01-01T00:00:00Z");
        set_reading(&conn, "/lib/1/b.epub", 0.3, false, "2026-02-01T00:00:00Z");

        let list = list_books(&conn, &sorted("last_read_at", "desc")).unwrap();
        // 読んだことのない本は、新しい順でも古い順でも最後に置く
        assert_eq!(titles(&list), ["Newer", "Older", "Never"]);

        let list = list_books(&conn, &sorted("last_read_at", "asc")).unwrap();
        assert_eq!(titles(&list), ["Older", "Newer", "Never"]);
    }

    #[test]
    fn searching_still_works_with_the_reading_position_joined() {
        let (_dir, conn) =
            db_with_books(&[("吾輩は猫である", "夏目漱石"), ("坊っちゃん", "夏目漱石")]);
        set_reading(&conn, "/lib/0/b.epub", 0.9, true, "2026-01-01T00:00:00Z");

        let list = list_books(&conn, &query(Some("吾輩"))).unwrap();
        assert_eq!(titles(&list), ["吾輩は猫である"]);
        assert!(list.books[0].reading.as_ref().unwrap().finished);
    }

    #[test]
    fn searching_groups_counts_series_and_single_books_alike() {
        let (_dir, conn) = db_with_books(&[]);
        insert_series_book(&conn, "疾風 1", "疾風の旅", Some(1.0));
        insert_series_book(&conn, "疾風 2", "疾風の旅", Some(2.0));
        insert_series_book(&conn, "旅のこころ", "", None);
        insert_series_book(&conn, "旅の空", "", None);
        insert_series_book(&conn, "四月 1", "四月の庭", Some(1.0));
        db::update_series_groups(&conn).unwrap();

        // 短い語 (LIKE) でも 3 文字以上 (全文検索) でも、シリーズは 1 つ、
        // シリーズに属さない本は 1 冊ずつ数える
        for q in ["旅", "旅の空"] {
            let found = list_series_groups(&conn, &query(Some(q))).unwrap();
            let summary: Vec<_> = found
                .groups
                .iter()
                .map(|g| (g.series.as_deref(), g.book_count))
                .collect();
            assert_eq!(found.total, Some(summary.len() as i64), "{q}");
            if q == "旅" {
                assert_eq!(summary, [(None, 1), (None, 1), (Some("疾風の旅"), 2)]);
            } else {
                assert_eq!(summary, [(None, 1)]);
            }
        }
    }

    #[test]
    fn returns_details_and_stats() {
        let (_dir, conn) = db_with_books(&[("Book", "A"), ("Other", "A")]);
        let id: i64 = conn
            .query_row("SELECT id FROM books WHERE title = 'Book'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(get_book(&conn, id).unwrap().unwrap().summary.title, "Book");
        assert!(get_book(&conn, 9999).unwrap().is_none());
        // 説明文は別の表から、無ければ空で
        assert_eq!(get_book(&conn, id).unwrap().unwrap().description, "");
        db::replace_book_description(&conn, id, "<p>説明</p>").unwrap();
        assert_eq!(
            get_book(&conn, id).unwrap().unwrap().description,
            "<p>説明</p>"
        );
        let stats = get_stats(&conn).unwrap();
        assert_eq!((stats.total_books, stats.total_authors), (2, 1));
    }

    #[test]
    fn no_book_is_marked_as_drm_until_a_way_to_tell_is_decided() {
        let (_dir, conn) = db_with_books(&[("Book", "A")]);
        let id: i64 = conn
            .query_row("SELECT id FROM books", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            get_book(&conn, id).unwrap().unwrap().drm,
            crate::book_files::Drm::NotMarked
        );
    }

    fn id_of(conn: &Connection, title: &str) -> i64 {
        conn.query_row("SELECT id FROM books WHERE title = ?1", [title], |row| {
            row.get(0)
        })
        .unwrap()
    }

    #[test]
    fn reports_the_format_of_a_book() {
        let (_dir, conn) = db_with_books(&[("Text", "A")]);
        conn.execute("UPDATE books SET format = 'txt'", []).unwrap();
        let id = id_of(&conn, "Text");
        assert_eq!(get_book(&conn, id).unwrap().unwrap().summary.format, "txt");
        assert_eq!(
            book_file(&conn, id).unwrap(),
            Some(("/lib/0/b.epub".to_string(), "txt".to_string()))
        );
    }

    #[test]
    fn non_last_read_sorts_use_covering_index_for_pagination() {
        let (_dir, conn) = db_with_books(&[("巻 1", "A"), ("巻 2", "B"), ("巻 3", "C")]);
        // 読書状態で絞り込まず最近読んだ順でもないときは、内側のページ分けで reading_state を結ばず、
        // 並べ替えの索引だけを読んで (テーブル行を引かず) ID を取る
        for (sort, order, index) in [
            ("title", "asc", "idx_books_title"),
            ("authors", "asc", "idx_books_authors"),
            ("authors", "desc", "idx_books_authors_desc"),
            ("scanned_at", "desc", "idx_books_scanned"),
        ] {
            let query = sorted(sort, order);
            let filter = query.filter();
            assert!(
                !filter.from.contains("reading_state"),
                "{sort} {order}: 読書位置を結ばないはず: {}",
                filter.from
            );
            let inner = format!(
                "SELECT books.id AS id FROM {} {} ORDER BY {} LIMIT :limit OFFSET :offset",
                filter.from,
                filter.where_clause,
                query.book_order()
            );
            let mut params = filter.params();
            params.push((":limit", &query.limit));
            params.push((":offset", &query.offset));
            let plan: Vec<String> = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {inner}"))
                .unwrap()
                .query_map(params.as_slice(), |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let joined = plan.join("\n");
            assert!(
                joined.contains(index),
                "{sort} {order}: 索引 {index} を使うはず:\n{joined}"
            );
            assert!(
                !joined.contains("reading_state") && !joined.contains("USE TEMP B-TREE"),
                "{sort} {order}: reading_state も一時 B-TREE も使わないはず:\n{joined}"
            );
            // 生成列を含む索引では SQLite が EXPLAIN QUERY PLAN に COVERING と出さないことがあるため、
            // バイトコードでテーブル行の参照 (SeekRowid) が無いことも確かめる
            let ops: Vec<String> = conn
                .prepare(&format!("EXPLAIN {inner}"))
                .unwrap()
                .query_map(params.as_slice(), |row| row.get::<_, String>(1))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(
                ops.iter().any(|op| op == "IdxRowid") && !ops.iter().any(|op| op == "SeekRowid"),
                "{sort} {order}: 索引だけで済むはず: {ops:?}"
            );
        }
        // 最近読んだ順でも、シリーズの中は巻数順なので reading_state は結ばない
        let inside_series = ListQuery::new(QueryParams {
            series_key: Some("s:1".into()),
            sort: Some("last_read_at".into()),
            order: Some("desc".into()),
            ..QueryParams::default()
        });
        assert!(!inside_series.filter().from.contains("reading_state"));
        assert!(sorted("last_read_at", "desc")
            .filter()
            .from
            .contains("reading_state"));
    }

    #[test]
    fn batched_readings_preserves_order_and_handles_multiple_chunks() {
        let titles: Vec<(String, &str)> = (0..300).map(|i| (format!("Book {i}"), "A")).collect();
        let pairs: Vec<(&str, &str)> = titles.iter().map(|(t, a)| (t.as_str(), *a)).collect();
        let (_dir, conn) = db_with_books(&pairs);
        set_reading(&conn, "/lib/0/b.epub", 0.25, false, "2026-01-01T00:00:00Z");
        set_reading(&conn, "/lib/299/b.epub", 1.0, true, "2026-01-02T00:00:00Z");

        // 逆順・欠け・重複が混ざっていても、渡した順のまま返し、無い ID は除く
        let mut requested: Vec<i64> = (1..=300).rev().collect();
        requested.insert(10, 999_999);
        requested.insert(260, 1);
        let got = readings(&conn, &requested).unwrap();
        assert_eq!(got.len(), 301);
        assert_eq!(got[0].0, 300);
        assert_eq!(
            got[0].1,
            Some(Reading {
                progress: 1.0,
                finished: true,
            })
        );
        assert_eq!(got[259].0, 1);
        assert_eq!(
            got[259].1,
            Some(Reading {
                progress: 0.25,
                finished: false,
            })
        );
        assert_eq!(got.last().unwrap().0, 1);
        assert!(!got.iter().any(|(id, _)| *id == 999_999));
        assert!(readings(&conn, &[]).unwrap().is_empty());
    }

    #[test]
    fn list_item_keys_returns_all_matching_items_beyond_page_size() {
        use crate::organization::BatchTarget;

        let titles: Vec<(String, &str)> = (1..=120)
            .map(|i| {
                if i <= 3 {
                    (format!("Series A {i}"), "Author 1")
                } else {
                    let hi = (b'A' + ((i - 4) / 26) as u8) as char;
                    let lo = (b'a' + ((i - 4) % 26) as u8) as char;
                    (
                        format!("Standalone {hi}{lo}"),
                        if i % 2 == 0 { "Author 2" } else { "Author 1" },
                    )
                }
            })
            .collect();
        let pairs: Vec<(&str, &str)> = titles.iter().map(|(t, a)| (t.as_str(), *a)).collect();
        let (_dir, conn) = db_with_books(&pairs);
        conn.execute(
            "UPDATE books SET series = 'Series A', series_index = id WHERE id <= 3",
            [],
        )
        .unwrap();
        db::update_series_groups(&conn).unwrap();
        let series_key: String = conn
            .query_row("SELECT group_key FROM books WHERE id = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(!series_key.is_empty());

        // ページ上限 (limit = 100) が指定されていても、一致する 120 冊すべてを返す
        let all_query = ListQuery::new(QueryParams {
            limit: Some(100),
            offset: Some(0),
            ..QueryParams::default()
        });
        let all_books = list_item_keys(&conn, &all_query, false).unwrap();
        assert_eq!(all_books.len(), 120);

        // 絞り込み中も、その条件に合う全項目を返す
        let filtered_query = ListQuery::new(QueryParams {
            author: Some("Author 2".into()),
            limit: Some(10),
            offset: Some(0),
            ..QueryParams::default()
        });
        let filtered_books = list_item_keys(&conn, &filtered_query, false).unwrap();
        assert_eq!(filtered_books.len(), 59);

        // シリーズまとめ表示では、シリーズ 1 件 + 単巻 117 件 = 118 件を返す
        let grouped = list_item_keys(&conn, &all_query, true).unwrap();
        assert_eq!(grouped.len(), 118);
        assert!(grouped.contains(&BatchTarget::Series(series_key)));
    }
}
