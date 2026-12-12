//! 書誌の書き出し (CSV と JSON)。
//!
//! 一覧に出している本 (検索・絞り込み・並び順はそのまま。シリーズでまとめていても、1 冊ずつ)
//! を、利用者がダイアログで選んだファイルに書く。本は 1 冊ずつ読んで書くので、冊数が増えても
//! メモリは増えない。書き終えるまでは同じフォルダの一時ファイルに書き、終えてから置き換える
//! (途中で失敗しても、選ばれたファイルを壊さない)。
//!
//! 列は CSV も JSON も同じ。題名・著者 (役割つき)・シリーズ・巻数・出版社・タグ・形式・パス・
//! 読書状態・お気に入り・評価・本棚・読み終えた日。見出しと読書状態は、表示言語に依らない
//! 英語の名前にする (表計算やスクリプトで扱うので、画面の言語で変わらないほうがよい)。
//!
//! CSV は UTF-8 の BOM 付き (Excel は BOM が無いと UTF-8 と見分けられず、日本語が文字化けする)、
//! 改行は CRLF、区切りは `,`。カンマ・引用符・改行を含む欄は `"` で囲み、`"` は重ねる。
//! 欄が `=` `+` `-` `@`、タブ、改行 (CR) で始まると、表計算ソフトは数式として評価する
//! (CSV インジェクション)。本の書誌は本のファイルから読んだ信頼できない値なので、そう始まる欄は
//! 先頭に `'` を足して文字として読ませる (OWASP の勧め)。JSON には数式の評価が無いので足さない。

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::creators::Creator;
use crate::error::UserError;
use crate::library::{self, BookExport, QueryParams};
use crate::{internal, queries, AppState, CommandResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Json => "json",
        }
    }

    /// 保存のダイアログに最初に入れる名前
    pub fn default_file_name(self) -> String {
        format!("hayate-library-books.{}", self.extension())
    }
}

/// CSV の見出し。JSON の項目の名前も同じ (`volume` と `finished` は JSON では巻数の数値と日付の配列)
pub const COLUMNS: [&str; 13] = [
    "title",
    "authors",
    "series",
    "volume",
    "publisher",
    "tags",
    "format",
    "path",
    "status",
    "favorite",
    "rating",
    "collections",
    "finished",
];

/// UTF-8 の BOM。Excel が CSV を UTF-8 と見分けるために、先頭に置く
const BOM: &[u8] = b"\xEF\xBB\xBF";

/// 書き出した本の数を返す
pub(crate) fn export_books(
    state: &AppState,
    query: QueryParams,
    dest: &Path,
    format: Format,
) -> CommandResult<usize> {
    let library = state.library();
    let conn = library.reader()?;
    let finished = queries::finished_days_by_path(state, &library, &conn);
    let temp = temp_path(dest).ok_or(UserError::new("invalidPath"))?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(write_error)?;
    let written = (|| {
        let (count, file) = write_all(file, &conn, query, format, &finished)?;
        file.sync_all()?;
        fs::rename(&temp, dest)?;
        Ok::<usize, WriteError>(count)
    })();
    match written {
        Ok(count) => Ok(count),
        Err(err) => {
            // 作ったのはこの一時ファイルだけ
            let _ = fs::remove_file(&temp);
            Err(match err {
                WriteError::Database(err) => internal(err),
                WriteError::Io(err) => write_error(err),
            })
        }
    }
}

fn write_error(err: io::Error) -> UserError {
    eprintln!("hayate-library: 書誌を書き出せません: {err}");
    UserError::with_detail("exportFailed", err.to_string())
}

/// 書き出し先と同じフォルダの、まだ無い名前
fn temp_path(dest: &Path) -> Option<PathBuf> {
    let name = dest.file_name()?.to_string_lossy();
    let parent = dest.parent()?;
    Some(parent.join(format!(".{name}.{}.tmp", std::process::id())))
}

enum WriteError {
    Database(rusqlite::Error),
    Io(io::Error),
}

impl From<rusqlite::Error> for WriteError {
    fn from(err: rusqlite::Error) -> Self {
        WriteError::Database(err)
    }
}

impl From<io::Error> for WriteError {
    fn from(err: io::Error) -> Self {
        WriteError::Io(err)
    }
}

