//! 2 つのアプリで共有するファイルの見本 (リポジトリの `shared-format/`) を使うテストの道具。
//!
//! 見本は Hayate Library と Hayate Reader のリポジトリに同じものを置く。書く側は
//! [`assert_writes`] で、今も見本と同じ形で書くかを確かめ、読む側は [`read`] で見本を
//! 自分の型で読んで、使う値が取れるかを確かめる。どちらもフィールドの名前が片方だけ
//! 変わったこと (読む側では、黙って既定の値になる) を見つけるため。

use serde::de::DeserializeOwned;
use serde::Serialize;

/// 見本の中身
pub fn text(name: &str) -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/shared-format/");
    std::fs::read_to_string(format!("{path}{name}"))
        .unwrap_or_else(|err| panic!("shared-format/{name} を読めません: {err}"))
}

/// 見本を `T` で読む
pub fn read<T: DeserializeOwned>(name: &str) -> T {
    serde_json::from_str(&text(name))
        .unwrap_or_else(|err| panic!("shared-format/{name} を読めません: {err}"))
}

/// 見本を `T` で読んで書き直すと、見本と同じになる (書く側が今も見本の形で書く)。
/// フィールドの名前を変えると、そのフィールドは読むときに落ち、書くときに別の名前になって
/// 食い違う
pub fn assert_writes<T: DeserializeOwned + Serialize>(name: &str) {
    let expected: serde_json::Value = read(name);
    let written = serde_json::to_value(read::<T>(name)).unwrap();
    assert_eq!(
        written, expected,
        "shared-format/{name} と書く形が違います。形を変えたなら、もう片方のアプリの読み取りと、両方のリポジトリの見本を直してください"
    );
}

/// 計算の見本 (`shared-format/vectors/<name>.json`) を JSON の値で読む
pub fn vectors(name: &str) -> serde_json::Value {
    read(&format!("vectors/{name}.json"))
}

/// 「自分より新しい版のファイル」の見本 (`vectors/newer-version.json`) の、`kind` の種類の中身
pub fn newer_file(kind: &str) -> String {
    let found = vectors("newer-version");
    array(&found["files"], "files")
        .iter()
        .find(|file| file["kind"] == kind)
        .map(|file| string(&file["json"], "json").to_string())
        .unwrap_or_else(|| panic!("newer-version.json に {kind} がありません"))
}

/// 見本の中の配列
pub fn array<'a>(value: &'a serde_json::Value, what: &str) -> &'a Vec<serde_json::Value> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("{what} が配列ではありません"))
}

/// 見本の中の文字列
pub fn string<'a>(value: &'a serde_json::Value, what: &str) -> &'a str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{what} が文字列ではありません"))
}

/// 見本の中の数
pub fn number(value: &serde_json::Value, what: &str) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("{what} が 0 以上の整数ではありません"))
}

/// 見本の「バイト列の規則」から、バイト列を作る。`utf8` はその文字列、そうでなければ
/// `length` 個のバイトで、`i` 番目 (0 から) は `(i * mul + add) % mod`。`set` の
/// `[位置, 値]` で上書きする
pub fn bytes_of(spec: &serde_json::Value) -> Vec<u8> {
    if let Some(text) = spec["utf8"].as_str() {
        return text.as_bytes().to_vec();
    }
    let (length, mul, add, modulus) = (
        number(&spec["length"], "length"),
        number(&spec["mul"], "mul"),
        number(&spec["add"], "add"),
        number(&spec["mod"], "mod"),
    );
    let mut bytes: Vec<u8> = (0..length)
        .map(|i| ((i * mul + add) % modulus) as u8)
        .collect();
    for pair in spec["set"].as_array().into_iter().flatten() {
        bytes[number(&pair[0], "set[0]") as usize] = number(&pair[1], "set[1]") as u8;
    }
    bytes
}

/// 16 進の文字列をバイト列にする
pub fn from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("16 進ではありません"))
        .collect()
}

/// 端末の名前 (16 桁の 16 進) の連番。`{from, to}` は両端を含み、`except` の番号は除く
pub fn device_ids(spec: &serde_json::Value) -> Vec<String> {
    let except: Vec<u64> = spec["except"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| number(n, "except"))
        .collect();
    (number(&spec["from"], "from")..=number(&spec["to"], "to"))
        .filter(|n| !except.contains(n))
        .map(|n| format!("{n:016x}"))
        .collect()
}

/// 0..n の並べ方すべて (`all` が false なら、そのままの並びだけ)
pub fn orders(n: usize, all: bool) -> Vec<Vec<usize>> {
    fn rest(left: Vec<usize>, so_far: Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if left.is_empty() {
            out.push(so_far);
            return;
        }
        for i in 0..left.len() {
            let mut next = left.clone();
            let mut taken = so_far.clone();
            taken.push(next.remove(i));
            rest(next, taken, out);
        }
    }
    let mut out = Vec::new();
    if all {
        rest((0..n).collect(), Vec::new(), &mut out);
    } else {
        out.push((0..n).collect());
    }
    out
}

/// `zip-kind.json` の 1 つの項目を、zip に入れる (名前, 中身) の並びにする。`count` のある
/// 項目は名前の `{i}` を 1 から数にして並べる (中身は 1 バイト)。`parts` のある項目は
/// `.txt` で、`parts` をつなげて `encoding` (`utf-8`・`utf-8-bom`・`shift_jis`) で符号化する
pub fn zip_entries(case: &serde_json::Value) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in array(&case["entries"], "entries") {
        let name = string(&entry["name"], "name");
        if let Some(count) = entry["count"].as_u64() {
            for i in 1..=count {
                out.push((name.replace("{i}", &i.to_string()), b"x".to_vec()));
            }
        } else if let Some(parts) = entry["parts"].as_array() {
            let mut text = String::new();
            for part in parts {
                match part.as_str() {
                    Some(part) => text.push_str(part),
                    None => text.push_str(&string(&part["repeat"], "repeat").repeat(number(
                        &part["times"],
                        "times",
                    )
                        as usize)),
                }
            }
            let bytes = match entry["encoding"].as_str().unwrap_or("utf-8") {
                "utf-8" => text.into_bytes(),
                "utf-8-bom" => [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat(),
                "shift_jis" => encoding_rs::SHIFT_JIS.encode(&text).0.into_owned(),
                other => panic!("zip-kind.json: 知らない符号化 {other}"),
            };
            out.push((name.to_string(), bytes));
        } else {
            out.push((name.to_string(), b"x".to_vec()));
        }
    }
    out
}
