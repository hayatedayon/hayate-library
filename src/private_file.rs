//! このアプリが読み書きする小さな JSON ファイルの扱い。
//!
//! 設定 (settings.json)、手で付けた読書状態 (reading-marks.json)、読了の控え
//! (reading-history.json)、ウィンドウの大きさ (window-state.json) はこのアプリのデータ
//! フォルダに、次の巻 (library-next.json) は Hayate Reader との共有フォルダに書く。
//! Reader が書く共有ファイル (読書位置・しおりとメモ) は読むだけ。どれも同じ扱いにする。
//!
//! - 読むときはシンボリックリンクを辿らず、上限より大きいものは読まない。表示のために読む
//!   ([`read_json`]) ときは、無いもの・壊れているものを「記録なし」として扱い、画面の表示は
//!   止めない
//! - 書き直すために読む ([`read_versioned_for_update`]) ときは、今読めないものをエラーにし、
//!   使えないものは脇へ移してから空で始める。どちらも、読めなかったファイルを空として
//!   丸ごと上書きし、記録をすべて失わないように (Hayate Reader の shared_file.rs と同じ決まり)
//! - 書くときは一時ファイルに書いてから置き換える (読む側が書きかけを読まないように)。
//!   フォルダとファイルは本人だけが読み書きできるようにする

use std::fs;
use std::io::{self, BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

/// ファイルを読めなかった理由
#[derive(Debug)]
pub enum ReadError {
    /// あるが、今は読めなかった (権限・ほかのプログラムが掴んでいる・ディスクの不調など)。
    /// 上書きすると中身が失われる
    Io(std::io::Error),
    /// 読めたが使えない。通常のファイルでない・大きすぎる・解析できない
    Unusable(String),
    /// 読めるが、このビルドが知るより新しい版のビルドが書いたもの (`version`)。壊れてはいないので、
    /// 解釈も、書き直しも、脇への移動もしない。値は、ファイルの版
    Newer(u64),
}

/// 書き直しが、新しい版のファイルのために断られたときのエラー (`ErrorKind::Unsupported`)
pub fn newer_error(file: &Path, found: u64, known: u32) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!(
            "{} was written by a newer version of the app (format {found}, this build knows {known}); left as it is",
            file.display()
        ),
    )
}

/// 中身が `known` より新しい `version` を持つか。最上位が JSON のオブジェクトのときだけ見る
/// (欄を読み飛ばすだけで、中身を貯めない)。型が合わない `version` は新しいとはみなさず、
/// 本来の読み込みで使えないものになる (Hayate Reader の shared_file.rs の `newer_version` と
/// 同じ。共通の見本 shared-format/vectors/newer-version.json で確かめる)
pub fn newer_version(data: &[u8], known: u32) -> Option<u64> {
    if data.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    serde_json::from_slice::<VersionProbe>(data)
        .ok()?
        .newer_than(known)
}

#[derive(serde::Deserialize)]
struct VersionProbe {
    version: Option<serde_json::Value>,
}

impl VersionProbe {
    fn newer_than(self, known: u32) -> Option<u64> {
        self.version?.as_u64().filter(|v| *v > u64::from(known))
    }
}

/// 同期で以前のファイルを丸ごとメモリに読まずに、同じ版の確認をする。
pub(crate) fn newer_version_in(mut data: impl BufRead, known: u32) -> io::Result<Option<u64>> {
    loop {
        let bytes = data.fill_buf()?;
        if bytes.is_empty() {
            return Ok(None);
        }
        if let Some(index) = bytes.iter().position(|byte| !byte.is_ascii_whitespace()) {
            if bytes[index] != b'{' {
                return Ok(None);
            }
            data.consume(index);
            break;
        }
        let len = bytes.len();
        data.consume(len);
    }
    match serde_json::from_reader::<_, VersionProbe>(data) {
        Ok(probe) => Ok(probe.newer_than(known)),
        Err(error) if error.is_io() => Err(error.into()),
        Err(_) => Ok(None),
    }
}

/// ファイルを読んで解析する。無ければ Ok(None)。版は見ない
pub fn read_json_checked<T: DeserializeOwned>(
    file: &Path,
    max_bytes: u64,
) -> Result<Option<T>, ReadError> {
    read_checked(file, max_bytes, None)
}

