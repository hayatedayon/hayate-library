//! タイトル1件から、シリーズ名と巻数を推測する。
//!
//! 「はやて最強！ 3 (はやてコミックス)」のようなタイトルを「はやて最強！」と 3 に
//! 分ける。巻数の書き方は店ごとに違うので、末尾から順に形を当てていく
//! ([`split_trailing_volume`]) 形にしてある。推測しただけで、これをシリーズと
//! 認めるかどうかは [`super::group`] が同じ名前の本の数で決める。

use crate::db;

use super::format::{COMIC_WORDS, NOVEL_WORDS};
use super::normalize::{normalize_key, SERIES_SEPARATORS};

/// 括弧の組。末尾のレーベル名 (「(はやてコミックス)」など) や巻数を囲む
pub(super) const BRACKETS: [(char, char); 10] = [
    ('(', ')'),
    ('（', '）'),
    ('[', ']'),
    ('［', '］'),
    ('【', '】'),
    ('〔', '〕'),
    ('<', '>'),
    ('＜', '＞'),
    ('〈', '〉'),
    ('《', '》'),
];
/// 巻数の後ろに付く単位
const VOLUME_SUFFIXES: [&str; 3] = ["巻", "集", "号"];
/// 数字の前に付く巻数の印。英字のものは大文字・小文字を区別しない
const VOLUME_MARKERS: [&str; 9] = [
    "第", "#", "＃", "volume", "vol.", "vol", "part", "no.", "その",
];
/// 数字を使わない巻数。長いものから探す
const VOLUME_WORDS: [(&str, f64); 6] = [
    ("前編", 1.0),
    ("中編", 2.0),
    ("後編", 3.0),
    ("上", 1.0),
    ("中", 2.0),
    ("下", 3.0),
];
/// 対にして副題を囲むのに使う区切り文字。仲間ごとに数える (「〜副題～」も対とみなす)
pub(super) const PAIRED_SEPARATORS: [&[char]; 2] = [&['~', '〜', '～'], &['-', '－', '―', '—']];
/// 巻数とみなす最大桁数。ISBN のような長い番号を巻数にしない
const MAX_VOLUME_DIGITS: usize = 9;
/// 名前に続けて書かれた (空白や印の無い) 数字を巻数とみなす最大桁数。
/// 「東京2020」のような年を巻数にしない
const MAX_ATTACHED_DIGITS: usize = 3;

/// 名前の末尾の括弧のうち、版や特典の注記として比べるときに無視するもの (中身に含まれる語)。
/// 「完全版」「新装版」のように中身が違う版は区別したいので含めない
const NOTE_WORDS: [&str; 13] = [
    "電子",
    "特典",
    "限定",
    "増量",
    "カラー",
    "無料",
    "試し読み",
    "連載版",
    "単行本",
    "同人",
    "分冊",
    "おまけ",
    "描き下ろし",
];

/// タイトルから推測した巻数
#[derive(Debug, PartialEq)]
struct Volume<'a> {
    /// 巻数 (と印) より前
    before: &'a str,
    number: f64,
    /// 「第」「巻」「Vol.」などの印があるか、括弧で囲まれている
    marked: bool,
    /// 名前との間に空白がある
    spaced: bool,
    /// 名前に続けて書かれた数字 (「はやてロボ2」の 2)
    attached: bool,
    /// 「下」「後編」。中の巻が無ければ2巻目として扱う
    last_part: bool,
}

/// タイトルから推測したシリーズ名と巻数
#[derive(Debug, PartialEq)]
pub(super) struct TitleSeries {
    pub(super) name: String,
    pub(super) number: f64,
    pub(super) last_part: bool,
}

/// タイトルからシリーズ名と巻数を推測する。
///
/// 「はやて探偵団 10 (はやてコミックス)」「はやて図書室（１） (はやてコミックス)」
/// 「Hayate Saga (Japanese) #1」のように末尾の括弧を外しながら巻数を探し、見つからなければ
/// 「はやて旅日記（2） 旅立ちの朝」「はやて戦記 01 ～副題～」のように巻数の後ろに副題が続く形を探す。
///
/// 名前に続けて書かれた数字 (「はやてロボ2」) も巻数とみなすので、1冊だけの本をシリーズに
/// しないかどうかは、まとめるとき ([`assign_groups`]) に同じ名前の本の数で決める
pub(super) fn parse_title(title: &str) -> Option<TitleSeries> {
    let title = title.trim();
    volume_at_end(title).or_else(|| volume_before_subtitle(title))
}

