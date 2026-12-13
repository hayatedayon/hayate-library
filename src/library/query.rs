//! 画面から渡された検索条件を、決まった範囲と候補に収めて SQL にする。
//!
//! 並べ替えの列は [`SORT_COLUMNS`] の中からしか選べず、値はすべて名前付きパラメータで渡す。
//! 検索語は 3 文字以上なら全文検索 (FTS5 の trigram)、それより短ければ LIKE で探す。

use rusqlite::ToSql;
use serde::Deserialize;

use crate::db::GROUP_KEY;

/// FTS5 (trigram) で引ける最小文字数。これ未満は trigram を作れないので LIKE で探す
const FTS_MIN_CHARS: usize = 3;
/// 一度に返す最大件数
const MAX_PAGE_SIZE: i64 = 200;
const MAX_QUERY_CHARS: usize = 200;
const MAX_SERIES_KEY_CHARS: usize = 1000;
/// 同時に指定できるタグの数。名前付きパラメータを固定で用意できる数に収める
const MAX_TAGS: usize = 8;
const MAX_TAG_CHARS: usize = 200;
/// タグの名前付きパラメータ。MAX_TAGS と同じ数だけ並べる
const TAG_PARAMS: [&str; MAX_TAGS] = [
    ":tag0", ":tag1", ":tag2", ":tag3", ":tag4", ":tag5", ":tag6", ":tag7",
];
const MAX_OFFSET: i64 = 10_000_000;
const SORT_COLUMNS: [&str; 5] = [
    "title",
    "authors",
    "published_date",
    "scanned_at",
    // 読書位置 (reading_state) の列。books には無いので、並べ替えでは rs. を付ける
    "last_read_at",
];

/// 画面から渡される検索条件。そのまま使わず、[`ListQuery::new`] で範囲に収める
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct QueryParams {
    pub q: Option<String>,
    pub series_key: Option<String>,
    /// すべて持つ本だけを返す (AND)
    pub tags: Option<Vec<String>>,
    pub author: Option<String>,
    pub publisher: Option<String>,
    /// "unread" / "reading" / "finished"。ほかの値は指定なしとして扱う
    pub status: Option<String>,
    pub favorite: bool,
    pub min_rating: Option<u8>,
    pub collection: Option<String>,
    /// どの本棚にも属していない本だけを返す
    pub unorganized: bool,
    /// 指定した ID の本だけを返す (重複候補の絞り込みなど)
    pub book_ids: Option<Vec<i64>>,
    pub sort: Option<String>,
    pub order: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub struct ListQuery {
    query: String,
    /// 指定したシリーズ (SeriesGroup::series_key) の本だけを返す
    series_key: Option<String>,
    /// 指定したタグをすべて持つ本だけを返す
    tags: Vec<String>,
    author: Option<String>,
    publisher: Option<String>,
    status: Option<ReadingStatus>,
    favorite: bool,
    min_rating: Option<u8>,
    collection: Option<String>,
    unorganized: bool,
    book_ids: Option<Vec<i64>>,
    sort: &'static str,
    descending: bool,
    pub(super) limit: i64,
    pub(super) offset: i64,
}

/// 読書状態での絞り込み。読書位置 (reading_state) の有無で決まる
#[derive(Clone, Copy, Debug, PartialEq)]
enum ReadingStatus {
    /// まだ読んでいない (記録が無い)
    Unread,
    /// 読みかけ
    Reading,
    /// 読み終えた
    Finished,
}

impl ReadingStatus {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "unread" => Some(Self::Unread),
            "reading" => Some(Self::Reading),
            "finished" => Some(Self::Finished),
            _ => None,
        }
    }

    fn condition(self) -> &'static str {
        match self {
            Self::Unread => "rs.epub_path IS NULL",
            Self::Reading => "rs.epub_path IS NOT NULL AND rs.finished = 0",
            Self::Finished => "rs.finished = 1",
        }
    }
}

/// 読書位置は共有ファイル由来のキャッシュ (db::refresh_reading_state)。
/// 記録が無い本も一覧から落ちないよう、必ず LEFT JOIN で足す
pub(super) const READING_JOIN: &str =
    "LEFT JOIN reading_state rs ON rs.epub_path = books.epub_path";

