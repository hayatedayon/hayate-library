//! 読書状態の取り込みと、読書状態を手で付ける操作。

use crate::error::UserError;
use crate::moved_books::Shelf;
use crate::{
    book_organization, db, get_book, internal, library, moved_books, organization, reading_history,
    reading_marks, reading_state, remote_reading, sync, AppState, CommandResult,
};
use reading_marks::Limit;

/// Hayate Reader の読書位置 (この端末とほかの端末の分)、手で付けた状態、読了の控えを重ねて、
/// 本棚の読書状態 (DB の reading_state) を作り直す。何か変わったら true。
///
/// 一覧や詳細の問い合わせからは呼ばない。共有ファイルと同期のフォルダ (遅いディスクにある
/// こともある) を読み、本棚の記録と同期のフォルダに書くので、問い合わせのたびに行うと、
/// 一覧のページを読むたびにそれを待つことになる。画面は起動したとき・ウィンドウに
/// フォーカスが戻ったとき・しばらくごとに呼び、変わっていれば表示を直す (src/ui/mod.rs)。
/// スキャン・同期の設定・ライブラリの切り替え・手で状態を付けた後は、ここで呼んでから返す。
///
/// どのファイルも更新時刻が前と同じなら、中は読まずにすぐ戻る。画面の読み取り用の接続とは
/// 別の接続で書くので、取り込んでいる間も一覧や検索は止まらない
pub(crate) fn ingest_reading_state(state: &AppState) -> CommandResult<bool> {
    let library = state.library();
    ingest_reading_state_for(state, &library)
}

