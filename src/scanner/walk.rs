//! ライブラリの中の本を探す。
//!
//! 本は 2 通りの形で置かれている。
//!
//! - OPF の本のフォルダ: metadata.opf と本のファイル (と cover.jpg) を入れたフォルダ。
//!   ふつうは「著者/書名 (ID)/」に置かれるが、深さは問わない。見つけたら、その中は覗かない
//! - フォルダに置いただけの本: metadata.opf の無いフォルダにある EPUB・CBZ・青空文庫形式の
//!   テキスト。1 ファイルが 1 冊。.txt は本とは限らないので、ここでは候補として拾い、
//!   青空文庫形式かは走査で中を読んで決める ([`super::aozora`])
//!
//! フォルダは深さ [`MAX_DEPTH`] まで辿る。シンボリックリンクはライブラリの外を指せるので、
//! フォルダもファイルも辿らない。中を読めなかったフォルダは覚えておき、その下の本を
//! 消えたとみなさないようにする (NAS の一時的な失敗で一覧から消えないように)。

use std::fs;
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use super::Format;

/// ライブラリのフォルダから辿る深さの上限 (「著者/書名」の形なら 2)
const MAX_DEPTH: usize = 8;

/// 見つけた本 1 冊の置き場所
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Item {
    /// OPF の本のフォルダ
    Folder(PathBuf),
    /// フォルダに置いただけの本のファイル
    File(PathBuf),
}

impl Item {
    /// キャッシュでこの本を見分ける場所 (books.path)
    pub fn path(&self) -> &Path {
        match self {
            Item::Folder(path) | Item::File(path) => path,
        }
    }
}

/// 見つけた本と、中を読めなかったフォルダ
#[derive(Debug, Default)]
pub struct Listing {
    pub items: Vec<Item>,
    pub unreadable: Vec<PathBuf>,
}

/// ライブラリの中の本を探す。ライブラリのフォルダ自体を読めなければ None
pub fn list_books(root: &Path) -> Option<Listing> {
    fs::read_dir(root).ok()?;
    let mut listing = visit(root, 0);
    listing.items.sort_by(|a, b| a.path().cmp(b.path()));
    Some(listing)
}

/// フォルダに置いただけの本の候補として扱うファイルの形式。拡張子で決める。
/// .txt は青空文庫形式のものだけが本になる ([`is_loose_book`])
pub fn loose_format(path: &Path) -> Option<Format> {
    let extension = path.extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("epub") {
        Some(Format::Epub)
    } else if extension.eq_ignore_ascii_case("cbz") {
        Some(Format::Comic)
    } else if extension.eq_ignore_ascii_case("txt") {
        Some(Format::Text)
    } else {
        None
    }
}

/// 拡張子が .zip か。.zip は本とは限らないので、候補として拾い、中を読んで決める
/// ([`super::zipbook`])。形式は中身で決まるので、[`loose_format`] には入れない
pub fn is_zip(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
}

/// フォルダに置いただけの本か。.txt と .zip は中を読んで、青空文庫形式のテキストか、
/// 本として読める zip だけを本とする
pub fn is_loose_book(path: &Path) -> bool {
    if is_zip(path) {
        return matches!(
            super::zipbook::read(path),
            Ok(super::zipbook::Outcome::Book(..))
        );
    }
    match loose_format(path) {
        Some(Format::Text) => matches!(super::aozora::read(path), Ok(Some(_))),
        Some(_) => true,
        None => false,
    }
}

fn visit(dir: &Path, depth: usize) -> Listing {
    let Ok(entries) = fs::read_dir(dir) else {
        return Listing {
            items: Vec::new(),
            unreadable: vec![dir.to_path_buf()],
        };
    };
    let mut listing = Listing::default();
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        // DirEntry::file_type はシンボリックリンクを辿らない
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if is_opf_folder(&path) {
                listing.items.push(Item::Folder(path));
            } else if depth < MAX_DEPTH {
                subdirs.push(path);
            }
        } else if kind.is_file() && (loose_format(&path).is_some() || is_zip(&path)) {
            listing.items.push(Item::File(path));
        }
    }
    if subdirs.is_empty() {
        return listing;
    }
    // NAS のように 1 回ごとの遅延が大きい環境のため、フォルダは並べて読む
    let nested: Vec<Listing> = subdirs
        .into_par_iter()
        .map(|subdir| visit(&subdir, depth + 1))
        .collect();
    // 必要な容量を先に確保し、再確保による一時的な倍増と余剰容量を抑える
    let extra_items: usize = nested.iter().map(|child| child.items.len()).sum();
    let extra_unreadable: usize = nested.iter().map(|child| child.unreadable.len()).sum();
    listing.items.reserve_exact(extra_items);
    listing.unreadable.reserve_exact(extra_unreadable);
    for child in nested {
        listing.items.extend(child.items);
        listing.unreadable.extend(child.unreadable);
    }
    listing
}

