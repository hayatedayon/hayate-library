//! 本を OS の既定のアプリか、Hayate Reader で開く。
//!
//! 本は EPUB、コミック (CBZ・CBT)、青空文庫形式のテキスト、MOBI 系、KFX 系、PDF
//! (crate::scanner::Format)。どれも開く前に中身がその形式らしいかを確かめる。既定のアプリの選び方は拡張子だけでなく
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
pub(crate) const ZIP_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
/// tar のヘッダの長さ
pub(crate) const TAR_BLOCK: usize = 512;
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
        Format::Mobi | Format::Kfx | Format::Pdf | Format::ComicTar => {
            check_signature(path, format)?;
            #[cfg(target_os = "linux")]
            linux::check_book(path, format)?;
            open_path(path)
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
                check_signature(path, format)?;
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

/// 絶対パスの、MOBI 系・KFX 系・PDF・CBT のファイルか。先頭の印だけを確かめる (中身は読まない)。
/// 既定のアプリの選び方は拡張子だけでなく中身にもよるので、名前だけ .pdf や .mobi のスクリプトを
/// 渡さないため
fn check_signature(path: &Path, format: Format) -> Result<(), UserError> {
    if !path.is_absolute() {
        return Err(UserError::new("invalidPath"));
    }
    let head = read_head(path).map_err(|_| UserError::new("bookFileNotFound"))?;
    if has_signature(&head, format) {
        Ok(())
    } else {
        Err(UserError::with_detail("notBookFile", format.as_str()))
    }
}

/// ファイルの先頭の 512 バイトまで。印の確かめに使う (本の中身は読まない)
pub(crate) fn read_head(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    File::open(path)?
        .take(TAR_BLOCK as u64)
        .read_to_end(&mut head)?;
    Ok(head)
}

/// `head` (ファイルの先頭の 512 バイトまで) が、その形式の印を持つか。
/// MOBI 系は Palm データベースの種類と作成者の `BOOKMOBI` (60〜67 バイト目)、KFX 系は
/// コンテナの `CONT` か、それを入れた ZIP (.kfx-zip)、PDF は `%PDF-`、CBT は tar の
/// ヘッダ (チェックサムが合う)
pub(crate) fn has_signature(head: &[u8], format: Format) -> bool {
    match format {
        Format::Mobi => head.get(60..68) == Some(b"BOOKMOBI".as_slice()),
        Format::Kfx => head.starts_with(b"CONT") || head.starts_with(&ZIP_SIGNATURE),
        Format::Pdf => head.starts_with(b"%PDF-"),
        Format::ComicTar => is_tar_header(head),
        Format::Epub | Format::Comic | Format::Text => false,
    }
}

/// tar のヘッダ (先頭の 512 バイト) か。チェックサム (148〜155 バイト目、8 進数) が、
/// その欄を空白として数えた合計と合うこと。符号付きで数える古い tar も受ける
fn is_tar_header(head: &[u8]) -> bool {
    if head.len() < TAR_BLOCK {
        return false;
    }
    let field = &head[148..156];
    let text: String = field
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as char)
        .collect();
    let Ok(stored) = i64::from_str_radix(text.trim(), 8) else {
        return false;
    };
    let in_field = |index: usize| (148..156).contains(&index);
    let unsigned: i64 = head[..TAR_BLOCK]
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            if in_field(index) {
                32
            } else {
                i64::from(*byte)
            }
        })
        .sum();
    let signed: i64 = head[..TAR_BLOCK]
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            if in_field(index) {
                32
            } else {
                i64::from(*byte as i8)
            }
        })
        .sum();
    stored == unsigned || stored == signed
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
    use crate::scanner::Format;

    /// MOBI 系・KFX 系・PDF・CBT を既定のアプリで開く前の確認。中身で判定した種類が、その形式の
    /// 種類 (とその別名) であり、その種類を開く既定のアプリの割り当てがあること。種類の
    /// 一覧に無いものは、既定のアプリに渡さない (種類の定義を持たない環境では、KFX は開けない)
    pub fn check_book(path: &Path, format: Format) -> Result<(), UserError> {
        let Some(mime) = detected_type(path) else {
            return Err(UserError::new("unknownFileType"));
        };
        if !book_mime_types(format).contains(&mime.as_str()) {
            return Err(UserError::with_detail("notBookFile", mime));
        }
        if default_app(&mime).is_some_and(|app| app.is_empty()) {
            return Err(UserError::new("noBookApp"));
        }
        Ok(())
    }

    /// その形式の中身の種類 (shared-mime-info の名前と、よくある別名)
    pub fn book_mime_types(format: Format) -> &'static [&'static str] {
        match format {
            Format::Mobi => &[
                "application/x-mobipocket-ebook",
                "application/vnd.amazon.mobi8-ebook",
                "application/x-mobi8-ebook",
                "application/vnd.amazon.ebook",
            ],
            Format::Kfx => &["application/x-kfx", "application/vnd.amazon.kfx"],
            Format::Pdf => &["application/pdf"],
            Format::ComicTar => &["application/x-cbt", "application/x-tar"],
            Format::Epub | Format::Comic | Format::Text => &[],
        }
    }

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
pub(crate) mod tests {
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
    /// 形式ごとの、印だけを持つファイルの中身
    pub(crate) fn signed(format: Format) -> Vec<u8> {
        match format {
            Format::Mobi => {
                let mut bytes = vec![0u8; 80];
                bytes[60..68].copy_from_slice(b"BOOKMOBI");
                bytes
            }
            Format::Kfx => b"CONT\x00\x00\x00\x00".to_vec(),
            Format::Pdf => b"%PDF-1.7\n".to_vec(),
            Format::ComicTar => tar_header("page1.png"),
            _ => unreachable!(),
        }
    }