/// まとまりごとの、いちばん最近読んだ巻の日時を足す JOIN。
///
/// まとめた一覧の代表は最初の巻なので、代表の記録だけを見ると、2 巻目から先を
/// 読んでいるシリーズが「最近読んだ」の下に沈んでしまう。まとまり全体の最大を取る。
///
/// まとまりの見分け方は [`GROUP_KEY`] と同じ (シリーズはキー、シリーズに属さない
/// 本は 1 冊で 1 つ)。まとめてから結ぶので、本の走査は 1 回で済む
fn group_last_read_join() -> String {
    format!(
        "LEFT JOIN (
           SELECT {GROUP_KEY} AS group_id, MAX(rs_all.last_read_at) AS last_read
             FROM books JOIN reading_state rs_all ON rs_all.epub_path = books.epub_path
            GROUP BY group_id
         ) AS gl ON gl.group_id = CASE WHEN g.series_key = '' \
           THEN 'b:' || g.book_id ELSE 's:' || g.series_key END"
    )
}

/// 検索条件を SQL の FROM と WHERE、名前付きパラメータにしたもの
pub(super) struct Filter {
    pub(super) from: String,
    /// 件数を数えるときの FROM。読書状態で絞り込まないなら読書位置は要らないので、
    /// 1 冊ずつ結ばずに数える (2 万冊で 3ms ほどが 1ms を切る)
    pub(super) count_from: String,
    pub(super) where_clause: String,
    pub(super) values: Vec<(&'static str, String)>,
}

impl Filter {
    pub(super) fn params(&self) -> Vec<(&'static str, &dyn ToSql)> {
        self.values
            .iter()
            .map(|(name, value)| (*name, value as &dyn ToSql))
            .collect()
    }
}

impl ListQuery {
    /// 画面から渡された値を、決まった範囲と候補に収める
    pub fn new(params: QueryParams) -> Self {
        let query: String = params
            .q
            .unwrap_or_default()
            .chars()
            .take(MAX_QUERY_CHARS)
            .collect();
        let series_key = params
            .series_key
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(MAX_SERIES_KEY_CHARS).collect());
        let sort = params
            .sort
            .as_deref()
            .and_then(|s| SORT_COLUMNS.iter().copied().find(|column| *column == s))
            .unwrap_or("title");
        // 多すぎるタグは受け取らない。名前付きパラメータを固定で持つため
        let tags = params
            .tags
            .unwrap_or_default()
            .into_iter()
            .map(|tag| tag.chars().take(MAX_TAG_CHARS).collect::<String>())
            .filter(|tag| !tag.is_empty())
            .take(MAX_TAGS)
            .collect();
        ListQuery {
            query: query.trim().to_string(),
            series_key,
            tags,
            author: params.author.filter(|s| !s.is_empty()),
            publisher: params.publisher.filter(|s| !s.is_empty()),
            status: params.status.as_deref().and_then(ReadingStatus::parse),
            favorite: params.favorite,
            min_rating: params.min_rating.filter(|rating| (1..=5).contains(rating)),
            collection: params
                .collection
                .filter(|id| crate::book_organization::valid_collection_id(id)),
            unorganized: params.unorganized,
            book_ids: params.book_ids,
            sort,
            descending: params.order.as_deref() == Some("desc"),
            limit: params.limit.unwrap_or(50).clamp(1, MAX_PAGE_SIZE),
            offset: params.offset.unwrap_or(0).clamp(0, MAX_OFFSET),
        }
    }

    /// 件数と読み飛ばしを決めない (書き出しで、条件に合う本をすべて読む)
    pub(super) fn unbounded(mut self) -> Self {
        self.limit = -1;
        self.offset = 0;
        self
    }