/// `read_json_checked` と同じだが、`known` より新しい `version` のファイルは `ReadError::Newer`
pub fn read_versioned_checked<T: DeserializeOwned>(
    file: &Path,
    max_bytes: u64,
    known: u32,
) -> Result<Option<T>, ReadError> {
    read_checked(file, max_bytes, Some(known))
}

fn read_checked<T: DeserializeOwned>(
    file: &Path,
    max_bytes: u64,
    known: Option<u32>,
) -> Result<Option<T>, ReadError> {
    let meta = match fs::symlink_metadata(file) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(ReadError::Io(err)),
    };
    if !meta.file_type().is_file() {
        return Err(ReadError::Unusable("not a regular file".into()));
    }
    if meta.len() > max_bytes {
        return Err(ReadError::Unusable(format!("{} bytes", meta.len())));
    }
    let data = fs::read(file).map_err(ReadError::Io)?;
    if let Some(found) = known.and_then(|known| newer_version(&data, known)) {
        return Err(ReadError::Newer(found));
    }
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|err| ReadError::Unusable(err.to_string()))
}

/// 表示のために読む。無い・通常のファイルでない・大きすぎる・解析できない・読めない
/// ときは None。無いとき以外は、理由をログに残す。版は見ない
pub fn read_json<T: DeserializeOwned>(file: &Path, max_bytes: u64) -> Option<T> {
    show(read_json_checked(file, max_bytes), file)
}

/// `read_json` と同じだが、`known` より新しい `version` のファイルは、解釈せず None
pub fn read_versioned<T: DeserializeOwned>(file: &Path, max_bytes: u64, known: u32) -> Option<T> {
    show(read_versioned_checked(file, max_bytes, known), file)
}

fn show<T>(read: Result<Option<T>, ReadError>, file: &Path) -> Option<T> {
    match read {
        Ok(value) => value,
        Err(ReadError::Io(err)) => {
            eprintln!("hayate-library: {} を読めません: {err}", file.display());
            None
        }
        Err(ReadError::Unusable(reason)) => {
            eprintln!("hayate-library: {} を使えません: {reason}", file.display());
            None
        }
        Err(ReadError::Newer(found)) => {
            eprintln!(
                "hayate-library: {} は新しい版 ({found}) のアプリが書いたので、使いません",
                file.display()
            );
            None
        }
    }
}

/// 書き直すために読む。無ければ `T::default()`。今読めないものは空ではなくエラーにし、
/// 使えないものは先に脇 (`<名前>.<時刻>.broken.json`) へ移してから `T::default()` で始める。
/// どちらも、読めなかったファイルを 1 件だけの記録で置き換えてしまわないように。
/// `known` より新しい `version` のファイルは、脇へ移さず書き直しを断る
/// (`ErrorKind::Unsupported` のエラー)
pub fn read_versioned_for_update<T: DeserializeOwned + Default>(
    file: &Path,
    max_bytes: u64,
    known: u32,
) -> std::io::Result<T> {
    match read_versioned_checked(file, max_bytes, known) {
        Ok(value) => Ok(value.unwrap_or_default()),
        Err(ReadError::Io(err)) => Err(err),
        Err(ReadError::Newer(found)) => Err(newer_error(file, found, known)),
        Err(ReadError::Unusable(reason)) => {
            let aside = set_aside(file)?;
            eprintln!(
                "hayate-library: {} を使えないので {} に移し、空から始めます: {reason}",
                file.display(),
                aside.display()
            );
            Ok(T::default())
        }
    }
}

/// ファイルを隣の専用の名前 (`reading-marks.1767225600.broken.json` など) に移し、移した先を返す
fn set_aside(file: &Path) -> std::io::Result<PathBuf> {
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    let stem = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut aside = dir.join(format!("{stem}.{secs}.broken.json"));
    let mut n = 1;
    while fs::symlink_metadata(&aside).is_ok() {
        aside = dir.join(format!("{stem}.{secs}-{n}.broken.json"));
        n += 1;
    }
    fs::rename(file, &aside)?;
    Ok(aside)
}

/// 値を JSON にしてファイルを丸ごと置き換える。フォルダが無ければ本人だけのものとして作る
pub fn write_json<T: Serialize>(file: &Path, value: &T) -> std::io::Result<()> {
    write_json_within(file, value, u64::MAX)
}

