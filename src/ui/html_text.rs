//! 説明文の HTML から、画面に出す文字だけを取り出す。
//!
//! 説明文は本を管理するソフトが書いた HTML (<p> や <b> など) だが、ライブラリに含まれる OPF は誰でも
//! 作れるため、<script> や <img onerror> が紛れ込みうる。画面は取り出した文字を Text に
//! 文字として出すだけなので、何が書かれていても実行も読み込みも起きない。ここでは読みやすさ
//! のために、段落と改行と箇条書きの形だけを残す。
//!
//! - スクリプト・スタイル・埋め込みなどは、中身ごと捨てる
//! - 段落 (<p> <div> <h1>…) は空行、<br> は改行、<li> は「• 」で始まる行にする
//! - ほかのタグ (リンクや太字など) は外して、中身の文字だけを残す
//! - 文字参照 (&amp; &nbsp; &#12354; …) は文字に戻す
//! - 空白と改行の連なりは、HTML と同じく 1 つの空白にまとめる

use std::borrow::Cow;

/// 中身ごと捨てるタグ (スクリプト、埋め込み、フォーム部品など)
const DROPPED: &[&str] = &[
    "script", "style", "template", "noscript", "iframe", "frame", "frameset", "object", "embed",
    "applet", "svg", "math", "canvas", "audio", "video", "source", "track", "picture", "img",
    "form", "input", "button", "select", "option", "textarea", "link", "meta", "base", "title",
    "head",
];

/// 段落として前後を空ける (空行を入れる) タグ
const BLOCKS: &[&str] = &[
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "ul",
    "ol",
    "hr",
    "table",
    "section",
    "article",
    "header",
    "footer",
    "pre",
    "dl",
];

/// 行として前で改行するタグ
const LINES: &[&str] = &["tr", "dt", "dd"];

/// 説明文の上限。これより長い説明文は切り詰める (画面は全文を一度に組むため)
const MAX_CHARS: usize = 20_000;

/// 取り出した文字を組み立てる
#[derive(Default)]
struct Builder {
    out: String,
    /// 次に文字を足す前に入れる改行の数 (0: 無し、1: 改行、2: 空行)
    pending_breaks: usize,
    /// 次に文字を足す前に空白を 1 つ入れるか
    pending_space: bool,
}

impl Builder {
    fn text(&mut self, text: &str) {
        for c in text.chars() {
            if c.is_whitespace() {
                // HTML と同じく、空白と改行の連なりは 1 つの空白にまとめる
                self.pending_space = true;
                continue;
            }
            if self.out.is_empty() {
                self.pending_breaks = 0;
                self.pending_space = false;
            } else if self.pending_breaks > 0 {
                self.out.push_str(if self.pending_breaks >= 2 {
                    "\n\n"
                } else {
                    "\n"
                });
                self.pending_breaks = 0;
                self.pending_space = false;
            } else if self.pending_space {
                self.out.push(' ');
                self.pending_space = false;
            }
            self.out.push(c);
        }
    }

    fn line_break(&mut self, breaks: usize) {
        self.pending_breaks = self.pending_breaks.max(breaks);
        self.pending_space = false;
    }

    fn bullet(&mut self) {
        self.line_break(1);
        self.text("•");
        self.pending_space = true;
    }
}

/// 説明文の HTML を、画面に出す文字にする
pub fn to_text(html: &str) -> String {
    let mut builder = Builder::default();
    let mut rest = html;
    // 中身ごと捨てているタグ。閉じタグが来るまで文字を足さない
    let mut dropping: Option<String> = None;

    while !rest.is_empty() {
        let Some(open) = rest.find('<') else {
            if dropping.is_none() {
                builder.text(&unescape(rest));
            }
            break;
        };
        if dropping.is_none() {
            builder.text(&unescape(&rest[..open]));
        }
        rest = &rest[open..];

        // コメントは読み飛ばす
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |end| &after[end + 3..]);
            continue;
        }
        let Some(close) = tag_end(rest) else {
            // 閉じていない < は、その 1 文字だけを文字として出して、後ろを読み続ける
            // (後ろに本物のタグがあれば、それは取り除く)
            if dropping.is_none() {
                builder.text("<");
            }
            rest = &rest[1..];
            continue;
        };
        let tag = &rest[1..close];
        rest = &rest[close + 1..];

        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if name.is_empty() {
            // <!DOCTYPE> や <?xml ?> など
            continue;
        }

        if let Some(dropped) = &dropping {
            if closing && *dropped == name {
                dropping = None;
            }
            continue;
        }
        if DROPPED.contains(&name.as_str()) {
            // <img> のように中身を持たないタグや、自分で閉じたタグは、閉じタグを待たない
            let void = matches!(
                name.as_str(),
                "img" | "input" | "source" | "track" | "link" | "meta" | "base" | "embed"
            ) || tag.trim_end().ends_with('/');
            if !closing && !void {
                dropping = Some(name);
            }
            continue;
        }
        match name.as_str() {
            "br" => builder.line_break(1),
            "li" if !closing => builder.bullet(),
            "li" => builder.line_break(1),
            name if BLOCKS.contains(&name) => builder.line_break(2),
            name if LINES.contains(&name) => builder.line_break(1),
            _ => {}
        }
    }

    let mut text = builder.out;
    if text.chars().count() > MAX_CHARS {
        text = text.chars().take(MAX_CHARS).collect();
        text.push('…');
    }
    text
}

