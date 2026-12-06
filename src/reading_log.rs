//! Hayate Reader が記録した、本を読んだ時間と読み終えた日を読み、本ごとの合計と統計にする。
//!
//! 書くのは Reader だけで、こちらは読むだけ (crate::reading_state と同じ決まり)。Reader は端末ごとに
//! 自分の分だけを `reading-log.json` に書く。この端末の分は共有フォルダに、ほかの端末の分は同期の
//! フォルダ (`hayate-sync/devices/<端末>/reader/reading-log.json`) にある。ここで足し合わせる。
//! ファイルの形と規則は shared-format/README.md、規則の見本は shared-format/vectors/reading-log.json。
//!
//! - **時間**: 端末をまたいで、本ごと・日ごとに足す。端末は自分の分だけを書き、ほかの端末の分を
//!   取り込んで書き直すことはしないので、同じ時間が二重に足されることはない
//! - **読み終えた日**: まず端末ごとの記録で同じ本・同じ日付 (`day`) の重複を最も古い 1 件へ
//!   整理し (Reader の保存時と同じ順)、そのうえで端末をまたいで 1 冊 1 日 1 回まで・別々の端末で
//!   `WINDOW_MS` (24 時間) より近い記録は古い方だけを残す。同じ端末で別の日なら 24 時間以内でも
//!   残す。日付 (`day`) は書かれたまま (その端末のローカルの日付) で、日時から計算し直さない
//! - **本棚で手で付けた『読了』**: 付けた日時 (`set_at`) の、この端末のローカルの日付を、読み終えた
//!   日として足す。Reader の記録と 24 時間以内に重なれば、Reader の記録だけを数える (本棚で付けた
//!   だけなので)。手で付けた状態は 1 冊に 1 つ (付け直すと日時が変わる) なので、1 冊につき 1 回まで
//!
//! Reader の記録は、そのまま読み込む。大きさに上限を設け、日付と日時の形、数の範囲を確かめ、
//! 本を指していない鍵は捨てる。新しい版のファイルは使わない。

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::Deserialize;

use crate::fingerprint;
use crate::private_file::{self, clamp_chars};
use crate::reading_marks::{is_canonical_stamp, parse_iso, Limit};

/// 共有フォルダ・同期の端末のフォルダ (`reader/`) の中のファイル名 (Reader 側の FILE_NAME)
pub const FILE_NAME: &str = "reading-log.json";
/// これより大きいものは壊れているとみなして読まない (Reader 側の MAX_FILE_BYTES と同じ)
pub(crate) const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Reader が書く、このファイルの版 (Reader 側の FORMAT_VERSION)。これより新しい版は読まない
const READER_FORMAT_VERSION: u32 = 1;
const MAX_TEXT_CHARS: usize = 2000;
/// 1 冊の読み終えた日の数の上限 (Reader 側の MAX_FINISHES)
const MAX_FINISHES: usize = 1000;
/// 1 日に 1 冊に数える時間と文字数の上限 (Reader 側と同じ)
const MAX_DAY_SECONDS: u64 = 86_400;
const MAX_DAY_CHARS: u64 = 10_000_000;
/// 別々の出どころの読み終えた日を同じ読み通しとみなす近さ (ミリ秒)
pub const WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

/// 本を読み終えた 1 回。`day` はその端末のローカルの日付 (`YYYY-MM-DD`)、`at` は UTC の日時
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Finish {
    pub at: String,
    pub day: String,
}

/// 1 日に 1 冊を読んだ量
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DayLog {
    pub seconds: u64,
    pub chars: u64,
}

/// 1 端末の、1 冊の記録
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct BookLog {
    pub title: String,
    pub finishes: Vec<Finish>,
    pub days: BTreeMap<String, DayLog>,
}

/// 1 端末の記録。鍵は本の指紋
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct LogFile {
    pub version: u32,
    pub books: BTreeMap<String, BookLog>,
}

/// 足し合わせる 1 端末の記録 (テストと見本で `merge` に渡す)
#[cfg(test)]
#[derive(Clone, Debug)]
pub struct Source {
    /// 端末の名前。同じ日時のとき、並べる順を決める
    pub device: String,
    pub log: LogFile,
}

/// 本棚で手で『読了』にした 1 冊
#[derive(Clone, Debug, PartialEq)]
pub struct Manual {
    pub fingerprint: String,
    pub title: String,
    pub at: String,
    pub day: String,
}

/// 足し合わせた、1 冊の記録
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub title: String,
    pub seconds: u64,
    pub chars: u64,
    pub days: BTreeMap<String, DayLog>,
    /// 読み終えた日。日時の古い順
    pub finishes: Vec<Finish>,
}

/// `YYYY-MM-DD` で、暦にある日付か。年は 1970〜9999 (Reader 側の `is_day`)
pub fn is_day(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = &value[range];
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return false;
    };
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    day <= days
}

