//! 本を Hayate Reader か OS の既定のアプリで開く。

use std::path::{Path, PathBuf};

use crate::error::UserError;
use crate::scanner::Format;
use crate::{
    files, internal, library, next_volume, opener, reader_app, reading_marks, AppState,
    CommandResult, OpenLibrary,
};

/// Hayate Reader が見つかるか。見つかれば、詳細に「Hayate Reader で開く」を出す
pub(crate) fn reader_app_available(state: &AppState) -> bool {
    reader_app::find(&state.shared_dir).is_some()
}

/// 本を開く。`with_reader` なら Hayate Reader で、そうでなければ OS の既定のアプリで。
/// Hayate Reader で開くときは `bookmark_id` のしおりの位置で開ける
pub(crate) fn open_book(
    state: &AppState,
    id: i64,
    with_reader: bool,
    bookmark_id: Option<&str>,
) -> CommandResult<()> {
    let library = state.library();
    let (file, format) = library::book_file(&*library.reader()?, id)
        .map_err(internal)?
        .ok_or(UserError::new("bookNotFound"))?;
    // 知らない形式の値 (新しい版のキャッシュなど) は、開かない
    let format = Format::from_db(&format).ok_or(UserError::new("bookNotFound"))?;
    let missing = match format {
        Format::Epub => "epubNotFound",
        _ => "bookFileNotFound",
    };
    let real = files::resolve_library_file(library.path(), Path::new(&file))
        .ok_or(UserError::new(missing))?;
    if with_reader {
        let reader = reader_app::find(&state.shared_dir).ok_or(UserError::new("readerNotFound"))?;
        let bookmark = bookmark_id.filter(|id| reader_app::is_bookmark_id(id));
        remember_next_volume(state, &library, id, &real);
        return opener::open_with_reader(&reader, &real, format, bookmark);
    }
    opener::open_book(&real, format)
}

/// 本のファイルのある場所を、ファイルマネージャで開く (そのファイルを選んだ状態で)。
/// 本のファイルが見つからないとき (NAS や外付けドライブが切れているなど) は、開かずに
/// `bookLocationNotFound` を返す
pub(crate) fn reveal_book(state: &AppState, id: i64) -> CommandResult<()> {
    let library = state.library();
    let (file, _) = library::book_file(&*library.reader()?, id)
        .map_err(internal)?
        .ok_or(UserError::new("bookNotFound"))?;
    let real = files::resolve_library_file(library.path(), Path::new(&file))
        .ok_or(UserError::new("bookLocationNotFound"))?;
    opener::reveal_in_file_manager(&real)
}