/// `write_json` と同じだが、`max_bytes` を超えるなら書かずにエラーを返す。
/// `read_json` が読まない大きさのファイルを書くと、次に読んだときに空として扱われ、
/// その後の保存で中身がすべて消えてしまうので、書く前に止める
pub fn write_json_within<T: Serialize>(
    file: &Path,
    value: &T,
    max_bytes: u64,
) -> std::io::Result<()> {
    let data = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    if data.len() as u64 > max_bytes {
        return Err(std::io::Error::other(format!(
            "{} would be {} bytes, over its limit of {max_bytes}",
            file.display(),
            data.len()
        )));
    }
    if let Some(dir) = file.parent() {
        ensure_private_dir(dir)?;
    }
    write_private_file_atomically(file, &data)
}

/// 他の利用者に読まれないよう、本人だけが使えるディレクトリにする
pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// 書きかけのファイルを読まれないよう、一時ファイルに書いてから置き換える
pub fn write_private_file_atomically(file: &Path, data: &[u8]) -> std::io::Result<()> {
    replace_private_file(file, |temporary| {
        temporary.write_all(data)?;
        Ok(true)
    })
}

/// 一時ファイルに JSON を少しずつ書く。上限を超える記録は公開しない。
pub(crate) fn write_json_to(
    file: &mut fs::File,
    value: &impl Serialize,
    max_bytes: u64,
) -> io::Result<()> {
    struct Limited<W> {
        inner: W,
        remaining: u64,
    }

    impl<W: Write> Write for Limited<W> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() as u64 > self.remaining {
                return Err(io::Error::other("JSON data exceeds its size limit"));
            }
            let written = self.inner.write(bytes)?;
            self.remaining -= written as u64;
            Ok(written)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    let mut writer = Limited {
        inner: BufWriter::new(file),
        remaining: max_bytes,
    };
    serde_json::to_writer_pretty(&mut writer, value).map_err(io::Error::other)?;
    writer.flush()
}

/// 準備に成功して true を返した場合だけ、一時ファイルで目的のファイルを置き換える。
pub(crate) fn replace_private_file(
    file: &Path,
    prepare: impl FnOnce(&mut fs::File) -> io::Result<bool>,
) -> io::Result<()> {
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("file");
    let tmp = dir.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));

    let mut options = fs::OpenOptions::new();
    // create_new: 既存のファイルやシンボリックリンクを経由して書き込まない
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut handle = options.open(&tmp)?;
    let result = prepare(&mut handle).and_then(|replace| {
        if !replace {
            return Ok(false);
        }
        handle.sync_all()?;
        drop(handle);
        fs::rename(&tmp, file)?;
        Ok(true)
    });
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(&tmp);
    }
    result.map(|_| ())
}

/// 文字数で切り詰める (バイトの途中で切らない)
pub fn clamp_chars(value: String, max_chars: usize) -> String {
    match value.char_indices().nth(max_chars) {
        Some((end, _)) => value[..end].to_string(),
        None => value,
    }
}

/// 0〜1 に収める。数でないものは 0
pub fn clamp_fraction(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, serde::Deserialize, Serialize)]
    struct Sample {
        value: u32,
    }

    #[test]
    fn writes_privately_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested").join("sample.json");
        assert_eq!(read_json::<Sample>(&file, 1024), None);
        write_json(&file, &Sample { value: 3 }).unwrap();
        assert_eq!(read_json::<Sample>(&file, 1024), Some(Sample { value: 3 }));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_broken_or_oversized_file_reads_as_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.json");
        fs::write(&file, b"{ broken").unwrap();
        assert_eq!(read_json::<Sample>(&file, 1024), None);
        fs::write(&file, br#"{"value": 1}"#).unwrap();
        assert_eq!(read_json::<Sample>(&file, 4), None);
    }

    #[derive(Debug, Default, PartialEq, serde::Deserialize, Serialize)]
    struct Counted {
        value: u32,
    }

    #[test]
    fn reading_for_update_starts_empty_only_when_there_is_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.json");
        assert_eq!(
            read_versioned_for_update::<Counted>(&file, 1024, 1).unwrap(),
            Counted::default()
        );
        write_json(&file, &Counted { value: 5 }).unwrap();
        assert_eq!(
            read_versioned_for_update::<Counted>(&file, 1024, 1).unwrap(),
            Counted { value: 5 }
        );
    }

    #[test]
    fn a_broken_file_is_set_aside_before_starting_afresh() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.json");
        fs::write(&file, b"{ broken").unwrap();
        assert_eq!(
            read_versioned_for_update::<Counted>(&file, 1024, 1).unwrap(),
            Counted::default()
        );
        assert!(!file.exists());
        let kept: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].starts_with("sample.") && kept[0].ends_with(".broken.json"));
        assert_eq!(
            fs::read(dir.path().join(&kept[0])).unwrap(),
            b"{ broken".to_vec()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_read_now_is_an_error_for_update() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.json");
        write_json(&file, &Counted { value: 5 }).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        // root はどのファイルも読めるので、確かめられない
        if fs::read(&file).is_ok() {
            return;
        }
        assert!(read_versioned_for_update::<Counted>(&file, 1024, 1).is_err());
        assert_eq!(read_json::<Counted>(&file, 1024), None);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            read_json::<Counted>(&file, 1024),
            Some(Counted { value: 5 })
        );
    }

    #[test]
    fn clamps_text_and_fractions() {
        assert_eq!(clamp_chars("長い文字列".into(), 2), "長い");
        assert_eq!(clamp_fraction(f64::NAN), 0.0);
        assert_eq!(clamp_fraction(-1.0), 0.0);
        assert_eq!(clamp_fraction(0.5), 0.5);
    }
}