pub(crate) fn ingest_reading_state_for(
    state: &AppState,
    library: &crate::OpenLibrary,
) -> CommandResult<bool> {
    let mut loaded = state.records();
    let conn = library.ingest_db.lock().map_err(internal)?;
    let marks_file = &state.reading_marks_file;
    let organization_file = state.data_dir().join(book_organization::FILE_NAME);
    let organization_stamp = book_organization::file_stamp(&organization_file);
    let mtime = reading_state::mtime_ms(&state.reading_state_file);
    let marks_mtime = reading_state::mtime_ms(marks_file);
    // ほかの端末が書いたときも取り込み直す (中は読まず、更新時刻だけを見る)
    let sync = state.current_sync();
    let sync_stamp = sync.as_ref().map(sync::Sync::stamp).unwrap_or_default();
    let organization_key = organization_stamp.as_deref().unwrap_or("unreadable");
    let reading_key = format!("{mtime}:{marks_mtime}:{sync_stamp}");
    let stamp = format!("{reading_key}|{organization_key}");
    // 日時が今 + 24 時間より後の記録は、取り込みで使わない (`Limit`)。読み込みのたびに今の時刻で判定し、
    // 使わなかった日時のうち最も早いものを、取り込みの印の末尾に `!` で添える。ファイルが変わらなくても、
    // その日時が限度の内に入ったら読み直す
    let limit = Limit::now();
    let previous = db::reading_state_stamp(&conn).map_err(internal)?;
    let (previous_base, held_until) = match previous.as_deref().map(|p| p.rsplit_once('!')) {
        Some(Some((base, at))) => (Some(base), Some(at)),
        _ => (previous.as_deref(), None),
    };
    if previous_base == Some(stamp.as_str()) && held_until.is_none_or(|at| limit.still_future(at)) {
        return Ok(false);
    }
    let reading_changed = previous_base
        .and_then(|stamp| stamp.split_once('|'))
        .is_none_or(|(previous, _)| previous != reading_key);
    let mut snapshot = if mtime == 0 {
        // Hayate Reader が入っていない (ファイルが無い) ときも、
        // 消されたときのために空の状態として扱う
        reading_state::Snapshot::default()
    } else {
        reading_state::load(&state.reading_state_file)
    };
    // ほかの端末で読んだ本の位置も重ねる。どの本かは、下で指紋から探す
    if let Some(sync) = &sync {
        // 変わっていないファイルは読み直さず、前に読んだ控えを使う (crate::remote_reading)
        let remote = remote_reading::states(&conn, sync, &limit).unwrap_or_else(|err| {
            eprintln!("hayate-library: 読書位置の控えを使えません。ファイルを読みます: {err}");
            sync.reader_states(&limit)
        });
        sync::merge_states(&mut snapshot, remote, &limit);
    }
    // 移動した本の記録を、今の場所の本に結びつける (crate::moved_books)
    let shelf = Shelf::new(&conn, library.path());
    moved_books::relink_snapshot(&shelf, &mut snapshot);
    // ほかの端末のこのアプリの記録は、1 台ずつ読んで、合わせるのに要るものだけを集める
    // (手で付けた状態・読了の控え・本の整理)。端末の記録を全部は持たない
    let mut elsewhere = sync::Elsewhere::default();
    if let Some(sync) = &sync {
        sync.for_each_library_record(|record| elsewhere.add(record, &limit));
    }
    let find = |fingerprint: &str| shelf.find(fingerprint);
    // 本棚の記録は、書き直せるように読めたときだけ書き直す。今読めなければ (ほかのプログラムが
    // 掴んでいるなど)、読めた分だけで表示し、ファイルには触らない (空として上書きしない)
    let mut writable = true;
    // 読み終えた本を控え、Reader の記録から消えた本は控えから読了に戻す
    let history = match reading_history::load_for_update(&state.reading_history_file) {
        Ok(mut history) => {
            let relinked = moved_books::relink_keys(&shelf, &mut history);
            let recorded = reading_history::record(&mut history, &snapshot);
            let merged = sync::merge_history(&mut history, &elsewhere, find, &limit);
            if relinked || recorded || merged {
                if let Err(err) = reading_history::save(&state.reading_history_file, &history) {
                    eprintln!("hayate-library: 読了の控えを保存できません: {err}");
                }
            }
            history
        }
        Err(err) => {
            eprintln!("hayate-library: 読了の控えを読めません: {err}");
            writable = false;
            reading_history::load(&state.reading_history_file)
        }
    };
    reading_history::apply(&mut snapshot, &history);
    // 手で付けた状態は、Reader を使っていなくても効く
    let marks = match reading_marks::load_for_update(marks_file) {
        Ok(mut marks) => {
            let relinked = moved_books::relink_keys(&shelf, &mut marks);
            let merged = sync::merge_marks(&mut marks, &elsewhere, find, &limit);
            if relinked || merged {
                if let Err(err) = reading_marks::save(marks_file, &marks) {
                    eprintln!("hayate-library: 読書状態を保存できません: {err}");
                }
            }
            marks
        }
        Err(err) => {
            eprintln!("hayate-library: 読書状態を読めません: {err}");
            writable = false;
            reading_marks::load(marks_file)
        }
    };
    reading_marks::apply(&mut snapshot, &marks);

    let cache_current =
        organization::cache_matches(&conn, organization_stamp.as_deref()).map_err(internal)?;
    let mut organization_changed = !cache_current;
    if !cache_current || sync.is_some() {
        match loaded.take(&organization_file) {
            Ok((mut record_stamp, mut records)) => {
                let current = cache_current && record_stamp == organization_stamp;
                let relinked = !current && organization::relink(state, &shelf, &mut records);
                let changed = records.merge(&elsewhere.organization, &shelf, &limit) || relinked;
                drop(elsewhere);
                organization_changed = !current || changed;
                if changed {
                    match book_organization::save(&organization_file, &mut records) {
                        Ok(()) => record_stamp = book_organization::file_stamp(&organization_file),
                        Err(err) => {
                            eprintln!("hayate-library: 本の整理を保存できません: {err}");
                            record_stamp = None;
                            writable = false;
                        }
                    }
                }
                if !current || changed {
                    organization::refresh_cache(&conn, &records, record_stamp.as_deref())
                        .map_err(internal)?;
                }
                // 本棚の記録が読めなかったら、欠けた記録を書き出さない。
                if let (Some(sync), true) = (&sync, writable) {
                    let record = sync::library_record(&marks, &history, &records);
                    if let Err(err) = sync.write_library(&record) {
                        eprintln!("hayate-library: 同期のフォルダに書けません: {err}");
                        writable = false;
                    }
                }
                loaded.remember(record_stamp, records);
            }
            Err(err) => {
                eprintln!("hayate-library: 本の整理を読めません: {err}");
                writable = false;
                organization::refresh_cache(&conn, &book_organization::Records::default(), None)
                    .map_err(internal)?;
            }
        }
    }
    // 読めなかった記録があれば、次の取り込みで読み直すよう、取り込んだ印を残さない
    let stamp = match (writable, limit.earliest_future()) {
        (false, _) => String::new(),
        // 使わなかった先すぎる日時があれば、その日時が限度の内に入ったときに読み直せるよう添える
        (true, Some(at)) => format!("{stamp}!{at}"),
        (true, None) => stamp,
    };
    db::refresh_reading_state(&conn, &stamp, &snapshot).map_err(internal)?;
    db::shrink_memory(&conn);
    drop(conn);
    drop(snapshot);
    drop(history);
    drop(marks);
    drop(loaded);
    // 大規模ライブラリの取り込みで使った一時メモリを OS に返す
    crate::memory::release_freed();
    Ok(reading_changed || organization_changed)
}