/// Reader で開く本から、シリーズの後ろの巻までのつながりを共有フォルダに書いておく
/// (next_volume.rs)。Reader は最後のページでこれを引き、次の巻を開いたら、その巻の
/// 最後のページでまた引く。書けなくても本は開く
fn remember_next_volume(state: &AppState, library: &OpenLibrary, id: i64, book: &Path) {
    let library_path = library.path();
    // 開いた本に続く巻 (実体のパスと題名)。次の巻が分からない・ファイルが無い巻で止める
    let mut following: Vec<(PathBuf, String)> = Vec::new();
    // 上限で打ち切ったときは、最後の巻の先がまだあるので、その巻の分は消さない
    let mut complete = true;
    if let Ok(conn) = library.reader() {
        let mut id = id;
        loop {
            if following.len() == next_volume::MAX_LINKS {
                complete = false;
                break;
            }
            let next = (|| {
                let volume = library::next_volume(&conn, id).ok()??;
                let (file, _) = library::book_file(&conn, volume.id).ok()??;
                let real = files::resolve_library_file(library_path, Path::new(&file))?;
                Some((volume.id, real, volume.title))
            })();
            // 同じファイルを指す本が 2 冊あっても、輪にしない
            let Some((next_id, real, title)) = next.filter(|(_, real, _)| {
                real != book && !following.iter().any(|(path, _)| path == real)
            }) else {
                break;
            };
            following.push((real, title));
            id = next_id;
        }
    }

    let mut links = Vec::with_capacity(following.len() + 1);
    let mut from = book;
    for (path, title) in &following {
        links.push(next_volume::Link {
            book: from,
            next: Some((path.as_path(), title.as_str())),
        });
        from = path;
    }
    if complete {
        links.push(next_volume::Link {
            book: from,
            next: None,
        });
    }
    let result = next_volume::record(&state.shared_dir, &links, &reading_marks::now_iso());
    if let Err(err) = result {
        eprintln!("hayate-library: 次の巻を Reader に伝えられません: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use crate::test_support::{add_book, Env, ZIP};

    #[test]
    fn does_not_open_a_book_whose_file_is_gone_or_not_an_epub() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None);
        let beta = add_book(&root, "Beta", None);
        env.add_and_scan(&root);

        fs::remove_file(&alpha).unwrap();
        assert_eq!(
            open_book(&env.state, env.id("Alpha"), false, None)
                .err()
                .unwrap()
                .code,
            "epubNotFound"
        );
        // 名前だけ .epub のスクリプトは渡さない
        fs::write(&beta, "#!/bin/sh\necho hi\n").unwrap();
        assert_eq!(
            open_book(&env.state, env.id("Beta"), false, None)
                .err()
                .unwrap()
                .code,
            "notZip"
        );
        assert_eq!(
            open_book(&env.state, 999_999, false, None)
                .err()
                .unwrap()
                .code,
            "bookNotFound"
        );
    }

    #[test]
    fn does_not_reveal_a_book_whose_file_is_gone_or_leads_out_of_the_library() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None);
        let beta = add_book(&root, "Beta", None);
        env.add_and_scan(&root);

        // NAS が切れたときのように、本のファイルが無い。ファイルマネージャは開かない
        fs::remove_file(&alpha).unwrap();
        assert_eq!(
            reveal_book(&env.state, env.id("Alpha")).err().unwrap().code,
            "bookLocationNotFound"
        );
        assert_eq!(
            reveal_book(&env.state, 999_999).err().unwrap().code,
            "bookNotFound"
        );
        // ライブラリの外を指すリンクにも使わない
        let outside = env.home.join("outside.epub");
        fs::write(&outside, ZIP).unwrap();
        fs::remove_file(&beta).unwrap();
        if !crate::test_links::file_symlink(&outside, &beta) {
            return;
        }
        assert_eq!(
            reveal_book(&env.state, env.id("Beta")).err().unwrap().code,
            "bookLocationNotFound"
        );
    }

    #[test]
    fn does_not_open_a_book_that_leads_out_of_the_library() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let outside = env.home.join("outside.epub");
        fs::write(&outside, ZIP).unwrap();
        fs::remove_file(&alpha).unwrap();
        if !crate::test_links::file_symlink(&outside, &alpha) {
            return;
        }
        assert_eq!(
            open_book(&env.state, env.id("Alpha"), false, None)
                .err()
                .unwrap()
                .code,
            "epubNotFound"
        );
    }

    #[test]
    fn does_not_open_a_book_whose_folder_leads_out_of_the_library() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        // 走査の後で、本のフォルダが外を指すリンク (Windows ではジャンクション) に差し替えられた
        let book_dir = alpha.parent().unwrap();
        let outside = env.home.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::copy(&alpha, outside.join("book.epub")).unwrap();
        fs::remove_dir_all(book_dir).unwrap();
        crate::test_links::dir_link(&outside, book_dir);
        assert!(alpha.exists());
        assert_eq!(
            open_book(&env.state, env.id("Alpha"), false, None)
                .err()
                .unwrap()
                .code,
            "epubNotFound"
        );
    }

    /// 呼ばれた引数を 1 行ずつ `args` に書く、Hayate Reader の代わり。共有フォルダに登録する
    #[cfg(unix)]
    fn fake_reader(env: &Env) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = env.home.join("fake-reader");
        fs::create_dir_all(&dir).unwrap();
        let args = dir.join("args");
        let reader = dir.join("hayate-reader");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\n",
            args.display()
        );
        fs::write(&reader, script).unwrap();
        fs::set_permissions(&reader, fs::Permissions::from_mode(0o755)).unwrap();
        let shared = env.shared_dir();
        fs::create_dir_all(&shared).unwrap();
        let registration = serde_json::json!({ "version": 1, "executable": reader });
        fs::write(shared.join("reader-app.json"), registration.to_string()).unwrap();
        args
    }

    /// 偽の Reader が受け取った引数。起動は待たないので、書かれるまで待つ
    #[cfg(unix)]
    fn wait_for_args(file: &Path) -> Vec<String> {
        for _ in 0..100 {
            if let Ok(text) = fs::read_to_string(file) {
                return text.lines().map(String::from).collect();
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the reader was not started");
    }

    #[cfg(unix)]
    #[test]
    fn hands_a_book_to_hayate_reader_with_only_a_bookmark_it_can_take() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let args = fake_reader(&env);
        assert!(reader_app_available(&env.state));
        let real = fs::canonicalize(&alpha).unwrap();

        open_book(&env.state, env.id("Alpha"), true, Some("bm-1-abc")).unwrap();
        assert_eq!(
            wait_for_args(&args),
            [
                "--bookmark=bm-1-abc".to_string(),
                real.display().to_string()
            ]
        );

        fs::remove_file(&args).unwrap();
        // 英数字とハイフン以外を含むものは渡さない
        open_book(&env.state, env.id("Alpha"), true, Some("../bm 1")).unwrap();
        assert_eq!(wait_for_args(&args), [real.display().to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn tells_hayate_reader_the_volumes_that_follow_the_one_it_opens() {
        let env = Env::new();
        let root = env.library("Books");
        let one = add_book(&root, "Saga 1", Some(("Saga", 1.0)));
        let two = add_book(&root, "Saga 2", Some(("Saga", 2.0)));
        let three = add_book(&root, "Saga 3", Some(("Saga", 3.0)));
        env.add_and_scan(&root);
        let args = fake_reader(&env);

        open_book(&env.state, env.id("Saga 1"), true, None).unwrap();
        wait_for_args(&args);
        let file = env.shared_dir().join("library-next.json");
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let books = written["books"].as_object().unwrap();
        let key = |path: &Path| fs::canonicalize(path).unwrap().display().to_string();
        assert_eq!(books.len(), 2, "{written}");
        assert_eq!(books[&key(&one)]["nextPath"], key(&two));
        assert_eq!(books[&key(&one)]["nextTitle"], "Saga 2");
        assert_eq!(books[&key(&two)]["nextPath"], key(&three));
        // 最後の巻には次が無い
        assert!(!books.contains_key(&key(&three)));

        // 2 巻のファイルが無くなると、つながりはそこで止まる
        fs::remove_file(&two).unwrap();
        fs::remove_file(&args).unwrap();
        open_book(&env.state, env.id("Saga 1"), true, None).unwrap();
        wait_for_args(&args);
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert!(!written["books"]
            .as_object()
            .unwrap()
            .contains_key(&key(&one)));
    }
}