/// 自分より新しい版のファイルの見本 (shared-format/vectors/newer-version.json)。Hayate Reader の
/// shared_file.rs も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{array, number, string, vectors};

    #[test]
    fn a_newer_version_is_told_from_the_rest() {
        let found = vectors("newer-version");
        for case in array(&found["probe"], "probe") {
            let name = string(&case["name"], "name");
            let json = string(&case["json"], "json");
            let known = number(&case["known"], "known") as u32;
            assert_eq!(
                newer_version(json.as_bytes(), known).is_some(),
                case["newer"].as_bool().expect("newer"),
                "newer-version.json: {name}"
            );
        }
    }

    #[derive(Debug, Default, PartialEq, serde::Deserialize)]
    #[serde(default)]
    struct Sample {
        value: u32,
    }

    #[test]
    fn a_broken_file_is_set_aside_once_not_at_every_start() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.json");
        fs::write(&file, b"{ not json").unwrap();
        for round in 0..3 {
            let read = read_versioned_for_update::<Sample>(&file, 1024, 1).unwrap();
            // 空から始めた後の書き込み (次の起動のときには、ファイルは壊れていない)
            assert_eq!(
                read,
                if round == 0 {
                    Sample::default()
                } else {
                    Sample { value: 1 }
                }
            );
            fs::write(&file, br#"{"value": 1}"#).unwrap();
        }
        // 読むだけ (表示や取り込み) では、何も移さない
        fs::write(&file, b"{ not json").unwrap();
        for _ in 0..3 {
            let _ = read_versioned::<Sample>(&file, 1024, 1);
        }
        let asides = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".broken.json"))
            .count();
        assert_eq!(asides, 1, "only the first broken file was set aside");
        assert!(file.exists());
    }

    #[test]
    fn a_newer_file_is_not_read_written_over_or_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.json");
        let body = br#"{"version": 9, "value": "a shape this build does not know"}"#;
        fs::write(&file, body).unwrap();

        assert!(matches!(
            read_versioned_checked::<Sample>(&file, 1024, 1),
            Err(ReadError::Newer(9))
        ));
        assert!(read_versioned::<Sample>(&file, 1024, 1).is_none());
        let err = read_versioned_for_update::<Sample>(&file, 1024, 1).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(fs::read(&file).unwrap(), body);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        for ok in [r#"{"version": 1, "value": 3}"#, r#"{"value": 3}"#] {
            fs::write(&file, ok).unwrap();
            assert_eq!(
                read_versioned::<Sample>(&file, 1024, 1),
                Some(Sample { value: 3 })
            );
        }
    }

    #[test]
    fn a_broken_file_is_still_set_aside_when_versions_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.json");
        for (n, broken) in [
            &b""[..],
            b"{\"version\": 1, \"va",
            b"\xef\xbb\xbf{\"value\": 3}",
            b"\xff\xfe{\0\"\0v\0",
            b"{\"value\": \"\x93\xfa\x96\x7b\"}",
        ]
        .into_iter()
        .enumerate()
        {
            fs::write(&file, broken).unwrap();
            let read = read_versioned_for_update::<Sample>(&file, 1024, 1).unwrap();
            assert_eq!(read, Sample::default());
            assert!(!file.exists(), "case {n}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), n + 1, "case {n}");
        }
    }
}
