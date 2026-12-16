//! スキャン (ライブラリの走査) と、その後の仕上げ (表紙の先作り・指紋の付け足し・
//! 読書状態の結び直し)。

use std::sync::Arc;

use crate::error::UserError;
use crate::moved_books::Shelf;
use crate::scanner::ScanProgress;
use crate::{
    cover_store, db, ingest_reading_state, library, memory, moved_books, reading_history,
    reading_marks, scanner, AppState, CommandResult, OpenLibrary,
};

/// ライブラリを走査する。終わるまで戻らない (画面は別のスレッドで呼ぶ)
pub(crate) fn scan_library(state: &Arc<AppState>) -> CommandResult<ScanProgress> {
    {
        let mut status = state.status()?;
        if status.scanning || status.saving_settings {
            return Err(UserError::new("scanBusy"));
        }
        status.scanning = true;
        status.progress = Some(ScanProgress::default());
    }

    let library = state.library();
    let shared = Arc::clone(&state.status);
    let priority = state.settings.format_priority();
    let mut result =
        scanner::scan_library(&library.db_path, library.path(), &priority, &|progress| {
            if let Ok(mut status) = shared.lock() {
                status.progress = Some(progress.clone());
            }
        })
        .map_err(|err| err.user_error());
    // 走査の間に優先が変わっていたら、走査が足した本の代表も今の優先に合わせる (変わっていなければ
    // 何もしない)
    if let Ok(progress) = &mut result {
        progress.updated += crate::app_settings::apply_priority_to(state, &library).unwrap_or(0);
    }

    if let Ok(mut status) = state.status.lock() {
        status.scanning = false;
    }
    // 本が 1 冊も足されず・変わらず・消えなかったときは、ためてある表紙も、読書状態の取り込みの
    // 印も、今のままで合っている。起動のたびの静かな調べ直しは、ほとんどがこれ。ここで全部を
    // やり直すと、出したばかりの表紙を捨てて読み直し、読書の記録と同期のフォルダを読み直す。
    // エラーで終わったときは、どこまで進んだか分からないので、今までどおり全部行う。
    // 表紙ファイルの差し替え・追加も、更新に数えられる (cover_stamp・dir_stamp。scanner と
    // この後のテストが確かめる)
    let unchanged = is_unchanged(&result);
    if !unchanged {
        // 表紙が差し替わっているかもしれないので、ためてあるものは捨てる。
        // ディスクに残したものは mtime を鍵にしてあるので、消えた本の分だけを片付ける
        cover_store::invalidate();
        library.covers.clear();
        if let Ok(conn) = library.reader() {
            if let Ok(ids) = library::all_book_ids(&conn) {
                library.thumbnails.retain(&ids);
            }
        }
    }
    if let Ok(progress) = &result {
        fill_fingerprints(state, &library);
        warm_covers(Arc::clone(state), Arc::clone(&library), progress.updated);
    }
    // 本が移動していれば、読書位置を今の場所の本に結びつけ直す (crate::moved_books)。
    // 共有ファイルは変わっていないので、取り込み直しを強いる。画面は走査を終えたら一覧を
    // 読み込み直すので、その前に取り込んでおく。本が変わっていないときは強いない
    // (取り込みは、ファイルの更新時刻が前と同じならすぐ戻る)
    if !unchanged {
        if let Ok(conn) = library.ingest_db.lock() {
            if let Err(err) = db::invalidate_reading_state(&conn) {
                eprintln!("hayate-library: {err}");
            }
            // メモ・マーカーの取り込み元のファイルと本の結び付きは、本が増減・移動したときだけ
            // 結び直す。結び直しと取り込みは、初めてだと数秒かかるので、ここでは行わず、画面が
            // 走査のあとに始める取り込み (src/ui/reading.rs) に任せる
            if let Err(err) = db::invalidate_annotation_links(&conn) {
                eprintln!("hayate-library: {err}");
            }
        }
    }
    let _ = ingest_reading_state(state);
    if let Ok(conn) = library.reader() {
        db::shrink_memory(&conn);
    }
    if let Ok(conn) = library.ingest_db.lock() {
        db::shrink_memory(&conn);
    }
    // 走査に使ったメモリ (初めての走査では 2 万冊で 100MB 近い) を、使い終えたら返す
    memory::release_freed();
    result
}