/// 本を読んで書く。書き終えたファイルを返す (同期してから置き換えるため)
fn write_all(
    file: File,
    conn: &rusqlite::Connection,
    query: QueryParams,
    format: Format,
    finished: &HashMap<String, Vec<String>>,
) -> Result<(usize, File), WriteError> {
    let mut out = BufWriter::with_capacity(64 * 1024, file);
    let mut count = 0usize;
    match format {
        Format::Csv => {
            out.write_all(BOM)?;
            out.write_all(csv_line(COLUMNS.iter().map(|name| (*name).to_string())).as_bytes())?;
            library::export_books(conn, query, |book| {
                let days = days_of(&book, finished);
                out.write_all(csv_line(csv_cells(&book, days)).as_bytes())?;
                count += 1;
                Ok::<(), WriteError>(())
            })?;
        }
        Format::Json => {
            write!(
                out,
                "{{\"format\":\"hayate-library-books\",\"version\":1,\"exportedAt\":{},\"books\":[",
                serde_json::to_string(&crate::reading_marks::now_iso()).unwrap_or_default()
            )?;
            library::export_books(conn, query, |book| {
                let days = days_of(&book, finished);
                out.write_all(if count == 0 { b"\n" } else { b",\n" })?;
                serde_json::to_writer(&mut out, &JsonBook::new(&book, days))
                    .map_err(io::Error::from)?;
                count += 1;
                Ok::<(), WriteError>(())
            })?;
            out.write_all(b"\n]}\n")?;
        }
    }
    let file = out.into_inner().map_err(|err| err.into_error())?;
    Ok((count, file))
}

/// この本を読み終えた日 (古い順)
fn days_of<'a>(book: &BookExport, finished: &'a HashMap<String, Vec<String>>) -> &'a [String] {
    finished.get(&book.path).map_or(&[], Vec::as_slice)
}

// --------------------------------------------------
// CSV
// --------------------------------------------------

/// 1 行 (CRLF で終わる)
fn csv_line(cells: impl IntoIterator<Item = String>) -> String {
    let mut line = cells
        .into_iter()
        .map(|cell| csv_cell(&cell))
        .collect::<Vec<_>>()
        .join(",");
    line.push_str("\r\n");
    line
}

/// 表計算ソフトが数式として評価する文字で始まるか。先頭の空白 (半角と全角) は飛ばして見る。
///
/// 日本語の環境では、全角の `＝＋－＠` も、入力のときに半角へ直されて数式になりうる。
/// 表計算ソフトごとに書き出した CSV の読み方が違い、確かめきれないので、半角と同じに扱う
fn starts_like_formula(value: &str) -> bool {
    matches!(
        value.trim_start_matches([' ', '\u{3000}']).chars().next(),
        Some('=' | '+' | '-' | '@' | '＝' | '＋' | '－' | '＠' | '\t' | '\r')
    )
}

/// 欄 1 つを CSV の欄にする。数式に見える先頭には `'` を足し、`,` `"` 改行を含むものは
/// `"` で囲む
pub fn csv_cell(value: &str) -> String {
    let text = if starts_like_formula(value) {
        format!("'{value}")
    } else {
        value.to_string()
    };
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn csv_cells(book: &BookExport, days: &[String]) -> Vec<String> {
    vec![
        book.title.clone(),
        authors_cell(book),
        book.series.clone(),
        book.series_index.map(volume_text).unwrap_or_default(),
        book.publisher.clone(),
        book.tags.join("; "),
        book.format.clone(),
        book.path.clone(),
        book.status.to_string(),
        if book.favorite { "1" } else { "0" }.to_string(),
        book.rating
            .map(|rating| rating.to_string())
            .unwrap_or_default(),
        book.collections.join("; "),
        // CSV は、いちばん新しい 1 日 (表計算で並べ替えや絞り込みをしやすいように)。JSON は全部
        days.last().cloned().unwrap_or_default(),
    ]
}

/// 著者の欄。名前は画面の一覧と同じく ", " で区切り、役割が分かっている人 (`aut` 以外) には
/// `名前 (trl)` のように MARC の役割コードを添える (表示言語に依らない)
fn authors_cell(book: &BookExport) -> String {
    let named: Vec<String> = book
        .creators
        .iter()
        .filter(|creator| !creator.name.trim().is_empty())
        .map(|creator| match creator.role.as_str() {
            "" | "aut" => creator.name.clone(),
            role => format!("{} ({role})", creator.name),
        })
        .collect();
    if named.is_empty() {
        book.authors.clone()
    } else {
        named.join(", ")
    }
}

/// 巻数 (整数なら小数点を付けない)
fn volume_text(index: f64) -> String {
    if index.fract() == 0.0 && index.abs() < 1e9 {
        format!("{}", index as i64)
    } else {
        format!("{index}")
    }
}

// --------------------------------------------------
// JSON
// --------------------------------------------------

#[derive(Serialize)]
struct JsonCreator<'a> {
    name: &'a str,
    role: &'a str,
}

