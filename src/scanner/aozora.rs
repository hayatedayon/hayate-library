//! フォルダに置いただけの青空文庫形式のテキスト (.txt) を見分けて、書誌を読む。
//!
//! 青空文庫のテキストは次の形をしている。
//!
//! ```text
//! 吾輩は猫である          <- 表題。最初の空行までが見出し (副題・原題・著者・翻訳者)
//! 夏目漱石
//!
//! -------------------------  <- 凡例 (記号の説明) を罫線で挟む
//! 【テキスト中に現れる記号について】
//! -------------------------
//!
//! 　吾輩は猫である。        <- 本文
//!
//! 底本：「吾輩は猫である」  <- 底本の記載
//! ```
//!
//! ふつうのフォルダの .txt は本とは限らないので、先頭に凡例があるか、末尾に底本の記載が
//! あるものだけを本とする。読むのは先頭と末尾の少しだけ。符号化 (UTF-8・UTF-16 の BOM・Shift_JIS) と見出しの読み方は
//! Hayate Reader (`src-tauri/src/aozora/text.rs`) とそろえる。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use encoding_rs::{Encoding, SHIFT_JIS, UTF_8};

use super::opf::OpfMetadata;

/// 見出しと凡例を探す、先頭の大きさ。凡例は長い作品でも数 KB
const HEAD_BYTES: u64 = 16 * 1024;
/// 底本の記載を探す、末尾の大きさ。入力・校正の記載まで含めても 1〜2 KB
const TAIL_BYTES: u64 = 8 * 1024;
/// 見出しの行数の上限。これより長く空行が来なければ、1 行目だけを表題とする
const MAX_HEADER_LINES: usize = 8;
/// 罫線は 55 個のハイフン。ダッシュだけでできた、文にしては長すぎる行を罫線とみなす
const MIN_RULE_LENGTH: usize = 10;
const LEGEND: &str = "【テキスト中に現れる記号について】";

/// 青空文庫形式のテキストなら、その書誌。そうでなければ Ok(None)
pub fn read(path: &Path) -> Result<Option<OpfMetadata>, String> {
    let mut file = File::open(path).map_err(|err| format!("テキストを開けません: {err}"))?;
    let size = file
        .metadata()
        .map_err(|err| format!("テキストを読めません: {err}"))?
        .len();
    let head = read_at(&mut file, 0, HEAD_BYTES)?;
    let (head, encoding) = decode_head(&head);
    if !head.contains(LEGEND) && !has_colophon(&head) {
        let Some(start) = tail_start(size) else {
            return Ok(None);
        };
        let tail = read_at(&mut file, start, TAIL_BYTES)?;
        // 先頭の BOM はもう読んだ。末尾は途中なので、符号化は先頭で決めたものを使う
        let (tail, _) = encoding.decode_without_bom_handling(&tail);
        if !has_colophon(&tail) {
            return Ok(None);
        }
    }
    Ok(parse_header(&head))
}

/// 末尾を読み始める位置。先頭の `HEAD_BYTES` 以内なら末尾は読まない (None)。
/// UTF-16 は 2 バイトの組の途中から読まない (`HEAD_BYTES` と `TAIL_BYTES` は偶数)。
/// zip の中のテキスト (`zipbook.rs`) もこの位置で末尾を取る
pub(super) fn tail_start(size: u64) -> Option<u64> {
    (size > HEAD_BYTES).then(|| size.saturating_sub(TAIL_BYTES).max(HEAD_BYTES) & !1)
}

/// 末尾を取るために覚えておく大きさ (`tail_start` の丸めで 1 バイト増える)
pub(super) const TAIL_KEEP_BYTES: usize = TAIL_BYTES as usize + 1;
/// 先頭として読む大きさ
pub(super) const HEAD_KEEP_BYTES: usize = HEAD_BYTES as usize;

