//! 画面から入力されたライブラリの場所の検証。
//!
//! 「~/Books」のようなホームディレクトリ基準の書き方、ファイルマネージャーが見せる
//! URI (file:///…、smb://nas/books) を受け付け、実在して読めるフォルダかを確かめる。
//! 最後に中を少しだけ覗いて、本が見つかるかを数える (登録してから「空でした」と
//! ならないように)。

use std::fs;
use std::path::{Component, Path, PathBuf, Prefix};

use super::MAX_PATH_BYTES;
use crate::error::UserError;

/// 検証で中を覗くフォルダの数と深さの上限。NAS 上の巨大なライブラリでも待たせない
const SAMPLE_DIRS: usize = 550;
const SAMPLE_DEPTH: usize = 3;

#[derive(Debug)]
pub struct ValidatedPath {
    /// 保存する値。~ を展開して正規化した絶対パス (シンボリックリンクは解決しない)
    pub normalized: PathBuf,
    /// シンボリックリンクを解決した実体のパス
    pub real: PathBuf,
    /// 見つかった本の数 (metadata.opf を含むフォルダと、単独の EPUB・CBZ)
    pub books_found: usize,
}

/// 画面から入力されたライブラリの場所を検証する。Err には画面で翻訳する理由のコードが入る
pub fn validate_library_path(input: &str, home: &Path) -> Result<ValidatedPath, UserError> {
    validate_with_gvfs(input, home, gvfs_dir().as_deref())
}

fn validate_with_gvfs(
    input: &str,
    home: &Path,
    gvfs_dir: Option<&Path>,
) -> Result<ValidatedPath, UserError> {
    let value = input.trim();
    if value.is_empty() {
        return Err(UserError::new("pathEmpty"));
    }
    if value.len() > MAX_PATH_BYTES {
        return Err(UserError::new("pathTooLong"));
    }
    if value.chars().any(char::is_control) {
        return Err(UserError::new("pathInvalidChars"));
    }

    // ファイルマネージャーが見せる URI (smb://nas/books、file:///home/me/Books) と、
    // 「~/Books」のようなホームディレクトリ基準の書き方を受け付ける
    let expanded = if let Some(share) = parse_remote_uri(value) {
        gvfs_dir
            .and_then(|dir| gvfs_mount_path(dir, &share))
            .ok_or_else(|| UserError::new("shareNotMounted"))?
    } else if let Some(rest) = value.strip_prefix("file://") {
        PathBuf::from(percent_decode(
            rest.strip_prefix("localhost").unwrap_or(rest),
        ))
    } else if value == "~" {
        home.to_path_buf()
    } else if let Some(rest) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        home.join(rest)
    } else {
        PathBuf::from(value)
    };
    if !expanded.is_absolute() {
        return Err(UserError::new("pathNotAbsolute"));
    }

    let normalized = lexically_normalize(&expanded);
    if is_drive_root(&normalized) {
        return Err(UserError::new("pathIsRoot"));
    }

    let real = fs::canonicalize(&normalized).map_err(|_| {
        // GVFS の下が見つからないのは、共有をつないでいても FUSE (gvfsd-fuse) が
        // 動いておらず、共有が普通のフォルダとして見えていないことが多い
        if gvfs_dir.is_some_and(|dir| normalized.starts_with(dir)) {
            UserError::new("shareNotMounted")
        } else {
            UserError::new("folderNotFound")
        }
    })?;
    if is_drive_root(&real) {
        return Err(UserError::new("pathIsRoot"));
    }
    let meta = fs::metadata(&real).map_err(|_| UserError::new("folderNotFound"))?;
    if !meta.is_dir() {
        return Err(UserError::new("notAFolder"));
    }
    if fs::read_dir(&real).is_err() {
        return Err(UserError::new("folderNotReadable"));
    }

    // 途中で打ち切ったか (実際にはもっと多いか) は、画面では使わない
    let (books_found, _truncated) = count_books(&real);
    Ok(ValidatedPath {
        normalized,
        real,
        books_found,
    })
}