/// 末尾の括弧を外しながら、末尾にある巻数を探す
fn volume_at_end(title: &str) -> Option<TitleSeries> {
    let mut rest = title;
    loop {
        if let Some(volume) =
            split_trailing_volume(rest).filter(|v| v.marked || v.spaced || v.attached)
        {
            return volume.series(volume.before);
        }
        let (before, inner) = split_trailing_bracket(rest)?;
        if let Some(volume) = volume_in_brackets(inner) {
            return volume.series(before);
        }
        rest = before.trim_end();
    }
}

/// 巻数の後ろに副題が続く形 (「名前 (2) 副題」「名前 第2巻 名前」「名前 01 ～副題～」) を探す。
///
/// 副題の前の巻数は、括弧や「第」などの印があるときか、副題が「～」などで始まるとき、
/// 副題がシリーズ名の繰り返しのときだけ認める (「Windows 10 実践ガイド」を巻数にしない)
fn volume_before_subtitle(title: &str) -> Option<TitleSeries> {
    for (split, _) in title
        .char_indices()
        .rev()
        .filter(|(_, ch)| ch.is_whitespace())
    {
        let head = title[..split].trim_end();
        let tail = title[split..].trim_start();
        if head.is_empty() || tail.is_empty() {
            continue;
        }
        let (before, volume) = match split_trailing_bracket(head) {
            Some((before, inner)) => match volume_in_brackets(inner) {
                Some(volume) => (before, volume),
                None => continue,
            },
            None => match split_trailing_volume(head) {
                Some(v) if !v.attached || v.marked => (v.before, v),
                _ => continue,
            },
        };
        let Some(series) = volume.series(before) else {
            continue;
        };
        let subtitle_follows =
            tail.starts_with(|c: char| PAIRED_SEPARATORS.iter().any(|f| f.contains(&c)));
        if volume.marked
            || subtitle_follows
            || normalize_key(tail).starts_with(&normalize_key(&series.name))
        {
            return Some(series);
        }
    }
    None
}

/// 末尾の括弧を外し、(括弧より前, 括弧の中身) を返す
pub(super) fn split_trailing_bracket(text: &str) -> Option<(&str, &str)> {
    let close = text.chars().next_back()?;
    let &(open, _) = BRACKETS.iter().find(|(_, c)| *c == close)?;
    let body = &text[..text.len() - close.len_utf8()];
    let mut depth = 0usize;
    for (i, ch) in body.char_indices().rev() {
        if ch == close {
            depth += 1;
        } else if ch == open {
            if depth == 0 {
                return Some((&body[..i], &body[i + ch.len_utf8()..]));
            }
            depth -= 1;
        }
    }
    None
}

/// 括弧の中身全体が巻数 (「１」「第1巻」「Vol. 1」「上」など) なら、その巻数
fn volume_in_brackets(inner: &str) -> Option<Volume<'_>> {
    let volume = split_trailing_volume(inner.trim())?;
    volume.before.trim().is_empty().then_some(Volume {
        marked: true,
        ..volume
    })
}

impl Volume<'_> {
    /// name を巻数より前の部分として、シリーズ名と巻数にする
    fn series(&self, name: &str) -> Option<TitleSeries> {
        series_name(name).map(|name| TitleSeries {
            name,
            number: self.number,
            last_part: self.last_part,
        })
    }
}

