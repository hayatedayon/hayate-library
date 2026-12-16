//! 本を OS の既定のアプリか、Hayate Reader で開く。
//!
//! 本は EPUB、コミック (CBZ)、青空文庫形式のテキスト (crate::scanner::Format)。どれも
//! 開く前に中身がその形式らしいかを確かめる。既定のアプリの選び方は拡張子だけでなく
//! 中身にもよるので、名前だけ .epub や .txt のスクリプトを渡さないため。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::error::UserError;

use crate::scanner::Format;

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const EPUB_MIME: &str = "application/epub+zip";
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const TEXT_MIME: &str = "text/plain";
/// コミック (CBZ) の種類。xdg-mime は中身が ZIP の .cbz をこれか、下の別名と判定する
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const COMIC_MIME: &str = "application/vnd.comicbook+zip";
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const COMIC_MIME_ALIASES: [&str; 3] = [COMIC_MIME, "application/x-cbz", "application/zip"];
const ZIP_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
/// テキストか確かめるために読む先頭の長さ
const TEXT_SNIFF_BYTES: u64 = 8 * 1024;

/// 本を OS の既定のアプリで開く。形式ごとに、開く前の確認を変える
pub fn open_book(path: &Path, format: Format) -> Result<(), UserError> {
    // .zip の本 (青空文庫のテキストやコミックを入れた zip) を開けるのは Hayate Reader だけ。
    // OS の既定のアプリに渡すと、zip を展開するアプリが開く
    if is_zip_book(path) {
        return Err(UserError::new("noZipReader"));
    }
    match format {
        Format::Epub => open_epub(path),
        Format::Comic => {
            check_archive(path)?;
            #[cfg(target_os = "linux")]
            linux::check_comic(path)?;
            open_path(path)
        }
        Format::Text => {
            check_text(path)?;
            #[cfg(target_os = "linux")]
            linux::check_text(path)?;
            open_path(path)
        }
        // 開く前の確かめは、拡張子を拾うときに足す。それまでは開かない
        Format::Mobi | Format::Kfx | Format::Pdf | Format::ComicTar => {
            Err(UserError::new("openFailed"))
        }
    }
}

pub fn open_epub(path: &Path) -> Result<(), UserError> {
    check_openable(path)?;
    open_path(path)
}

fn open_path(path: &Path) -> Result<(), UserError> {
    // Windows では ShellExecute、macOS では open、Linux では xdg-open などで開く。
    // いずれもシェルを介さないので、パスに & や $ が含まれていても解釈されない。
    // 開いたアプリが終わるのは待たない
    open::that_detached(path).map_err(|err| {
        eprintln!("hayate-library: failed to open {}: {err}", path.display());
        UserError::new("openFailed")
    })
}

/// 本のファイルのある場所を、OS のファイルマネージャで開く。できればそのファイルを選んだ
/// 状態で (Linux は `org.freedesktop.FileManager1.ShowItems`、macOS は `open -R`、Windows は
/// `explorer /select,`)。選べないとき (Linux でファイルマネージャが D-Bus の名前を持たない
/// など) は、親のフォルダを開く。
///
/// `path` は実在を確かめた絶対パス (opening.rs の `reveal_book`)。開いたファイルマネージャが
/// 終わるのは待たない
pub fn reveal_in_file_manager(path: &Path) -> Result<(), UserError> {
    if !path.is_absolute() {
        return Err(UserError::new("invalidPath"));
    }
    // 動作確認の道具 (e2e) は、実際のファイルマネージャを起動せず、この実行ファイルに
    // パスを渡して確かめる。リリースのビルドは読まない
    #[cfg(feature = "dev-tools")]
    if let Some(command) = std::env::var_os(REVEAL_COMMAND_ENV).filter(|value| !value.is_empty()) {
        return spawn_detached(std::process::Command::new(command).arg(path)).map_err(|err| {
            eprintln!("hayate-library: failed to run the reveal command: {err}");
            UserError::new("openFailed")
        });
    }
    reveal_with_os(path)
}

/// 動作確認用 (dev-tools のビルドだけ)。ファイルマネージャの代わりに起動する実行ファイル
#[cfg(feature = "dev-tools")]
const REVEAL_COMMAND_ENV: &str = "HAYATE_REVEAL_COMMAND";

