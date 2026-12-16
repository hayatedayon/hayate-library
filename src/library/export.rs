//! 書誌の書き出し (src/export.rs) のための読み出し。条件に合う本を、一覧と同じ並びで
//! 1 冊ずつ渡す。全冊をメモリに持たない。

use rusqlite::{types::ValueRef, Connection};

use super::query::READING_JOIN;
use super::{ListQuery, QueryParams};
use crate::creators::{self, Creator};

/// 書き出す本 1 冊。キャッシュに入っている値だけ (読み終えた日は読書の記録から、書き出す側が足す)
#[derive(Clone, Debug, PartialEq)]
pub struct BookExport {
    pub title: String,
    /// 著者の名前だけ (", " 区切り)。役割を持つ人がいなければ `creators` は空
    pub authors: String,
    pub creators: Vec<Creator>,
    /// metadata.opf のシリーズ。無ければタイトルから推測したシリーズ
    pub series: String,
    pub series_index: Option<f64>,
    pub publisher: String,
    pub tags: Vec<String>,
    pub format: String,
    /// 本のファイルのパス (キャッシュに入っているもの)
    pub path: String,
    /// 指紋 (まだ作っていなければ None)
    pub fingerprint: Option<String>,
    /// "unread" / "reading" / "finished"
    pub status: &'static str,
    pub favorite: bool,
    pub rating: Option<u8>,
    /// 入れてある本棚の名前 (名前の順)
    pub collections: Vec<String>,
}

/// 区切りに使う制御文字 (US)。本棚の名前には入らない
const SEPARATOR: char = '\u{1f}';

/// 条件に合う本を、並べ替えの順に `visit` へ渡す。`query` の件数と読み飛ばしは使わない。
/// 一覧と同じく、並べるところまでを本の ID だけで済ませてから、本の列を読む
pub fn export_books<E: From<rusqlite::Error>>(
    conn: &Connection,
    params: QueryParams,
    mut visit: impl FnMut(BookExport) -> Result<(), E>,
) -> Result<(), E> {
    let query = ListQuery::new(QueryParams {
        // シリーズの中だけには絞らない (書き出すのは本 1 冊ずつ)
        series_key: None,
        ..params
    })
    .unbounded();
    let filter = query.filter();
    let order = query.book_order();
    // 並べるのは中の問い合わせ (本の ID だけ) で、外側は CROSS JOIN でその順に 1 冊ずつ引くだけ。
    // 外側にも ORDER BY を書くと、全冊の幅のある行を並べ直すことになり (temp_store=MEMORY なので
    // ヒープに載る)、2 万冊で数十 MB が一度に要る。順序は list_books と同じ作りに頼る
    // (`exports_in_the_order_of_the_list` が確かめる)
    let sql = format!(
        "SELECT books.title, books.authors, books.creators, books.group_series, books.group_index,
                books.publisher, books.tags, books.format, books.epub_path, books.fingerprint,
                rs.progress, rs.finished, bo.favorite, bo.rating,
                (SELECT group_concat(name, char(31)) FROM
                   (SELECT c.name AS name FROM collection_books cb
                      JOIN collections c ON c.id = cb.collection_id
                     WHERE cb.epub_path = books.epub_path
                     ORDER BY c.name COLLATE NOCASE, c.name, c.id))
         FROM (SELECT books.id AS id FROM {from} {where_clause}
               ORDER BY {order} LIMIT :limit OFFSET :offset) AS page
         CROSS JOIN books ON books.id = page.id {READING_JOIN}
         LEFT JOIN book_organization bo ON bo.epub_path = books.epub_path",
        from = filter.from,
        where_clause = filter.where_clause,
    );
    let mut params = filter.params();
    params.push((":limit", &query.limit));
    params.push((":offset", &query.offset));
    let mut statement = conn.prepare(&sql)?;
    let mut rows = statement.query(params.as_slice())?;
    while let Some(row) = rows.next()? {
        let creators = row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
        let tags = row.get_ref(6)?.as_str().map_err(rusqlite::Error::from)?;
        let collections = match row.get_ref(14)? {
            ValueRef::Null => Vec::new(),
            other => other
                .as_str()
                .map_err(rusqlite::Error::from)?
                .split(SEPARATOR)
                .filter(|name| !name.is_empty())
                .map(String::from)
                .collect(),
        };
        let progress: Option<f64> = row.get(10)?;
        let finished: Option<bool> = row.get(11)?;
        visit(BookExport {
            title: row.get(0)?,
            authors: row.get(1)?,
            creators: creators::from_column(creators),
            series: row.get(3)?,
            series_index: row.get(4)?,
            publisher: row.get(5)?,
            tags: tags
                .split(", ")
                .filter(|tag| !tag.is_empty())
                .map(String::from)
                .collect(),
            format: row.get(7)?,
            path: row.get(8)?,
            fingerprint: row.get(9)?,
            status: match (progress, finished) {
                (None, _) => "unread",
                (Some(_), Some(true)) => "finished",
                (Some(_), _) => "reading",
            },
            favorite: row.get::<_, Option<bool>>(12)?.unwrap_or(false),
            rating: row
                .get::<_, Option<i64>>(13)?
                .and_then(|rating| u8::try_from(rating).ok())
                .filter(|rating| (1..=5).contains(rating)),
            collections,
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::library::list_books;

    #[test]
    fn exports_in_the_order_of_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("t.db")).unwrap();
        for i in 0..40 {
            conn.execute(
                "INSERT INTO books (path, epub_path, title, authors, published_date, scanned_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    format!("/lib/{i}"),
                    format!("/lib/{i}/b.epub"),
                    format!("Title {}", (i * 7) % 40),
                    format!("Author {}", (i * 3) % 5),
                    format!("20{:02}-01-01", (i * 11) % 17),
                    format!("2026-01-{:02} 00:00:00", (i * 13) % 28 + 1),
                ],
            )
            .unwrap();
            if i % 3 == 0 {
                conn.execute(
                    "INSERT INTO reading_state (epub_path, progress, finished, last_read_at)
                     VALUES (?1, 0.5, 0, ?2)",
                    rusqlite::params![
                        format!("/lib/{i}/b.epub"),
                        format!("2026-02-{:02}T00:00:00.000Z", (i * 5) % 28 + 1)
                    ],
                )
                .unwrap();
            }
        }
        crate::test_support::register_files(&conn);
        for sort in [
            "title",
            "authors",
            "published_date",
            "scanned_at",
            "last_read_at",
        ] {
            for order in ["asc", "desc"] {
                let params = || QueryParams {
                    sort: Some(sort.to_string()),
                    order: Some(order.to_string()),
                    ..QueryParams::default()
                };
                let mut expected = Vec::new();
                for offset in (0..40).step_by(7) {
                    let page = list_books(
                        &conn,
                        &ListQuery::new(QueryParams {
                            limit: Some(7),
                            offset: Some(offset),
                            ..params()
                        }),
                    )
                    .unwrap();
                    expected.extend(
                        page.books
                            .into_iter()
                            .map(|book| (book.title, book.authors)),
                    );
                }
                let mut exported = Vec::new();
                export_books(&conn, params(), |book| {
                    exported.push((book.title, book.authors));
                    Ok::<(), rusqlite::Error>(())
                })
                .unwrap();
                assert_eq!(exported.len(), 40);
                assert_eq!(exported, expected, "{sort} {order}");
            }
        }
    }
}