/// 青空文庫形式のテキストなら、その書誌。`head` はファイルの先頭 (`HEAD_BYTES` まで)、
/// `tail` は `tail_start` からの末尾 (`TAIL_BYTES` まで。先頭で足りるときは空)。
/// 先頭に凡例があるか、先頭か末尾に底本の記載があるものだけを本とする
pub(super) fn classify(head: &[u8], tail: &[u8]) -> Option<OpfMetadata> {
    let (head, encoding) = decode_head(head);
    // 先頭だけで凡例か底本が見つかれば、末尾のデコードを省く
    if !head.contains(LEGEND) && !has_colophon(&head) {
        if tail.is_empty() {
            return None;
        }
        // 先頭の BOM はもう読んだ。末尾は途中なので、符号化は先頭で決めたものを使う
        let (tail, _) = encoding.decode_without_bom_handling(tail);
        if !has_colophon(&tail) {
            return None;
        }
    }
    parse_header(&head)
}

fn read_at(file: &mut File, start: u64, len: u64) -> Result<Vec<u8>, String> {
    file.seek(SeekFrom::Start(start))
        .map_err(|err| format!("テキストを読めません: {err}"))?;
    let mut bytes = Vec::new();
    file.take(len)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("テキストを読めません: {err}"))?;
    Ok(bytes)
}

/// 先頭を文字にする。青空文庫は Shift_JIS (CP932) で配っているが、テキストエディタを
/// 通したものは UTF-8 のことが多い。UTF-8 として正しければ UTF-8 とする (Shift_JIS の
/// 日本語はまず UTF-8 として正しくならない)。途中で切ったので、末尾の欠けた 1 文字は許す。
/// UTF-8 でなければ、UTF-16 の BOM があれば UTF-16、なければ Shift_JIS
/// (Hayate Reader の `SHIFT_JIS.decode` と同じ)。
/// 2 つめは、使った符号化 (末尾を同じ符号化で読むため)
fn decode_head(bytes: &[u8]) -> (String, &'static Encoding) {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_string(), UTF_8),
        Err(err) if err.error_len().is_none() => {
            let valid = &bytes[..err.valid_up_to()];
            (String::from_utf8_lossy(valid).into_owned(), UTF_8)
        }
        Err(_) => {
            let (text, encoding, _) = SHIFT_JIS.decode(bytes);
            (text.into_owned(), encoding)
        }
    }
}

/// CRLF・LF・CR のどれでも行に分けるイテレータ。青空文庫は CRLF だが、古い Mac の形式は CR だけ
/// (Hayate Reader と同じく、CRLF・LF・CR のどれでも行を分ける)。文字列をコピーしない
fn lines_any(mut rest: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        match rest.find(['\r', '\n']) {
            Some(pos) => {
                let line = &rest[..pos];
                let after = &rest[pos + 1..];
                rest = if rest.as_bytes()[pos] == b'\r' && after.starts_with('\n') {
                    &after[1..]
                } else {
                    after
                };
                Some(line)
            }
            None => {
                let line = rest;
                rest = "";
                Some(line)
            }
        }
    })
}

/// 行頭の「底本：」(字下げの全角空白は無視する)
fn has_colophon(text: &str) -> bool {
    lines_any(text).any(|line| {
        let line = line.trim_start_matches(['\u{3000}', ' ']);
        line.starts_with("底本：") || line.starts_with("底本:")
    })
}

fn is_rule(line: &str) -> bool {
    let mut count = 0;
    for ch in line.chars() {
        if !matches!(ch, '-' | '\u{2010}' | '\u{2015}' | '\u{ff0d}' | '\u{30fc}') {
            return false;
        }
        count += 1;
    }
    count >= MIN_RULE_LENGTH
}

fn is_blank(line: &str) -> bool {
    line.trim_matches(|c: char| c.is_whitespace() || c == '\u{3000}')
        .is_empty()
}

