//! ライブラリの中のファイルを、画面に返す前に確かめる。
//!
//! キャッシュ (SQLite) に入っているパスは、スキャンした時点のもの。その後でファイルが
//! 差し替えられていることも、ライブラリの外を指すシンボリックリンクに変わっていることも
//! あるので、表紙を返すときも EPUB を開くときも、使うたびにここを通す。
//!
//! 画面にはファイルシステムの API を渡していない (capabilities/default.json の
//! permissions は空) ので、ライブラリの外のファイルが画面に渡る経路はここだけ。
//! ファイルを読む・返す経路を足すときは [`resolve_library_file`] を通すこと。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// キャッシュに記録されたパスが、表示や起動をしてよいファイルか確かめ、実体のパスを返す。
///
/// - シンボリックリンクを解決した実体が、ライブラリのフォルダの内側にあること
/// - 通常のファイルであること (FIFO などを渡されて読み込みが止まらないように)
///
/// スキャンの後でファイルが差し替えられることもあるので、使うたびに確認する
pub fn resolve_library_file(library_path: &Path, file: &Path) -> Option<PathBuf> {
    let root = fs::canonicalize(library_path).ok()?;
    let real = fs::canonicalize(file).ok()?;
    // Path::starts_with は要素単位で比べるので、/lib と /library を取り違えない
    if real == root || !real.starts_with(&root) {
        return None;
    }
    fs::metadata(&real)
        .ok()
        .filter(|meta| meta.is_file())
        .map(|_| real)
}

pub fn image_content_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        Some("image/jpeg")
    } else if ext.eq_ignore_ascii_case("png") {
        Some("image/png")
    } else if ext.eq_ignore_ascii_case("webp") {
        Some("image/webp")
    } else if ext.eq_ignore_ascii_case("gif") {
        Some("image/gif")
    } else {
        None
    }
}

/// 上限を超えるファイルは読まない
pub fn read_limited(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > max_bytes {
        return None;
    }
    let mut buffer = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take(max_bytes + 1).read_to_end(&mut buffer).ok()?;
    (buffer.len() as u64 <= max_bytes).then_some(buffer)
}

/// [`read_limited`] の、読む前にファイルの大きさを `admit` に知らせる版。`admit` が返したもの
/// (読んだバイト列を持っているあいだ手放さない札) を、バイト列と一緒に返す。
///
/// `admit` は待ってよい (呼んでいるあいだ、まだ何も読んでいない)。読むのは、大きさを知らせた
/// 分まで。知らせたあとに大きくなっていたら、数えていない分を持たないよう読まずに諦める
pub fn read_limited_admitted<T>(
    path: &Path,
    max_bytes: u64,
    admit: impl FnOnce(u64) -> T,
) -> Option<(Vec<u8>, T)> {
    let file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > max_bytes {
        return None;
    }
    let admitted = admit(len);
    let mut buffer = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take(len + 1).read_to_end(&mut buffer).ok()?;
    (buffer.len() as u64 <= len).then_some((buffer, admitted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_regular_files_inside_the_library() {
        let lib = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let inside = lib.path().join("cover.jpg");
        fs::write(&inside, "img").unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "TOP SECRET").unwrap();

        assert!(resolve_library_file(lib.path(), &inside).is_some());
        assert!(
            resolve_library_file(lib.path(), &secret).is_none(),
            "外側のファイル"
        );
        assert!(
            resolve_library_file(lib.path(), lib.path()).is_none(),
            "ライブラリ自体"
        );
        assert!(resolve_library_file(lib.path(), &lib.path().join("missing.jpg")).is_none());

        // 名前が前方一致するだけの別フォルダ (/tmp/x と /tmp/x-other) は外側とみなす
        let sibling = PathBuf::from(format!("{}-other", lib.path().display()));
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("cover.jpg"), "img").unwrap();
        assert!(resolve_library_file(lib.path(), &sibling.join("cover.jpg")).is_none());
        fs::remove_dir_all(&sibling).unwrap();

        // ライブラリの中のフォルダが、外を指すリンク (Windows ではジャンクション) だった場合
        let linked = lib.path().join("linked");
        crate::test_links::dir_link(outside.path(), &linked);
        assert!(resolve_library_file(lib.path(), &linked.join("secret.txt")).is_none());

        // スキャン後にファイルがライブラリ外へのリンクに差し替えられた場合
        fs::remove_file(&inside).unwrap();
        if crate::test_links::file_symlink(&secret, &inside) {
            assert!(resolve_library_file(lib.path(), &inside).is_none());
        }
    }

    #[test]
    fn allows_only_known_image_types_and_limits_size() {
        assert_eq!(
            image_content_type(Path::new("/a/cover.JPG")),
            Some("image/jpeg")
        );
        assert_eq!(
            image_content_type(Path::new("/a/page.GIF")),
            Some("image/gif")
        );
        assert_eq!(image_content_type(Path::new("/a/cover.svg")), None);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cover.png");
        fs::write(&file, [0u8; 16]).unwrap();
        assert_eq!(read_limited(&file, 16).map(|b| b.len()), Some(16));
        assert!(read_limited(&file, 15).is_none());
    }

    #[test]
    fn tells_the_size_before_reading_and_does_not_ask_when_the_file_is_too_big() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cover.png");
        fs::write(&file, [7u8; 16]).unwrap();
        // 読む前に大きさを知らせ、返された札を、読んだバイト列と一緒に返す
        let (bytes, told) = read_limited_admitted(&file, 16, |len| len).unwrap();
        assert_eq!((bytes.len(), told), (16, 16));
        // 上限を超えるものは、大きさも知らせない (待たせる前に諦める)
        let mut asked = false;
        assert!(read_limited_admitted(&file, 15, |_| asked = true).is_none());
        assert!(!asked);
        assert!(read_limited_admitted(&dir.path().join("none.png"), 16, |_| ()).is_none());
        // 大きさを知らせたあとで大きくなっていたら、数えていない分を持たないよう諦める。
        // 知らせるのが読む前でなければ、大きくなるのが間に合わず、読めてしまう
        let grown = read_limited_admitted(&file, 64, |_| {
            let mut file = fs::OpenOptions::new().append(true).open(&file).unwrap();
            std::io::Write::write_all(&mut file, &[1]).unwrap();
        });
        assert!(grown.is_none());
    }
}
