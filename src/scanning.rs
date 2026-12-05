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
    let result = scanner::scan_library(&library.db_path, library.path(), &|progress| {
        if let Ok(mut status) = shared.lock() {
            status.progress = Some(progress.clone());
        }
    })
    .map_err(|err| err.user_error());

    if let Ok(mut status) = state.status.lock() {
        status.scanning = false;
    }
    // 表紙が差し替わっているかもしれないので、ためてあるものは捨てる。
    // ディスクに残したものは mtime を鍵にしてあるので、消えた本の分だけを片付ける
    cover_store::invalidate();
    library.covers.clear();
    if let Ok(conn) = library.reader() {
        if let Ok(ids) = library::all_book_ids(&conn) {
            library.thumbnails.retain(&ids);
        }
    }
    if let Ok(progress) = &result {
        fill_fingerprints(state, &library);
        warm_covers(Arc::clone(state), Arc::clone(&library), progress.updated);
    }
    // 本が移動していれば、読書位置を今の場所の本に結びつけ直す (crate::moved_books)。
    // 共有ファイルは変わっていないので、取り込み直しを強いる。画面は走査を終えたら一覧を
    // 読み込み直すので、その前に取り込んでおく
    if let Ok(conn) = library.ingest_db.lock() {
        if let Err(err) = db::invalidate_reading_state(&conn) {
            eprintln!("hayate-library: {err}");
        }
        // メモ・マーカーの取り込み元のファイルと本の結び付きは、本が増減・移動したときだけ結び直す。
        // 結び直しと取り込みは、初めてだと数秒かかるので、ここでは行わず、画面が走査のあとに
        // 始める取り込み (src/ui/reading.rs) に任せる
        let books_changed = result.as_ref().map_or(true, |progress| {
            progress.updated > 0 || progress.removed > 0
        });
        if books_changed {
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
}
