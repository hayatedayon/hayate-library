//! シリーズの中を辿る問い合わせ。詳細の「次の巻」と、シリーズを開いたときの「続きを読む」。
//!
//! シリーズとその巻数は、スキャンの最後に決めたまとまり (books.group_key・group_index、
//! crate::series) を使う。

use rusqlite::{Connection, OptionalExtension, Row};

use super::query::READING_JOIN;
use super::Volume;

/// シリーズの次の巻。巻数の分からない本や、シリーズに属さない本では None
pub fn next_volume(conn: &Connection, id: i64) -> rusqlite::Result<Option<Volume>> {
    let Some((key, index)) = conn
        .query_row(
            "SELECT group_key, group_index FROM books WHERE id = ?1",
            [id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<f64>>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let Some(index) = index.filter(|_| !key.is_empty()) else {
        return Ok(None);
    };
    conn.query_row(
        "SELECT id, title, group_index FROM books
          WHERE group_key = ?1 AND group_index > ?2
          ORDER BY group_index, title_key, title, id LIMIT 1",
        rusqlite::params![key, index],
        volume_from_row,
    )
    .optional()
}

/// シリーズで次に読む巻。
///
/// 読みかけの巻があれば、そのうちいちばん最近読んだもの。無ければ、読み終えた巻の
/// うちいちばん後ろの巻の次にある、読み終えていない巻。1 冊も読んでいないシリーズと、
/// 最後まで読み終えたシリーズでは None (どこから読むかは読み手が決めること)
pub fn continue_in_series(conn: &Connection, series_key: &str) -> rusqlite::Result<Option<Volume>> {
    if series_key.is_empty() {
        return Ok(None);
    }
    struct Row {
        volume: Volume,
        read: Option<(bool, String)>,
    }
    let rows = conn
        .prepare(&format!(
            "SELECT books.id, books.title, books.group_index, rs.finished, rs.last_read_at
               FROM books {READING_JOIN}
              WHERE books.group_key = ?1
              ORDER BY books.group_index IS NULL, books.group_index, books.title_key,
                       books.title, books.id"
        ))?
        .query_map([series_key], |row| {
            Ok(Row {
                volume: volume_from_row(row)?,
                read: match row.get::<_, Option<bool>>(3)? {
                    Some(finished) => Some((
                        finished,
                        row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    )),
                    None => None,
                },
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let reading = rows
        .iter()
        .filter_map(|row| match &row.read {
            Some((false, at)) => Some((at, row)),
            _ => None,
        })
        .max_by(|a, b| a.0.cmp(b.0));
    if let Some((_, row)) = reading {
        return Ok(Some(row.volume.clone()));
    }
    let Some(last_finished) = rows
        .iter()
        .rposition(|row| matches!(row.read, Some((true, _))))
    else {
        return Ok(None);
    };
    Ok(rows[last_finished + 1..]
        .iter()
        .find(|row| !matches!(row.read, Some((true, _))))
        .map(|row| row.volume.clone()))
}

fn volume_from_row(row: &Row<'_>) -> rusqlite::Result<Volume> {
    Ok(Volume {
        id: row.get(0)?,
        title: row.get(1)?,
        series_index: row.get(2)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    /// シリーズの本を入れる。巻数は group_index に直接入れる (まとめ方は series/ のテスト)
    fn db_with_series(volumes: &[Option<f64>]) -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("t.db")).unwrap();
        for (i, index) in volumes.iter().enumerate() {
            conn.execute(
                "INSERT INTO books (path, epub_path, title, group_key, group_series, group_index)
                 VALUES (?1, ?2, ?3, 'k', 'Saga', ?4)",
                rusqlite::params![
                    format!("/lib/{i}"),
                    format!("/lib/{i}/b.epub"),
                    format!("Saga {i}"),
                    index
                ],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO books (path, epub_path, title) VALUES ('/lib/x', '/lib/x/b.epub', 'Alone')",
            [],
        )
        .unwrap();
        crate::test_support::register_files(&conn);
        (dir, conn)
    }

    fn read(conn: &Connection, i: usize, finished: bool, at: &str) {
        conn.execute(
            "INSERT INTO reading_state (epub_path, progress, finished, last_read_at)
             VALUES (?1, 0.5, ?2, ?3)",
            rusqlite::params![format!("/lib/{i}/b.epub"), finished, at],
        )
        .unwrap();
    }

    fn id_of(conn: &Connection, title: &str) -> i64 {
        conn.query_row("SELECT id FROM books WHERE title = ?1", [title], |row| {
            row.get(0)
        })
        .unwrap()
    }

    #[test]
    fn finds_the_next_volume_by_its_number() {
        // 順番を崩して入れる: 1、3、2
        let (_dir, conn) = db_with_series(&[Some(1.0), Some(3.0), Some(2.0), None]);
        let next = next_volume(&conn, id_of(&conn, "Saga 0")).unwrap().unwrap();
        assert_eq!(
            (next.title.as_str(), next.series_index),
            ("Saga 2", Some(2.0))
        );
        assert_eq!(
            next_volume(&conn, id_of(&conn, "Saga 2"))
                .unwrap()
                .unwrap()
                .title,
            "Saga 1"
        );
        // 最終巻、巻数の無い巻、シリーズに入らない本
        assert_eq!(next_volume(&conn, id_of(&conn, "Saga 1")).unwrap(), None);
        assert_eq!(next_volume(&conn, id_of(&conn, "Saga 3")).unwrap(), None);
        assert_eq!(next_volume(&conn, id_of(&conn, "Alone")).unwrap(), None);
        assert_eq!(next_volume(&conn, 9999).unwrap(), None);
    }

    #[test]
    fn continues_a_series_where_it_was_left() {
        let (_dir, conn) = db_with_series(&[Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
        // まだ何も読んでいない: どこから始めるかは読む人が決める
        assert_eq!(continue_in_series(&conn, "k").unwrap(), None);

        // 1 と 2 を読み終えた: 次は 3
        read(&conn, 0, true, "2026-01-01T00:00:00Z");
        read(&conn, 1, true, "2026-01-02T00:00:00Z");
        assert_eq!(
            continue_in_series(&conn, "k").unwrap().unwrap().title,
            "Saga 2"
        );

        // 読みかけの巻が続きの場所。いくつかあれば最近のもの
        read(&conn, 3, false, "2026-01-03T00:00:00Z");
        read(&conn, 2, false, "2026-01-04T00:00:00Z");
        assert_eq!(
            continue_in_series(&conn, "k").unwrap().unwrap().title,
            "Saga 2"
        );
        conn.execute("UPDATE reading_state SET last_read_at = '2026-02-01T00:00:00Z' WHERE epub_path = '/lib/3/b.epub'", [])
            .unwrap();
        assert_eq!(
            continue_in_series(&conn, "k").unwrap().unwrap().title,
            "Saga 3"
        );

        // 全巻読み終えた: 続きは無い
        conn.execute("UPDATE reading_state SET finished = 1", [])
            .unwrap();
        assert_eq!(continue_in_series(&conn, "k").unwrap(), None);
        assert_eq!(continue_in_series(&conn, "").unwrap(), None);
    }
}