/// `YYYY-MM-DD` を (年, 月, 日) にする。形が違えば None
pub fn split_day(day: &str) -> Option<(i32, u32, u32)> {
    if !is_day(day) {
        return None;
    }
    Some((
        day[0..4].parse().ok()?,
        day[5..7].parse().ok()?,
        day[8..10].parse().ok()?,
    ))
}

/// ファイルから読んだものを、使える形に直す
fn clean(mut file: LogFile) -> LogFile {
    file.books.retain(|key, book| {
        if !fingerprint::is_valid(key) {
            return false;
        }
        book.title = clamp_chars(std::mem::take(&mut book.title), MAX_TEXT_CHARS);
        book.finishes
            .retain(|finish| is_day(&finish.day) && is_canonical_stamp(&finish.at));
        book.finishes.truncate(MAX_FINISHES);
        book.days.retain(|day, _| is_day(day));
        for day in book.days.values_mut() {
            day.seconds = day.seconds.min(MAX_DAY_SECONDS);
            day.chars = day.chars.min(MAX_DAY_CHARS);
        }
        true
    });
    file
}

/// 1 端末の記録を読む。無い・壊れている・大きすぎる・新しい版のときは空
pub fn load(file: &Path) -> LogFile {
    private_file::read_versioned::<LogFile>(file, MAX_FILE_BYTES, READER_FORMAT_VERSION)
        .map(clean)
        .unwrap_or_default()
}

/// 1 端末の記録から `only` (本の指紋) の 1 冊ぶんだけを読む。
/// ほかの本の項目は `IgnoredAny` で読み飛ばし、図書館全体の `BookLog` をメモリに作らない
pub fn load_book(file: &Path, only: &str) -> LogFile {
    if !fingerprint::is_valid(only) {
        return LogFile::default();
    }
    private_file::read_versioned_seed(
        file,
        MAX_FILE_BYTES,
        READER_FORMAT_VERSION,
        OnlyBookFileSeed { only },
    )
    .map(clean)
    .unwrap_or_default()
}

struct OnlyBookFileSeed<'a> {
    only: &'a str,
}

impl<'de> DeserializeSeed<'de> for OnlyBookFileSeed<'_> {
    type Value = LogFile;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(OnlyBookFileVisitor { only: self.only })
    }
}

struct OnlyBookFileVisitor<'a> {
    only: &'a str,
}

impl<'de> Visitor<'de> for OnlyBookFileVisitor<'_> {
    type Value = LogFile;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a reading log object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut version = 0u32;
        let mut books = BTreeMap::new();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match key.as_ref() {
                "version" => version = map.next_value()?,
                "books" => {
                    books = map.next_value_seed(OnlyBookMapSeed { only: self.only })?;
                }
                _ => {
                    let _: IgnoredAny = map.next_value()?;
                }
            }
        }
        Ok(LogFile { version, books })
    }
}

struct OnlyBookMapSeed<'a> {
    only: &'a str,
}

impl<'de> DeserializeSeed<'de> for OnlyBookMapSeed<'_> {
    type Value = BTreeMap<String, BookLog>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(OnlyBookMapVisitor { only: self.only })
    }
}

struct OnlyBookMapVisitor<'a> {
    only: &'a str,
}

impl<'de> Visitor<'de> for OnlyBookMapVisitor<'_> {
    type Value = BTreeMap<String, BookLog>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a map of book reading logs")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut found = BTreeMap::new();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if key == self.only {
                let book: BookLog = map.next_value()?;
                found.insert(key.into_owned(), book);
            } else {
                let _: IgnoredAny = map.next_value()?;
            }
        }
        Ok(found)
    }
}

/// ある日時を、ローカルの日付にする。読めなければ None。手で付けた『読了』の日付に使う
pub fn local_day_of<Tz: chrono::TimeZone>(at: &str, zone: &Tz) -> Option<String> {
    use chrono::{DateTime, Datelike};
    let at = DateTime::parse_from_rfc3339(at).ok()?;
    let date = at.with_timezone(zone).date_naive();
    let day = format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day());
    is_day(&day).then_some(day)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    /// 端末 (`sources` を端末の名前で並べた番号)
    Device(usize),
    Manual,
}

struct Candidate {
    ms: i64,
    origin: Origin,
    finish: Finish,
}

/// 端末の記録と、手で付けた『読了』を、本ごとに足し合わせる。`only` があれば、その指紋の本だけ。
/// 端末の記録は 1 台ずつ [`Merger::add`] で渡し、渡したものは持たない。持つのは足した結果と、読み終えた
/// 日の候補だけ。ほかの端末の記録の、読み終えた日時 (`at`) が今 + 24 時間より後 (`limit`) のものは、
/// 足す前に外す (先すぎる日時は、同期の合わせ方では無いものとして扱う。`reading_marks::Limit`)。
/// この端末の記録 ([`Merger::add_local`]・手で付けた『読了』) の先すぎる日時は、外さず、今の日時に
/// 直して足す (利用者の記録を消さない)。日ごとの時間 (`days`) は日付で数えるので、この規則は
/// 当てない
pub struct Merger<'a> {
    only: Option<&'a str>,
    limit: &'a Limit,
    devices: usize,
    totals: BTreeMap<String, Totals>,
    candidates: HashMap<String, Vec<Candidate>>,
}

