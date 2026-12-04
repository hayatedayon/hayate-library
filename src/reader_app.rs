//! Hayate Reader を探して、本を渡す。
//!
//! 既定のアプリで開く (opener.rs) と、`.epub` の関連付けが別のリーダーのときは
//! Hayate Reader に届かず、読書位置の連携も働かない。そこで Reader の場所が分かれば、
//! それを直接起動して本を渡す。
//!
//! 場所は次の順に探す。
//!
//! 1. Reader が起動時に共有フォルダへ書く `reader-app.json`。AppImage や Portable 版の
//!    ように、決まった場所に無い Reader もこれで見つかる。書くのは Reader だけ
//! 2. インストーラが入れる決まった場所 (OS ごと)
//!
//! どちらも「Hayate Reader らしい名前の、実在する実行ファイル (macOS はアプリ)」
//! でなければ使わない。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

const FILE_NAME: &str = "reader-app.json";
/// Reader が書くこのファイルの版 (Reader 側の FORMAT_VERSION)。これより新しい版のファイルは、
/// 形が変わっているかもしれないので使わない (登録が無いのと同じ)
const READER_FORMAT_VERSION: u32 = 1;
/// これより大きいものは壊れているとみなして読まない
const MAX_FILE_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
struct Registration {
    executable: String,
}

/// Reader の場所。共有フォルダ (`shared_dir`) の登録を先に見る
pub fn find(shared_dir: &Path) -> Option<PathBuf> {
    registered(shared_dir).or_else(|| candidates().into_iter().find(|path| is_reader(path)))
}

/// Reader に渡すしおりの名前の長さの上限。Reader 側も同じ上限で受け取る
const MAX_BOOKMARK_ID_CHARS: usize = 64;

/// Reader に渡してよいしおりの名前か。Reader の付ける名前 (`bm-<時刻>-<乱数>`) は
/// 英数字とハイフンだけなので、それ以外の文字を含むものは渡さない
pub fn is_bookmark_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_BOOKMARK_ID_CHARS
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Reader を起動して本を渡す。シェルは介さない。
/// Reader は単一インスタンスなので、起動中なら開いているウィンドウで本が開く。
/// `bookmark` を渡すと、Reader はそのしおりの位置で本を開く (`--bookmark=<id>`)
pub fn open(reader: &Path, book: &Path, bookmark: Option<&str>) -> std::io::Result<()> {
    let bookmark = bookmark.filter(|id| is_bookmark_id(id));
    let mut command = if reader.extension().is_some_and(|ext| ext == "app") {
        let mut open = Command::new("open");
        match bookmark {
            // 引数を渡すには新しいプロセスとして起動する (-n)。起動済みの Reader があれば、
            // 単一インスタンスの仕組みで引数ごとそちらに渡って、こちらはすぐ終わる
            Some(id) => {
                open.arg("-n")
                    .arg("-a")
                    .arg(reader)
                    .arg("--args")
                    .arg(format!("--bookmark={id}"))
                    .arg(book);
            }
            None => {
                open.arg("-a").arg(reader).arg(book);
            }
        }
        open
    } else {
        let mut direct = Command::new(reader);
        if let Some(id) = bookmark {
            direct.arg(format!("--bookmark={id}"));
        }
        direct.arg(book);
        direct
    };
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // 終わるのを待つ役を置かないと、Unix では終わった子がゾンビとして残る
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn registered(shared_dir: &Path) -> Option<PathBuf> {
    let file = shared_dir.join(FILE_NAME);
    let meta = fs::symlink_metadata(&file).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let data = fs::read(&file).ok()?;
    if crate::private_file::newer_version(&data, READER_FORMAT_VERSION).is_some() {
        return None;
    }
    let registration: Registration = serde_json::from_slice(&data).ok()?;
    let path = PathBuf::from(registration.executable);
    is_reader(&path).then_some(path)
}

/// 絶対パスで、名前が Hayate Reader のもので、実在して起動できるか
fn is_reader(path: &Path) -> bool {
    if !path.is_absolute() || !has_reader_name(path) {
        return false;
    }
    // /usr/bin の実行ファイルはシンボリックリンクのこともあるので辿る
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if path.extension().is_some_and(|ext| ext == "app") {
        return cfg!(target_os = "macos") && meta.is_dir();
    }
    meta.is_file() && is_executable(&meta)
}

/// "hayate-reader"・"Hayate Reader.exe"・"Hayate Reader.app"・
/// "hayate-reader_0.1.0_amd64.AppImage" のような名前
fn has_reader_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let squashed: String = name
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .flat_map(char::to_lowercase)
        .collect();
    squashed.starts_with("hayatereader")
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &fs::Metadata) -> bool {
    true
}

