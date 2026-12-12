//! 本の一覧を、シリーズごとのまとまりに分ける。
//!
//! 1冊を見ただけでは決められないので、ここは一覧全体を見る。タイトルから推測した
//! シリーズ ([`super::title`]) は、同じ名前の本が2冊以上あるときだけ採用する
//! (「Windows 10」のような1冊だけの本をシリーズにしない)。巻数の無い本は、同じ名前の
//! シリーズがあればそこに寄せる。小説と漫画 ([`super::format`]) は分ける。

use std::collections::HashMap;

use crate::limits::MAX_TITLE_CHARS;

use super::format::{format_of, Format};
use super::normalize::normalize_key;
use super::title::{
    parse_title, series_name, split_trailing_bracket, trim_separators, PAIRED_SEPARATORS,
};

/// まとめる対象の本
pub struct BookInput {
    pub id: i64,
    pub title: String,
    /// metadata.opf のシリーズ
    pub series: String,
    pub series_index: Option<f64>,
}

/// 本が属するまとまり。シリーズに属さない本は key が空
#[derive(Clone, Debug, PartialEq)]
pub struct Assignment {
    /// まとまりを見分けるキー。形式と正規化したシリーズ名から作る
    pub key: String,
    /// 表示するシリーズ名
    pub name: String,
    pub index: Option<f64>,
}

impl Assignment {
    fn none() -> Self {
        Assignment {
            key: String::new(),
            name: String::new(),
            index: None,
        }
    }
}

/// 本ごとの手がかり
struct Clue {
    format: Format,
    /// metadata.opf のシリーズか、タイトルから推測したシリーズ
    series: Option<SeriesClue>,
    /// 自分のシリーズがまとまらないときに入れる先の候補 (正規化したキー)。
    /// 巻数の無い本はタイトル、「名前～副題～ 4」のような本は副題を除いた名前
    fallbacks: Vec<String>,
}

struct SeriesClue {
    name: String,
    key: String,
    index: Option<f64>,
    /// 「下」「後編」
    last_part: bool,
    /// metadata.opf で指定されている
    explicit: bool,
}

