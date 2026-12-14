//! 画面の定義 (ui/*.slint) で、マークアップとして解釈される要素 (`StyledText`・`@markdown`) を
//! 使ってよい場所を、1 か所に固定する (AGENTS.md「必ず守ること」1)。
//!
//! 書籍のメタデータや、本から読み取った文字は、誰でも作れる。マークアップとして解釈される要素に
//! 渡すと、`*`・`<font>`・`[x](y)` が書式やリンクとして働きうる。本の検索結果の強調
//! (ui/mark-results.slint の `Highlighted`) だけは、書式を定型の文字列に書き、本から読み取った
//! 文字は `\{…}` で後から差し込む。Slint 1.19.1 は、差し込んだ文字列をマークアップとして解釈せず、
//! そのまま文字にする。この仕組みに頼っているので、使う場所が増えたり、差し込む値が変わったり
//! したら、このテストが落ちて、見直しを求める。Slint を上げるときも、この挙動を確かめ直す

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    const ALLOWED_FILE: &str = "mark-results.slint";

    fn slint_files(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(slint_files(&path));
            } else if path.extension().is_some_and(|e| e == "slint") {
                found.push(path);
            }
        }
        found
    }

    fn ui_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("ui")
    }

    #[test]
    fn markup_elements_are_used_only_where_book_text_is_inserted_as_plain_text() {
        let mut users = Vec::new();
        for file in slint_files(&ui_dir()) {
            let source = std::fs::read_to_string(&file).unwrap();
            if source.contains("StyledText") || source.contains("@markdown") {
                users.push(file.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
        assert_eq!(users, [ALLOWED_FILE], "マークアップを使う場所が増えた");
    }

    #[test]
    fn the_highlight_template_inserts_only_the_fragments_the_screen_is_given() {
        let source = std::fs::read_to_string(ui_dir().join(ALLOWED_FILE)).unwrap();
        // `@markdown("…")` の文字列の中の、差し込み `\{…}` を全部取り出す
        let calls: Vec<&str> = source.split("@markdown(").skip(1).collect();
        assert_eq!(calls.len(), 1, "@markdown の呼び出しが増えた");
        let template = calls[0].split(");").next().unwrap();
        let mut inserted = Vec::new();
        let mut rest = template;
        while let Some(start) = rest.find("\\{") {
            let after = &rest[start + 2..];
            let end = after.find('}').unwrap();
            inserted.push(&after[..end]);
            rest = &after[end + 1..];
        }
        assert!(!inserted.is_empty());
        for expression in inserted {
            let allowed = expression == "suffix"
                || expression == "Theme.found-text"
                || (expression.starts_with("parts[") && expression.ends_with(']'));
            assert!(allowed, "差し込む値が変わった: {expression}");
        }
    }
}