    /// チェックサムの合う tar のヘッダ 1 つ
    fn tar_header(name: &str) -> Vec<u8> {
        let mut header = vec![0u8; TAR_BLOCK];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[148..156].copy_from_slice(b"        ");
        let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        header
    }

    #[test]
    fn the_signature_of_each_new_format_is_checked_before_opening() {
        let dir = tempfile::tempdir().unwrap();
        for (format, name) in [
            (Format::Mobi, "book.azw3"),
            (Format::Kfx, "book.kfx"),
            (Format::Pdf, "book.pdf"),
            (Format::ComicTar, "book.cbt"),
        ] {
            let book = dir.path().join(name);
            std::fs::write(&book, signed(format)).unwrap();
            assert_eq!(check_signature(&book, format), Ok(()), "{name}");

            // 名前だけ本のスクリプトや、別の形式のファイルは開かない
            let script = dir.path().join(format!("script-{name}"));
            std::fs::write(&script, "#!/bin/sh\necho pwned\n").unwrap();
            assert_eq!(
                check_signature(&script, format),
                Err(UserError::with_detail("notBookFile", format.as_str())),
                "{name}"
            );
            let empty = dir.path().join(format!("empty-{name}"));
            std::fs::write(&empty, b"").unwrap();
            assert!(check_signature(&empty, format).is_err(), "{name}");
        }
        assert_eq!(
            check_signature(Path::new("book.pdf"), Format::Pdf),
            Err(UserError::new("invalidPath"))
        );
        assert_eq!(
            check_signature(&dir.path().join("missing.pdf"), Format::Pdf),
            Err(UserError::new("bookFileNotFound"))
        );
    }

    #[test]
    fn each_format_has_only_its_own_signature() {
        let formats = [Format::Mobi, Format::Kfx, Format::Pdf, Format::ComicTar];
        for format in formats {
            for other in formats {
                assert_eq!(
                    has_signature(&signed(other), format),
                    format == other,
                    "{format:?} と {other:?}"
                );
            }
        }
        // KFX は .kfx-zip の ZIP も受ける。PDF と MOBI は ZIP を受けない
        assert!(has_signature(&ZIP_SIGNATURE, Format::Kfx));
        assert!(!has_signature(&ZIP_SIGNATURE, Format::Pdf));
        // MOBI の印は 60〜67 バイト目。ほかの Palm データベースは受けない
        let mut palm_doc = signed(Format::Mobi);
        palm_doc[60..68].copy_from_slice(b"TEXtREAd");
        assert!(!has_signature(&palm_doc, Format::Mobi));
        // tar はチェックサムが合わなければ受けない
        let mut broken = tar_header("page1.png");
        broken[0] = b'x';
        assert!(!has_signature(&broken, Format::ComicTar));
        assert!(!has_signature(&[0u8; TAR_BLOCK], Format::ComicTar));
    }

    #[test]
    fn a_new_format_opens_in_the_reader_only_when_it_has_its_signature() {
        let dir = tempfile::tempdir().unwrap();
        let reader = dir.path().join("hayate-reader-missing");
        for (format, name) in [
            (Format::Mobi, "book.mobi"),
            (Format::Kfx, "book.kfx"),
            (Format::Pdf, "book.pdf"),
            (Format::ComicTar, "book.cbt"),
        ] {
            let script = dir.path().join(name);
            std::fs::write(&script, "#!/bin/sh\necho pwned\n").unwrap();
            assert_eq!(
                open_with_reader(&reader, &script, format, None),
                Err(UserError::with_detail("notBookFile", format.as_str())),
                "{name}"
            );
            std::fs::write(&script, signed(format)).unwrap();
            // 印が合えば、確かめは通り、Reader の起動で失敗する (Reader が無い)
            assert_eq!(
                open_with_reader(&reader, &script, format, None),
                Err(UserError::new("openFailed")),
                "{name}"
            );
        }
    }

    #[test]
    fn a_new_format_is_not_handed_to_the_default_app_without_its_signature() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("book.pdf");
        std::fs::write(&script, "#!/bin/sh\necho pwned\n").unwrap();
        assert_eq!(
            open_book(&script, Format::Pdf),
            Err(UserError::with_detail("notBookFile", "pdf"))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_accepts_only_the_types_of_the_format() {
        for format in [Format::Mobi, Format::Kfx, Format::Pdf, Format::ComicTar] {
            let types = linux::book_mime_types(format);
            assert!(!types.is_empty());
            assert!(!types.contains(&"application/octet-stream"));
            assert!(!types.iter().any(|mime| mime.starts_with("text/")));
        }
    }
}