/// 読書状態を手で付ける。`status` が None なら手で付けた状態を外して Hayate Reader の
/// 記録に戻す。本は id で受け、パスは画面から受け取らない
pub(crate) fn set_reading_mark(
    state: &AppState,
    id: i64,
    status: Option<reading_marks::Status>,
) -> CommandResult<library::BookDetail> {
    {
        let library = state.library();
        let (epub, fingerprint, last_read_at) = {
            let conn = library.reader()?;
            let epub = library::epub_path(&conn, id)
                .map_err(internal)?
                .ok_or(UserError::new("bookNotFound"))?;
            // 本が移動しても付けた状態が付いていくよう、指紋を添える
            let fingerprint =
                moved_books::fingerprint_of(&conn, library.path(), &epub).unwrap_or_default();
            let last_read_at = db::last_read_at(&conn, &epub).map_err(internal)?;
            (epub, fingerprint, last_read_at)
        };
        // Reader で最後に読んだ日時より後にする (ほかの端末の時計が進んでいても、
        // 手で付けた状態が負けないように。reading_marks::stamp_after)
        let now = reading_marks::stamp_after(
            &reading_marks::now_iso(),
            last_read_at.as_deref().unwrap_or_default(),
        );
        let _records = state.records();
        reading_marks::set(&state.reading_marks_file, &epub, status, fingerprint, &now).map_err(
            |err| {
                eprintln!("hayate-library: 読書状態を保存できません: {err}");
                UserError::new("readingMarkNotSaved")
            },
        )?;
    }
    // 付けた状態を本棚の読書状態に映してから返す。取り込んだ印は捨てて、必ず取り込み直す
    // (続けて付け直すと、ファイルの更新時刻が前と同じになることがある。同じミリ秒の内、
    // 時刻の粗いファイルシステムでは同じ秒の内。更新時刻だけで決めると取り込みを飛ばし、
    // 付けた状態が出ない)
    {
        let library = state.library();
        let conn = library.ingest_db.lock().map_err(internal)?;
        db::invalidate_reading_state(&conn).map_err(internal)?;
    }
    ingest_reading_state(state)?;
    get_book(state, id)
}

