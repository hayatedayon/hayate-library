//! 表示言語。
//!
//! 文言は ui/*.slint に @tr で英語で書き、ほかの言語の訳は
//! translations/<言語>/LC_MESSAGES/hayate-library.po に置く (build.rs が実行ファイルに埋め込む)。
//! 新しい言語を足すときは、translations/<言語>/ を作り、[`LANGUAGES`] に 1 つ加える。設定の
//! 選択肢 (ui/settings-dialog.slint) と preferences.json に残す値は、この一覧から作る。

/// 表示できる言語。設定の選択肢はこの順に並ぶ
pub const LANGUAGES: [Language; 2] = [
    Language {
        code: "ja",
        name: "日本語",
        format_date: numeric_date,
        creator_roles: &[("trl", "訳"), ("ill", "絵"), ("edt", "編")],
        with_role: with_role_ja,
    },
    Language {
        code: "en",
        name: "English",
        format_date: english_date,
        creator_roles: &[
            ("trl", "translator"),
            ("ill", "illustrator"),
            ("edt", "editor"),
        ],
        with_role: with_role_en,
    },
];
/// 訳の元の言語 (@tr に書いた文言)。.po は無い
const SOURCE_LANGUAGE: &str = "en";
/// システムの言語がどれにも当てはまらないときに使う言語
const FALLBACK_LANGUAGE: &str = SOURCE_LANGUAGE;

pub struct Language {
    /// 言語のコード。translations/ の下のフォルダの名前で、preferences.json にもこれを残す
    pub code: &'static str,
    /// 設定の選択肢に出す名前。その言語自身で書く (読めない言語に切り替えても戻せるように)
    pub name: &'static str,
    /// 日付 (年・月・日) の書き方
    format_date: fn(u32, u32, u32) -> String,
    /// 著者の欄で、著者でない人に添える役割の言葉 (MARC の役割コードと言葉)。Reader の
    /// `book.creatorRoles` と同じ言葉。ここに無い役割 (`aut` を含む) は添えない
    creator_roles: &'static [(&'static str, &'static str)],
    /// 名前に役割の言葉を添えた形 (Reader の `book.withRole` と同じ)
    with_role: fn(&str, &str) -> String,
}

impl Language {
    /// 役割コードの言葉。添えない役割なら None
    pub fn creator_role(&self, role: &str) -> Option<&'static str> {
        self.creator_roles
            .iter()
            .find(|(code, _)| *code == role)
            .map(|(_, word)| *word)
    }

    /// 名前に役割の言葉を添える
    pub fn with_role(&self, name: &str, word: &str) -> String {
        (self.with_role)(name, word)
    }
}

/// 神西清（訳）
fn with_role_ja(name: &str, word: &str) -> String {
    format!("{name}（{word}）")
}

/// Kiyoshi Jinzai (translator)
fn with_role_en(name: &str, word: &str) -> String {
    format!("{name} ({word})")
}

/// 今の表示言語
pub fn current() -> &'static Language {
    &LANGUAGES[CURRENT.with(|current| current.get())]
}

thread_local! {
    /// 今の表示言語 ([`LANGUAGES`] の番号)。日付の書き方に使う
    static CURRENT: std::cell::Cell<usize> = std::cell::Cell::new(index_of(FALLBACK_LANGUAGE));
}

/// `code` の言語の [`LANGUAGES`] の番号
fn index_of(code: &str) -> usize {
    LANGUAGES
        .iter()
        .position(|language| language.code == code)
        .unwrap_or(0)
}

/// `code` が表示できる言語のコードなら、その言語
pub fn find(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|language| language.code == code)
}

/// 表示言語を切り替える。`preference` は "auto" (システムの言語に従う) か、[`LANGUAGES`] のコード
pub fn apply(preference: &str) {
    let code = match find(preference) {
        Some(language) => language.code,
        None => detect(sys_locale::get_locales()),
    };
    if let Err(err) = slint::select_bundled_translation(code) {
        eprintln!("hayate-library: 表示言語を切り替えられません: {err}");
    }
    CURRENT.with(|current| current.set(index_of(code)));
}

/// 日付 (年・月・日) を、今の表示言語の書き方にする。ブラウザの Intl.DateTimeFormat の
/// dateStyle: "medium" と同じ (日本語は 2026/09/01、英語は Sep 1, 2026)
pub fn format_date(year: u32, month: u32, day: u32) -> String {
    let language = &LANGUAGES[CURRENT.with(|current| current.get())];
    if (1..=12).contains(&month) {
        (language.format_date)(year, month, day)
    } else {
        numeric_date(year, month, day)
    }
}

/// 2026/09/01
fn numeric_date(year: u32, month: u32, day: u32) -> String {
    format!("{year}/{month:02}/{day:02}")
}

/// Sep 1, 2026
fn english_date(year: u32, month: u32, day: u32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!("{} {day}, {year}", MONTHS[month as usize - 1])
}