/// 走査が、本の追加・更新・削除を 1 つも見つけずに、エラーなく終わったか
fn is_unchanged(result: &CommandResult<ScanProgress>) -> bool {
    matches!(result, Ok(progress) if progress.updated == 0 && progress.removed == 0)
}

/// スキャンのあと、先に作っておく表紙の数の上限。これより多くの本が足された・変わった
/// ときは作らない (初めてのスキャンなど。どれから見るか分からず、ディスクに残す設定
/// なら、見ない本の分まで場所を取ることになる)
const MAX_WARMED_COVERS: usize = 60;

/// スキャンで足された・変わった本の表紙を、裏で先に縮めておく。ライブラリに足した本は
/// 「最近追加」の先頭に並ぶので、開いたとき、NAS から読んで縮めるのを待たずに出る。
/// 作る表紙は画面に求められたときと同じもので、ディスクに残すかも同じ設定に従う。
/// ライブラリが切り替わったら、そこでやめる
fn warm_covers(state: Arc<AppState>, library: Arc<OpenLibrary>, updated: usize) {
    if updated == 0 || updated > MAX_WARMED_COVERS {
        return;
    }
    std::thread::spawn(move || {
        let ids = match library.cover_db() {
            Some(conn) => library::recently_scanned_ids(&conn, updated).unwrap_or_default(),
            None => return,
        };
        for id in ids {
            if !Arc::ptr_eq(&state.library(), &library) {
                return;
            }
            cover_store::warm(&library, id);
        }
        memory::release_freed();
    });
}

