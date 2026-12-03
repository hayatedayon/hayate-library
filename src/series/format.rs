//! タイトルから、小説か漫画かを判断する。
//!
//! 同じシリーズ名の小説と漫画 (原作とコミカライズ) は別のまとまりにしたいので、
//! まとまりのキーには形式を混ぜる ([`Format::tag`])。判断の手がかりは末尾の括弧の
//! 中に入っているレーベル名や注記と、「＠COMIC」「コミック版」のような書き方。

use super::normalize::normalize_key;
use super::title::BRACKETS;

/// 小説とみなすレーベルや注記の語 (小文字で比べる)
pub(super) const NOVEL_WORDS: [&str; 4] = ["文庫", "ノベル", "novel", "小説"];
/// 漫画とみなすレーベルや注記の語 (小文字で比べる)。「コミック文庫」は漫画なので小説より先に見る
pub(super) const COMIC_WORDS: [&str; 6] = [
    "コミック",
    "comic",
    "まんが",
    "マンガ",
    "漫画",
    "コミカライズ",
];

/// 本の形式。レーベルや注記から判断し、わからなければ Unknown
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Novel,
    Comic,
    Unknown,
}

impl Format {
    pub(super) fn tag(self) -> char {
        match self {
            Format::Novel => 'n',
            Format::Comic => 'c',
            Format::Unknown => 'u',
        }
    }
}

/// タイトルの括弧の中 (レーベル名や「(コミック)」などの注記) と、「@COMIC」
/// 「コミック版」のような書き方から、小説か漫画かを判断する
pub fn format_of(title: &str) -> Format {
    let mut hints = String::new();
    let mut depth = 0usize;
    for ch in title.chars() {
        if BRACKETS.iter().any(|(open, _)| *open == ch) {
            depth += 1;
        } else if BRACKETS.iter().any(|(_, close)| *close == ch) {
            depth = depth.saturating_sub(1);
            hints.push(' ');
        } else if depth > 0 {
            hints.push(ch);
        }
    }
    let lower = normalize_key(title);
    for marker in [
        "@comic",
        "thecomic",
        "コミック版",
        "コミックス版",
        "コミカライズ",
    ] {
        if lower.contains(marker) {
            return Format::Comic;
        }
    }
    let hints = normalize_key(&hints);
    if COMIC_WORDS.iter().any(|word| hints.contains(word)) {
        Format::Comic
    } else if NOVEL_WORDS.iter().any(|word| hints.contains(word)) {
        Format::Novel
    } else {
        Format::Unknown
    }
}

// --------------------------------------------------
// まとまりの決定
// --------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_novels_and_comics() {
        assert_eq!(format_of("はやて最強 1 (はやて文庫)"), Format::Novel);
        assert_eq!(format_of("はやて最強 1 (はやてコミックス)"), Format::Comic);
        assert_eq!(format_of("はやて最強 1 (はやてCOMICS)"), Format::Comic);
        assert_eq!(
            format_of("はやて最強 1 (集英社文庫(コミック版))"),
            Format::Comic
        );
        assert_eq!(format_of("はやて始めました。＠COMIC 第1巻"), Format::Comic);
        assert_eq!(format_of("はやて最強 1"), Format::Unknown);
    }
}