/// `<` で始まる `rest` のタグの終わり (`>` の位置)。属性の値の中の `>` は数えない
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (at, c) in rest.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(at),
            (None, '<') => return None,
            _ => {}
        }
    }
    None
}

/// 文字参照を文字に戻す。読めない参照はそのまま残す
fn unescape(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    match quick_xml::escape::unescape(text) {
        Ok(unescaped) => Cow::Owned(unescaped.replace('\u{a0}', " ")),
        Err(_) => Cow::Borrowed(text),
    }
}

#[cfg(test)]
mod tests {
    use super::to_text;

    #[test]
    fn keeps_paragraphs_line_breaks_and_lists() {
        assert_eq!(
            to_text("<p>一つ目の<b>段落</b>。</p><p>二つ目<br>改行</p><ul><li>項目 1</li><li>項目 2</li></ul>"),
            "一つ目の段落。\n\n二つ目\n改行\n\n• 項目 1\n• 項目 2"
        );
    }

    #[test]
    fn drops_scripts_and_embedded_content_with_their_contents() {
        // 動作確認用の本 (scripts/agent/fixtures.js) の説明文と同じ形
        assert_eq!(
            to_text(
                r#"<p>名前はまだ無い<b>猫</b>の話。</p><script>window.__fixtureXss = 1</script><img src="x" onerror="window.__fixtureXss = 2">"#
            ),
            "名前はまだ無い猫の話。"
        );
        assert_eq!(to_text("<style>p { color: red }</style>本文"), "本文");
        assert_eq!(to_text("<svg><text>絵</text></svg>後"), "後");
    }

    #[test]
    fn unwraps_unknown_tags_and_keeps_their_text() {
        assert_eq!(
            to_text(r#"<a href="javascript:alert(1)" onclick="x()">リンク</a>の文字"#),
            "リンクの文字"
        );
    }

    #[test]
    fn discards_comments_and_attributes_with_angle_brackets() {
        assert_eq!(to_text("前<!-- <script>x</script> -->後"), "前後");
        assert_eq!(to_text(r#"<span title="a>b">中身</span>"#), "中身");
    }

    #[test]
    fn decodes_character_references_and_collapses_whitespace() {
        assert_eq!(to_text("A &amp; B&nbsp;&lt;C&gt; &#12354;"), "A & B <C> あ");
        assert_eq!(to_text("  前\n\n   後  "), "前 後");
        // 文字として書かれた < や > はそのまま
        assert_eq!(to_text("1 < 2"), "1 < 2");
    }

    #[test]
    fn an_unclosed_angle_bracket_is_one_character_and_the_tags_after_it_are_still_removed() {
        // 「<」が閉じないまま次の「<」に当たっても、止まらずに続きを読む
        assert_eq!(to_text("1 < 2 <b>太字</b>の後"), "1 < 2 太字の後");
        assert_eq!(to_text("a < b<script>x</script>c"), "a < bc");
        assert_eq!(to_text("a <p>b</p> < c <i>d</i>"), "a\n\nb\n\n< c d");
        // 引用符が閉じない位置にあっても、後ろのタグを文字のまま出さない
        assert_eq!(to_text("a <\" b <p>c</p>"), "a <\" b\n\nc");
        // 終わりの「<」は文字
        assert_eq!(to_text("x <"), "x <");
        assert_eq!(to_text("<<<"), "<<<");
        // 中身を捨てているタグの中の「<」で、後ろまで捨てない
        assert_eq!(to_text("<script>1 < 2</script>後"), "後");
    }

    #[test]
    fn empty_descriptions_stay_empty() {
        assert_eq!(to_text(""), "");
        assert_eq!(to_text("<p></p><br>"), "");
    }
}