/// 末尾の巻数を取り出す。数字のほか「上」「後編」やローマ数字 (「II」) も巻数とみなす
fn split_trailing_volume(text: &str) -> Option<Volume<'_>> {
    let (body, suffixed) = match VOLUME_SUFFIXES
        .iter()
        .find_map(|suffix| text.strip_suffix(suffix))
    {
        Some(body) => (body, true),
        None => (text, false),
    };
    let (start, number, kind) = trailing_number(body)?;
    let last_part = kind == NumberKind::Word && number == 3.0;

    let before = &body[..start];
    let trimmed = before.trim_end();
    let spaced = trimmed.len() != before.len();
    for marker in VOLUME_MARKERS {
        let Some(prefix) = strip_suffix_ignore_ascii_case(trimmed, marker) else {
            continue;
        };
        // 英字の印は単語の区切りにあるときだけ ("Revol3" の "vol" は印ではない)
        let at_boundary = !marker.starts_with(|c: char| c.is_ascii_alphabetic())
            || !prefix.ends_with(|c: char| c.is_ascii_alphanumeric());
        if at_boundary {
            return Some(Volume {
                before: prefix,
                number,
                marked: true,
                spaced: true,
                attached: false,
                last_part,
            });
        }
    }
    let marked = suffixed && kind != NumberKind::Roman;
    let attached = match kind {
        // 「はやてロボ2」は巻数として扱うが、「東京2020」のような長い数字は扱わない
        NumberKind::Digits(len) => !spaced && len <= MAX_ATTACHED_DIGITS,
        // 「天上天下」の「下」や「MAX」の「X」は巻数ではない
        NumberKind::Word | NumberKind::Roman => false,
    };
    // 括弧の中身 (before が空) は、印や空白が無くても巻数とみなす
    (marked || spaced || attached || trimmed.is_empty()).then_some(Volume {
        before: trimmed,
        number,
        marked,
        spaced,
        attached,
        last_part,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum NumberKind {
    /// 桁数
    Digits(usize),
    Word,
    Roman,
}

/// 末尾の巻数の (開始位置, 数, 種類)
fn trailing_number(text: &str) -> Option<(usize, f64, NumberKind)> {
    if let Some(start) = text
        .char_indices()
        .rev()
        .take_while(|(_, ch)| is_digit(*ch))
        .last()
        .map(|(i, _)| i)
    {
        let mut value: u64 = 0;
        let mut count: usize = 0;
        for ch in text[start..].chars() {
            count += 1;
            if count > MAX_VOLUME_DIGITS {
                return None;
            }
            let digit = u64::from(db::half_width_digit(ch) as u32 - '0' as u32);
            value = value * 10 + digit;
        }
        return Some((start, value as f64, NumberKind::Digits(count)));
    }
    if let Some((word, number)) = VOLUME_WORDS.iter().find(|(word, _)| text.ends_with(word)) {
        return Some((text.len() - word.len(), *number, NumberKind::Word));
    }
    trailing_roman(text).map(|(start, number)| (start, number, NumberKind::Roman))
}

/// 末尾のローマ数字 (「II」「Ⅳ」)。空白の後ろにあるものだけを数える
fn trailing_roman(text: &str) -> Option<(usize, f64)> {
    let last = text.chars().next_back()?;
    if ('Ⅰ'..='Ⅻ').contains(&last) {
        let start = text.len() - last.len_utf8();
        return Some((start, f64::from(last as u32 - 'Ⅰ' as u32 + 1)));
    }
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, ch)| matches!(ch, 'I' | 'V' | 'X'))
        .last()?
        .0;
    // 括弧の中身 (「(II)」) は空白が無くてもよい
    if start > 0 && !text[..start].ends_with(char::is_whitespace) {
        return None;
    }
    let value = |byte: u8| match byte {
        b'I' => 1i64,
        b'V' => 5,
        _ => 10,
    };
    let slice = &text[start..];
    let mut total = 0i64;
    let mut prev = 0i64;
    for &byte in slice.as_bytes().iter().rev() {
        let n = value(byte);
        if n < prev {
            total -= n;
        } else {
            total += n;
        }
        prev = n;
    }
    // 正しい書き方 (「IIII」や「IIV」でない) のものだけ (1..=39 の最長は "XXXVIII" の 7 バイト)
    if !(1..=39).contains(&total) {
        return None;
    }
    let mut buf = [0u8; 8];
    let len = write_roman(total, &mut buf);
    (slice.as_bytes() == &buf[..len]).then_some((start, total as f64))
}

fn write_roman(mut n: i64, buf: &mut [u8; 8]) -> usize {
    let mut len = 0;
    for (value, symbol) in [
        (10, b"X".as_slice()),
        (9, b"IX"),
        (5, b"V"),
        (4, b"IV"),
        (1, b"I"),
    ] {
        while n >= value {
            buf[len..len + symbol.len()].copy_from_slice(symbol);
            len += symbol.len();
            n -= value;
        }
    }
    len
}

fn strip_suffix_ignore_ascii_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let split = text.len().checked_sub(suffix.len())?;
    (text.is_char_boundary(split) && text[split..].eq_ignore_ascii_case(suffix))
        .then(|| &text[..split])
}

fn is_digit(ch: char) -> bool {
    db::half_width_digit(ch).is_ascii_digit()
}

/// 巻数を除いた残りをシリーズ名にする。末尾の区切り文字と注記の括弧 (「【電子版】」など) を除き、
/// 文字を含まないもの (数字や記号だけ) はシリーズとみなさない
pub(super) fn series_name(text: &str) -> Option<String> {
    let mut name = text.trim();
    loop {
        let trimmed = trim_separators(name);
        let without_note = match split_trailing_bracket(trimmed) {
            Some((before, inner)) if is_note(inner) => before,
            _ => trimmed,
        };
        if without_note.len() == name.len() {
            break;
        }
        name = without_note;
    }
    name.chars()
        .any(|c| c.is_alphanumeric() && !is_digit(c))
        .then(|| name.to_string())
}

/// 末尾の空白と区切り文字を除く。「～副題～」の閉じる側のように対になっているものは残す
pub(super) fn trim_separators(text: &str) -> &str {
    let mut text = text.trim();
    while let Some(last) = text.chars().next_back() {
        if !SERIES_SEPARATORS.contains(&last) {
            break;
        }
        let body = &text[..text.len() - last.len_utf8()];
        if let Some(family) = PAIRED_SEPARATORS.iter().find(|f| f.contains(&last)) {
            if body.chars().filter(|c| family.contains(c)).count() % 2 == 1 {
                break;
            }
        }
        text = body.trim_end();
    }
    text
}

