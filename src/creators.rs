//! 本の著者・訳者など、名前の挙がる人の一覧 (`dc:creator` と役割) と、その表示。
//!
//! 読み方と表示は Hayate Reader と同じにする (`shared-format/vectors/creators.json`。Reader の
//! `epub/opf.rs` と `reader/authors.ts` も同じ見本を読む)。`books.authors` は、並べ替え・
//! 絞り込み・まとめの鍵になる名前だけの文字列のままにして、役割は別の列 (`books.creators`) に
//! 持つ。役割の言葉は表示言語で変わるので、画面に出すときに [`authors_text`] で作る。

use serde::{Deserialize, Serialize};

use crate::ui::i18n::Language;

/// 著者・訳者など 1 人 (`dc:creator` 1 つ分)
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Creator {
    pub name: String,
    /// MARC の役割コード (`aut`・`trl`・`ill`・`edt` …)。小文字にそろえる。書いていなければ空
    #[serde(default)]
    pub role: String,
}

/// 役割コードをそろえる (前後の空白を除いて小文字に)。`trl` のような短いコードだけを残し、
/// 長い文や記号を含むものは役割として読まない
pub fn normalize_role(raw: &str) -> String {
    let role = raw.trim().to_ascii_lowercase();
    if role.len() <= 8 && role.chars().all(|c| c.is_ascii_lowercase()) {
        role
    } else {
        String::new()
    }
}

/// XML の空白 (半角空白・タブ・改行) の連なりを 1 つの半角空白に詰め、両端を除く。
/// 日本語の全角空白 (U+3000) は残す (Reader の `epub/xml.rs` の `collapse_whitespace` と同じ)
pub fn collapse_whitespace(text: &str) -> String {
    text.split([' ', '\t', '\r', '\n'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 表示する著者の欄。書かれた順に ", " で区切り、役割が分かっている人には、その言語の言葉で
/// 役割を添える (訳・絵・編だけ。`aut` と知らない役割は添えない)。名前がすでにその言葉で終わって
/// いれば重ねない。一覧が空なら `fallback` (名前だけの文字列 `books.authors`)
pub fn authors_text(creators: &[Creator], fallback: &str, language: &Language) -> String {
    let names: Vec<String> = creators
        .iter()
        .filter(|creator| !creator.name.trim().is_empty())
        .map(|creator| match language.creator_role(&creator.role) {
            Some(label) if !creator.name.ends_with(label) => {
                language.with_role(&creator.name, label)
            }
            _ => creator.name.clone(),
        })
        .collect();
    if names.is_empty() {
        fallback.to_string()
    } else {
        names.join(", ")
    }
}

/// データベースの `books.creators` に入れる文字列。役割を持つ人がいなければ空 (名前だけの
/// `books.authors` で足りる)
pub fn to_column(creators: &[Creator]) -> String {
    if creators.iter().all(|creator| creator.role.is_empty()) {
        String::new()
    } else {
        serde_json::to_string(creators).unwrap_or_default()
    }
}

/// [`to_column`] で入れた文字列を読む。空・読めない文字列は、一覧が無いのと同じ
pub fn from_column(text: &str) -> Vec<Creator> {
    if text.is_empty() {
        return Vec::new();
    }
    serde_json::from_str(text).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared_format::{array, string, vectors};
    use crate::ui::i18n::find;

    #[test]
    fn display_follows_the_shared_vectors() {
        let found = vectors("creators");
        for case in array(&found["cases"], "cases") {
            let name = string(&case["name"], "name");
            let creators: Vec<Creator> = array(&case["authors"], "authors")
                .iter()
                .map(|c| Creator {
                    name: string(&c["name"], "name").to_string(),
                    role: string(&c["role"], "role").to_string(),
                })
                .collect();
            let fallback = string(&case["author"], "author");
            for code in ["ja", "en"] {
                let language = find(code).unwrap();
                assert_eq!(
                    authors_text(&creators, fallback, language),
                    string(&case["display"][code], code),
                    "creators.json: {name}: display.{code}"
                );
            }
        }
    }

    #[test]
    fn an_empty_list_shows_the_plain_names() {
        let ja = find("ja").unwrap();
        assert_eq!(authors_text(&[], "夏目漱石", ja), "夏目漱石");
        let blank = [Creator {
            name: "  ".into(),
            role: String::new(),
        }];
        assert_eq!(authors_text(&blank, "夏目漱石", ja), "夏目漱石");
    }

    #[test]
    fn the_column_keeps_roles_and_is_empty_without_them() {
        let plain = [Creator {
            name: "A".into(),
            role: String::new(),
        }];
        assert_eq!(to_column(&plain), "");
        let with_role = [
            Creator {
                name: "A".into(),
                role: "aut".into(),
            },
            Creator {
                name: "神西清".into(),
                role: "trl".into(),
            },
        ];
        assert_eq!(from_column(&to_column(&with_role)), with_role);
        assert!(from_column("").is_empty());
        assert!(from_column("{not json").is_empty());
    }
}