    pub(super) fn filter(&self) -> Filter {
        let mut from = "books".to_string();
        let mut conditions: Vec<String> = Vec::new();
        let mut values = Vec::new();
        if !self.query.is_empty() {
            if self.query.chars().count() >= FTS_MIN_CHARS {
                // FTS5 のクエリ構文を無効化して、入力をそのままフレーズとして扱う
                from = "books JOIN books_fts ON books_fts.rowid = books.id".to_string();
                conditions.push("books_fts MATCH :q".to_string());
                values.push((":q", format!("\"{}\"", self.query.replace('"', "\"\""))));
            } else {
                // `%` と `_` は LIKE のワイルドカードなので、打った文字そのものとして探す
                conditions.push(
                    "(books.title LIKE :q ESCAPE '\\' OR books.authors LIKE :q ESCAPE '\\' \
                     OR books.tags LIKE :q ESCAPE '\\' OR books.series LIKE :q ESCAPE '\\')"
                        .to_string(),
                );
                let escaped = self
                    .query
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                values.push((":q", format!("%{escaped}%")));
            }
        }
        if let Some(series_key) = &self.series_key {
            conditions.push("books.group_key = :series_key".to_string());
            values.push((":series_key", series_key.clone()));
        }
        if !self.tags.is_empty() {
            // すべてのタグを持つ本だけ。数がそろったものを HAVING で選ぶ
            let names = TAG_PARAMS[..self.tags.len()].join(", ");
            conditions.push(format!(
                "books.id IN (SELECT book_id FROM book_tags WHERE tag IN ({names}) \
                 GROUP BY book_id HAVING COUNT(*) = {count})",
                count = self.tags.len()
            ));
            for (name, tag) in TAG_PARAMS.iter().zip(&self.tags) {
                values.push((name, tag.clone()));
            }
        }
        if let Some(author) = &self.author {
            conditions.push("books.authors = :author".to_string());
            values.push((":author", author.clone()));
        }
        if let Some(publisher) = &self.publisher {
            conditions.push("books.publisher = :publisher".to_string());
            values.push((":publisher", publisher.clone()));
        }
        if let Some(status) = self.status {
            conditions.push(status.condition().to_string());
        }
        if self.favorite || self.min_rating.is_some() {
            from.push_str(" JOIN book_organization bo ON bo.epub_path = books.epub_path");
            if self.favorite {
                conditions.push("bo.favorite = 1".into());
            }
            if let Some(rating) = self.min_rating {
                conditions.push("bo.rating >= CAST(:min_rating AS INTEGER)".into());
                values.push((":min_rating", rating.to_string()));
            }
        }
        if let Some(collection) = &self.collection {
            conditions.push("books.epub_path IN (SELECT epub_path FROM collection_books WHERE collection_id = :collection)".into());
            values.push((":collection", collection.clone()));
        }
        if self.unorganized {
            conditions.push(
                "NOT EXISTS (SELECT 1 FROM collection_books cb WHERE cb.epub_path = books.epub_path)"
                    .into(),
            );
        }
        if let Some(ids) = &self.book_ids {
            if ids.is_empty() {
                conditions.push("1 = 0".into());
            } else {
                use std::fmt::Write;
                let mut expr = String::from("books.id IN (");
                for (i, id) in ids.iter().enumerate() {
                    if i > 0 {
                        expr.push(',');
                    }
                    let _ = write!(expr, "{id}");
                }
                expr.push(')');
                conditions.push(expr);
            }
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let count_from = if self.status.is_some() {
            format!("{from} {READING_JOIN}")
        } else {
            from.clone()
        };
        // 外側の問い合わせがページ分の読書位置を結ぶので、内側の並べ替えでは
        // 読書状態の絞り込みか、シリーズ外の最近読んだ順のときだけ結ぶ。
        // 結ばないときは、並べ替え用の索引だけで ID を引ける (COVERING INDEX)
        let page_from = if self.status.is_some()
            || (self.sort == "last_read_at" && self.series_key.is_none())
        {
            format!("{from} {READING_JOIN}")
        } else {
            from
        };
        Filter {
            from: page_from,
            count_from,
            where_clause,
            values,
        }
    }

    fn direction(&self) -> &'static str {
        if self.descending {
            "DESC"
        } else {
            "ASC"
        }
    }