#[derive(Serialize)]
struct JsonBook<'a> {
    title: &'a str,
    authors: Vec<JsonCreator<'a>>,
    series: &'a str,
    volume: Option<f64>,
    publisher: &'a str,
    tags: &'a [String],
    format: &'a str,
    path: &'a str,
    status: &'a str,
    favorite: bool,
    rating: Option<u8>,
    collections: &'a [String],
    finished: &'a [String],
}

impl<'a> JsonBook<'a> {
    fn new(book: &'a BookExport, finished: &'a [String]) -> Self {
        let authors = if book.creators.is_empty() {
            // 役割の無い本は、名前だけの文字列を ", " で分ける
            book.authors
                .split(", ")
                .filter(|name| !name.trim().is_empty())
                .map(|name| JsonCreator { name, role: "" })
                .collect()
        } else {
            book.creators
                .iter()
                .filter(|Creator { name, .. }| !name.trim().is_empty())
                .map(|creator| JsonCreator {
                    name: &creator.name,
                    role: &creator.role,
                })
                .collect()
        };
        JsonBook {
            title: &book.title,
            authors,
            series: &book.series,
            volume: book.series_index,
            publisher: &book.publisher,
            tags: &book.tags,
            format: &book.format,
            path: &book.path,
            status: book.status,
            favorite: book.favorite,
            rating: book.rating,
            collections: &book.collections,
            finished,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_what_needs_quoting_and_leaves_the_rest() {
        assert_eq!(csv_cell("吾輩は猫である"), "吾輩は猫である");
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
        assert_eq!(csv_cell("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_cell("two\nlines"), "\"two\nlines\"");
        assert_eq!(csv_cell("two\r\nlines"), "\"two\r\nlines\"");
        assert_eq!(csv_cell(""), "");
        // 前後の空白はそのまま (囲まない)
        assert_eq!(csv_cell(" a "), " a ");
    }

    #[test]
    fn defuses_what_a_spreadsheet_would_run_as_a_formula() {
        for danger in [
            "=1+1",
            "+1",
            "-1",
            "@SUM(A1)",
            "\t=1",
            "\r=1",
            "=HYPERLINK(\"http://x\",\"y\")",
            "  =1+1",
            "=cmd|' /C calc'!A0",
            // 全角の記号と、全角の空白に続く記号
            "＝1+1",
            "＋1",
            "－1",
            "＠SUM(A1)",
            "\u{3000}＝1+1",
        ] {
            let cell = csv_cell(danger);
            let inner = cell.trim_matches('"');
            assert!(
                inner.starts_with('\''),
                "{danger:?} は先頭に ' を足す: {cell:?}"
            );
        }
        // 引用符で囲む欄でも、囲みの内側の先頭に足す
        assert_eq!(csv_cell("=A,B"), "\"'=A,B\"");
        assert_eq!(csv_cell("=\"x\""), "\"'=\"\"x\"\"\"");
        // 先頭でなければそのまま。数式の記号でない全角の字 (数字・長音) もそのまま
        assert_eq!(csv_cell("a=b"), "a=b");
        assert_eq!(csv_cell("１+１"), "１+１");
        assert_eq!(csv_cell("ーを探して"), "ーを探して");
        assert_eq!(csv_cell("a＝b"), "a＝b");
        assert_eq!(csv_cell("'=1"), "'=1");
        assert_eq!(csv_cell("-"), "'-");
    }

    #[test]
    fn a_line_ends_with_crlf_and_joins_with_commas() {
        let line = csv_line(["a".to_string(), "b,c".to_string(), String::new()]);
        assert_eq!(line, "a,\"b,c\",\r\n");
    }

    fn book() -> BookExport {
        BookExport {
            title: "=タイトル".into(),
            authors: "山田, 田中".into(),
            creators: vec![
                Creator {
                    name: "山田".into(),
                    role: "aut".into(),
                },
                Creator {
                    name: "田中".into(),
                    role: "trl".into(),
                },
            ],
            series: "シリーズ".into(),
            series_index: Some(2.0),
            publisher: "出版社".into(),
            tags: vec!["小説".into(), "古典".into()],
            format: "epub".into(),
            path: "/lib/a.epub".into(),
            fingerprint: None,
            status: "finished",
            favorite: true,
            rating: Some(4),
            collections: vec!["あとで".into()],
        }
    }

    #[test]
    fn writes_every_column_of_a_book() {
        let days = vec!["2026-01-02".to_string(), "2026-03-01".to_string()];
        let cells = csv_cells(&book(), &days);
        assert_eq!(cells.len(), COLUMNS.len());
        assert_eq!(
            cells,
            [
                "=タイトル",
                "山田, 田中 (trl)",
                "シリーズ",
                "2",
                "出版社",
                "小説; 古典",
                "epub",
                "/lib/a.epub",
                "finished",
                "1",
                "4",
                "あとで",
                "2026-03-01"
            ]
        );
        let line = csv_line(cells);
        assert!(line.starts_with("'=タイトル,"), "{line}");
    }

    #[test]
    fn writes_volumes_without_a_needless_decimal_point() {
        assert_eq!(volume_text(1.0), "1");
        assert_eq!(volume_text(10.5), "10.5");
        assert_eq!(volume_text(0.0), "0");
    }

    #[test]
    fn json_keeps_the_roles_and_every_finished_day() {
        let days = vec!["2026-01-02".to_string(), "2026-03-01".to_string()];
        let json = serde_json::to_value(JsonBook::new(&book(), &days)).unwrap();
        assert_eq!(json["title"], "=タイトル", "JSON には数式の対策を足さない");
        assert_eq!(json["authors"][1]["name"], "田中");
        assert_eq!(json["authors"][1]["role"], "trl");
        assert_eq!(json["volume"], 2.0);
        assert_eq!(json["finished"], serde_json::json!(days));
        assert_eq!(json["favorite"], true);
        assert_eq!(json["rating"], 4);
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut expected = COLUMNS.to_vec();
        expected.sort_unstable();
        let mut keys = keys;
        keys.sort_unstable();
        assert_eq!(keys, expected);
    }

    #[test]
    fn json_splits_names_without_roles() {
        let mut plain = book();
        plain.creators.clear();
        plain.volume_none();
        let json = serde_json::to_value(JsonBook::new(&plain, &[])).unwrap();
        assert_eq!(json["authors"][0]["name"], "山田");
        assert_eq!(json["authors"][1]["role"], "");
        assert!(json["volume"].is_null());
    }

    impl BookExport {
        fn volume_none(&mut self) {
            self.series_index = None;
        }
    }

    #[cfg(unix)]
    mod with_a_library {
        use super::*;
        use crate::organization::{edit_batch, Edit};
        use crate::reading_marks::Status;
        use crate::test_support::{add_book, Env};

        fn export(env: &Env, query: QueryParams, name: &str, format: Format) -> (usize, Vec<u8>) {
            let dest = env.home.join(name);
            let count = export_books(&env.state, query, &dest, format).unwrap();
            (count, fs::read(&dest).unwrap())
        }

        fn library() -> Env {
            let env = Env::new();
            let root = env.library("Books");
            add_book(&root, "Beta", Some(("Saga", 2.0)));
            add_book(&root, "Alpha, \"the first\"", Some(("Saga", 1.0)));
            add_book(&root, "=cmd", None);
            env.add_and_scan(&root);
            let current = env.state.library();
            let alpha = env.id("Alpha, \"the first\"");
            edit_batch(
                &env.state,
                &current,
                vec![
                    Edit::ToggleFavorite(alpha),
                    Edit::Rating(alpha, Some(5)),
                    Edit::Create {
                        name: "Later".into(),
                        book: alpha,
                    },
                ],
            )
            .unwrap();
            crate::set_reading_mark(&env.state, alpha, Some(Status::Finished)).unwrap();
            env
        }

        #[test]
        fn writes_the_list_as_csv_for_excel() {
            let env = library();
            let (count, bytes) = export(&env, QueryParams::default(), "books.csv", Format::Csv);
            assert_eq!(count, 3);
            assert!(bytes.starts_with(BOM), "Excel のための BOM");
            let text = String::from_utf8(bytes[BOM.len()..].to_vec()).unwrap();
            assert!(text.ends_with("\r\n"));
            let lines: Vec<&str> = text.split("\r\n").collect();
            assert_eq!(lines[0], COLUMNS.join(","));
            // 題名の順 (一覧の既定。記号は文字より先)。引用符とカンマは囲んで重ね、
            // 数式で始まる題名は ' を足す
            assert!(
                lines[1].starts_with("'=cmd,Test Author,,,,,epub,"),
                "{}",
                lines[1]
            );
            assert!(lines[1].contains(",unread,0,,,"), "{}", lines[1]);
            assert!(
                lines[2].starts_with("\"Alpha, \"\"the first\"\"\",Test Author,Saga,1,"),
                "{}",
                lines[2]
            );
            assert!(lines[2].contains(",finished,1,5,Later,"), "{}", lines[2]);
            let today =
                crate::reading_log::local_day_of(&crate::reading_marks::now_iso(), &chrono::Local)
                    .unwrap();
            assert!(lines[2].ends_with(&format!(",{today}")), "{}", lines[2]);
            assert!(
                lines[3].starts_with("Beta,Test Author,Saga,2,"),
                "{}",
                lines[3]
            );
            // 作りかけのファイルは残らない
            let leftovers: Vec<_> = fs::read_dir(&env.home)
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
                .collect();
            assert!(leftovers.is_empty());
        }

        #[test]
        fn follows_the_search_filters_and_order_of_the_list() {
            let env = library();
            let (count, bytes) = export(
                &env,
                QueryParams {
                    favorite: true,
                    ..QueryParams::default()
                },
                "favorites.json",
                Format::Json,
            );
            assert_eq!(count, 1);
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(json["version"], 1);
            assert_eq!(json["books"].as_array().unwrap().len(), 1);
            assert_eq!(json["books"][0]["title"], "Alpha, \"the first\"");
            assert_eq!(json["books"][0]["collections"][0], "Later");
            assert_eq!(json["books"][0]["finished"].as_array().unwrap().len(), 1);

            // 並びを逆にする。シリーズでまとめていても 1 冊ずつ (series_key は使わない)
            let (count, bytes) = export(
                &env,
                QueryParams {
                    order: Some("desc".into()),
                    series_key: Some("x".into()),
                    ..QueryParams::default()
                },
                "desc.json",
                Format::Json,
            );
            assert_eq!(count, 3);
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(json["books"][0]["title"], "Beta");
            assert_eq!(json["books"][2]["title"], "=cmd");
            assert!(json["books"][2]["path"]
                .as_str()
                .unwrap()
                .ends_with("book.epub"));
        }

        #[test]
        fn an_empty_list_is_still_a_valid_file() {
            let env = library();
            let nothing = QueryParams {
                q: Some("該当しない言葉".into()),
                ..QueryParams::default()
            };
            let (count, bytes) = export(&env, nothing, "none.json", Format::Json);
            assert_eq!(count, 0);
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(json["books"].as_array().unwrap().len(), 0);
        }

        #[test]
        fn a_failed_export_leaves_nothing_behind() {
            let env = library();
            let dest = env.home.join("no-such-folder").join("books.csv");
            let err =
                export_books(&env.state, QueryParams::default(), &dest, Format::Csv).unwrap_err();
            assert_eq!(err.code, "exportFailed");
            assert!(!env.home.join("no-such-folder").exists());
            // 選ばれたファイルがすでにあれば、書き終えるまで中身を変えない。終えたら置き換える
            let dest = env.home.join("keep.csv");
            fs::write(&dest, "old").unwrap();
            export_books(&env.state, QueryParams::default(), &dest, Format::Csv).unwrap();
            assert_ne!(fs::read(&dest).unwrap(), b"old");
        }
    }
}
