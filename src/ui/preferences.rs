//! 画面の見せ方の設定 (`preferences.json`、このアプリのデータフォルダ)。
//!
//! 並べ替え・一覧の見せ方・シリーズでまとめるか・表示言語・テーマ。起動したときに読み、変えるたびに
//! 書く。ファイルは書き換えられうるので、読んだ値は必ず確かめ、知らない値は既定値にする。
//! 書けなくても今回の表示には反映する。
//!
//! 絞り込みは残さない。起動のたびに全件から始めるほうが、前回の絞り込みが残っていて
//! 「本が消えた」と見えるよりも分かりやすい。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::i18n;
use crate::private_file;

const FILE_NAME: &str = "preferences.json";
const MAX_FILE_BYTES: u64 = 4096;

/// 並べ替えの選択肢 (列と向き)。ui/header.slint の並べ替えの選択肢と同じ順。
/// 列は Rust の library::query の SORT_COLUMNS にあるもの
pub const SORTS: [(&str, &str); 6] = [
    ("title", "asc"),
    ("title", "desc"),
    ("authors", "asc"),
    ("authors", "desc"),
    ("scanned_at", "desc"),
    ("last_read_at", "desc"),
];

/// 一覧の見せ方。ui/header.slint の選択肢と同じ順
pub const VIEWS: [&str; 4] = ["large", "medium", "small", "list"];
const DEFAULT_VIEW: usize = 1;

/// 表示言語をシステムの言語に従わせるときに残す値。ほかの値は i18n::LANGUAGES のコード
const AUTO_LANGUAGE: &str = "auto";

/// テーマ。"auto" はシステムの設定に従う。ui/settings-dialog.slint の選択肢と、ui/theme.slint の
/// Theme.mode と同じ順
pub const THEMES: [&str; 3] = ["auto", "light", "dark"];

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Stored {
    sort: String,
    view: String,
    /// 既定はまとめる (シリーズの多い漫画のライブラリでも、一覧が巻で埋まらない)
    #[serde(default = "group_series_by_default")]
    group_series: bool,
    language: String,
    theme: String,
}

fn group_series_by_default() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preferences {
    file: PathBuf,
    /// [`SORTS`] の番号
    pub sort: usize,
    /// [`VIEWS`] の番号
    pub view: usize,
    pub group_series: bool,
    /// 設定の選択肢の番号。0 はシステムの言語に従い、1 から後は i18n::LANGUAGES の順
    pub language: usize,
    /// [`THEMES`] の番号
    pub theme: usize,
}

impl Preferences {
    pub fn load(data_dir: &Path) -> Self {
        let file = data_dir.join(FILE_NAME);
        // ファイルが無いときも、項目が無いときと同じ既定にする (Stored の Default は使わない)
        let stored =
            private_file::read_json::<Stored>(&file, MAX_FILE_BYTES).unwrap_or_else(|| Stored {
                group_series: group_series_by_default(),
                ..Stored::default()
            });
        let sort = SORTS
            .iter()
            .position(|(column, order)| stored.sort == format!("{column}:{order}"))
            .unwrap_or(0);
        let view = VIEWS
            .iter()
            .position(|view| *view == stored.view)
            .unwrap_or(DEFAULT_VIEW);
        let language = i18n::LANGUAGES
            .iter()
            .position(|language| language.code == stored.language)
            .map_or(0, |index| index + 1);
        let theme = THEMES
            .iter()
            .position(|theme| *theme == stored.theme)
            .unwrap_or(0);
        Preferences {
            file,
            sort,
            view,
            group_series: stored.group_series,
            language,
            theme,
        }
    }

    pub fn save(&self) {
        let (column, order) = SORTS[self.sort.min(SORTS.len() - 1)];
        let stored = Stored {
            sort: format!("{column}:{order}"),
            view: VIEWS[self.view.min(VIEWS.len() - 1)].to_string(),
            group_series: self.group_series,
            language: self.language().to_string(),
            theme: THEMES[self.theme.min(THEMES.len() - 1)].to_string(),
        };
        if let Err(err) = private_file::write_json(&self.file, &stored) {
            eprintln!("hayate-library: 画面の設定を保存できません: {err}");
        }
    }

    pub fn sort(&self) -> (&'static str, &'static str) {
        SORTS[self.sort.min(SORTS.len() - 1)]
    }

    /// 表示言語のコード。システムの言語に従うときは "auto"
    pub fn language(&self) -> &'static str {
        self.language
            .checked_sub(1)
            .and_then(|index| i18n::LANGUAGES.get(index))
            .map_or(AUTO_LANGUAGE, |language| language.code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_from_the_defaults_without_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let preferences = Preferences::load(dir.path());
        assert_eq!(preferences.sort(), ("title", "asc"));
        assert_eq!(VIEWS[preferences.view], "medium");
        assert!(preferences.group_series);
        assert_eq!(preferences.language(), "auto");
        assert_eq!(THEMES[preferences.theme], "auto");
    }

    #[test]
    fn reads_back_what_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let mut preferences = Preferences::load(dir.path());
        preferences.sort = 5;
        preferences.view = 3;
        preferences.group_series = true;
        preferences.language = 1;
        preferences.theme = 2;
        preferences.save();
        assert_eq!(Preferences::load(dir.path()), preferences);
    }

    #[test]
    fn ignores_values_it_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        private_file::write_json(
            &dir.path().join(FILE_NAME),
            &serde_json::json!({ "sort": "rowid:asc", "view": "huge", "language": "xx", "theme": "neon" }),
        )
        .unwrap();
        let preferences = Preferences::load(dir.path());
        assert_eq!(preferences.sort(), ("title", "asc"));
        assert_eq!(VIEWS[preferences.view], "medium");
        assert_eq!(preferences.language(), "auto");
        assert_eq!(THEMES[preferences.theme], "auto");
        // 書かれていない項目は既定 (シリーズでまとめる)
        assert!(preferences.group_series);
    }

    #[test]
    fn keeps_series_apart_when_that_was_chosen() {
        let dir = tempfile::tempdir().unwrap();
        private_file::write_json(
            &dir.path().join(FILE_NAME),
            &serde_json::json!({ "groupSeries": false }),
        )
        .unwrap();
        assert!(!Preferences::load(dir.path()).group_series);
    }
}