/// 指紋の無い記録 (手で付けた状態・読了の控え。付けたときに本を読めなかったもの) に、本の指紋を付けておく。次に本が
/// 移動したときに追えるように (crate::moved_books)。本を読むのはスキャン用に開いた接続で、
/// 画面の問い合わせを止めない。記録を書き直すのは、取り込みと同じ鍵を持っている間だけ
fn fill_fingerprints(state: &AppState, library: &OpenLibrary) {
    let found = (|| {
        let history = reading_history::load(&state.reading_history_file);
        let marks = reading_marks::load(&state.reading_marks_file);
        let lacking = history
            .iter()
            .filter(|(_, record)| record.fingerprint.is_empty())
            .map(|(path, _)| path)
            .chain(
                marks
                    .iter()
                    .filter(|(_, record)| record.fingerprint.is_empty())
                    .map(|(path, _)| path),
            );
        let conn = db::open(&library.db_path).ok()?;
        let shelf = Shelf::new(&conn, library.path());
        Some(moved_books::fingerprints_to_fill(&shelf, lacking))
    })();
    let Some(found) = found else { return };
    if found.is_empty() {
        return;
    }
    let _records = state.records();
    // 書き直せるように読めたときだけ書き直す (空として上書きしない)
    match reading_history::load_for_update(&state.reading_history_file) {
        Ok(mut history) => {
            if moved_books::fill_fingerprints(&mut history, &found) {
                if let Err(err) = reading_history::save(&state.reading_history_file, &history) {
                    eprintln!("hayate-library: 読了の控えを保存できません: {err}");
                }
            }
        }
        Err(err) => eprintln!("hayate-library: 読了の控えを読めません: {err}"),
    }
    match reading_marks::load_for_update(&state.reading_marks_file) {
        Ok(mut marks) => {
            if moved_books::fill_fingerprints(&mut marks, &found) {
                if let Err(err) = reading_marks::save(&state.reading_marks_file, &marks) {
                    eprintln!("hayate-library: 読書状態を保存できません: {err}");
                }
            }
        }
        Err(err) => eprintln!("hayate-library: 読書状態を読めません: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use std::path::Path;
    use std::time::UNIX_EPOCH;

    use crate::covers::Cover;
    use crate::fingerprint;
    use crate::reading_marks::Status as Mark;
    use crate::test_support::{add_book, Env};

    #[test]
    fn a_second_scan_picks_up_added_and_removed_books() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        let beta = add_book(&root, "Beta", None);
        env.add_and_scan(&root);

        add_book(&root, "Gamma", None);
        fs::remove_dir_all(beta.parent().unwrap()).unwrap();
        let progress = scan_library(&env.state).unwrap();
        assert_eq!(
            (progress.updated, progress.removed, progress.skipped),
            (1, 1, 1)
        );
        assert_eq!(env.titles(), ["Alpha", "Gamma"]);
    }

    #[test]
    fn gives_records_made_without_a_fingerprint_one_after_a_scan() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let epub = env.epub("Alpha");
        // 付けたときに本を読めなかった記録 (指紋が空)
        let file = &env.state.reading_marks_file;
        let json = serde_json::json!({
            "version": 1,
            "books": { &epub: { "status": "finished", "setAt": "2026-09-01T00:00:00.000Z" } },
        });
        fs::write(file, json.to_string()).unwrap();

        scan_library(&env.state).unwrap();
        let marks = reading_marks::load(file);
        assert!(fingerprint::is_valid(&marks[&epub].fingerprint));
        assert_eq!(marks[&epub].status, Some(Mark::Finished));
    }

    /// フォルダの更新時刻を遠い過去にする。作ったばかりのフォルダの印は信用されず (0)、
    /// 毎回読み直すので、「何も変わっていない」走査を作るには古くしておく
    fn age_dir(dir: &Path) {
        let mut options = fs::File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_BACKUP_SEMANTICS: フォルダを開くのに要る
            options.write(true).custom_flags(0x0200_0000);
        }
        options
            .open(dir)
            .unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000))
            .unwrap();
    }

    fn sample_cover() -> Arc<Cover> {
        Arc::new(Cover {
            content_type: "image/jpeg",
            bytes: vec![1, 2, 3],
        })
    }

    /// 取り込み済みの読書位置の行の数 (DB の `reading_state`)
    fn reading_rows(env: &Env) -> i64 {
        let library = env.state.library();
        let conn = library.ingest_db.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM reading_state", [], |row| row.get(0))
            .unwrap()
    }

    fn reading_stamp(env: &Env) -> Option<String> {
        let library = env.state.library();
        let conn = library.ingest_db.lock().unwrap();
        db::reading_state_stamp(&conn).unwrap()
    }

    /// 前提: 表紙ファイルを差し替えると、走査が「更新」に数える (表紙のキャッシュの破棄を
    /// 更新があったときだけにしてよい根拠)。本のファイルと `metadata.opf` はそのまま
    #[test]
    fn a_replaced_cover_file_counts_as_an_update() {
        let env = Env::new();
        let root = env.library("Books");
        let one = add_book(&root, "One", None).parent().unwrap().to_path_buf();
        add_book(&root, "Two", None);
        fs::write(one.join("cover.jpg"), b"old cover").unwrap();
        age_dir(&one);
        env.add_and_scan(&root);
        let quiet = scan_library(&env.state).unwrap();
        assert_eq!((quiet.updated, quiet.removed, quiet.skipped), (0, 0, 2));

        // 大きさが変わる差し替え
        fs::write(one.join("cover.jpg"), b"a different, longer cover").unwrap();
        let swapped = scan_library(&env.state).unwrap();
        assert_eq!((swapped.updated, swapped.removed), (1, 0));

        // 同じ大きさの別の画像 (更新時刻だけが変わる)
        let quiet = scan_library(&env.state).unwrap();
        assert_eq!((quiet.updated, quiet.removed), (0, 0));
        fs::write(one.join("cover.jpg"), b"A DIFFERENT, LONGER COVER").unwrap();
        fs::File::options()
            .write(true)
            .open(one.join("cover.jpg"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
        let same_size = scan_library(&env.state).unwrap();
        assert_eq!((same_size.updated, same_size.removed), (1, 0));
    }

    /// 前提: 表紙ファイルが後から足されても、走査が「更新」に数える
    #[test]
    fn a_cover_file_added_later_counts_as_an_update() {
        let env = Env::new();
        let root = env.library("Books");
        let one = add_book(&root, "One", None).parent().unwrap().to_path_buf();
        add_book(&root, "Two", None);
        age_dir(&one);
        env.add_and_scan(&root);
        let quiet = scan_library(&env.state).unwrap();
        assert_eq!((quiet.updated, quiet.removed, quiet.skipped), (0, 0, 2));

        fs::write(one.join("cover.jpg"), b"a new cover").unwrap();
        let added = scan_library(&env.state).unwrap();
        assert_eq!((added.updated, added.removed), (1, 0));
    }

    /// 何も変わらなかった走査は、ためてある表紙を捨てず、読書状態の取り込みを強いない
    #[test]
    fn a_scan_without_changes_keeps_the_covers_and_the_reading_stamp() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None)
            .parent()
            .unwrap()
            .to_path_buf();
        age_dir(&alpha);
        env.add_and_scan(&root);
        env.write_reader_state(&[("Alpha", 0.5, false)]);
        scan_library(&env.state).unwrap();
        assert_eq!(reading_rows(&env), 1);

        let library = env.state.library();
        let id = env.id("Alpha");
        library.covers.insert(id, sample_cover());
        // 消えた本の分の表紙 (取り込み直しの片付けなら消える)
        library.thumbnails.put(987_654, 1, &sample_cover());
        let orphan = library.thumbnails.get(987_654, 1);
        assert!(orphan.is_some());
        // 印はそのままで、取り込んだ行だけを消す。取り込みが強いられれば、行は戻る
        {
            let conn = library.ingest_db.lock().unwrap();
            conn.execute("DELETE FROM reading_state", []).unwrap();
        }
        let stamp = reading_stamp(&env);
        assert!(stamp.is_some());

        let progress = scan_library(&env.state).unwrap();
        assert_eq!((progress.updated, progress.removed), (0, 0));
        assert!(library.covers.get(id).is_some());
        assert!(library.thumbnails.get(987_654, 1).is_some());
        assert_eq!(reading_stamp(&env), stamp);
        assert_eq!(reading_rows(&env), 0);
    }

    /// 変わったときは、今までどおり表紙を捨て、読書状態を取り込み直す
    #[test]
    fn a_scan_with_changes_still_clears_the_covers_and_forces_the_ingest() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None)
            .parent()
            .unwrap()
            .to_path_buf();
        age_dir(&alpha);
        env.add_and_scan(&root);
        env.write_reader_state(&[("Alpha", 0.5, false)]);
        scan_library(&env.state).unwrap();

        let library = env.state.library();
        let id = env.id("Alpha");
        let prepare = |library: &OpenLibrary| {
            library.covers.insert(id, sample_cover());
            library.thumbnails.put(987_654, 1, &sample_cover());
            let conn = library.ingest_db.lock().unwrap();
            conn.execute("DELETE FROM reading_state", []).unwrap();
        };

        // 本が足された
        prepare(&library);
        add_book(&root, "Beta", None);
        let progress = scan_library(&env.state).unwrap();
        assert_eq!((progress.updated, progress.removed), (1, 0));
        assert!(library.covers.get(id).is_none());
        assert!(library.thumbnails.get(987_654, 1).is_none());
        assert_eq!(reading_rows(&env), 1);

        // 表紙だけが差し替わった
        prepare(&library);
        age_dir(&alpha);
        scan_library(&env.state).unwrap();
        prepare(&library);
        fs::write(alpha.join("cover.jpg"), b"a new cover").unwrap();
        let progress = scan_library(&env.state).unwrap();
        assert_eq!((progress.updated, progress.removed), (1, 0));
        assert!(library.covers.get(id).is_none());
        assert_eq!(reading_rows(&env), 1);
    }

    /// エラーで終わったときも、今までどおり表紙を捨てる
    #[test]
    fn a_failed_scan_still_clears_the_covers() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None)
            .parent()
            .unwrap()
            .to_path_buf();
        env.add_and_scan(&root);

        let library = env.state.library();
        let id = env.id("Alpha");
        library.covers.insert(id, sample_cover());
        // 本を覚えているのに、ライブラリが空に見える
        fs::remove_dir_all(alpha).unwrap();
        assert!(scan_library(&env.state).is_err());
        assert!(library.covers.get(id).is_none());
    }
}