/// 最初の空行か罫線までの見出しから、表題と著者を読む。表題は 1 行目、著者は最後の行。
/// 最後の行が「…訳」で、その前にも 2 行目以降の行があれば翻訳者なので、その前の行を著者とし、
/// 翻訳者も書かれたまま著者に並べる。見出しが 9 行以上なら見出しではないので、著者は無い。
/// 表題が無ければ None。Hayate Reader は著者を 1 つだけ持ち、最初の 1 つを取る
fn parse_header(text: &str) -> Option<OpfMetadata> {
    let header: Vec<&str> = lines_any(text)
        .map(str::trim)
        .take_while(|line| !is_blank(line) && !is_rule(line))
        .take(MAX_HEADER_LINES + 1)
        .collect();
    let (title, rest) = header.split_first()?;
    let authors = match rest {
        _ if header.len() > MAX_HEADER_LINES => Vec::new(),
        [] => Vec::new(),
        [.., author, translator] if translator.ends_with('訳') => {
            vec![author.to_string(), translator.to_string()]
        }
        [.., author] => vec![author.to_string()],
    };
    Some(OpfMetadata {
        title: title.to_string(),
        authors,
        languages: vec!["ja".to_string()],
        ..OpfMetadata::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const SAMPLE: &str = concat!(
        "吾輩は猫である\r\n",
        "夏目漱石\r\n",
        "\r\n",
        "-------------------------------------------------------\r\n",
        "【テキスト中に現れる記号について】\r\n",
        "《》：ルビ\r\n",
        "-------------------------------------------------------\r\n",
        "\r\n",
        "　吾輩《わがはい》は猫である。\r\n",
        "\r\n",
        "底本：「吾輩は猫である」岩波文庫\r\n",
        "入力：誰か\r\n",
    );

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn reads_the_title_and_author_of_a_shift_jis_text() {
        let dir = tempfile::tempdir().unwrap();
        let (bytes, _, _) = SHIFT_JIS.encode(SAMPLE);
        let path = write(dir.path(), "neko.txt", &bytes);
        let metadata = read(&path).unwrap().unwrap();
        assert_eq!(metadata.title, "吾輩は猫である");
        assert_eq!(metadata.authors, ["夏目漱石"]);
        assert_eq!(metadata.languages, ["ja"]);
    }

    /// BOM 付きの UTF-16LE
    fn utf16le(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        bytes
    }

    #[test]
    fn reads_utf16_with_a_bom_and_a_text_with_lone_cr_line_breaks() {
        let dir = tempfile::tempdir().unwrap();
        let utf16 = write(dir.path(), "neko16.txt", &utf16le(SAMPLE));
        let metadata = read(&utf16).unwrap().unwrap();
        assert_eq!(metadata.title, "吾輩は猫である");
        assert_eq!(metadata.authors, ["夏目漱石"]);
        // 凡例の無い長いテキストは、末尾の底本の記載を同じ符号化で読んで本と分かる
        let body = "　本文。\n".repeat(HEAD_BYTES as usize);
        let long = utf16le(&format!(
            "こころ\n夏目漱石\n\n{body}\n底本：「こころ」新潮文庫\n"
        ));
        let path = write(dir.path(), "kokoro16.txt", &long);
        assert_eq!(read(&path).unwrap().unwrap().authors, ["夏目漱石"]);
        let mac = write(
            dir.path(),
            "mac.txt",
            SAMPLE.replace("\r\n", "\r").as_bytes(),
        );
        let metadata = read(&mac).unwrap().unwrap();
        assert_eq!(metadata.title, "吾輩は猫である");
        assert_eq!(metadata.authors, ["夏目漱石"]);
    }

    #[test]
    fn reads_utf8_with_a_bom_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            dir.path(),
            "neko.txt",
            format!("\u{feff}{SAMPLE}").as_bytes(),
        );
        assert_eq!(read(&path).unwrap().unwrap().title, "吾輩は猫である");
    }

    #[test]
    fn a_long_text_is_known_by_the_colophon_at_its_end() {
        let dir = tempfile::tempdir().unwrap();
        // 凡例の無い、先頭の範囲より長いテキスト
        let body = "　本文。\n".repeat(HEAD_BYTES as usize);
        let text = format!("こころ\n夏目漱石\n\n{body}\n底本：「こころ」新潮文庫\n");
        let (bytes, _, _) = SHIFT_JIS.encode(&text);
        let path = write(dir.path(), "kokoro.txt", &bytes);
        let metadata = read(&path).unwrap().unwrap();
        assert_eq!(
            (metadata.title.as_str(), metadata.authors.as_slice()),
            ("こころ", ["夏目漱石".to_string()].as_slice())
        );
    }

    #[test]
    fn a_text_that_is_not_aozora_is_not_a_book() {
        let dir = tempfile::tempdir().unwrap();
        let notes = write(dir.path(), "notes.txt", "買い物\n牛乳\n\n卵\n".as_bytes());
        assert_eq!(read(&notes).unwrap(), None);
        let empty = write(dir.path(), "empty.txt", b"");
        assert_eq!(read(&empty).unwrap(), None);
        // 凡例はあるが表題が無い
        let untitled = write(
            dir.path(),
            "untitled.txt",
            format!("\n{LEGEND}\n").as_bytes(),
        );
        assert_eq!(read(&untitled).unwrap(), None);
    }

    #[test]
    fn a_translator_is_listed_after_the_author() {
        let metadata =
            parse_header("変身\nDIE VERWANDLUNG\nフランツ・カフカ\n原田義人訳\n\n本文").unwrap();
        assert_eq!(metadata.title, "変身");
        assert_eq!(metadata.authors, ["フランツ・カフカ", "原田義人訳"]);
        let untranslated = parse_header("こころ\n――副題――\n夏目漱石\n").unwrap();
        assert_eq!(untranslated.authors, ["夏目漱石"]);
        assert!(parse_header("題名だけ\n").unwrap().authors.is_empty());
        // 見出しにしては長い: 最後の行は著者ではない
        let prose = parse_header(&"一行\n".repeat(20)).unwrap();
        assert_eq!((prose.title.as_str(), prose.authors.len()), ("一行", 0));
    }

    #[test]
    fn a_utf8_head_cut_in_the_middle_of_a_character_is_still_utf8() {
        let bytes = "日本語".as_bytes();
        assert_eq!(decode_head(&bytes[..7]), ("日本".to_string(), UTF_8));
        // "日本語" in Shift_JIS
        let sjis = [0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea];
        assert_eq!(decode_head(&sjis), ("日本語".to_string(), SHIFT_JIS));
        // UTF-16 は BOM で見分ける
        let with_bom = utf16le("日本語");
        assert_eq!(
            decode_head(&with_bom),
            ("日本語".to_string(), encoding_rs::UTF_16LE)
        );
    }

    #[test]
    fn a_rule_is_only_dashes() {
        assert!(is_rule(&"-".repeat(55)));
        assert!(!is_rule("---"));
        assert!(!is_rule("　吾輩は猫である。"));
    }
}

