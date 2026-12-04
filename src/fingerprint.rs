//! 本のファイルの指紋。移動した本を見分けるための値。
//!
//! 読書位置・しおり・手で付けた状態は、本をパスで覚えている。ところがパスは思いのほか
//! よく変わる。本を管理するソフトは題名や著者を直すと本のフォルダの名前を変えるし、利用者が
//! フォルダを整理することもある。そこで記録には、ファイルの中身から作る指紋も持たせ、
//! パスで見つからないときは指紋で探す (crate::moved_books)。
//!
//!   v1:<長さの 16 進>:<FNV-1a 64 (長さ 8 バイト LE、先頭 64 KiB、末尾 64 KiB) の 16 進>
//!
//! 先頭と末尾は重ならないようにし、128 KiB 以下のファイルは丸ごと使う。ZIP (EPUB・CBZ)
//! の末尾は中の全ファイルの CRC を並べた目録なので、別の本がたまたま同じ値になることは
//! まず無く、しかも本の大きさにかかわらず 2 回の短い読み込みで済む。
//!
//! Hayate Reader も同じ値を作って共有ファイルに書く (Reader 側の
//! `src-tauri/src/fingerprint.rs`)。定義は両方のアプリで同じでなければならず、変えるときは
//! 版 (v1) を上げる。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// ファイルの両端から読む長さ
const SAMPLE_BYTES: u64 = 64 * 1024;
const VERSION: &str = "v1";

/// `path` のファイルの指紋。読めなければ None
pub fn of_file(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    of_reader(&mut file, len).ok()
}

/// `reader` から読める `len` バイトの指紋
pub fn of_reader(reader: &mut (impl Read + Seek), len: u64) -> std::io::Result<String> {
    let mut hash = Fnv1a::default();
    hash.write(&len.to_le_bytes());

    let head = len.min(SAMPLE_BYTES);
    let tail = (len - head).min(SAMPLE_BYTES);
    let mut buffer = vec![0u8; head as usize];
    reader.seek(SeekFrom::Start(0))?;
    reader.read_exact(&mut buffer)?;
    hash.write(&buffer);
    if tail > 0 {
        buffer.resize(tail as usize, 0);
        reader.seek(SeekFrom::Start(len - tail))?;
        reader.read_exact(&mut buffer)?;
        hash.write(&buffer);
    }
    Ok(format!("{VERSION}:{len:x}:{:016x}", hash.0))
}

/// 指紋を作ったファイルの長さ。本を全部読まずに候補を絞るのに使う
pub fn length_of(fingerprint: &str) -> Option<u64> {
    let mut parts = fingerprint.split(':');
    if parts.next()? != VERSION {
        return None;
    }
    u64::from_str_radix(parts.next()?, 16).ok()
}

/// 共有ファイルから読んだ値が指紋の形をしているか。違うものは比べずに捨てる
pub fn is_valid(fingerprint: &str) -> bool {
    let mut parts = fingerprint.split(':');
    parts.next() == Some(VERSION)
        && parts.next().is_some_and(|len| {
            !len.is_empty() && len.len() <= 16 && len.bytes().all(|b| b.is_ascii_hexdigit())
        })
        && parts
            .next()
            .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        && parts.next().is_none()
}

/// `bytes` の FNV-1a 64 を 16 桁の 16 進で。Hayate Reader が本ごとのしおりのファイルに
/// 付ける名前 (crate::annotations) で、Reader 側の同名の関数と同じ値になる
pub fn hash_hex(bytes: &[u8]) -> String {
    let mut hash = Fnv1a::default();
    hash.write(bytes);
    format!("{:016x}", hash.0)
}

/// FNV-1a (64 ビット)。小さく、Rust の版で変わらず (標準の Hasher は変わりうる)、
/// 両方のアプリで同じに書ける
struct Fnv1a(u64);

