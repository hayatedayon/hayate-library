//! 名前を比べるためのキー。
//!
//! 同じシリーズが「はやて最強！」「ハヤテ最強!」のように書き分けられていても
//! 同じまとまりに入るように、比べる前に書き方の揺れを潰す。潰した形はまとまりを
//! 見分けるキーとしてそのまま SQLite に入る (db::GROUP_KEY) ので、ここを変えると
//! キャッシュの作り直しが必要になる。

/// シリーズ名の末尾から取り除く区切り文字
pub(super) const SERIES_SEPARATORS: [char; 13] = [
    ':', '：', '-', '－', '―', '—', '~', '〜', '～', ',', '、', '・', '/',
];

/// シリーズ名を比べるためのキー。全角英数字と半角、「〜」と「～」、大文字と小文字、
/// 空白の有無、末尾の区切り文字の違いを無視する
pub fn normalize_key(name: &str) -> String {
    let mut key: String = name
        .chars()
        .filter_map(|ch| {
            let ch = match ch {
                '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
                '〜' => '~',
                '―' | '—' => '-',
                _ => ch,
            };
            (!ch.is_whitespace()).then(|| ch.to_ascii_lowercase())
        })
        .collect();
    while key.ends_with(|c: char| SERIES_SEPARATORS.contains(&c)) {
        key.pop();
    }
    key
}