impl<'a> Merger<'a> {
    pub fn new(only: Option<&'a str>, limit: &'a Limit) -> Self {
        Self {
            only,
            limit,
            devices: 0,
            totals: BTreeMap::new(),
            candidates: HashMap::new(),
        }
    }

    /// この端末の記録を足す。まず元の日時で同日の最古 1 件へ整理し (Reader の保存時と同じ順)、
    /// そのうえで読み終えた日時が先すぎるものは外さず今の日時に直して足す
    pub fn add_local(&mut self, mut log: LogFile) {
        for book in log.books.values_mut() {
            let mut per_device: Vec<(i64, Finish)> = std::mem::take(&mut book.finishes)
                .into_iter()
                .filter(|finish| is_day(&finish.day))
                .filter_map(|finish| parse_iso(&finish.at).map(|ms| (ms, finish)))
                .collect();
            per_device.sort_by(|(a_ms, a), (b_ms, b)| (a_ms, &a.at).cmp(&(b_ms, &b.at)));
            let mut seen_days = HashSet::new();
            for (_, mut finish) in per_device {
                if !seen_days.insert(finish.day.clone()) {
                    continue;
                }
                self.limit.clamp(&mut finish.at);
                book.finishes.push(finish);
            }
        }
        self.add(log);
    }

    /// ほかの端末の 1 台の記録を足す。端末は名前の順に渡す (同じ日時のとき、並べる順を決める。入力の
    /// 並びに依らないのは、日時・読み終えた日・時間の合計。本の題名は、先に渡した端末のもの)
    pub fn add(&mut self, log: LogFile) {
        let index = self.devices;
        self.devices += 1;
        for (fingerprint, book) in log.books {
            if self.only.is_some_and(|only| only != fingerprint) {
                continue;
            }
            let entry = self.totals.entry(fingerprint.clone()).or_default();
            if entry.title.is_empty() {
                entry.title = book.title;
            }
            for (day, log) in book.days {
                let total = entry.days.entry(day).or_default();
                total.seconds += log.seconds;
                total.chars += log.chars;
                entry.seconds += log.seconds;
                entry.chars += log.chars;
            }
            let mut per_device: Vec<(i64, Finish)> = book
                .finishes
                .into_iter()
                .filter(|finish| is_day(&finish.day) && !self.limit.is_future(&finish.at))
                .filter_map(|finish| parse_iso(&finish.at).map(|ms| (ms, finish)))
                .collect();
            // 端末ごとの同日重複は Reader の整理と同じく最も古い 1 件だけを残してから
            // 端末間の 24 時間ルールを当てる
            per_device.sort_by(|(a_ms, a), (b_ms, b)| (a_ms, &a.at).cmp(&(b_ms, &b.at)));
            let mut seen_days = HashSet::new();
            for (ms, finish) in per_device {
                if !seen_days.insert(finish.day.clone()) {
                    continue;
                }
                self.candidates
                    .entry(fingerprint.clone())
                    .or_default()
                    .push(Candidate {
                        ms,
                        origin: Origin::Device(index),
                        finish,
                    });
            }
        }
    }

    /// 手で付けた『読了』を足して、本ごとの足し合わせた記録にする
    pub fn finish(mut self, manual: &[Manual]) -> BTreeMap<String, Totals> {
        for mark in manual {
            if self.only.is_some_and(|only| only != mark.fingerprint) || !is_day(&mark.day) {
                continue;
            }
            // 手で付けた『読了』はこの端末のもの。日時が先すぎれば、外さず、今に直す
            let mut at = mark.at.clone();
            self.limit.clamp(&mut at);
            let Some(ms) = parse_iso(&at) else {
                continue;
            };
            let entry = self.totals.entry(mark.fingerprint.clone()).or_default();
            if entry.title.is_empty() {
                entry.title.clone_from(&mark.title);
            }
            self.candidates
                .entry(mark.fingerprint.clone())
                .or_default()
                .push(Candidate {
                    ms,
                    origin: Origin::Manual,
                    finish: Finish {
                        at,
                        day: mark.day.clone(),
                    },
                });
        }
        for (fingerprint, mut list) in self.candidates {
            // 日時の古い順。同じ日時なら、端末の記録が手で付けたものより先
            list.sort_by(|a, b| {
                (a.ms, a.origin == Origin::Manual, a.origin).cmp(&(
                    b.ms,
                    b.origin == Origin::Manual,
                    b.origin,
                ))
            });
            let mut kept: Vec<&Candidate> = Vec::new();
            for candidate in &list {
                let same_day = kept.iter().any(|k| k.finish.day == candidate.finish.day);
                let same_read = kept
                    .iter()
                    .any(|k| k.origin != candidate.origin && candidate.ms - k.ms < WINDOW_MS);
                if !same_day && !same_read {
                    kept.push(candidate);
                }
            }
            if let Some(entry) = self.totals.get_mut(&fingerprint) {
                entry.finishes = kept.iter().map(|k| k.finish.clone()).collect();
            }
        }
        self.totals
    }
}