fn is_opf_folder(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join("metadata.opf"))
        .map(|meta| meta.file_type().is_file())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_opf_folders_and_loose_books_at_any_depth() {
        let lib = tempfile::tempdir().unwrap();
        let root = lib.path();
        let opf_folder = root.join("Author").join("Book (1)");
        fs::create_dir_all(&opf_folder).unwrap();
        fs::write(opf_folder.join("metadata.opf"), "<package/>").unwrap();
        // OPF の本のフォルダの中は覗かない
        fs::write(opf_folder.join("extra.epub"), "PK").unwrap();
        let comics = root.join("comics").join("はやて");
        fs::create_dir_all(&comics).unwrap();
        fs::write(comics.join("01.CBZ"), "PK").unwrap();
        fs::write(root.join("loose.epub"), "PK").unwrap();
        // .txt は候補として拾う (青空文庫形式かは走査で決める)
        fs::write(root.join("notes.txt"), "text").unwrap();
        fs::write(root.join("notes.md"), "text").unwrap();
        // .zip も候補として拾う (本かは走査で中を読んで決める)
        fs::write(root.join("pack.ZIP"), "PK").unwrap();

        let listing = list_books(root).unwrap();
        assert_eq!(
            listing.items,
            [
                Item::Folder(opf_folder.clone()),
                Item::File(comics.join("01.CBZ")),
                Item::File(root.join("loose.epub")),
                Item::File(root.join("notes.txt")),
                Item::File(root.join("pack.ZIP")),
            ]
        );
        assert!(listing.unreadable.is_empty());
    }

    #[test]
    fn a_library_that_cannot_be_read_is_none() {
        let lib = tempfile::tempdir().unwrap();
        assert!(list_books(&lib.path().join("missing")).is_none());
    }

    #[test]
    fn does_not_follow_symlinks() {
        use crate::test_links::{dir_link, file_symlink};

        let lib = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.epub"), "PK").unwrap();
        // フォルダのリンク (Windows ではジャンクション)
        dir_link(outside.path(), &lib.path().join("linked"));
        assert!(list_books(lib.path()).unwrap().items.is_empty());

        if file_symlink(
            &outside.path().join("secret.epub"),
            &lib.path().join("a.epub"),
        ) {
            assert!(list_books(lib.path()).unwrap().items.is_empty());
        }
    }

    #[test]
    fn only_an_aozora_text_is_a_loose_book() {
        let lib = tempfile::tempdir().unwrap();
        let aozora = lib.path().join("kokoro.txt");
        fs::write(
            &aozora,
            "こころ\n夏目漱石\n\n　本文。\n\n底本：「こころ」\n",
        )
        .unwrap();
        let notes = lib.path().join("notes.txt");
        fs::write(&notes, "text").unwrap();
        assert!(is_loose_book(&aozora));
        assert!(!is_loose_book(&notes));
        assert!(is_loose_book(Path::new("/a/b.epub")));
    }

    #[test]
    fn knows_the_formats_a_loose_book_can_be() {
        assert_eq!(loose_format(Path::new("/a/b.EPUB")), Some(Format::Epub));
        assert_eq!(loose_format(Path::new("/a/b.cbz")), Some(Format::Comic));
        assert_eq!(loose_format(Path::new("/a/b.Txt")), Some(Format::Text));
        assert_eq!(loose_format(Path::new("/a/b.md")), None);
        assert_eq!(loose_format(Path::new("/a/epub")), None);
        // .zip は形式が中身で決まるので、ここには入れず、候補としてだけ拾う
        assert_eq!(loose_format(Path::new("/a/b.zip")), None);
        assert!(is_zip(Path::new("/a/b.ZIP")));
        assert!(!is_zip(Path::new("/a/zip")));
    }
}