/// インストーラが Reader を入れる場所
fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "linux")]
    {
        // .deb / .rpm は /usr/bin に入れる
        if let Some(path) = std::env::var_os("PATH") {
            out.extend(std::env::split_paths(&path).map(|dir| dir.join("hayate-reader")));
        }
        out.push(PathBuf::from("/usr/bin/hayate-reader"));
    }
    #[cfg(target_os = "macos")]
    {
        out.push(PathBuf::from("/Applications/Hayate Reader.app"));
        if let Some(home) = std::env::var_os("HOME") {
            out.push(Path::new(&home).join("Applications/Hayate Reader.app"));
        }
    }
    #[cfg(windows)]
    {
        // NSIS はユーザーごと (%LOCALAPPDATA%)、MSI は Program Files に入れる
        let roots = ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(std::env::var_os)
            .flat_map(|root| {
                let root = PathBuf::from(root);
                [
                    root.join("Hayate Reader"),
                    root.join("Programs").join("Hayate Reader"),
                ]
            })
            .collect::<Vec<_>>();
        for dir in roots {
            out.push(dir.join("hayate-reader.exe"));
            out.push(dir.join("Hayate Reader.exe"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_the_names_the_reader_ships_under() {
        for name in [
            "hayate-reader",
            "Hayate Reader.exe",
            "hayate-reader.exe",
            "Hayate Reader.app",
            "hayate-reader_0.1.0_amd64.AppImage",
        ] {
            assert!(has_reader_name(Path::new(name)), "{name}");
        }
        for name in ["sh", "hayate-library", "reader", "bash.hayate-reader"] {
            assert!(!has_reader_name(Path::new(name)), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn uses_the_registered_reader_only_when_it_is_real() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("hayate-reader");
        let register = |path: &Path| {
            let json = serde_json::json!({ "version": 1, "executable": path });
            fs::write(dir.path().join(FILE_NAME), json.to_string()).unwrap();
        };

        // 登録が無い
        assert_eq!(registered(dir.path()), None);

        // 登録されたファイルがまだ無い
        register(&exe);
        assert_eq!(registered(dir.path()), None);

        // 実行できないもの
        fs::write(&exe, "").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(registered(dir.path()), None);

        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(registered(dir.path()), Some(exe.clone()));

        // Reader ではない名前のものは起動しない
        let sh = dir.path().join("sh");
        fs::write(&sh, "").unwrap();
        fs::set_permissions(&sh, fs::Permissions::from_mode(0o755)).unwrap();
        register(&sh);
        assert_eq!(registered(dir.path()), None);

        // 相対パスも使わない
        fs::write(
            dir.path().join(FILE_NAME),
            r#"{ "executable": "hayate-reader" }"#,
        )
        .unwrap();
        assert_eq!(registered(dir.path()), None);
    }

    #[test]
    fn passes_only_bookmark_ids_the_reader_makes() {
        assert!(is_bookmark_id("bm-m1abc2-x9y8z7"));
        // Reader のマーカーも同じ形の名前で渡す
        assert!(is_bookmark_id("hl-m1abc2-x9y8z7"));
        for bad in ["", "a b", "../x", "a=b", "<script>", &"a".repeat(65)] {
            assert!(!is_bookmark_id(bad), "{bad}");
        }
    }

    #[test]
    fn a_broken_registration_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE_NAME), "{ not json").unwrap();
        assert_eq!(registered(dir.path()), None);
    }
}

/// Hayate Reader と共有する形 (shared-format/)
#[cfg(test)]
mod shared_format_tests {
    use super::*;

    #[test]
    fn reads_the_registration_the_reader_writes() {
        let registration: Registration = crate::shared_format::read("reader-app.json");
        assert_eq!(registration.executable, "/opt/hayate-reader/hayate-reader");
    }
}

/// 計算の見本 (shared-format/vectors/) に従う。Hayate Reader の app_location.rs・lib.rs も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{array, number, string, vectors};

    #[test]
    fn names_and_limits_are_the_shared_ones() {
        let c = vectors("constants");
        assert_eq!(FILE_NAME, string(&c["files"]["readerApp"], "readerApp"));
        assert_eq!(
            MAX_BOOKMARK_ID_CHARS as u64,
            number(&c["limits"]["bookmarkIdBytes"], "bookmarkIdBytes")
        );
    }

    #[test]
    fn hands_the_reader_the_shared_bookmark_ids() {
        let file = vectors("bookmark-id");
        for case in array(&file["cases"], "cases") {
            let id = string(&case["id"], "id");
            assert_eq!(
                is_bookmark_id(id),
                case["accepted"].as_bool().unwrap(),
                "bookmark-id.json: {id:?}"
            );
        }
    }
}

/// 自分より新しい版のファイル (shared-format/vectors/newer-version.json)。Reader の実行ファイルかは
/// 実行権限で決める (`is_reader`) ので、確かめるのは Unix だけ (Windows には、このモジュールに
/// 動かせるテストが無い)
#[cfg(all(test, unix))]
mod newer_version_tests {
    use super::*;

    #[test]
    fn a_registration_from_a_newer_reader_is_not_used() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("hayate-reader");
        fs::write(&exe, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let write = |version: u32| {
            let json = serde_json::json!({"version": version, "executable": exe});
            fs::write(dir.path().join(FILE_NAME), json.to_string()).unwrap();
        };
        write(READER_FORMAT_VERSION);
        assert_eq!(registered(dir.path()), Some(exe.clone()));
        write(READER_FORMAT_VERSION + 1);
        assert_eq!(registered(dir.path()), None);
        fs::write(
            dir.path().join(FILE_NAME),
            crate::shared_format::newer_file("readerApp"),
        )
        .unwrap();
        assert_eq!(registered(dir.path()), None);
        let c = crate::shared_format::vectors("constants");
        assert_eq!(
            u64::from(READER_FORMAT_VERSION),
            crate::shared_format::number(&c["formatVersions"]["readerApp"], "readerApp")
        );
    }
}