    /// 1冊ずつ並べるときの ORDER BY。タイトルは巻数を数値として比べる。
    ///
    /// 名前は並べ替えキー (db::natural_key) で比べ、キーが等しければ元の文字列で比べる。
    /// キーは索引に入っているので、全冊を並べ替えずに先頭から読むだけで済む
    pub(super) fn book_order(&self) -> String {
        let dir = self.direction();
        match self.sort {
            // シリーズの中では、タイトルより巻数 (group_index) を優先する
            "title" if self.series_key.is_some() => format!(
                "books.group_index IS NULL, books.group_index {dir}, \
                 books.title_key {dir}, books.title {dir}, books.id"
            ),
            "title" => format!("books.title_key {dir}, books.title {dir}, books.id"),
            // シリーズの中は、最後に読んだ順ではなく巻数順にする。続きの巻を
            // 探すのに、読んだ順に散らばっていては使えないため
            "last_read_at" if self.series_key.is_some() => {
                "books.group_index IS NULL, books.group_index, \
                 books.title_key, books.title, books.id"
                    .to_string()
            }
            // 読んだことのない本は日付を持たないので、向きにかかわらず最後に置く
            "last_read_at" => format!(
                "rs.last_read_at IS NULL OR rs.last_read_at = '', rs.last_read_at {dir}, \
                 books.title_key, books.title, books.id"
            ),
            column => format!(
                "books.{column} {dir}, books.group_series_key, books.group_series, \
                 books.group_key, books.group_index, books.title_key, books.title, books.id"
            ),
        }
    }

    /// まとめた一覧に足す JOIN。いちばん最近読んだ巻で並べるときだけ要る
    pub(super) fn group_joins(&self) -> String {
        if self.sort == "last_read_at" {
            group_last_read_join()
        } else {
            String::new()
        }
    }

    /// まとめた一覧のページに持ち出す、いちばん最近読んだ巻の日時の列。
    /// その日時で並べるときだけ要る ([`Self::group_joins`] の gl から)
    pub(super) fn group_last_read_column(&self) -> &'static str {
        if self.sort == "last_read_at" {
            ", gl.last_read AS last_read"
        } else {
            ""
        }
    }

    /// シリーズでまとめたときの ORDER BY。まとまり (book_groups と同じ列) を g として参照する。
    /// `last_read` は、まとまりのいちばん最近読んだ巻の日時の列
    /// ([`Self::group_joins`] の gl.last_read か、ページに持ち出した g.last_read)
    pub(super) fn group_order(&self, last_read: &str) -> String {
        let dir = self.direction();
        let primary = match self.sort {
            "title" => format!("g.name_key {dir}, g.name {dir}"),
            "authors" => format!("g.authors {dir}, g.name_key, g.name"),
            // シリーズは、いちばん新しい巻の日付で並べる
            "published_date" => format!("g.published_date {dir}, g.name_key, g.name"),
            // シリーズは、いちばん最近読んだ巻の日時で並べる (group_last_read_join)
            "last_read_at" => format!(
                "{last_read} IS NULL OR {last_read} = '', {last_read} {dir}, \
                 g.name_key, g.name"
            ),
            _ => format!("g.scanned_at {dir}, g.name_key, g.name"),
        };
        format!("{primary}, g.book_id")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_and_restricts_query_parameters() {
        let q = ListQuery::new(QueryParams {
            q: Some("x".repeat(5000)),
            series_key: Some("s".repeat(5000)),
            tags: Some(vec!["t".repeat(5000); MAX_TAGS + 4]),
            status: Some("sideways".into()),
            sort: Some("title; DROP TABLE books".into()),
            order: Some("sideways".into()),
            limit: Some(100_000),
            offset: Some(-5),
            ..QueryParams::default()
        });
        assert_eq!(q.query.chars().count(), MAX_QUERY_CHARS);
        assert_eq!(
            q.series_key.map(|s| s.chars().count()),
            Some(MAX_SERIES_KEY_CHARS)
        );
        assert_eq!(q.sort, "title");
        assert_eq!(q.tags.len(), MAX_TAGS);
        assert_eq!(q.tags[0].chars().count(), MAX_TAG_CHARS);
        assert!(q.status.is_none(), "知らない読書状態は指定なしとして扱う");
        assert!(!q.descending);
        assert_eq!(q.limit, MAX_PAGE_SIZE);
        assert_eq!(q.offset, 0);
        assert_eq!(
            ListQuery::new(QueryParams {
                limit: Some(0),
                ..QueryParams::default()
            })
            .limit,
            1
        );
        assert!(ListQuery::new(QueryParams {
            series_key: Some(String::new()),
            ..QueryParams::default()
        })
        .series_key
        .is_none());
    }
}