/// 版や特典の注記か、レーベル名 (「（ノヴァコミックス）」) の括弧の中身か。
/// 小説と漫画の違いは形式 ([`format_of`]) で見分けるので、名前からは除いてよい
fn is_note(inner: &str) -> bool {
    let key = normalize_key(inner);
    NOTE_WORDS
        .iter()
        .chain(&COMIC_WORDS)
        .chain(&NOVEL_WORDS)
        .any(|word| key.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_series_and_volume_from_titles() {
        let cases = [
            (
                "はやて探偵団 10 (はやてコミックス)",
                Some(("はやて探偵団", 10.0)),
            ),
            (
                "はやて図書室（１） (はやてコミックス)",
                Some(("はやて図書室", 1.0)),
            ),
            (
                "Hayate Saga (Japanese) #3",
                Some(("Hayate Saga (Japanese)", 3.0)),
            ),
            (
                "はやて英会話! Part 2 (Hayate Books)",
                Some(("はやて英会話!", 2.0)),
            ),
            ("はやて戦記 第３巻", Some(("はやて戦記", 3.0))),
            ("HAYATE SAGA Vol.12", Some(("HAYATE SAGA", 12.0))),
            ("はやて日和【12】", Some(("はやて日和", 12.0))),
            // 上・中・下、前編・後編、ローマ数字
            (
                "はやて徒然 （上） (はやてコミックス)",
                Some(("はやて徒然", 1.0)),
            ),
            (
                "はやて徒然 （中） (はやてコミックス)",
                Some(("はやて徒然", 2.0)),
            ),
            (
                "はやて徒然（下）【電子限定特典付】 (はやてコミックス)",
                Some(("はやて徒然", 3.0)),
            ),
            ("はやて奇譚 決定版 上巻", Some(("はやて奇譚 決定版", 1.0))),
            ("はやての夏 後編", Some(("はやての夏", 3.0))),
            ("はやてない II (はやて文庫)", Some(("はやてない", 2.0))),
            ("天上天下", None),
            ("HAYATE MAX", None),
            // 名前に続けて書かれた数字
            ("はやてロボ2", Some(("はやてロボ", 2.0))),
            (
                "はやて姉なるもの5 (はやてコミックス)",
                Some(("はやて姉なるもの", 5.0)),
            ),
            (
                "はやて冒険の100の方法１",
                Some(("はやて冒険の100の方法", 1.0)),
            ),
            ("はやて東京2020", None),
            // 巻数の後ろの副題
            (
                "はやて弾丸－ハヤテ－(2) 副題の話 (はやてコミックス)",
                Some(("はやて弾丸－ハヤテ－", 2.0)),
            ),
            (
                "はやて黙示録 01 ～破滅の文明～ (はやてコミックス)",
                Some(("はやて黙示録", 1.0)),
            ),
            (
                "はやての休日（2） 便利屋さんの日常",
                Some(("はやての休日", 2.0)),
            ),
            (
                "はやて遺電子 ５ はやて遺電子 (はやてコミックス)",
                Some(("はやて遺電子", 5.0)),
            ),
            (
                "はやて始めました。@COMIC 第2巻 はやて始めました。＠COMIC",
                Some(("はやて始めました。@COMIC", 2.0)),
            ),
            (
                "はやての囚人（フルカラー） ： 6 ～愛を知る～ (はやてコミックス)",
                Some(("はやての囚人", 6.0)),
            ),
            (
                "はやて社畜ちゃん(1)<はやて社畜ちゃん> (はやてコミックス)",
                Some(("はやて社畜ちゃん", 1.0)),
            ),
            (
                "はやて異世界生活～教師ライフ～ 1巻 (はやてコミックス)",
                Some(("はやて異世界生活～教師ライフ～", 1.0)),
            ),
            (
                "はやて令嬢の兄【電子単行本】 3",
                Some(("はやて令嬢の兄", 3.0)),
            ),
            ("はやて暗号入門 第3版 秘密の鍵", None),
            ("Hayate 10 Practical Guide", None),
            (
                "Hayate Certified Practice Exams, Third Edition (All-In-One)",
                None,
            ),
            ("1巻: はやての話", None),
            ("♯17 はやて絵日記集", None),
            // "vol" は単語の途中なので印ではない
            ("Revol3", Some(("Revol", 3.0))),
            ("1234", None),
            ("Hayate Handbook", None),
        ];
        for (title, expected) in cases {
            let actual = parse_title(title);
            assert_eq!(
                actual.as_ref().map(|s| (s.name.as_str(), s.number)),
                expected,
                "{title}"
            );
        }
    }
}