impl Default for Fnv1a {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv1a {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn of_bytes(bytes: &[u8]) -> String {
        of_reader(&mut Cursor::new(bytes), bytes.len() as u64).unwrap()
    }

    /// Hayate Reader の fingerprint.rs と同じ値を確かめる。片方だけを変えると、
    /// 2 つのアプリで本を見分けられなくなる
    #[test]
    fn matches_the_shared_definition() {
        assert_eq!(of_bytes(b""), "v1:0:a8c7f832281a39c5");
        assert_eq!(of_bytes(b"hayate"), "v1:6:da01564fe7117561");
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(of_bytes(&big), "v1:493e0:cf102c54f57b9c54");
    }

    /// Reader の fingerprint.rs と同じ値。しおりのファイルはこの名前で探す
    #[test]
    fn hashes_names_the_way_both_apps_do() {
        assert_eq!(hash_hex(b""), "cbf29ce484222325");
        assert_eq!(hash_hex(b"a"), "af63dc4c8601ec8c");
        assert_eq!(hash_hex("/本/猫.epub".as_bytes()), "24e372dc02628e79");
    }

    #[test]
    fn only_the_ends_of_a_large_file_count() {
        let mut a: Vec<u8> = vec![1; 400_000];
        let b = a.clone();
        a[200_000] = 2;
        assert_eq!(of_bytes(&a), of_bytes(&b));
        a[10] = 2;
        assert_ne!(of_bytes(&a), of_bytes(&b));
    }

    #[test]
    fn reads_a_file_and_knows_its_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.epub");
        std::fs::write(&path, b"hayate").unwrap();
        let fingerprint = of_file(&path).unwrap();
        assert_eq!(fingerprint, "v1:6:da01564fe7117561");
        assert_eq!(length_of(&fingerprint), Some(6));
        assert!(is_valid(&fingerprint));
        assert!(of_file(&dir.path().join("missing.epub")).is_none());
    }

    #[test]
    fn only_well_formed_fingerprints_are_valid() {
        assert!(!is_valid(""));
        assert!(!is_valid("v2:6:da01564fe7117561"));
        assert!(!is_valid("v1::da01564fe7117561"));
        assert!(!is_valid("v1:6:da01"));
        assert!(!is_valid("v1:6:da01564fe7117561:x"));
        assert_eq!(length_of("nope"), None);
    }
}

/// 計算の見本 (shared-format/vectors/) に従う。Hayate Reader の fingerprint.rs も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{array, bytes_of, string, vectors};
    use std::io::Cursor;

    #[test]
    fn fingerprints_the_shared_vectors() {
        let file = vectors("fingerprint");
        for case in array(&file["fingerprints"], "fingerprints") {
            let name = string(&case["name"], "name");
            let bytes = bytes_of(&case["bytes"]);
            let got = of_reader(&mut Cursor::new(&bytes), bytes.len() as u64).unwrap();
            assert_eq!(
                got,
                case["fingerprint"].as_str().unwrap(),
                "fingerprint.json: {name}"
            );
        }
    }

    #[test]
    fn judges_the_shared_vectors_of_fingerprint_text() {
        let file = vectors("fingerprint");
        for case in array(&file["validity"], "validity") {
            let value = string(&case["value"], "value");
            assert_eq!(
                is_valid(value),
                case["isValid"].as_bool().unwrap(),
                "fingerprint.json: is_valid({value:?})"
            );
            assert_eq!(
                length_of(value),
                case["lengthOf"].as_u64(),
                "fingerprint.json: length_of({value:?})"
            );
        }
    }

    #[test]
    fn hashes_the_shared_vectors_of_names() {
        let file = vectors("names");
        for case in array(&file["hashes"], "hashes") {
            let text = string(&case["text"], "text");
            assert_eq!(
                hash_hex(text.as_bytes()),
                case["hash"].as_str().unwrap(),
                "names.json: hash_hex({text:?})"
            );
        }
    }
}