/// [`Merger`] に、`sources` を端末の名前の順に足して (テストと見本用)、手で付けた『読了』を足した結果
#[cfg(test)]
pub fn merge_at(
    sources: &[Source],
    manual: &[Manual],
    only: Option<&str>,
    limit: &Limit,
) -> BTreeMap<String, Totals> {
    let mut ordered: Vec<&Source> = sources.iter().collect();
    ordered.sort_by(|a, b| a.device.cmp(&b.device));
    let mut merger = Merger::new(only, limit);
    for source in ordered {
        // 端末の名前が `local` のものが、この端末の記録 (queries::merged_reading と同じ)
        if source.device == "local" {
            merger.add_local(source.log.clone());
        } else {
            merger.add(source.log.clone());
        }
    }
    merger.finish(manual)
}

/// [`merge_at`] を、今の時刻の限度で行う (テスト用)
#[cfg(test)]
pub fn merge(
    sources: &[Source],
    manual: &[Manual],
    only: Option<&str>,
) -> BTreeMap<String, Totals> {
    merge_at(sources, manual, only, &Limit::now())
}

/// 統計に並べる、読み終えた 1 回
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinishRow {
    pub fingerprint: String,
    pub title: String,
    pub at: String,
    pub day: String,
}

/// 1 日の合計
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DayTotal {
    pub seconds: u64,
    pub chars: u64,
}

/// 統計の元。足し合わせた記録から、日ごとの合計と、読み終えた回の一覧を作ったもの
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// 日付 → その日に読んだ量 (全部の本)
    pub days: BTreeMap<String, DayTotal>,
    /// 読み終えた回。日付、日時、題名の順
    pub finishes: Vec<FinishRow>,
}

pub fn summarize(totals: &BTreeMap<String, Totals>) -> Summary {
    let mut summary = Summary::default();
    for (fingerprint, book) in totals {
        for (day, log) in &book.days {
            let total = summary.days.entry(day.clone()).or_default();
            total.seconds += log.seconds;
            total.chars += log.chars;
        }
        for finish in &book.finishes {
            summary.finishes.push(FinishRow {
                fingerprint: fingerprint.clone(),
                title: book.title.clone(),
                at: finish.at.clone(),
                day: finish.day.clone(),
            });
        }
    }
    summary.finishes.sort_by(|a, b| {
        (&a.day, &a.at, &a.title, &a.fingerprint).cmp(&(&b.day, &b.at, &b.title, &b.fingerprint))
    });
    summary
}

/// 年ごと、月ごとの、読み終えた冊数と読んだ時間
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Period {
    pub finished: u32,
    pub seconds: u64,
    pub chars: u64,
}

impl Summary {
    /// 記録のある年。新しい年から
    pub fn years(&self) -> Vec<(i32, Period)> {
        let mut years: BTreeMap<i32, Period> = BTreeMap::new();
        for (day, total) in &self.days {
            if let Some((year, _, _)) = split_day(day) {
                let period = years.entry(year).or_default();
                period.seconds += total.seconds;
                period.chars += total.chars;
            }
        }
        for finish in &self.finishes {
            if let Some((year, _, _)) = split_day(&finish.day) {
                years.entry(year).or_default().finished += 1;
            }
        }
        years.into_iter().rev().collect()
    }

    /// その年の 12 か月 (1 月から)
    pub fn months(&self, year: i32) -> [Period; 12] {
        let mut months = [Period::default(); 12];
        let prefix = format!("{year:04}-");
        for (day, total) in self.days.range(prefix.clone()..) {
            if !day.starts_with(&prefix) {
                break;
            }
            if let Some((_, month, _)) = split_day(day) {
                let period = &mut months[month as usize - 1];
                period.seconds += total.seconds;
                period.chars += total.chars;
            }
        }
        for finish in &self.finishes {
            if let Some((y, month, _)) = split_day(&finish.day) {
                if y == year {
                    months[month as usize - 1].finished += 1;
                }
            }
        }
        months
    }

    /// その月の、読んだ日と量 (日付の順)
    pub fn days_in(&self, year: i32, month: u32) -> Vec<(u32, DayTotal)> {
        let prefix = format!("{year:04}-{month:02}-");
        self.days
            .range(prefix.clone()..)
            .take_while(|(day, _)| day.starts_with(&prefix))
            .filter_map(|(day, total)| Some((split_day(day)?.2, *total)))
            .collect()
    }