/// 計算の見本 (shared-format/vectors/) に従う。Hayate Reader の aozora/text.rs も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{array, from_hex, string, vectors};

    #[test]
    fn reads_the_encoding_and_header_the_shared_way() {
        let file = vectors("aozora-header");
        for case in array(&file["cases"], "cases") {
            let name = string(&case["name"], "name");
            let (decoded, _) = decode_head(&from_hex(string(&case["hex"], "hex")));
            assert_eq!(
                decoded,
                string(&case["decoded"], "decoded"),
                "aozora-header.json: {name}: decoded"
            );
            // 表題が無いときは None。Reader は空の題名にする
            let (title, authors) = match parse_header(&decoded) {
                Some(metadata) => (metadata.title, metadata.authors),
                None => (String::new(), Vec::new()),
            };
            let expected: Vec<&str> = array(&case["authors"], "authors")
                .iter()
                .map(|author| string(author, "authors"))
                .collect();
            assert_eq!(authors, expected, "aozora-header.json: {name}: authors");
            // Reader が持つ 1 つの著者は、一覧の先頭
            assert_eq!(
                string(&case["author"], "author"),
                expected.first().copied().unwrap_or_default(),
                "aozora-header.json: {name}: author is the first of authors"
            );
            assert_eq!(
                title,
                string(&case["title"], "title"),
                "aozora-header.json: {name}: title"
            );
        }
    }
}