/// 本をシリーズごとのまとまりに分ける。戻り値は books と同じ順。
///
/// - metadata.opf にシリーズがあればそれを使い、1冊でもシリーズにする
/// - 無ければタイトルから推測したシリーズを、同じ名前の本が2冊以上あるときだけ使う
///   (「Windows 10」のような1冊だけの本をシリーズにしない)
/// - 巻数の無い本 (「はやて図書室 (はやてコミックス)」) は、同じ名前のシリーズがあれば加える
/// - 小説と漫画は別のまとまりにする。形式のわからない本は、漫画があれば漫画に、
///   無ければ小説に加える
pub fn assign_groups(books: &[BookInput]) -> Vec<Assignment> {
    let clues: Vec<Clue> = books.iter().map(clue_for).collect();

    let mut series_counts: HashMap<&str, usize> = HashMap::new();
    for clue in &clues {
        if let Some(series) = &clue.series {
            *series_counts.entry(series.key.as_str()).or_default() += 1;
        }
    }

    // 各本をどのキーに入れるか決める。(キー, 巻数のある本か)
    let mut chosen: Vec<Option<(&str, bool)>> = clues
        .iter()
        .map(|clue| {
            let fallback = clue
                .fallbacks
                .iter()
                .map(String::as_str)
                .find(|key| series_counts.contains_key(key));
            match &clue.series {
                // 巻数の無い本は、同じ名前のシリーズがあれば加える
                None => fallback.map(|key| (key, false)),
                Some(_) => None,
            }
        })
        .collect();
    // 巻数の無い本も数に入れる (「はやてない」と「はやてない II」で2冊)。
    // `chosen` のキーはすべて `series_counts` にすでにあるので、複製せずそのまま足す
    for (key, _) in chosen.iter().flatten() {
        if let Some(count) = series_counts.get_mut(*key) {
            *count += 1;
        }
    }
    for (clue, choice) in clues.iter().zip(chosen.iter_mut()) {
        let Some(series) = &clue.series else {
            continue;
        };
        let own = series.key.as_str();
        *choice = if series.explicit || series_counts[own] >= 2 {
            Some((own, true))
        } else {
            clue.fallbacks
                .iter()
                .map(String::as_str)
                .find(|key| *key != own && series_counts.contains_key(key))
                .map(|key| (key, true))
        };
    }

    // キーごとに、どの形式の本があるか
    let mut formats: HashMap<&str, (bool, bool)> = HashMap::new();
    for (clue, choice) in clues.iter().zip(&chosen) {
        if let Some((key, _)) = choice {
            let entry = formats.entry(key).or_default();
            entry.0 |= clue.format == Format::Comic;
            entry.1 |= clue.format == Format::Novel;
        }
    }

    struct Member {
        book: usize,
        numbered: bool,
    }
    let mut groups: HashMap<(&str, Format), Vec<Member>> = HashMap::new();
    for (i, (clue, choice)) in clues.iter().zip(&chosen).enumerate() {
        let Some((key, numbered)) = choice else {
            continue;
        };
        let format = match (clue.format, formats[key]) {
            (Format::Unknown, (true, _)) => Format::Comic,
            (Format::Unknown, (false, true)) => Format::Novel,
            (format, _) => format,
        };
        groups.entry((key, format)).or_default().push(Member {
            book: i,
            numbered: *numbered,
        });
    }

    let mut assignments = vec![Assignment::none(); books.len()];
    for ((key, format), members) in groups {
        let explicit = members
            .iter()
            .any(|m| clues[m.book].series.as_ref().is_some_and(|s| s.explicit));
        let numbered = members.iter().filter(|m| m.numbered).count();
        if !explicit && (numbered == 0 || members.len() < 2) {
            continue;
        }

        let name = display_name(members.iter().map(|m| m.book), &clues, key);
        let group_key = format!("{}:{key}", format.tag());
        let index_of = |m: &Member| {
            clues[m.book]
                .series
                .as_ref()
                .filter(|_| m.numbered)
                .and_then(|s| s.index)
        };
        // 巻数の無い本は、1巻が無ければ1巻とみなす (最初の巻だけ巻数を付けずに出ることが多い)
        let unnumbered = members.len() - numbered;
        let has_first = members.iter().filter_map(index_of).any(|n| n <= 1.0);
        let unnumbered_index = (unnumbered == 1 && !has_first).then_some(1.0);
        // 「上」「下」だけのときは、下を2巻目にする
        let has_second = members.iter().filter_map(index_of).any(|n| n == 2.0);
        let is_last_part =
            |m: &Member| m.numbered && clues[m.book].series.as_ref().is_some_and(|s| s.last_part);
        for member in &members {
            assignments[member.book] = Assignment {
                key: group_key.clone(),
                name: name.clone(),
                index: if is_last_part(member) && !has_second {
                    Some(2.0)
                } else if member.numbered {
                    index_of(member)
                } else {
                    unnumbered_index
                },
            };
        }
    }
    assignments
}