/// "ja-JP" や "en_US" のような言語タグの並びから、表示できる言語を選ぶ
fn detect(candidates: impl IntoIterator<Item = String>) -> &'static str {
    candidates
        .into_iter()
        .find_map(|tag| {
            let base = tag.split(['-', '_', '.']).next()?.to_ascii_lowercase();
            find(&base).map(|language| language.code)
        })
        .unwrap_or(FALLBACK_LANGUAGE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::Path;

    #[test]
    fn writes_dates_the_way_the_language_does() {
        apply("ja");
        assert_eq!(format_date(2026, 9, 1), "2026/09/01");
        apply("en");
        assert_eq!(format_date(2026, 9, 1), "Sep 1, 2026");
        assert_eq!(format_date(2026, 13, 1), "2026/13/01");
    }

    #[test]
    fn picks_the_first_language_it_has() {
        assert_eq!(detect(["ja-JP".to_string()]), "ja");
        assert_eq!(
            detect(["fr_FR.UTF-8".to_string(), "ja_JP.UTF-8".to_string()]),
            "ja"
        );
        assert_eq!(detect(["en-US".to_string()]), "en");
        assert_eq!(detect(["de-DE".to_string()]), "en");
        assert_eq!(detect(Vec::<String>::new()), "en");
    }

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    /// ディレクトリの下のファイル (再帰的に)
    fn files(dir: &Path, extension: &str) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(files(&path, extension));
            } else if path.extension().is_some_and(|e| e == extension) {
                found.push(path);
            }
        }
        found
    }

    /// `text` の中で `prefix` に続く文字列リテラルの中身をすべて取り出す
    fn literals_after<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
        let mut found = Vec::new();
        let mut rest = text;
        while let Some(at) = rest.find(prefix) {
            rest = &rest[at + prefix.len()..];
            if let Some(end) = rest.find('"') {
                found.push(&rest[..end]);
            }
        }
        found
    }

    /// @tr の文言 (複数形の文言を含む)。ui/*.slint の文言は " を含まない
    fn tr_strings(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut rest = text;
        while let Some(at) = rest.find("@tr(\"") {
            rest = &rest[at + 5..];
            let end = rest.find('"').unwrap();
            found.push(rest[..end].to_string());
            let after = rest[end + 1..].trim_start();
            if let Some(plural) = after.strip_prefix('|') {
                let plural = plural.trim_start().strip_prefix('"').unwrap();
                found.push(plural[..plural.find('"').unwrap()].to_string());
            }
        }
        found
    }

    /// .po の msgid (と msgid_plural) のうち、訳 (msgstr) が空でないもの
    fn translated(po: &str) -> HashSet<String> {
        let unquote = |line: &str| -> String {
            let line = line.trim();
            let inner = &line[line.find('"').unwrap() + 1..line.rfind('"').unwrap()];
            inner
                .replace("\\\"", "\"")
                .replace("\\n", "\n")
                .replace("\\\\", "\\")
        };
        let mut done = HashSet::new();
        for entry in po.split("\n\n") {
            let mut ids = Vec::new();
            let mut translated = false;
            for line in entry.lines() {
                if line.starts_with("msgid ") || line.starts_with("msgid_plural ") {
                    ids.push(unquote(line));
                } else if line.starts_with("msgstr") && !unquote(line).is_empty() {
                    translated = true;
                }
            }
            if translated {
                done.extend(ids);
            }
        }
        done
    }

    #[test]
    fn every_string_in_the_screen_has_a_translation() {
        let mut missing = Vec::new();
        for language in LANGUAGES.iter().filter(|l| l.code != SOURCE_LANGUAGE) {
            let po = root().join(format!(
                "translations/{}/LC_MESSAGES/hayate-library.po",
                language.code
            ));
            let translated = translated(&std::fs::read_to_string(&po).unwrap());
            for file in files(&root().join("ui"), "slint") {
                let text = std::fs::read_to_string(&file).unwrap();
                for msgid in tr_strings(&text) {
                    if !translated.contains(&msgid) {
                        missing.push(format!("{} {}: {msgid}", language.code, file.display()));
                    }
                }
            }
        }
        assert!(
            missing.is_empty(),
            "訳がありません:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn every_translation_folder_is_a_language_it_offers() {
        let mut folders: Vec<String> = std::fs::read_dir(root().join("translations"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        folders.sort();
        let mut offered: Vec<String> = LANGUAGES
            .iter()
            .filter(|language| language.code != SOURCE_LANGUAGE)
            .map(|language| language.code.to_string())
            .collect();
        offered.sort();
        assert_eq!(folders, offered, "translations/ と LANGUAGES が合いません");
        assert!(find(SOURCE_LANGUAGE).is_some());
    }

    #[test]
    fn every_error_code_has_a_message() {
        let messages = std::fs::read_to_string(root().join("ui/messages.slint")).unwrap();
        let known: HashSet<&str> = literals_after(&messages, "code == \"")
            .into_iter()
            .collect();
        let mut missing = Vec::new();
        for file in files(&root().join("src"), "rs") {
            let text = std::fs::read_to_string(&file).unwrap();
            for code in literals_after(&text, "UserError::new(\"")
                .into_iter()
                .chain(literals_after(&text, "UserError::with_detail(\""))
            {
                if !known.contains(code) {
                    missing.push(format!("{}: {code}", file.display()));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "文言がありません:\n{}",
            missing.join("\n")
        );
    }
}
