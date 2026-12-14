//! 本から読む書誌の長さと個数の上限。
//!
//! 書誌 (題名・著者・シリーズ・タグなど) は `metadata.opf` や本のファイルの中にあり、誰でも
//! 作れる。長さも個数も決めずに DB へ入れると、数百 KB の題名 1 つでシリーズの推定が題名の長さの
//! 2 乗で膨らみ、起動のたびに落ちたり止まったりする。走査で読んだ値を、ここの上限で切り詰めて
//! から DB に入れる ([`crate::scanner`] の `OpfMetadata::clamp`)。
//!
//! どれも、実在の本で引っかからない値にしてある (最も長い題名でも 200 字ほど、著者の多い
//! アンソロジーでも 100 人ほど)。長さは Unicode の文字 (`char`) の数。

/// 題名・シリーズ名の文字数
pub const MAX_TITLE_CHARS: usize = 1_000;
/// 著者・出版社の名前 1 つの文字数
pub const MAX_NAME_CHARS: usize = 200;
/// 著者の人数
pub const MAX_AUTHORS: usize = 500;
/// タグ 1 つの文字数
pub const MAX_TAG_CHARS: usize = 100;
/// タグの個数
pub const MAX_TAGS: usize = 200;
/// 言語の記述 1 つの文字数 (BCP 47 の言語タグは 35 字ほどまで)
pub const MAX_LANGUAGE_CHARS: usize = 40;
/// 言語の個数
pub const MAX_LANGUAGES: usize = 8;
/// 出版日の文字数
pub const MAX_DATE_CHARS: usize = 64;
/// 説明文の文字数 (画面に出すのは 20,000 文字まで)
pub const MAX_DESCRIPTION_CHARS: usize = 50_000;

/// `text` を `max` 文字までにして返す。超えたぶんは捨て、切り口の空白を落とす
pub fn clamp_chars(text: &mut String, max: usize) {
    if let Some((end, _)) = text.char_indices().nth(max) {
        text.truncate(end);
        text.truncate(text.trim_end().len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_at_a_character_boundary() {
        // 上限ちょうどなら、そのまま残す
        let mut text = "あいうえお ".to_string();
        clamp_chars(&mut text, 6);
        assert_eq!(text, "あいうえお ");
        let mut text = "あいうえお かきく".to_string();
        clamp_chars(&mut text, 6);
        assert_eq!(text, "あいうえお");
        let mut text = "あいう".to_string();
        clamp_chars(&mut text, 3);
        assert_eq!(text, "あいう");
    }
}