// --------------------------------------------------
// ファイルマネージャーで接続した共有 (GVFS)
// --------------------------------------------------
//
// NAS をファイルマネージャーの「サーバーへ接続」でつなぐと、利用者が目にする場所は
// smb://nas/books のような URI になる。実体は GVFS が FUSE で
// $XDG_RUNTIME_DIR/gvfs/smb-share:server=nas,share=books として見せているので、
// URI を渡されたらこのフォルダに読み替える。
//
// マウント名に入る鍵は接続の仕方で変わる (user= や domain= が付くことがある) ため、
// 名前を組み立てるのではなく、マウント済みのものから探して照合する。

/// URI のスキームと、GVFS のマウント名の先頭。共有名が要るものは、その鍵も持つ
const GVFS_SCHEMES: &[(&str, &str, Option<&str>)] = &[
    ("smb", "smb-share", Some("share")),
    ("afp", "afp-volume", Some("volume")),
    ("sftp", "sftp", None),
    ("ssh", "sftp", None),
    ("ftp", "ftp", None),
    ("ftps", "ftps", None),
    ("dav", "dav", None),
    ("davs", "dav", None),
    ("nfs", "nfs", None),
];

struct RemoteShare {
    /// GVFS のマウント名の先頭 (smb-share など)
    kind: &'static str,
    /// 共有名が入る鍵 (SMB なら share)。要らないプロトコルは None
    share_key: Option<&'static str>,
    host: String,
    /// URI のパスを / で分けたもの。share_key があるときは先頭が共有名
    segments: Vec<String>,
}

fn gvfs_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("gvfs"))
}

/// smb://user@nas/books/library のような URI を、照合に使う部品に分ける
fn parse_remote_uri(value: &str) -> Option<RemoteShare> {
    let (scheme, rest) = value.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let &(_, kind, share_key) = GVFS_SCHEMES.iter().find(|(name, ..)| *name == scheme)?;

    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, path),
        None => (rest, ""),
    };
    // user@host:port から host だけを取り出す。IPv6 は [::1] の形で来る
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split_once(']')?.0,
        None => host.split_once(':').map_or(host, |(host, _)| host),
    };
    if host.is_empty() {
        return None;
    }

    Some(RemoteShare {
        kind,
        share_key,
        host: percent_decode(host),
        segments: path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(percent_decode)
            .collect(),
    })
}

/// マウント済みの共有から URI に合うものを探し、実体のフォルダを返す
fn gvfs_mount_path(gvfs_dir: &Path, share: &RemoteShare) -> Option<PathBuf> {
    let mut names: Vec<std::ffi::OsString> = fs::read_dir(gvfs_dir)
        .ok()?
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    names.sort();

    for name in names {
        let text = name.to_string_lossy();
        let Some((kind, params)) = text.split_once(':') else {
            continue;
        };
        if kind != share.kind {
            continue;
        }
        let fields: Vec<(String, String)> = params
            .split(',')
            .filter_map(|field| field.split_once('='))
            .map(|(key, value)| (key.to_ascii_lowercase(), percent_decode(value)))
            .collect();
        let field = |key: &str| {
            fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };

        // ホスト名の鍵はバックエンドによって server= と host= に分かれる
        let matches_host = ["server", "host"]
            .iter()
            .any(|key| field(key).is_some_and(|value| value.eq_ignore_ascii_case(&share.host)));
        if !matches_host {
            continue;
        }
        if let Some(key) = share.share_key {
            let wanted = share.segments.first()?;
            if !field(key).is_some_and(|value| value.eq_ignore_ascii_case(wanted)) {
                continue;
            }
        }

        // 共有名の分はマウント名がすでに表しているので、残りだけをつなぐ
        let skipped = usize::from(share.share_key.is_some());
        let mut path = gvfs_dir.join(name);
        path.extend(share.segments.iter().skip(skipped));
        return Some(path);
    }
    None
}