    /// その月に読み終えた回 (日付の順)
    pub fn finished_in(&self, year: i32, month: u32) -> Vec<&FinishRow> {
        let prefix = format!("{year:04}-{month:02}-");
        self.finishes
            .iter()
            .filter(|finish| finish.day.starts_with(&prefix))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const FP1: &str = "v1:6:da01564fe7117561";
    const FP2: &str = "v1:0:a8c7f832281a39c5";

    fn finish(at: &str, day: &str) -> Finish {
        Finish {
            at: at.into(),
            day: day.into(),
        }
    }

    fn source(device: &str, fingerprint: &str, book: BookLog) -> Source {
        Source {
            device: device.into(),
            log: LogFile {
                version: 1,
                books: BTreeMap::from([(fingerprint.to_string(), book)]),
            },
        }
    }

    fn days(entries: &[(&str, u64, u64)]) -> BTreeMap<String, DayLog> {
        entries
            .iter()
            .map(|(day, seconds, chars)| {
                (
                    (*day).to_string(),
                    DayLog {
                        seconds: *seconds,
                        chars: *chars,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn days_are_calendar_dates() {
        assert!(is_day("2024-02-29") && !is_day("2023-02-29") && !is_day("1969-12-31"));
        assert_eq!(split_day("2026-03-04"), Some((2026, 3, 4)));
        assert_eq!(split_day("2026-3-4"), None);
    }

    #[test]
    fn the_hand_set_finish_takes_the_day_in_the_local_time_zone() {
        use chrono::FixedOffset;
        let tokyo = FixedOffset::east_opt(9 * 3600).unwrap();
        // UTC では 3 月 1 日の夜でも、東京では 3 月 2 日
        assert_eq!(
            local_day_of("2026-03-01T20:00:00.000Z", &tokyo).as_deref(),
            Some("2026-03-02")
        );
        assert_eq!(local_day_of("yesterday", &tokyo), None);
    }

    #[test]
    fn a_file_is_read_cleaned_and_a_newer_one_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        assert!(load(&file).books.is_empty());
        fs::write(
            &file,
            serde_json::json!({
                "version": 1,
                "books": {
                    FP1: {
                        "title": "猫",
                        "finishes": [
                            { "at": "2026-02-01T00:00:00.000Z", "day": "2026-02-01" },
                            { "at": "2026-02-01T00:00:00.000Z", "day": "nope" },
                            { "at": "yesterday", "day": "2026-02-01" }
                        ],
                        "days": {
                            "2026-02-01": { "seconds": 99999999, "chars": 5 },
                            "x": { "seconds": 1 }
                        }
                    },
                    "not a fingerprint": { "title": "x" }
                }
            })
            .to_string(),
        )
        .unwrap();
        let loaded = load(&file);
        assert_eq!(loaded.books.len(), 1);
        let book = &loaded.books[FP1];
        assert_eq!(book.finishes.len(), 1);
        assert_eq!(book.days.len(), 1);
        assert_eq!(book.days["2026-02-01"].seconds, MAX_DAY_SECONDS);

        fs::write(&file, "{ broken").unwrap();
        assert!(load(&file).books.is_empty());
        fs::write(&file, r#"{"version":99,"books":{}}"#).unwrap();
        assert!(load(&file).books.is_empty());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            r#"{"version":99,"books":{}}"#
        );
    }

    #[test]
    fn load_book_reads_only_the_requested_book_and_respects_version() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        fs::write(
            &file,
            serde_json::json!({
                "version": 1,
                "books": {
                    FP1: {
                        "title": "猫",
                        "finishes": [{ "at": "2026-02-01T00:00:00.000Z", "day": "2026-02-01" }],
                        "days": { "2026-02-01": { "seconds": 120, "chars": 500 } }
                    },
                    FP2: {
                        "title": "犬",
                        "days": { "2026-02-02": { "seconds": 300, "chars": 900 } }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let one = load_book(&file, FP2);
        assert_eq!(one.books.len(), 1);
        assert_eq!(one.books[FP2].title, "犬");
        assert_eq!(one.books[FP2].days["2026-02-02"].seconds, 300);
        assert!(load_book(&file, "not a fingerprint").books.is_empty());
        assert!(load_book(&file, "v1:9:0000000000000000").books.is_empty());

        // 新しい版のファイルは 1 冊だけ読む経路でも使わない
        fs::write(&file, r#"{"version":99,"books":"a new shape"}"#).unwrap();
        assert!(load_book(&file, FP1).books.is_empty());
        // 壊れたファイルも空
        fs::write(&file, "{ broken").unwrap();
        assert!(load_book(&file, FP1).books.is_empty());
    }

    #[test]
    fn time_from_two_devices_is_added_once_each() {
        let a = source(
            "a",
            FP1,
            BookLog {
                days: days(&[("2026-03-01", 600, 100)]),
                ..BookLog::default()
            },
        );
        let b = source(
            "b",
            FP1,
            BookLog {
                days: days(&[("2026-03-01", 60, 10), ("2026-03-02", 5, 0)]),
                ..BookLog::default()
            },
        );
        let merged = merge(&[a.clone(), b.clone()], &[], None);
        assert_eq!(merged[FP1].seconds, 665);
        assert_eq!(merged[FP1].chars, 110);
        assert_eq!(merged[FP1].days["2026-03-01"].seconds, 660);
        // 同じ端末の記録を 2 度渡しても二重にはならない、とは限らない (呼ぶ側が端末ごとに 1 つ渡す)
        assert_eq!(merge(&[a], &[], None)[FP1].seconds, 600);
        // 1 冊だけ
        assert_eq!(merge(&[b], &[], Some(FP2)).len(), 0);
    }

    #[test]
    fn a_hand_set_finish_counts_once_and_only_without_a_reader_finish_near_it() {
        let a = source(
            "a",
            FP1,
            BookLog {
                title: "猫".into(),
                finishes: vec![finish("2026-03-01T10:00:00.000Z", "2026-03-01")],
                ..BookLog::default()
            },
        );
        let manual = |fp: &str, at: &str, day: &str| Manual {
            fingerprint: fp.into(),
            title: "手で".into(),
            at: at.into(),
            day: day.into(),
        };
        let merged = merge(
            &[a],
            &[
                manual(FP1, "2026-03-01T12:00:00.000Z", "2026-03-01"),
                manual(FP2, "2026-03-04T12:00:00.000Z", "2026-03-04"),
            ],
            None,
        );
        assert_eq!(merged[FP1].finishes.len(), 1);
        assert_eq!(merged[FP1].title, "猫");
        assert_eq!(
            merged[FP2].finishes,
            vec![finish("2026-03-04T12:00:00.000Z", "2026-03-04")]
        );
        assert_eq!(merged[FP2].title, "手で");
    }

    #[test]
    fn the_summary_counts_by_year_and_month_and_lists_what_was_finished() {
        let a = source(
            "a",
            FP1,
            BookLog {
                title: "猫".into(),
                finishes: vec![
                    finish("2025-12-31T10:00:00.000Z", "2025-12-31"),
                    finish("2026-03-01T10:00:00.000Z", "2026-03-01"),
                    finish("2026-03-20T10:00:00.000Z", "2026-03-20"),
                ],
                days: days(&[
                    ("2025-12-31", 600, 0),
                    ("2026-03-01", 1800, 9000),
                    ("2026-03-02", 60, 0),
                ]),
            },
        );
        let b = source(
            "b",
            FP2,
            BookLog {
                title: "犬".into(),
                finishes: vec![finish("2026-04-02T10:00:00.000Z", "2026-04-02")],
                days: days(&[("2026-03-01", 100, 0)]),
            },
        );
        let summary = summarize(&merge(&[a, b], &[], None));
        let years = summary.years();
        assert_eq!(
            years.iter().map(|(y, _)| *y).collect::<Vec<_>>(),
            vec![2026, 2025]
        );
        assert_eq!(
            years[0].1,
            Period {
                finished: 3,
                seconds: 1960,
                chars: 9000
            }
        );
        assert_eq!(
            years[1].1,
            Period {
                finished: 1,
                seconds: 600,
                chars: 0
            }
        );
        let months = summary.months(2026);
        assert_eq!(
            months[2],
            Period {
                finished: 2,
                seconds: 1960,
                chars: 9000
            }
        );
        assert_eq!(months[3].finished, 1);
        assert_eq!(months[0], Period::default());
        assert_eq!(
            summary.days_in(2026, 3),
            vec![
                (
                    1,
                    DayTotal {
                        seconds: 1900,
                        chars: 9000
                    }
                ),
                (
                    2,
                    DayTotal {
                        seconds: 60,
                        chars: 0
                    }
                ),
            ]
        );
        let finished: Vec<(&str, &str)> = summary
            .finished_in(2026, 3)
            .iter()
            .map(|f| (f.day.as_str(), f.title.as_str()))
            .collect();
        assert_eq!(finished, vec![("2026-03-01", "猫"), ("2026-03-20", "猫")]);
        assert!(summary.finished_in(2024, 1).is_empty());
        assert_eq!(Summary::default().years(), vec![]);
    }

    #[test]
    fn local_same_day_finishes_pick_the_earliest_original_time_before_clamping_future() {
        // now = 2026-03-02T00:00:00Z (limit = 2026-03-03T00:00:00Z)
        let limit = Limit::from_now_text("2026-03-02T00:00:00.000Z").unwrap();
        // 端末 A: 3/1 12:00
        let remote = source(
            "a",
            FP1,
            BookLog {
                title: "猫".into(),
                finishes: vec![finish("2026-03-01T12:00:00.000Z", "2026-03-01")],
                ..BookLog::default()
            },
        );
        // ローカル端末の旧版ログ: 3/2 に通常の 13:00 と時計が進んでいたときの未来日時 3/5 00:00 が混在
        // Reader の保存時整理と同じく元の日時で 3/2 13:00 が選ばれるため、A (3/1 12:00) から 25 時間後となり
        // 保存前後で変わらず 3/2 の読了が残る
        let local_before_save = source(
            "local",
            FP1,
            BookLog {
                title: "猫".into(),
                finishes: vec![
                    finish("2026-03-02T13:00:00.000Z", "2026-03-02"),
                    finish("2026-03-05T00:00:00.000Z", "2026-03-02"),
                ],
                ..BookLog::default()
            },
        );
        let local_after_save = source(
            "local",
            FP1,
            BookLog {
                title: "猫".into(),
                finishes: vec![finish("2026-03-02T13:00:00.000Z", "2026-03-02")],
                ..BookLog::default()
            },
        );
        let before = merge_at(&[remote.clone(), local_before_save], &[], None, &limit);
        let after = merge_at(&[remote, local_after_save], &[], None, &limit);
        assert_eq!(before[FP1].finishes, after[FP1].finishes);
        assert_eq!(
            before[FP1].finishes,
            vec![
                finish("2026-03-01T12:00:00.000Z", "2026-03-01"),
                finish("2026-03-02T13:00:00.000Z", "2026-03-02"),
            ]
        );
    }
}

/// 大きな記録での時間の測定 (手で動かす)。`HAYATE_SYNTH_DIR` に合成の記録のフォルダ
/// (`reading-log.json` と `devices/<端末>/reader/reading-log.json`。work/reading-log/tools/synth.mjs が作る) を渡し、
/// `cargo test --release measure_a_large_log -- --ignored --nocapture`。読み込み・足し合わせ・集計の時間を出す。
#[cfg(test)]
mod measurement {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore = "手で測る"]
    fn measure_a_large_log() {
        let Some(dir) = std::env::var_os("HAYATE_SYNTH_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let median = |mut values: Vec<f64>| {
            values.sort_by(|a, b| a.partial_cmp(b).unwrap());
            values[values.len() / 2]
        };
        let (mut load_ms, mut merge_ms, mut summarize_ms, mut views_ms) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut books = 0;
        let mut finishes = 0;
        for _ in 0..21 {
            let start = Instant::now();
            let mut sources = vec![Source {
                device: "local".into(),
                log: load(&dir.join(FILE_NAME)),
            }];
            for device in ["0123456789abcdef", "fedcba9876543210"] {
                sources.push(Source {
                    device: device.into(),
                    log: load(
                        &dir.join("devices")
                            .join(device)
                            .join("reader")
                            .join(FILE_NAME),
                    ),
                });
            }
            load_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            let start = Instant::now();
            let merged = merge(&sources, &[], None);
            merge_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            let start = Instant::now();
            let summary = summarize(&merged);
            summarize_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            // 画面に出すもの: 年の一覧、最新の年の月ごと、最新の月の日と読み終えた本
            let start = Instant::now();
            let years = summary.years();
            let (year, _) = years[0];
            let months = summary.months(year);
            let month = (1..=12u32)
                .rev()
                .find(|m| months[*m as usize - 1].finished > 0)
                .unwrap_or(1);
            let _ = (
                summary.days_in(year, month),
                summary.finished_in(year, month),
            );
            views_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            books = merged.len();
            finishes = summary.finishes.len();
        }
        println!(
            "MEASURE books={books} finishes={finishes} load_first_ms={:.3} load_median_ms={:.3} merge_median_ms={:.3} summarize_median_ms={:.3} views_median_ms={:.3}",
            load_ms[0],
            median(load_ms[1..].to_vec()),
            median(merge_ms[1..].to_vec()),
            median(summarize_ms[1..].to_vec()),
            median(views_ms[1..].to_vec()),
        );
    }
}

#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{array, number, read, string, vectors};

    fn day_log(value: &serde_json::Value) -> DayLog {
        DayLog {
            seconds: value["seconds"].as_u64().unwrap_or(0),
            chars: value["chars"].as_u64().unwrap_or(0),
        }
    }

    /// `devices` の見本の 1 端末を、読み込んだ形にする
    fn source_of(device: &serde_json::Value) -> Source {
        let mut log = LogFile {
            version: 1,
            books: BTreeMap::new(),
        };
        for (fingerprint, book) in device["books"].as_object().unwrap() {
            let mut entry = BookLog::default();
            if let Some(days) = book["days"].as_object() {
                for (day, value) in days {
                    entry.days.insert(day.clone(), day_log(value));
                }
            }
            if let Some(finishes) = book["finishes"].as_array() {
                for value in finishes {
                    entry.finishes.push(Finish {
                        at: string(&value["at"], "at").into(),
                        day: string(&value["day"], "day").into(),
                    });
                }
            }
            log.books.insert(fingerprint.clone(), entry);
        }
        Source {
            device: string(&device["device"], "device").into(),
            log: clean(log),
        }
    }

    #[test]
    fn the_sample_is_read_and_gives_the_values_this_app_uses() {
        let file: LogFile = read("reading-log.json");
        let file = clean(file);
        let book = &file.books["v1:6:da01564fe7117561"];
        assert_eq!(book.title, "吾輩は猫である");
        assert_eq!(
            book.finishes,
            vec![
                Finish {
                    at: "2026-01-02T03:04:05.678Z".into(),
                    day: "2026-01-02".into()
                },
                Finish {
                    at: "2026-03-01T14:59:59.000Z".into(),
                    day: "2026-03-01".into()
                },
            ]
        );
        assert_eq!(
            book.days["2026-01-01"],
            DayLog {
                seconds: 1800,
                chars: 24000
            }
        );
        assert_eq!(
            book.days["2026-01-02"],
            DayLog {
                seconds: 600,
                chars: 0
            }
        );
    }

    #[test]
    fn names_limits_and_the_version_are_the_shared_ones() {
        let c = vectors("constants");
        assert_eq!(FILE_NAME, string(&c["files"]["readingLog"], "readingLog"));
        assert_eq!(
            MAX_FILE_BYTES,
            number(&c["limits"]["readingLogFileBytes"], "bytes")
        );
        assert_eq!(
            MAX_DAY_SECONDS,
            number(&c["limits"]["readingLogDaySeconds"], "daySeconds")
        );
        assert_eq!(
            MAX_FINISHES as u64,
            number(&c["limits"]["readingLogFinishes"], "finishes")
        );
        assert_eq!(
            u64::from(READER_FORMAT_VERSION),
            number(&c["formatVersions"]["readingLog"], "readingLog")
        );
        assert_eq!(
            string(&c["syncFolder"]["readingLog"], "readingLog"),
            FILE_NAME
        );
    }

    #[test]
    fn day_keys_follow_the_shared_vectors() {
        let v = vectors("reading-log");
        for day in array(&v["days"]["valid"], "valid") {
            assert!(is_day(string(day, "day")), "{day}");
        }
        for day in array(&v["days"]["invalid"], "invalid") {
            assert!(!is_day(string(day, "day")), "{day}");
        }
    }

    #[test]
    fn merging_follows_the_shared_vectors_in_every_order() {
        let v = vectors("reading-log");
        assert_eq!(
            WINDOW_MS,
            number(&v["windowHours"], "windowHours") as i64 * 3_600_000
        );
        for case in array(&v["merge"], "merge") {
            let name = string(&case["name"], "name");
            let sources: Vec<Source> = array(&case["devices"], "devices")
                .iter()
                .map(source_of)
                .collect();
            let manual: Vec<Manual> = array(&case["manual"], "manual")
                .iter()
                .map(|m| Manual {
                    fingerprint: string(&m["fingerprint"], "fingerprint").into(),
                    title: String::new(),
                    at: string(&m["at"], "at").into(),
                    day: string(&m["day"], "day").into(),
                })
                .collect();
            let orders = crate::shared_format::orders(sources.len(), case["anyOrder"] == true);
            let limit = Limit::from_now_text(string(&v["now"], "now")).unwrap();
            for order in orders {
                let ordered: Vec<Source> = order.iter().map(|&i| sources[i].clone()).collect();
                let merged = merge_at(&ordered, &manual, None, &limit);
                let expect = case["expect"].as_object().unwrap();
                let with_content: Vec<&String> = merged.keys().collect();
                assert_eq!(
                    with_content.len(),
                    expect.len(),
                    "{name}: 本の数 (順 {order:?})"
                );
                for (fingerprint, want) in expect {
                    let got = merged
                        .get(fingerprint)
                        .unwrap_or_else(|| panic!("{name}: {fingerprint} がありません"));
                    assert_eq!(
                        got.seconds,
                        number(&want["seconds"], "seconds"),
                        "{name}: seconds (順 {order:?})"
                    );
                    assert_eq!(
                        got.chars,
                        number(&want["chars"], "chars"),
                        "{name}: chars (順 {order:?})"
                    );
                    let want_days: BTreeMap<String, DayLog> = want["days"]
                        .as_object()
                        .unwrap()
                        .iter()
                        .map(|(day, value)| (day.clone(), day_log(value)))
                        .collect();
                    assert_eq!(got.days, want_days, "{name}: days (順 {order:?})");
                    let want_finishes: Vec<Finish> = array(&want["finishes"], "finishes")
                        .iter()
                        .map(|f| Finish {
                            at: string(&f["at"], "at").into(),
                            day: string(&f["day"], "day").into(),
                        })
                        .collect();
                    assert_eq!(
                        got.finishes, want_finishes,
                        "{name}: finishes (順 {order:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn a_file_from_a_newer_version_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let body = crate::shared_format::newer_file("readingLog");
        std::fs::write(&file, &body).unwrap();
        assert!(load(&file).books.is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), body);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