/// 複数の本・シリーズの読書状態をまとめて付け、1 回の保存と取り込みで反映する。
/// 選択を受け付けた時点の `library` で対象を解決するため、バックグラウンド実行前に
/// ライブラリが切り替わっても別のライブラリの本を書き換えない
pub(crate) fn set_reading_marks(
    state: &AppState,
    library: &crate::OpenLibrary,
    selection: &crate::organization::BatchSelection,
    status: Option<reading_marks::Status>,
) -> CommandResult<usize> {
    let count = {
        let updates: Vec<(String, Option<reading_marks::Status>, String, String)> = {
            let conn = library.reader()?;
            let paths = crate::organization::resolve_target_paths(&conn, selection)?;
            let now = reading_marks::now_iso();
            let mut list = Vec::with_capacity(paths.len());
            for epub in paths {
                let fingerprint =
                    moved_books::fingerprint_of(&conn, library.path(), &epub).unwrap_or_default();
                let last_read_at = db::last_read_at(&conn, &epub).map_err(internal)?;
                let stamp =
                    reading_marks::stamp_after(&now, last_read_at.as_deref().unwrap_or_default());
                list.push((epub, status, fingerprint, stamp));
            }
            list
        };
        let count = updates.len();
        let _records = state.records();
        reading_marks::set_many(&state.reading_marks_file, &updates).map_err(|err| {
            eprintln!("hayate-library: 読書状態を保存できません: {err}");
            UserError::new("readingMarkNotSaved")
        })?;
        count
    };
    {
        let conn = library.ingest_db.lock().map_err(internal)?;
        db::invalidate_reading_state(&conn).map_err(internal)?;
    }
    ingest_reading_state_for(state, library)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    use crate::reading_marks::Status as Mark;
    use crate::test_support::{add_book, Env};
    use crate::{fingerprint, scan_library};

    #[test]
    fn ingests_reader_positions_once_until_the_file_changes() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);

        env.write_reader_state(&[("Alpha", 0.4, false), ("Beta", 1.0, true)]);
        assert!(ingest_reading_state(&env.state).unwrap());
        assert_eq!(
            env.reading("Alpha"),
            Some(library::Reading {
                progress: 0.4,
                finished: false
            })
        );
        assert!(env.reading("Beta").unwrap().finished);
        // ファイルが変わらなければ読み直さない
        assert!(!ingest_reading_state(&env.state).unwrap());

        env.write_reader_state(&[("Alpha", 0.8, false)]);
        assert!(ingest_reading_state(&env.state).unwrap());
        assert_eq!(env.reading("Alpha").unwrap().progress, 0.8);
        // 読了の控えが残るので、Reader の記録から消えても読了のまま
        assert!(env.reading("Beta").unwrap().finished);
    }

    #[test]
    fn a_mark_set_by_hand_wins_until_it_is_taken_off() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        env.write_reader_state(&[("Alpha", 0.4, false)]);
        ingest_reading_state(&env.state).unwrap();
        let id = env.id("Alpha");

        let detail = set_reading_mark(&env.state, id, Some(Mark::Finished)).unwrap();
        assert_eq!(detail.reading_mark, Some(Mark::Finished));
        assert!(detail.summary.reading.unwrap().finished);
        let unread = set_reading_mark(&env.state, id, Some(Mark::Unread)).unwrap();
        assert_eq!(unread.summary.reading, None);

        // 外すと Hayate Reader の記録に戻る
        let auto = set_reading_mark(&env.state, id, None).unwrap();
        assert_eq!(auto.reading_mark, None);
        assert_eq!(auto.summary.reading.unwrap().progress, 0.4);

        // 付けた状態は、本の指紋と一緒にこのアプリのデータフォルダに残る
        let marks = reading_marks::load(&env.state.reading_marks_file);
        let mark = &marks[&env.epub("Alpha")];
        assert_eq!(mark.status, None);
        assert!(fingerprint::is_valid(&mark.fingerprint));
        assert_eq!(
            set_reading_mark(&env.state, 999_999, Some(Mark::Finished))
                .err()
                .unwrap()
                .code,
            "bookNotFound"
        );
    }

    #[test]
    fn a_mark_set_by_hand_is_shown_even_when_the_file_looks_unchanged() {
        // 続けて付け直すと、付けた状態のファイルの更新時刻が前と同じになることがある (同じ
        // ミリ秒の内。時刻の粗いファイルシステムでは同じ秒の内)。更新時刻だけを見ると取り込みを
        // 飛ばし、キャッシュに前の状態が残る。そうなったところを作り、手で付けたら記録どおりに
        // 直ることを確かめる
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        env.write_reader_state(&[("Alpha", 0.4, false)]);
        ingest_reading_state(&env.state).unwrap();
        let id = env.id("Alpha");
        set_reading_mark(&env.state, id, Some(Mark::Finished)).unwrap();
        set_reading_mark(&env.state, id, None).unwrap();
        {
            let library = env.state.library();
            let conn = library.ingest_db.lock().unwrap();
            conn.execute("UPDATE reading_state SET finished = 1, progress = 1", [])
                .unwrap();
        }
        assert!(env.reading("Alpha").unwrap().finished);

        // 外した状態をもう一度外す (ファイルは書き直さない)
        let detail = set_reading_mark(&env.state, id, None).unwrap();
        assert_eq!(
            detail.summary.reading,
            Some(library::Reading {
                progress: 0.4,
                finished: false
            })
        );
    }

    #[test]
    fn keeps_the_position_and_the_mark_of_a_book_moved_to_another_folder() {
        let env = Env::new();
        let root = env.library("Books");
        let alpha = add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        env.write_reader_state(&[("Alpha", 0.4, false)]);
        ingest_reading_state(&env.state).unwrap();
        set_reading_mark(&env.state, env.id("Beta"), Some(Mark::Finished)).unwrap();

        // 本を管理するソフトが、題名を直してフォルダの名前を変えた
        let dir = alpha.parent().unwrap();
        fs::rename(dir, dir.with_file_name("Alpha (renamed)")).unwrap();
        let beta = env.epub("Beta");
        let beta_dir = Path::new(&beta).parent().unwrap();
        fs::rename(beta_dir, beta_dir.with_file_name("Beta (renamed)")).unwrap();
        scan_library(&env.state).unwrap();

        assert_eq!(env.reading("Alpha").unwrap().progress, 0.4);
        assert!(env.reading("Beta").unwrap().finished);
        let marks = reading_marks::load(&env.state.reading_marks_file);
        assert!(marks.keys().any(|key| key.contains("Beta (renamed)")));
        assert!(!marks.keys().any(|key| key == &beta));
    }

    #[cfg(unix)]
    #[test]
    fn does_not_write_over_marks_it_cannot_read_now_and_tries_again_next_time() {
        use std::os::unix::fs::PermissionsExt;
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        set_reading_mark(&env.state, env.id("Alpha"), Some(Mark::Finished)).unwrap();
        let file = env.state.reading_marks_file.clone();
        let before = fs::read(&file).unwrap();

        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        // root はどのファイルも読めるので、確かめられない
        if fs::read(&file).is_ok() {
            return;
        }
        env.write_reader_state(&[("Alpha", 0.4, false)]);
        ingest_reading_state(&env.state).unwrap();
        // 読めた分 (Reader の記録) で表示し、取り込んだ印は残さない
        assert_eq!(env.reading("Alpha").unwrap().progress, 0.4);
        let stamp = {
            let library = env.state.library();
            let conn = library.ingest_db.lock().unwrap();
            db::reading_state_stamp(&conn).unwrap()
        };
        assert_eq!(stamp.as_deref().unwrap_or_default(), "");

        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&file).unwrap(), before);
        // 読めるようになれば、ファイルは変わっていなくても取り込み直す
        assert!(ingest_reading_state(&env.state).unwrap());
        assert!(env.reading("Alpha").unwrap().finished);
    }

    /// ほかの端末の記録の日時が今 + 24 時間より後なら、取り込みで使わない。使わなかった日時のうち最も早い
    /// ものを取り込みの印に添え、それが限度の内に入るまでは読み直さず、入ったら (ファイルが変わって
    /// いなくても) 読み直す
    #[test]
    fn a_mark_dated_too_far_ahead_elsewhere_is_left_out_and_read_again_when_time_catches_up() {
        use crate::sync::{LibraryRecord, RemoteMark};
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let folder = env.home.join("Sync");
        fs::create_dir_all(&folder).unwrap();
        crate::app_settings::set_sync_folder(&env.state, Some(&folder)).unwrap();

        let fingerprint = fingerprint::of_file(Path::new(&env.epub("Alpha"))).unwrap();
        let far = "9999-12-31T23:59:59.999Z";
        let mut record = LibraryRecord::<crate::book_organization::Synced>::default();
        record.marks.insert(
            fingerprint,
            RemoteMark {
                status: Some(Mark::Finished),
                set_at: far.into(),
            },
        );
        // ほかの端末 (0000000000000001) のフォルダに、このアプリの記録を置く
        let dir = folder.join("hayate-sync/devices/0000000000000001/library");
        fs::create_dir_all(&dir).unwrap();
        record.version = 2;
        fs::write(dir.join("marks.json"), serde_json::to_vec(&record).unwrap()).unwrap();

        let stamp = |env: &Env| {
            let library = env.state.library();
            let conn = library.ingest_db.lock().unwrap();
            db::reading_state_stamp(&conn).unwrap().unwrap()
        };
        ingest_reading_state(&env.state).unwrap();
        assert!(
            env.reading("Alpha").is_none_or(|reading| !reading.finished),
            "a mark dated far ahead is not used"
        );
        let held = stamp(&env);
        assert!(held.ends_with(&format!("!{far}")), "{held}");
        // 変わっていなければ、先すぎる日時は先すぎるままなので、読み直さない
        assert!(!ingest_reading_state(&env.state).unwrap());
        assert_eq!(stamp(&env), held);

        // その日時が限度の内に入ったら (印の末尾の日時を過去にして真似る)、ファイルが変わって
        // いなくても読み直す。ここではまだ先すぎるので、また同じ印が付く
        let past = held.replace(far, "2000-01-01T00:00:00.000Z");
        {
            let library = env.state.library();
            let conn = library.ingest_db.lock().unwrap();
            conn.execute(
                "UPDATE meta SET value = ?1 WHERE key = 'reading_state_mtime'",
                [&past],
            )
            .unwrap();
        }
        ingest_reading_state(&env.state).unwrap();
        assert_eq!(stamp(&env), held, "read again");
    }

    /// 時計が進んでいた間に付けた読書状態 (今 + 24 時間より後の日時) は、同期のあとも消えない。
    /// 日時が今に直って残り、ほかの端末の、今より前の状態には勝つ
    #[test]
    fn a_mark_made_while_the_clock_was_ahead_survives_syncing_and_gets_the_time_now() {
        use crate::sync::{LibraryRecord, RemoteMark};
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let folder = env.home.join("Sync");
        fs::create_dir_all(&folder).unwrap();
        crate::app_settings::set_sync_folder(&env.state, Some(&folder)).unwrap();

        let epub = env.epub("Alpha");
        let fingerprint = fingerprint::of_file(Path::new(&epub)).unwrap();
        let far = "9999-12-31T23:59:59.999Z";
        reading_marks::set(
            &env.state.reading_marks_file,
            &epub,
            Some(Mark::Finished),
            fingerprint.clone(),
            far,
        )
        .unwrap();
        // ほかの端末が、(今より前の日時で) 読書中にしている
        let mut record = LibraryRecord::<crate::book_organization::Synced>::default();
        record.marks.insert(
            fingerprint,
            RemoteMark {
                status: Some(Mark::Reading),
                set_at: "2026-01-02T00:00:00.000Z".into(),
            },
        );
        let dir = folder.join("hayate-sync/devices/0000000000000001/library");
        fs::create_dir_all(&dir).unwrap();
        record.version = 2;
        fs::write(dir.join("marks.json"), serde_json::to_vec(&record).unwrap()).unwrap();

        ingest_reading_state(&env.state).unwrap();
        assert!(
            env.reading("Alpha").is_some_and(|reading| reading.finished),
            "the mark made is not lost"
        );
        let marks = reading_marks::load(&env.state.reading_marks_file);
        let kept = &marks[&epub];
        assert_eq!(kept.status, Some(Mark::Finished));
        assert!(
            kept.set_at.as_str() <= reading_marks::now_iso().as_str(),
            "its time is now, not far ahead: {}",
            kept.set_at
        );
    }

    #[test]
    fn batch_reading_marks_update_series_and_books_and_clear_back_to_auto() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Vol 1", Some(("Series X", 1.0)));
        add_book(&root, "Vol 2", Some(("Series X", 2.0)));
        add_book(&root, "Standalone", None);
        env.add_and_scan(&root);

        let standalone = env.id("Standalone");
        let series_key: String = env
            .state
            .library()
            .reader()
            .unwrap()
            .query_row(
                "SELECT group_key FROM books WHERE title = 'Vol 1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let selection = crate::organization::BatchSelection {
            books: vec![standalone],
            series: vec![series_key],
            series_filter: None,
        };

        let library = env.state.library();
        let updated =
            set_reading_marks(&env.state, &library, &selection, Some(Mark::Finished)).unwrap();
        assert_eq!(updated, 3);
        assert!(env.reading("Vol 1").is_some_and(|r| r.finished));
        assert!(env.reading("Vol 2").is_some_and(|r| r.finished));
        assert!(env.reading("Standalone").is_some_and(|r| r.finished));

        set_reading_marks(&env.state, &library, &selection, None).unwrap();
        assert!(env.reading("Vol 1").is_none());
        assert!(env.reading("Vol 2").is_none());
        assert!(env.reading("Standalone").is_none());
    }

    #[test]
    fn batch_reading_marks_stay_bound_to_the_library_at_invocation() {
        let env = Env::new();
        let root_a = env.library("LibraryA");
        add_book(&root_a, "Book A", None);
        env.add_and_scan(&root_a);
        let id_in_a = env.id("Book A");
        let library_a = env.state.library();

        // 別のライブラリを追加して切り替える (どちらにも同じ ID = 1 の本がある)
        let root_b = env.library("LibraryB");
        add_book(&root_b, "Book B", None);
        env.add_and_scan(&root_b);
        let id_in_b = env.id("Book B");
        assert_eq!(id_in_a, id_in_b);

        // 切り替え前のライブラリ A に対して一括変更を実行する
        let updated = set_reading_marks(
            &env.state,
            &library_a,
            &crate::organization::BatchSelection {
                books: vec![id_in_a],
                ..Default::default()
            },
            Some(Mark::Finished),
        )
        .unwrap();
        assert_eq!(updated, 1);

        // 切り替え先のライブラリ B の本は未読のまま
        assert!(env.reading("Book B").is_none());

        // ライブラリ A の本だけが読了になっている
        let conn_a = library_a.reader().unwrap();
        let books_a =
            library::list_books(&conn_a, &library::ListQuery::new(Default::default())).unwrap();
        assert!(books_a.books[0]
            .reading
            .as_ref()
            .is_some_and(|r| r.finished));
    }

    #[test]
    fn filtered_series_batch_target_updates_only_matching_volumes() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Wind 1", Some(("Wind", 1.0)));
        add_book(&root, "Wind 2", Some(("Wind", 2.0)));
        add_book(&root, "Wind 3", Some(("Wind", 3.0)));
        env.add_and_scan(&root);

        let library = env.state.library();
        let series_key: String = library
            .reader()
            .unwrap()
            .query_row(
                "SELECT group_key FROM books WHERE title = 'Wind 2'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let selection = crate::organization::BatchSelection {
            series: vec![series_key],
            series_filter: Some(Box::new(library::QueryParams {
                q: Some("Wind 2".into()),
                ..Default::default()
            })),
            ..Default::default()
        };

        let updated =
            set_reading_marks(&env.state, &library, &selection, Some(Mark::Finished)).unwrap();
        assert_eq!(updated, 1);
        assert!(env.reading("Wind 1").is_none());
        assert!(env.reading("Wind 2").is_some_and(|r| r.finished));
        assert!(env.reading("Wind 3").is_none());
    }
}
