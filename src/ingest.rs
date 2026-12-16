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
    // 本のどのファイルの控えも、その本の控えとして、代表のファイルに寄せて重ねる (控えのファイルは
    // 書き換えない)
    match moved_books::viewed_by_representative(
        &shelf,
        &history,
        reading_history::Finished::order_key,
    ) {
        Some(viewed) => reading_history::apply(&mut snapshot, &viewed),
        None => reading_history::apply(&mut snapshot, &history),
    }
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
    reading_marks::apply(
        &mut snapshot,
        &moved_books::marks_by_representative(&shelf, &marks),
    );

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
    set_reading_mark_with(state, id, status, &mut |_| {})
}

/// [`set_reading_mark`] の本体。`before_fingerprint` は、指紋を作るために本のファイルを読む
/// 直前に、そのパスで呼ぶ (鍵を放した後。テストが、指紋を作る途中で止めるための差し込み口)
fn set_reading_mark_with(
    state: &AppState,
    id: i64,
    status: Option<reading_marks::Status>,
    before_fingerprint: &mut dyn FnMut(&str),
) -> CommandResult<library::BookDetail> {
    {
        let library = state.library();
        let (epub, stored, last_read_at, siblings) = {
            let conn = library.reader()?;
            let epub = library::epub_path(&conn, id)
                .map_err(internal)?
                .ok_or(UserError::new("bookNotFound"))?;
            let stored = moved_books::stored_fingerprint(&conn, &epub);
            let last_read_at = db::last_read_at(&conn, &epub).map_err(internal)?;
            // 同じ本のほかのファイルの印も、外すときと日時を決めるときに見る
            let multi = crate::book_files::any_book_has_other_files(&conn);
            let siblings = crate::organization::record_keys(&conn, multi, &epub).split_off(1);
            (epub, stored, last_read_at, siblings)
        };
        // 本が移動しても付けた状態が付いていくよう、指紋を添える。指紋の無い本のファイルは、
        // 画面の読み取り用の接続の鍵を放してから読む
        let fingerprint =
            moved_books::complete_fingerprint(&library, &epub, stored.as_ref(), before_fingerprint)
                .unwrap_or_default();
        // Reader で最後に読んだ日時より後にする (ほかの端末の時計が進んでいても、
        // 手で付けた状態が負けないように。reading_marks::stamp_after)
        let now = reading_marks::stamp_after(
            &reading_marks::now_iso(),
            last_read_at.as_deref().unwrap_or_default(),
        );
        let _records = state.records();
        reading_marks::set(
            &state.reading_marks_file,
            &epub,
            &siblings,
            status,
            fingerprint,
            &now,
        )
        .map_err(|err| {
            eprintln!("hayate-library: 読書状態を保存できません: {err}");
            UserError::new("readingMarkNotSaved")
        })?;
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
///
/// 指紋の無い本は、ファイルを読んで指紋を作る。走査の後の本棚には指紋が残っていないので、
/// 全選択すると 2 万冊分を読むことになり、遅い場所 (NAS など) では長い。その間、画面の
/// 読み取り用の接続の鍵を持ったままだと、一覧のページを読めない。そこで 3 つに分ける。
/// (1) 鍵の中では、対象の本のパスと残っている指紋、最後に読んだ日時だけを引く。
/// (2) 鍵を放してから、指紋の無い本のファイルを読む。
/// (3) 作った指紋は、取り込み用の接続でまとめて本棚に残す
pub(crate) fn set_reading_marks(
    state: &AppState,
    library: &crate::OpenLibrary,
    selection: &crate::organization::BatchSelection,
    status: Option<reading_marks::Status>,
) -> CommandResult<usize> {
    set_reading_marks_with(state, library, selection, status, &mut |_| {})
}

/// [`set_reading_marks`] の本体。`before_fingerprint` は、指紋を作るために本のファイルを読む
/// 直前に、その本のパスで呼ぶ (鍵を放した後)。テストが、指紋を作る途中で止めるための差し込み口
fn set_reading_marks_with(
    state: &AppState,
    library: &crate::OpenLibrary,
    selection: &crate::organization::BatchSelection,
    status: Option<reading_marks::Status>,
    before_fingerprint: &mut dyn FnMut(&str),
) -> CommandResult<usize> {
    let count = {
        // (1) 鍵の中。ファイルは読まない。指紋の無い本は、あとで作るので、印をつけておく
        let (mut updates, mut missing, siblings) = {
            let conn = library.reader()?;
            let paths = crate::organization::resolve_target_paths(&conn, selection)?;
            let now = reading_marks::now_iso();
            let mut list = Vec::with_capacity(paths.len());
            let mut missing = Vec::new();
            let multi = crate::book_files::any_book_has_other_files(&conn);
            let mut siblings = std::collections::HashMap::new();
            for epub in paths {
                if multi {
                    let others = crate::organization::record_keys(&conn, true, &epub).split_off(1);
                    if !others.is_empty() {
                        siblings.insert(epub.clone(), others);
                    }
                }
                let mut fingerprint = String::new();
                if let Some(stored) = moved_books::stored_fingerprint(&conn, &epub) {
                    match stored.fingerprint {
                        Some(ref value) => fingerprint.clone_from(value),
                        None => missing.push((list.len(), stored)),
                    }
                }
                let last_read_at = db::last_read_at(&conn, &epub).map_err(internal)?;
                let stamp =
                    reading_marks::stamp_after(&now, last_read_at.as_deref().unwrap_or_default());
                list.push((epub, status, fingerprint, stamp));
            }
            (list, missing, siblings)
        };
        // (2) 鍵を放してから、指紋を作る。読めない本の指紋は空のまま (前と同じ)
        for (index, _) in &missing {
            let epub = &updates[*index].0;
            before_fingerprint(epub);
            if let Some(value) = moved_books::fingerprint_from_file(library.path(), epub) {
                updates[*index].2 = value;
            }
        }
        missing.retain(|(index, _)| !updates[*index].2.is_empty());
        // (3) 作った指紋を、取り込み用の接続でまとめて残す。鍵を待つだけなので、画面は止めない
        if !missing.is_empty() {
            let conn = library.ingest_db.lock().map_err(internal)?;
            moved_books::store_fingerprints(
                &conn,
                missing
                    .iter()
                    .map(|(index, stored)| (stored, updates[*index].2.as_str())),
            );
        }
        let count = updates.len();
        let _records = state.records();
        reading_marks::set_many(&state.reading_marks_file, &updates, &siblings).map_err(|err| {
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

    /// 優先を変えて代表が替わっても、手で付けた状態を外したことは、前の代表のファイルに残った
    /// 古い印に負けない。優先を戻しても、外したままに見える
    #[test]
    fn clearing_a_mark_after_the_primary_changed_is_not_defeated_by_the_old_one() {
        use crate::book_files::{reselect_primaries, Kind, DEFAULT_ORDER};
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let epub = env.epub("Alpha");
        let library = env.state.library();
        let prefer = |order: &[Kind]| {
            reselect_primaries(
                &library.ingest_db.lock().unwrap(),
                &crate::book_files::Priority::with_kinds(order),
            )
            .unwrap();
            ingest_reading_state(&env.state).unwrap();
        };
        library
            .ingest_db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO book_files (book_id, path, format, file_size, mtime)
                 VALUES (?1, ?2, 'mobi', 5, 1)",
                rusqlite::params![id, epub.replace(".epub", ".mobi")],
            )
            .unwrap();
        set_reading_mark(&env.state, id, Some(Mark::Finished)).unwrap();
        assert!(env.reading("Alpha").is_some_and(|r| r.finished));

        prefer(&[Kind::Mobi, Kind::Epub]);
        // 印は、前の代表 (EPUB) の鍵にあっても、この本の印として見える
        assert!(env.reading("Alpha").is_some_and(|r| r.finished));
        set_reading_mark(&env.state, id, None).unwrap();
        assert!(env.reading("Alpha").is_none());

        prefer(&DEFAULT_ORDER);
        assert!(env.reading("Alpha").is_none());
        // 付け直せば、また見える
        set_reading_mark(&env.state, id, Some(Mark::Finished)).unwrap();
        assert!(env.reading("Alpha").is_some_and(|r| r.finished));
    }

    /// まとめて印を付け外すとき (`set_reading_marks`) も、別のファイルに残った古い印に負けない
    #[test]
    fn a_batch_clear_beats_the_old_mark_on_another_file_of_the_book() {
        use crate::book_files::{reselect_primaries, Kind, Priority};
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let epub = env.epub("Alpha");
        let library = env.state.library();
        library
            .ingest_db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO book_files (book_id, path, format, file_size, mtime)
                 VALUES (?1, ?2, 'mobi', 5, 1)",
                rusqlite::params![id, epub.replace(".epub", ".mobi")],
            )
            .unwrap();
        let prefer = |kinds: &[Kind]| {
            reselect_primaries(
                &library.ingest_db.lock().unwrap(),
                &Priority::with_kinds(kinds),
            )
            .unwrap();
            ingest_reading_state(&env.state).unwrap();
        };
        let both = all_books(&env, &["Alpha", "Beta"]);
        set_reading_marks(&env.state, &library, &both, Some(Mark::Finished)).unwrap();
        assert!(env.reading("Alpha").is_some_and(|r| r.finished));

        prefer(&[Kind::Mobi, Kind::Epub]);
        assert!(env.reading("Alpha").is_some_and(|r| r.finished));
        set_reading_marks(&env.state, &library, &both, None).unwrap();
        assert!(env.reading("Alpha").is_none());
        assert!(env.reading("Beta").is_none());

        prefer(&[Kind::Epub, Kind::Mobi]);
        assert!(env.reading("Alpha").is_none());
    }

    /// Reader が代表でないファイル (MOBI) の指紋で書いた読了は、指紋で本棚の本に結びつき、
    /// その本の読了として見える。控えは代表の鍵に寄る
    #[test]
    fn a_finish_written_with_the_fingerprint_of_a_file_that_is_not_the_primary_reaches_the_book() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let id = env.id("Alpha");
        let epub = env.epub("Alpha");
        let mobi = epub.replace(".epub", ".mobi");
        fs::write(&mobi, b"a mobi file of Alpha, which is not the primary").unwrap();
        let mobi_fingerprint = fingerprint::of_file(Path::new(&mobi)).unwrap();
        assert_ne!(
            Some(mobi_fingerprint.clone()),
            fingerprint::of_file(Path::new(&epub))
        );
        let library = env.state.library();
        {
            let conn = library.ingest_db.lock().unwrap();
            let size = i64::try_from(fs::metadata(&mobi).unwrap().len()).unwrap();
            conn.execute(
                "INSERT INTO book_files (book_id, path, format, file_size, mtime)
                 VALUES (?1, ?2, 'mobi', ?3, 1)",
                rusqlite::params![id, mobi, size],
            )
            .unwrap();
        }
        // Reader は、いまは無い場所のパスと、MOBI の指紋で読了を書いた
        let file = reading_state::file_path(&env.local);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let old = "/moved/away/Alpha.mobi";
        let json = serde_json::json!({ "version": 1, "books": { old: {
            "path": old,
            "fingerprint": mobi_fingerprint,
            "progress": 1.0,
            "finished": true,
            "lastReadAt": "2026-09-01T00:00:00.000Z",
        } } });
        fs::write(&file, json.to_string()).unwrap();
        crate::test_support::bump_mtime(&file);

        ingest_reading_state(&env.state).unwrap();
        let reading = env.reading("Alpha").expect("the finish reaches the book");
        assert!(reading.finished);
        assert!(env.reading("Beta").is_none());
        // 読了の控えは、この本のどのファイルの鍵にあっても、代表の鍵に寄せて見える
        let history = reading_history::load(&env.state.reading_history_file);
        let conn = library.ingest_db.lock().unwrap();
        let shelf = Shelf::new(&conn, library.path());
        let viewed = moved_books::viewed_by_representative(
            &shelf,
            &history,
            reading_history::Finished::order_key,
        )
        .unwrap();
        assert_eq!(viewed[&epub].fingerprint, mobi_fingerprint);
        drop(conn);
        // 代表を MOBI に替えても、同じ本の読了のまま
        crate::book_files::reselect_primaries(
            &library.ingest_db.lock().unwrap(),
            &crate::book_files::Priority::with_kinds(&[
                crate::book_files::Kind::Mobi,
                crate::book_files::Kind::Epub,
            ]),
        )
        .unwrap();
        ingest_reading_state(&env.state).unwrap();
        assert!(env.reading("Alpha").is_some_and(|r| r.finished));
    }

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
            &[],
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

    /// 本の ID の一覧 (指紋の無い本をすべて選んだことにする)
    fn all_books(env: &Env, titles: &[&str]) -> crate::organization::BatchSelection {
        crate::organization::BatchSelection {
            books: titles.iter().map(|title| env.id(title)).collect(),
            ..Default::default()
        }
    }

    /// 本棚の指紋の列
    fn stored_fingerprint(library: &crate::OpenLibrary, id: i64) -> Option<String> {
        library
            .reader()
            .unwrap()
            .query_row("SELECT fingerprint FROM books WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .unwrap()
    }

    #[test]
    fn batch_reading_marks_write_the_fingerprints_and_stamps_as_before() {
        let env = Env::new();
        let root = env.library("Books");
        for title in ["Alpha", "Beta", "Gamma"] {
            add_book(&root, title, None);
        }
        env.add_and_scan(&root);
        let library = env.state.library();
        let ids = ["Alpha", "Beta", "Gamma"].map(|title| env.id(title));
        // 走査の後は、どの本にも指紋が無い
        assert!(ids
            .iter()
            .all(|&id| stored_fingerprint(&library, id).is_none()));

        // Beta は指紋を作ってある。作り置きは、本を読み直さずにそのまま使う
        let kept = "v1:8:0123456789abcdef";
        library
            .ingest_db
            .lock()
            .unwrap()
            .execute(
                "UPDATE books SET fingerprint = ?1 WHERE id = ?2",
                rusqlite::params![kept, ids[1]],
            )
            .unwrap();
        db::rebuild_book_files(&library.ingest_db.lock().unwrap()).unwrap();
        // Gamma は Reader で最後に読んだ日時が 1 時間先にある (時計の進んだ端末)。
        // 付ける日時はそれより後にする
        env.write_reader_state(&[("Gamma", 0.3, false)]);
        ingest_reading_state(&env.state).unwrap();
        let ahead = reading_marks::format_iso(
            reading_marks::parse_iso(&reading_marks::now_iso()).unwrap() + 3_600_000,
        );
        library
            .ingest_db
            .lock()
            .unwrap()
            .execute(
                "UPDATE reading_state SET last_read_at = ?1 WHERE epub_path = ?2",
                rusqlite::params![ahead, env.epub("Gamma")],
            )
            .unwrap();

        let mut read = Vec::new();
        let updated = set_reading_marks_with(
            &env.state,
            &library,
            &all_books(&env, &["Alpha", "Beta", "Gamma"]),
            Some(Mark::Finished),
            &mut |path| read.push(path.to_string()),
        )
        .unwrap();
        assert_eq!(updated, 3);
        // 読んだのは指紋の無い 2 冊だけ
        read.sort();
        let mut expected = vec![env.epub("Alpha"), env.epub("Gamma")];
        expected.sort();
        assert_eq!(read, expected);

        let marks = reading_marks::load(&env.state.reading_marks_file);
        for (title, id) in ["Alpha", "Beta", "Gamma"].into_iter().zip(ids) {
            let epub = env.epub(title);
            let mark = &marks[&epub];
            assert_eq!(mark.status, Some(Mark::Finished));
            let want = if title == "Beta" {
                kept.to_string()
            } else {
                fingerprint::of_file(Path::new(&epub)).unwrap()
            };
            assert_eq!(mark.fingerprint, want, "{title} の指紋");
            // 手で付けた状態のファイルと本棚の列は、同じ指紋になる
            assert_eq!(
                stored_fingerprint(&library, id).as_deref(),
                Some(want.as_str())
            );
        }
        let after = reading_marks::format_iso(reading_marks::parse_iso(&ahead).unwrap() + 1);
        assert_eq!(marks[&env.epub("Gamma")].set_at, after);
        assert!(marks[&env.epub("Alpha")].set_at < ahead);
    }

    #[test]
    fn the_list_is_readable_while_fingerprints_are_being_built() {
        let env = Env::new();
        let root = env.library("Books");
        for title in ["Alpha", "Beta", "Gamma"] {
            add_book(&root, title, None);
        }
        env.add_and_scan(&root);
        let library = env.state.library();
        let selection = all_books(&env, &["Alpha", "Beta", "Gamma"]);

        let mut stopped = 0;
        set_reading_marks_with(
            &env.state,
            &library,
            &selection,
            Some(Mark::Finished),
            &mut |_| {
                stopped += 1;
                // 指紋を作る途中 (2 冊目の前) で止め、別のスレッドから一覧を引く。
                // 読み取り用の接続の鍵を持ったままなら、ここで返ってこない
                if stopped == 2 {
                    let (sender, receiver) = std::sync::mpsc::channel();
                    let library = std::sync::Arc::clone(&library);
                    std::thread::spawn(move || {
                        let conn = library.reader().unwrap();
                        let list = library::list_books(
                            &conn,
                            &library::ListQuery::new(Default::default()),
                        )
                        .unwrap();
                        let _ = sender.send(list.books.len());
                    });
                    let listed = receiver
                        .recv_timeout(std::time::Duration::from_secs(20))
                        .expect("指紋を作る間、一覧の問い合わせが待たされている");
                    assert_eq!(listed, 3);
                }
            },
        )
        .unwrap();
        assert_eq!(stopped, 3);
    }

    #[test]
    fn a_book_removed_while_fingerprints_are_built_is_simply_skipped_on_write_back() {
        let env = Env::new();
        let root = env.library("Books");
        for title in ["Alpha", "Beta"] {
            add_book(&root, title, None);
        }
        env.add_and_scan(&root);
        let library = env.state.library();
        let (alpha, beta) = (env.id("Alpha"), env.id("Beta"));
        let beta_epub = env.epub("Beta");

        // 鍵を放している間に、走査が Alpha を本棚から消した
        let mut removed = false;
        let updated = set_reading_marks_with(
            &env.state,
            &library,
            &all_books(&env, &["Alpha", "Beta"]),
            Some(Mark::Finished),
            &mut |_| {
                if !removed {
                    removed = true;
                    library
                        .ingest_db
                        .lock()
                        .unwrap()
                        .execute("DELETE FROM books WHERE id = ?1", [alpha])
                        .unwrap();
                }
            },
        )
        .unwrap();
        assert_eq!(updated, 2);
        let remaining: i64 = library
            .reader()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM books WHERE id = ?1", [alpha], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(remaining, 0);
        assert_eq!(
            stored_fingerprint(&library, beta).as_deref(),
            fingerprint::of_file(Path::new(&beta_epub)).as_deref()
        );
        assert!(env.reading("Beta").is_some_and(|r| r.finished));
    }

    #[test]
    fn a_fingerprint_built_from_a_replaced_file_is_not_kept() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        env.add_and_scan(&root);
        let library = env.state.library();
        let id = env.id("Alpha");

        // 読んでいる間に、走査が本のファイルの変更に気づいて、更新時刻と大きさを書き直した
        set_reading_marks_with(
            &env.state,
            &library,
            &all_books(&env, &["Alpha"]),
            Some(Mark::Finished),
            &mut |_| {
                library
                    .ingest_db
                    .lock()
                    .unwrap()
                    .execute(
                        "UPDATE books SET epub_mtime = epub_mtime + 1, file_size = file_size + 1 WHERE id = ?1",
                        [id],
                    )
                    .unwrap();
            },
        )
        .unwrap();
        // 前のファイルの指紋を、変わった後の本に残さない (要るときに作り直す)
        assert_eq!(stored_fingerprint(&library, id), None);
    }

    #[test]
    fn the_list_is_readable_while_one_fingerprint_is_built_for_a_reading_mark() {
        let env = Env::new();
        let root = env.library("Books");
        add_book(&root, "Alpha", None);
        add_book(&root, "Beta", None);
        env.add_and_scan(&root);
        let library = env.state.library();
        let id = env.id("Alpha");
        assert_eq!(stored_fingerprint(&library, id), None);

        let mut stopped = Vec::new();
        set_reading_mark_with(&env.state, id, Some(Mark::Finished), &mut |path| {
            stopped.push(path.to_string());
            // 指紋を作る直前に、別のスレッドから一覧を引く。読み取り用の接続の鍵を
            // 持ったままなら、ここで返ってこない
            let (sender, receiver) = std::sync::mpsc::channel();
            let library = std::sync::Arc::clone(&library);
            std::thread::spawn(move || {
                let conn = library.reader().unwrap();
                let list = library::list_books(&conn, &library::ListQuery::new(Default::default()))
                    .unwrap();
                let _ = sender.send(list.books.len());
            });
            let listed = receiver
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("指紋を作る間、一覧の問い合わせが待たされている");
            assert_eq!(listed, 2);
        })
        .unwrap();
        assert_eq!(stopped, vec![env.epub("Alpha")]);

        // 手で付けた状態に書く指紋も、本棚の列に残る指紋も、前と同じ
        let want = fingerprint::of_file(Path::new(&env.epub("Alpha"))).unwrap();
        let marks = reading_marks::load(&env.state.reading_marks_file);
        assert_eq!(marks[&env.epub("Alpha")].fingerprint, want);
        assert_eq!(
            stored_fingerprint(&library, id).as_deref(),
            Some(want.as_str())
        );
        // 作り置きがあれば、もう読まない
        let mut again = 0;
        set_reading_mark_with(&env.state, id, Some(Mark::Unread), &mut |_| again += 1).unwrap();
        assert_eq!(again, 0);
    }
}