/// URI とマウント名の %XX を元に戻す。壊れている並びはそのまま残す
fn percent_decode(value: &str) -> String {
    fn digit(byte: u8) -> Option<u8> {
        (byte as char).to_digit(16).map(|d| d as u8)
    }

    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%' && i + 2 < bytes.len())
            .then(|| Some(digit(bytes[i + 1])? * 16 + digit(bytes[i + 2])?))
            .flatten();
        match decoded {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "." と ".." を字面の上で取り除く (実在は確認しない)
fn lexically_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// ファイルシステムやドライブのルート ("/" や "C:\") か。
///
/// ルートをライブラリにすると「ライブラリの内側のファイルだけを扱う」制限が
/// 実質的に無効になるため拒否する。NAS の共有フォルダ (\\nas\books) は対象外
fn is_drive_root(path: &Path) -> bool {
    let mut components = path.components();
    match components.next() {
        Some(Component::RootDir) => components.next().is_none(),
        Some(Component::Prefix(prefix)) => {
            let share = matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..));
            !share && components.all(|c| matches!(c, Component::RootDir))
        }
        _ => false,
    }
}

/// ライブラリの中の本を、覗ける範囲で数える。OPF の本のフォルダ (metadata.opf を
/// 含むもの) と、フォルダに置いただけの EPUB・CBZ・青空文庫形式のテキストを 1 冊と数える
/// (crate::scanner と同じ)。
/// 覗いたフォルダが上限に達したら打ち切り、true を返す
fn count_books(root: &Path) -> (usize, bool) {
    let mut found = 0;
    let mut visited = 0;
    let mut level = vec![root.to_path_buf()];
    for _ in 0..=SAMPLE_DEPTH {
        let mut next = Vec::new();
        for dir in level {
            if visited >= SAMPLE_DIRS {
                return (found, true);
            }
            visited += 1;
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                // DirEntry::file_type はシンボリックリンクを辿らない
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() {
                    let opf = fs::symlink_metadata(path.join("metadata.opf"));
                    if opf.map(|m| m.file_type().is_file()).unwrap_or(false) {
                        found += 1;
                    } else {
                        next.push(path);
                    }
                } else if kind.is_file() && crate::scanner::is_loose_book(&path) {
                    found += 1;
                }
            }
        }
        level = next;
    }
    (found, false)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn library_with_one_book() -> tempfile::TempDir {
        let lib = tempfile::tempdir().unwrap();
        let book = lib.path().join("Author").join("Book (1)");
        fs::create_dir_all(&book).unwrap();
        fs::write(book.join("metadata.opf"), "<package/>").unwrap();
        lib
    }

    #[test]
    fn accepts_an_existing_library_folder() {
        let lib = library_with_one_book();
        let home = tempfile::tempdir().unwrap();
        let validated = validate_library_path(lib.path().to_str().unwrap(), home.path()).unwrap();
        assert_eq!(validated.books_found, 1);
        assert_eq!(validated.real, fs::canonicalize(lib.path()).unwrap());
    }

    #[test]
    fn expands_home_directory() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("Books")).unwrap();
        let validated = validate_library_path("~/Books", home.path()).unwrap();
        assert_eq!(validated.normalized, home.path().join("Books"));
    }

    /// GVFS のマウント先を模した $XDG_RUNTIME_DIR を作り、共有の中に本を 1 冊置く。
    /// マウント名には `:` が入り、Windows ではファイル名に使えないので、GVFS のテストは
    /// Unix だけで動かす
    #[cfg(unix)]
    fn gvfs_with_one_book(mount_name: &str) -> (tempfile::TempDir, PathBuf) {
        let runtime = tempfile::tempdir().unwrap();
        let mount = runtime.path().join("gvfs").join(mount_name);
        let book = mount.join("Author").join("Book (1)");
        fs::create_dir_all(&book).unwrap();
        fs::write(book.join("metadata.opf"), "<package/>").unwrap();
        (runtime, mount)
    }

    #[cfg(unix)]
    #[test]
    fn resolves_a_file_manager_uri_to_the_mounted_share() {
        let home = tempfile::tempdir().unwrap();
        let (runtime, mount) = gvfs_with_one_book("smb-share:server=nas,share=books");
        let gvfs = runtime.path().join("gvfs");

        let validated = validate_with_gvfs("smb://nas/books", home.path(), Some(&gvfs)).unwrap();
        assert_eq!(validated.normalized, mount);
        assert_eq!(validated.books_found, 1);

        // 大文字・小文字の違い、user@ や末尾の / が付いた書き方も同じ共有を指す
        for input in ["smb://NAS/Books", "smb://me@nas/books", "smb://nas/books/"] {
            let validated = validate_with_gvfs(input, home.path(), Some(&gvfs)).unwrap();
            assert_eq!(validated.normalized, mount, "{input}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn matches_shares_with_extra_mount_options_and_subfolders() {
        let home = tempfile::tempdir().unwrap();
        // 認証して接続すると domain= や user= が増える。共有名に空白があれば %20 になる
        let (runtime, mount) = gvfs_with_one_book(
            "smb-share:domain=WORKGROUP,server=nas.local,share=my%20books,user=me",
        );
        let gvfs = runtime.path().join("gvfs");
        let inner = mount.join("My Library");
        fs::create_dir_all(inner.join("Author").join("Book (1)")).unwrap();
        fs::write(
            inner.join("Author").join("Book (1)").join("metadata.opf"),
            "<package/>",
        )
        .unwrap();

        let validated =
            validate_with_gvfs("smb://nas.local/my books", home.path(), Some(&gvfs)).unwrap();
        assert_eq!(validated.normalized, mount);

        // 共有の中のフォルダを指定できる (ファイルマネージャーからコピーすると %20 になる)
        let validated = validate_with_gvfs(
            "smb://nas.local/my%20books/My%20Library",
            home.path(),
            Some(&gvfs),
        )
        .unwrap();
        assert_eq!(validated.normalized, inner);
        assert_eq!(validated.books_found, 1);
    }

    #[cfg(unix)]
    #[test]
    fn reports_shares_that_are_not_mounted() {
        let home = tempfile::tempdir().unwrap();
        let (runtime, _) = gvfs_with_one_book("smb-share:server=nas,share=books");
        let gvfs = runtime.path().join("gvfs");

        let cases = [
            ("別のホスト", "smb://other/books"),
            ("別の共有", "smb://nas/photos"),
            ("別のプロトコル", "sftp://nas/books"),
            ("共有名が無い", "smb://nas"),
        ];
        for (label, input) in cases {
            assert_eq!(
                validate_with_gvfs(input, home.path(), Some(&gvfs)).unwrap_err(),
                UserError::new("shareNotMounted"),
                "{label}"
            );
        }
        // GVFS が無い環境 (XDG_RUNTIME_DIR 未設定) でも同じ案内にする
        assert_eq!(
            validate_with_gvfs("smb://nas/books", home.path(), None).unwrap_err(),
            UserError::new("shareNotMounted")
        );

        // マウント先の実体のパスを直接入力した場合も、ただの「見つかりません」にしない
        let missing = gvfs.join("smb-share:server=nas,share=photos").join("Book");
        assert_eq!(
            validate_with_gvfs(missing.to_str().unwrap(), home.path(), Some(&gvfs)).unwrap_err(),
            UserError::new("shareNotMounted"),
            "GVFS の下の実体のパス"
        );
        // GVFS と関係のない場所は、これまでどおり「見つかりません」
        assert_eq!(
            validate_with_gvfs("/nope/missing", home.path(), Some(&gvfs)).unwrap_err(),
            UserError::new("folderNotFound")
        );
    }

    #[test]
    fn accepts_file_uris_copied_from_a_file_manager() {
        let home = tempfile::tempdir().unwrap();
        let lib = tempfile::tempdir().unwrap();
        let spaced = lib.path().join("My Books");
        fs::create_dir_all(&spaced).unwrap();

        for input in [
            format!("file://{}", lib.path().display()),
            format!("file://localhost{}", lib.path().display()),
        ] {
            let validated = validate_with_gvfs(&input, home.path(), None).unwrap();
            assert_eq!(validated.normalized, lib.path(), "{input}");
        }

        let encoded = format!("file://{}/My%20Books", lib.path().display());
        let validated = validate_with_gvfs(&encoded, home.path(), None).unwrap();
        assert_eq!(validated.normalized, spaced);
    }

    #[test]
    fn rejects_invalid_locations() {
        let lib = library_with_one_book();
        let home = tempfile::tempdir().unwrap();
        let file = lib.path().join("file.txt");
        fs::write(&file, "x").unwrap();
        let base = lib.path().to_str().unwrap();

        let cases = [
            ("空", String::new()),
            ("空白のみ", "   ".to_string()),
            ("相対パス", "books".to_string()),
            ("存在しない", format!("{base}/nope")),
            ("ファイル", file.to_str().unwrap().to_string()),
            ("NUL 文字", format!("{base}{}x", '\u{0}')),
            ("改行", format!("{base}{}x", '\n')),
            ("長すぎる", format!("/{}", "a".repeat(MAX_PATH_BYTES))),
        ];
        for (label, input) in cases {
            assert!(
                validate_library_path(&input, home.path()).is_err(),
                "{label}"
            );
        }

        // ファイルシステムやドライブのルート ("/" や "C:\")。".." で上ってきても同じ
        let root = lib.path().ancestors().last().unwrap();
        // Windows には、パスの長さの制限を外す書き方 (\\?\C:\) もある
        let verbatim = cfg!(windows).then(|| format!(r"\\?\{}", root.display()));
        let roots = [
            root.display().to_string(),
            root.join("x").join("..").display().to_string(),
        ];
        for input in roots.into_iter().chain(verbatim) {
            assert_eq!(
                validate_library_path(&input, home.path()).unwrap_err(),
                UserError::new("pathIsRoot"),
                "{input}"
            );
        }
    }

    #[test]
    fn counts_loose_epubs_comics_and_aozora_texts_as_books_too() {
        let lib = tempfile::tempdir().unwrap();
        let shelf = lib.path().join("漫画").join("はやて");
        fs::create_dir_all(&shelf).unwrap();
        fs::write(shelf.join("01.cbz"), "PK").unwrap();
        fs::write(lib.path().join("neko.epub"), "PK").unwrap();
        fs::write(lib.path().join("notes.txt"), "text").unwrap();
        fs::write(
            lib.path().join("kokoro.txt"),
            "こころ\n夏目漱石\n\n　本文。\n\n底本：「こころ」\n",
        )
        .unwrap();
        let home = tempfile::tempdir().unwrap();
        let validated =
            validate_library_path(&lib.path().display().to_string(), home.path()).unwrap();
        assert_eq!(validated.books_found, 3);
    }

    #[test]
    fn detects_drive_roots() {
        assert!(is_drive_root(Path::new("/")));
        assert!(!is_drive_root(Path::new("/home")));
        #[cfg(windows)]
        {
            for root in [r"C:\", r"C:", r"\\?\C:\"] {
                assert!(is_drive_root(Path::new(root)), "{root}");
            }
            // NAS の共有フォルダは、共有そのものでもルートとみなさない
            for path in [r"C:\Books", r"\\nas\books", r"\\?\UNC\nas\books"] {
                assert!(!is_drive_root(Path::new(path)), "{path}");
            }
        }
    }
}