#[cfg_attr(all(target_os = "linux", not(feature = "dev-tools")), allow(dead_code))]
fn spawn_detached(command: &mut std::process::Command) -> std::io::Result<()> {
    use std::process::Stdio;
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

#[cfg(target_os = "linux")]
fn reveal_with_os(path: &Path) -> Result<(), UserError> {
    let shown = linux::show_items(path);
    match shown {
        Ok(()) => Ok(()),
        Err(err) => {
            eprintln!("hayate-library: ShowItems failed, opening the folder instead: {err}");
            open_parent(path)
        }
    }
}

#[cfg(target_os = "macos")]
fn reveal_with_os(path: &Path) -> Result<(), UserError> {
    // Finder で、そのファイルを選んだ状態にする
    spawn_detached(std::process::Command::new("open").arg("-R").arg(path)).map_err(|err| {
        eprintln!("hayate-library: failed to reveal {}: {err}", path.display());
        UserError::new("openFailed")
    })
}

#[cfg(target_os = "windows")]
fn reveal_with_os(path: &Path) -> Result<(), UserError> {
    use std::os::windows::process::CommandExt;
    // explorer は `/select,"<パス>"` の形の 1 つの引数を受ける。Rust の引用符の付け方では
    // 空白を含むパスを選べないので、そのまま渡す (`raw_arg`)。成功しても終了コードは 1 になる
    spawn_detached(
        std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())),
    )
    .map_err(|err| {
        eprintln!("hayate-library: failed to reveal {}: {err}", path.display());
        UserError::new("openFailed")
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn reveal_with_os(path: &Path) -> Result<(), UserError> {
    open_parent(path)
}

/// 親のフォルダを OS の既定のアプリ (ファイルマネージャ) で開く
#[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
fn open_parent(path: &Path) -> Result<(), UserError> {
    let parent = path.parent().ok_or(UserError::new("invalidPath"))?;
    open_path(parent)
}

/// Hayate Reader を直接起動して開く。どのアプリで開くかは中身に左右されないので、
/// 既定のアプリでの確認のうち、形式の中身であること (EPUB なら ZIP) だけを確かめる。
/// `bookmark` を渡すと、Reader はそのしおりの位置で開く
pub fn open_with_reader(
    reader: &Path,
    path: &Path,
    format: Format,
    bookmark: Option<&str>,
) -> Result<(), UserError> {
    // .zip の本は、青空文庫のテキストでもコミックでも、中身が ZIP であることだけを確かめる
    if is_zip_book(path) {
        check_archive(path)?;
    } else {
        match format {
            Format::Epub | Format::Comic => check_archive(path)?,
            Format::Text => check_text(path)?,
            Format::Mobi | Format::Kfx | Format::Pdf | Format::ComicTar => {
                return Err(UserError::new("openFailed"));
            }
        }
    }
    crate::reader_app::open(reader, path, bookmark).map_err(|err| {
        eprintln!(
            "hayate-library: failed to start {} for {}: {err}",
            reader.display(),
            path.display()
        );
        UserError::new("openFailed")
    })
}

/// .zip の本か (形式は中身で決まり、books.format は "txt" か "cbz"。開き方は拡張子で決める)
fn is_zip_book(path: &Path) -> bool {
    crate::scanner::walk::is_zip(path)
}

/// 開いてよい EPUB か確かめる。
///
/// 既定アプリの選択は拡張子だけでなく中身で決まることがある。「.epub」という名前の
/// スクリプトやデスクトップエントリを渡すと、EPUB リーダー以外のプログラムで開かれる
/// おそれがあるため、ZIP (EPUB の入れ物) でないものは拒否する
pub fn check_openable(path: &Path) -> Result<(), UserError> {
    check_archive(path)?;
    #[cfg(target_os = "linux")]
    linux::check(path)?;
    Ok(())
}

/// 絶対パスの ZIP か
fn check_archive(path: &Path) -> Result<(), UserError> {
    if !path.is_absolute() {
        return Err(UserError::new("invalidPath"));
    }
    if !is_zip(path) {
        return Err(UserError::new("notZip"));
    }
    Ok(())
}

/// 絶対パスの、テキストらしいファイルか。
///
/// 先頭に NUL を含むものはテキストではない (実行ファイルや画像)。`#!` で始まるものは
/// テキストでもスクリプトなので、既定のアプリによっては実行されうる。どちらも開かない
fn check_text(path: &Path) -> Result<(), UserError> {
    if !path.is_absolute() {
        return Err(UserError::new("invalidPath"));
    }
    let mut head = Vec::new();
    File::open(path)
        .and_then(|file| file.take(TEXT_SNIFF_BYTES).read_to_end(&mut head))
        .map_err(|_| UserError::new("bookFileNotFound"))?;
    if head.contains(&0) {
        return Err(UserError::with_detail("notText", "binary data"));
    }
    if head.starts_with(b"#!") {
        return Err(UserError::with_detail("notText", "script"));
    }
    Ok(())
}

fn is_zip(path: &Path) -> bool {
    let mut header = [0u8; 4];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok()
        && header == ZIP_SIGNATURE
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::Path;
    use std::process::Command;

    use super::{COMIC_MIME, COMIC_MIME_ALIASES, EPUB_MIME, TEXT_MIME};
    use crate::error::UserError;

    /// テキストを既定のアプリで開く前の確認。割り当てがあり、中身で判定した種類が
    /// テキスト (text/plain とその仲間) であること
    pub fn check_text(path: &Path) -> Result<(), UserError> {
        if default_app(TEXT_MIME).is_some_and(|app| app.is_empty()) {
            return Err(UserError::new("noTextApp"));
        }
        match detected_type(path) {
            Some(mime) if mime.starts_with("text/") => Ok(()),
            Some(mime) => Err(UserError::with_detail("notText", mime)),
            None => Err(UserError::new("unknownFileType")),
        }
    }

    /// コミックを既定のアプリで開く前の確認。割り当てがあり、中身で判定した種類が
    /// コミック (か、その入れ物の ZIP) であること
    pub fn check_comic(path: &Path) -> Result<(), UserError> {
        if default_app(COMIC_MIME).is_some_and(|app| app.is_empty()) {
            return Err(UserError::new("noComicReader"));
        }
        match detected_type(path) {
            Some(mime) if COMIC_MIME_ALIASES.contains(&mime.as_str()) => Ok(()),
            Some(mime) => Err(UserError::with_detail("notComic", mime)),
            None => Err(UserError::new("unknownFileType")),
        }
    }

    /// ファイルを選んだ状態でファイルマネージャを開く (freedesktop.org の FileManager1)。
    /// 名前を持つファイルマネージャが無い (D-Bus に載っていない) ときはエラー
    pub fn show_items(path: &Path) -> Result<(), String> {
        let uri = file_uri(path);
        let connection = zbus::blocking::Connection::session().map_err(|err| err.to_string())?;
        connection
            .call_method(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                Some("org.freedesktop.FileManager1"),
                "ShowItems",
                &(vec![uri], ""),
            )
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// `file://` の URI。パスは UTF-8 とは限らないので、バイトごとに、英数字と `-._~/` 以外を
    /// `%XX` にする
    pub fn file_uri(path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;
        let mut uri = String::from("file://");
        for &byte in path.as_os_str().as_bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
                uri.push(byte as char);
            } else {
                uri.push_str(&format!("%{byte:02X}"));
            }
        }
        uri
    }

    /// その種類を開く既定のアプリ。xdg-mime が使えなければ None
    fn default_app(mime: &str) -> Option<String> {
        Command::new("xdg-mime")
            .args(["query", "default", mime])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// 拡張子ではなく中身で判定した種類
    fn detected_type(path: &Path) -> Option<String> {
        Command::new("xdg-mime")
            .args(["query", "filetype"])
            .arg(path)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    pub fn check(path: &Path) -> Result<(), UserError> {
        // xdg-open は割り当てが無くてもファイルマネージャなどにフォールバックして成功を
        // 返すことがある。実測でも、EPUB リーダー未導入の環境で親フォルダが開かれた
        if let Ok(output) = Command::new("xdg-mime")
            .args(["query", "default", EPUB_MIME])
            .output()
        {
            if output.status.success() && String::from_utf8_lossy(&output.stdout).trim().is_empty()
            {
                return Err(UserError::new("noEpubReader"));
            }
        }

        // 拡張子ではなく中身で判定した種類が EPUB でなければ開かない。判定できないときも開かない
        let detected = Command::new("xdg-mime")
            .args(["query", "filetype"])
            .arg(path)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());

        match detected {
            Some(mime) if mime == EPUB_MIME => Ok(()),
            Some(mime) => Err(UserError::with_detail("notEpub", mime)),
            None => Err(UserError::new("unknownFileType")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_files_that_are_not_zip_archives() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("book.epub");
        std::fs::write(&script, "#!/bin/sh\necho pwned\n").unwrap();
        assert_eq!(check_openable(&script), Err(UserError::new("notZip")));
    }

    #[test]
    fn opens_only_text_that_is_text() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("kokoro.txt");
        std::fs::write(
            &text,
            "こころ\n夏目漱石\n\n　私はその人を常に先生と呼んでいた。",
        )
        .unwrap();
        assert_eq!(check_text(&text), Ok(()));

        let script = dir.path().join("script.txt");
        std::fs::write(&script, "#!/bin/sh\necho pwned\n").unwrap();
        assert_eq!(
            check_text(&script),
            Err(UserError::with_detail("notText", "script"))
        );

        let binary = dir.path().join("binary.txt");
        std::fs::write(&binary, b"\x7fELF\x02\x01\x01\x00").unwrap();
        assert_eq!(
            check_text(&binary),
            Err(UserError::with_detail("notText", "binary data"))
        );

        assert_eq!(
            check_text(Path::new("kokoro.txt")),
            Err(UserError::new("invalidPath"))
        );
    }

    #[test]
    fn opens_a_comic_in_the_reader_only_when_it_is_a_zip() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("comic.cbz");
        std::fs::write(&script, "#!/bin/sh\necho pwned\n").unwrap();
        let reader = dir.path().join("hayate-reader");
        assert_eq!(
            open_with_reader(&reader, &script, Format::Comic, None),
            Err(UserError::new("notZip"))
        );
    }

    #[test]
    fn a_zip_book_opens_only_in_the_reader_and_only_when_it_is_a_zip() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path().join("book.zip");
        std::fs::write(&book, [ZIP_SIGNATURE.as_slice(), b"rest"].concat()).unwrap();
        // 既定のアプリに渡さない (zip を展開するアプリが開いてしまう)。形式が何でも同じ
        assert_eq!(
            open_book(&book, Format::Text),
            Err(UserError::new("noZipReader"))
        );
        assert_eq!(
            open_book(&book, Format::Comic),
            Err(UserError::new("noZipReader"))
        );
        // Reader で開くときは、青空文庫のテキストの形式でも、テキストらしいかではなく ZIP かを見る
        let reader = dir.path().join("hayate-reader-missing");
        assert_ne!(
            open_with_reader(&reader, &book, Format::Text, None),
            Err(UserError::new("notText"))
        );
        let script = dir.path().join("script.zip");
        std::fs::write(&script, "#!/bin/sh\necho pwned\n").unwrap();
        assert_eq!(
            open_with_reader(&reader, &script, Format::Comic, None),
            Err(UserError::new("notZip"))
        );
    }

    #[test]
    fn refuses_relative_and_missing_paths() {
        assert_eq!(
            check_openable(Path::new("book.epub")),
            Err(UserError::new("invalidPath"))
        );
        // Windows では "/nonexistent" は絶対パスではない (ドライブ名が無い) ので、本物の
        // 一時フォルダを使う。
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            check_openable(&dir.path().join("nonexistent").join("book.epub")),
            Err(UserError::new("notZip"))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn writes_a_file_uri_for_any_path() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            linux::file_uri(Path::new("/lib/a b/本 & #1%.epub")),
            "file:///lib/a%20b/%E6%9C%AC%20%26%20%231%25.epub"
        );
        // UTF-8 でないバイトも、そのまま %XX にする
        let raw = std::ffi::OsStr::from_bytes(b"/lib/\xff.epub");
        assert_eq!(linux::file_uri(Path::new(raw)), "file:///lib/%FF.epub");
    }

    #[test]
    fn reveal_refuses_a_relative_path() {
        assert_eq!(
            reveal_in_file_manager(Path::new("book.epub")),
            Err(UserError::new("invalidPath"))
        );
    }
}