/// `text` の先頭 `max` 文字
fn first_chars(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

fn clue_for(book: &BookInput) -> Clue {
    // 題名の長さに上限が無いと、括弧を 1 つずつ外すたびに残りを正規化してためる形と、空白の
    // 区切りごとに全体を走る形が、長さの 2 乗でメモリと時間を使う。走査は同じ上限で切り詰める
    // が、上限を決める前に DB へ入った行にも効くよう、ここでも切る
    let title = first_chars(&book.title, MAX_TITLE_CHARS);
    let format = format_of(title);
    let series = if !book.series.trim().is_empty() {
        let name = first_chars(book.series.trim(), MAX_TITLE_CHARS).to_string();
        Some(SeriesClue {
            key: normalize_key(&name),
            name,
            index: book.series_index,
            last_part: false,
            explicit: true,
        })
    } else {
        parse_title(title).map(|parsed| SeriesClue {
            key: normalize_key(&parsed.name),
            name: parsed.name,
            index: Some(parsed.number),
            last_part: parsed.last_part,
            explicit: false,
        })
    };

    let mut fallbacks = Vec::new();
    match &series {
        Some(series) => {
            // 「名前～副題～」の副題を除いた名前
            if let Some(base) = without_trailing_subtitle(&series.name) {
                fallbacks.push(normalize_key(base));
            }
        }
        None => {
            // 巻数の無い本は、末尾の括弧を1つずつ外したタイトル
            let mut rest = title.trim();
            loop {
                if let Some(name) = series_name(rest) {
                    fallbacks.push(normalize_key(&name));
                }
                match split_trailing_bracket(rest) {
                    Some((before, _)) => rest = before.trim_end(),
                    None => break,
                }
            }
        }
    }
    Clue {
        format,
        series,
        fallbacks,
    }
}

/// 「名前～副題～」から「名前」を取り出す
fn without_trailing_subtitle(name: &str) -> Option<&str> {
    let last = name.chars().next_back()?;
    let family = PAIRED_SEPARATORS[0];
    if !family.contains(&last) {
        return None;
    }
    let body = &name[..name.len() - last.len_utf8()];
    let open = body.rfind(|c: char| family.contains(&c))?;
    let base = trim_separators(&body[..open]);
    base.chars().any(char::is_alphanumeric).then_some(base)
}

/// まとまりの表示名。metadata.opf のシリーズがあればそれを、無ければ
/// 同じキーのタイトルから推測した名前のうち、いちばん多い書き方を使う
fn display_name(members: impl IntoIterator<Item = usize>, clues: &[Clue], key: &str) -> String {
    let mut counts: HashMap<(bool, &str), usize> = HashMap::new();
    for i in members {
        if let Some(series) = clues[i].series.as_ref().filter(|s| s.key == key) {
            *counts
                .entry((series.explicit, series.name.as_str()))
                .or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|((a_explicit, a), a_count), ((b_explicit, b), b_count)| {
            a_explicit
                .cmp(b_explicit)
                .then(a_count.cmp(b_count))
                // 同じ数なら短い方、それも同じなら文字列の小さい方
                .then(b.len().cmp(&a.len()))
                .then(b.cmp(a))
        })
        .map(|((_, name), _)| name.to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book(id: i64, title: &str) -> BookInput {
        BookInput {
            id,
            title: title.to_string(),
            series: String::new(),
            series_index: None,
        }
    }

    fn groups(books: &[BookInput]) -> Vec<(String, Option<f64>)> {
        assign_groups(books)
            .into_iter()
            .map(|a| (a.name, a.index))
            .collect()
    }

    #[test]
    fn groups_variants_of_the_same_series() {
        let books = [
            book(1, "はやて横綱【カラーページ増量版】 (1) (はやてコミックス)"),
            book(2, "はやて横綱 2 (はやてコミックス)"),
            book(3, "はやて横綱【特典ペーパー付き】 3 (はやてコミックス)"),
            book(4, "はやて浄化@COMIC 第3巻"),
            book(5, "はやて浄化＠COMIC 第4巻"),
            book(6, "はやてレビュアーズ (はやてコミックス)"),
            book(7, "はやてレビュアーズ 2 (はやてコミックス)"),
            book(8, "はやてレビュアーズ 3 (はやてコミックス)"),
            book(9, "はやての囚人 ： 1 ～愛の話～"),
            book(10, "はやての囚人 ： 2 ～愛の話～"),
            book(11, "はやての囚人～恋の話～ ： 4"),
            book(12, "はやて単発 1"),
            book(13, "はやて徒然（上） (はやてコミックス)"),
            book(14, "はやて徒然（下） (はやてコミックス)"),
            book(15, "はやて育児に捧げる（はやてコミックス）１"),
            book(16, "はやて育児に捧げる（はやてコミックス）２"),
        ];
        let assigned = assign_groups(&books);
        let named: Vec<(&str, Option<f64>)> = assigned
            .iter()
            .map(|a| (a.name.as_str(), a.index))
            .collect();
        assert_eq!(
            named,
            [
                ("はやて横綱", Some(1.0)),
                ("はやて横綱", Some(2.0)),
                ("はやて横綱", Some(3.0)),
                ("はやて浄化@COMIC", Some(3.0)),
                ("はやて浄化@COMIC", Some(4.0)),
                // 巻数の無い本は1巻
                ("はやてレビュアーズ", Some(1.0)),
                ("はやてレビュアーズ", Some(2.0)),
                ("はやてレビュアーズ", Some(3.0)),
                ("はやての囚人", Some(1.0)),
                ("はやての囚人", Some(2.0)),
                // 副題の違う1冊は、副題を除いた名前のシリーズに入れる
                ("はやての囚人", Some(4.0)),
                ("", None),
                // 中が無ければ、下は2巻目
                ("はやて徒然", Some(1.0)),
                ("はやて徒然", Some(2.0)),
                // レーベル名は名前に含めない
                ("はやて育児に捧げる", Some(1.0)),
                ("はやて育児に捧げる", Some(2.0)),
            ]
        );
        assert_eq!(assigned[0].key, assigned[2].key);
        assert_eq!(assigned[3].key, assigned[4].key);
    }

    #[test]
    fn separates_novels_from_comics() {
        let books = [
            book(1, "はやて最強 1 (はやてコミックス)"),
            book(2, "はやて最強 1 (はやて文庫)"),
            book(3, "はやて最強 2 (はやてコミックス)"),
            book(4, "はやて最強 3"),
            book(5, "はやてない (はやて文庫)"),
            book(6, "はやてない II"),
        ];
        let assigned = assign_groups(&books);
        assert_eq!(
            groups(&books),
            [
                ("はやて最強".to_string(), Some(1.0)),
                // 小説は1冊だけなのでシリーズにしない
                (String::new(), None),
                ("はやて最強".to_string(), Some(2.0)),
                // 形式のわからない本は漫画に入れる
                ("はやて最強".to_string(), Some(3.0)),
                ("はやてない".to_string(), Some(1.0)),
                ("はやてない".to_string(), Some(2.0)),
            ]
        );
        assert_eq!(assigned[0].key, assigned[3].key);
        assert_ne!(assigned[0].key, assigned[4].key);
    }

    #[test]
    fn metadata_series_wins_and_keeps_single_books() {
        let mut explicit = book(1, "別の名前 9");
        explicit.series = "メタデータのシリーズ".into();
        explicit.series_index = Some(3.0);
        let books = [
            explicit,
            book(2, "はやて図書室 1"),
            book(3, "はやて図書室 2"),
            book(4, "はやて冒険者 1"),
            // 同じタイトルの本が2冊あっても、巻数が無ければシリーズにしない
            book(5, "はやての本"),
            book(6, "はやての本"),
        ];
        assert_eq!(
            groups(&books),
            [
                ("メタデータのシリーズ".to_string(), Some(3.0)),
                ("はやて図書室".to_string(), Some(1.0)),
                ("はやて図書室".to_string(), Some(2.0)),
                (String::new(), None),
                (String::new(), None),
                (String::new(), None),
            ]
        );
    }

    /// 長い題名 1 つで、シリーズの推定が題名の長さの 2 乗で膨らむ形 (括弧を外した題名をためる形と、
    /// 空白の区切りごとに題名全体を走る形) を、一定の時間で終える
    #[test]
    fn an_extremely_long_title_does_not_blow_up_the_series_guess() {
        let started = std::time::Instant::now();
        let brackets = format!("a{}", "()".repeat(20_000));
        let words = format!("a{}", " 1 b".repeat(10_000));
        let books = [
            book(1, &brackets),
            book(2, &words),
            book(3, "はやて図書室 1"),
            book(4, "はやて図書室 2"),
        ];
        let assigned = groups(&books);
        assert_eq!(assigned[2], ("はやて図書室".to_string(), Some(1.0)));
        assert_eq!(assigned[3], ("はやて図書室".to_string(), Some(2.0)));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_title_up_to_the_limit_is_read_as_before() {
        // 上限の長さの題名でも巻数は読める (上限は、普通の題名にかからない値)
        let long = "あ".repeat(crate::limits::MAX_TITLE_CHARS - 10);
        let books = [book(1, &format!("{long} 1")), book(2, &format!("{long} 2"))];
        assert_eq!(
            groups(&books),
            [(long.clone(), Some(1.0)), (long, Some(2.0))]
        );
    }
}
