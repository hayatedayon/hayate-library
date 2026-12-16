//! 移動した本の記録を、今の場所の本に付け直す。
//!
//! 読書位置 (Reader の共有ファイル)、手で付けた状態、読了の控えは、本をパスで覚えている。
//! 本を管理するソフトで題名を直すと本のフォルダの名前が変わり、パスも変わる。そのままでは、
//! 読みかけの本が未読に戻ったように見える。
//!
//! そこで記録には本のファイルの指紋 (crate::fingerprint) も持たせておき、どのパスも
//! 本棚に無い記録は、同じ指紋の本を本棚から探して結びつける。
//!
//! - Reader の記録は Reader のもの (こちらは書かない) なので、取り込むたびに結びつける
//!   (`relink_snapshot`)。Reader もその本を次に開いたときに、自分で付け直す
//! - このアプリの記録は、見つけた今のパスに書き換える (`relink_keys`)
//! - 記録を付けたときに本を読めなかった (NAS がつながっていなかったなど) 記録には指紋が
//!   無い。スキャンの後で、本棚にある本の指紋を付けておく (`fingerprints_to_fill`)。次に
//!   移動したときに追えるように
//!
//! 指紋は本を読んで作るので、本棚 (DB のキャッシュ) の `books.fingerprint` に作った分を
//! 残し、同じ大きさの本だけを候補にする (大きさは指紋に含まれている)。

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension};

use crate::files;
use crate::fingerprint;
use crate::reading_state::Snapshot;

/// 指紋を持つ記録
pub trait Fingerprinted {
    fn fingerprint(&self) -> &str;
    fn set_fingerprint(&mut self, fingerprint: String);
}

/// 指紋で探す回数がこれ以下なら、探すたびに同じ大きさの本を DB に問い合わせる。これを超えたら、
/// 本棚の本を大きさごとに 1 度だけ読んで持つ (`Group`)
const DIRECT_LOOKUPS: usize = 16;

/// 本棚 (DB のキャッシュ) に、パスと指紋で本を問い合わせる
pub struct Shelf<'a> {
    conn: &'a Connection,
    root: &'a Path,
    /// これまでに指紋で探した回数
    lookups: Cell<usize>,
    /// 大きさごとの本。たくさん探すときに、最初に 1 度だけ読む
    sizes: RefCell<Option<HashMap<i64, Group>>>,
}

/// 本棚の本 1 冊。`fingerprint` は、まだ作っていなければ None
struct Candidate {
    id: i64,
    path: String,
    fingerprint: Option<String>,
}

/// 同じ大きさの本。パスの昇順。指紋は大きさが同じ本だけを調べて作るので、探すときに必要な
/// 分だけ、パスの昇順に作っていく
///
/// 同期のフォルダの記録を指紋で本棚に結びつける取り込みは、何千冊ぶんもここで探す。探すたびに
/// 同じ大きさの本を DB から読み直すと、大きさの同じ本が多い本棚 (同じ作りの本を並べたもの)
/// では、探す回数 x 同じ大きさの本の数だけ読むことになる
struct Group {
    books: Vec<Candidate>,
    /// 先頭からここまでの本は、指紋を作ってある (作れなかったものを含む)
    resolved: usize,
    /// 指紋ごとの、本の番号 (昇順)。指紋の分かっている本だけ
    by_fingerprint: HashMap<String, Vec<usize>>,
}

impl Group {
    /// 番号 `limit` の手前まで、指紋を作る
    fn resolve_until(
        &mut self,
        limit: usize,
        mut compute: impl FnMut(&Candidate) -> Option<String>,
    ) {
        while self.resolved < limit {
            let index = self.resolved;
            self.resolved += 1;
            if self.books[index].fingerprint.is_some() {
                continue;
            }
            if let Some(found) = compute(&self.books[index]) {
                self.books[index].fingerprint = Some(found.clone());
                let indexes = self.by_fingerprint.entry(found).or_default();
                let at = indexes.partition_point(|&known| known < index);
                indexes.insert(at, index);
            }
        }
    }

    /// 指紋が同じ本のうち、パスの昇順の先頭。指紋を作るのは、それより前の本だけ
    fn find(
        &mut self,
        wanted: &str,
        mut compute: impl FnMut(&Candidate) -> Option<String>,
    ) -> Option<String> {
        let known = |group: &Self| {
            group
                .by_fingerprint
                .get(wanted)
                .and_then(|indexes| indexes.first())
                .copied()
        };
        // 1 冊ずつ作って、見つかったらそこで止める
        loop {
            let limit = known(self).unwrap_or(self.books.len());
            if self.resolved >= limit {
                break;
            }
            self.resolve_until(self.resolved + 1, &mut compute);
        }
        known(self).map(|index| self.books[index].path.clone())
    }

    /// 指紋が同じ本すべて。パスの昇順
    fn find_all(
        &mut self,
        wanted: &str,
        mut compute: impl FnMut(&Candidate) -> Option<String>,
    ) -> Vec<String> {
        self.resolve_until(self.books.len(), &mut compute);
        self.by_fingerprint
            .get(wanted)
            .map(|indexes| {
                indexes
                    .iter()
                    .map(|&index| self.books[index].path.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl<'a> Shelf<'a> {
    /// 複数のファイルを持つ本が 1 冊でもあるか ([`crate::book_files::any_book_has_other_files`])
    pub fn has_other_files(&self) -> bool {
        crate::book_files::any_book_has_other_files(self.conn)
    }

    /// `root` はライブラリの場所。本を読むときは、その内側のファイルだけを読む
    pub fn new(conn: &'a Connection, root: &'a Path) -> Self {
        Self {
            conn,
            root,
            lookups: Cell::new(0),
            sizes: RefCell::new(None),
        }
    }

    /// このパスのファイルが本棚にあるか。本の代表のファイルだけでなく、同じ本のほかのファイルも
    /// 含む (そのファイルの記録は、その本の記録として読む。鍵は書き換えない)。
    /// 記録ごとに主キーで引く。記録は多くても数百件なので、本棚の全冊のパス (2 万冊で数 MB) を
    /// 先に読むより軽い。引けなかったときは、無いものとして扱う (指紋で探し直すだけで、記録は
    /// 消さない)
    pub fn has(&self, path: &str) -> bool {
        self.conn
            .prepare_cached("SELECT 1 FROM book_files WHERE path = ?1")
            .and_then(|mut stmt| stmt.exists([path]))
            .unwrap_or(false)
    }

    /// このパスのファイルがある本の、代表のファイルのパス。代表のファイルのパスなら、そのまま
    /// 返す。本棚に無ければ None。各端末は、記録の鍵を書き換えずに、これで自分の代表に寄せて表示する
    pub fn representative_of(&self, path: &str) -> Option<String> {
        representative_of(self.conn, path)
    }

    /// 本棚にある本の指紋 ([`fingerprint_of`])
    pub fn fingerprint_of(&self, path: &str) -> Option<String> {
        fingerprint_of(self.conn, self.root, path)
    }

    /// この指紋の本の、今のパス。同じ指紋の本 (同じ中身の写し) が本棚に複数あれば、パスの
    /// 昇順の先頭 (問い合わせの並びや登録の順には依らない)
    pub fn find(&self, wanted: &str) -> Option<String> {
        let length = i64::try_from(fingerprint::length_of(wanted)?).ok()?;
        if self.lookups.replace(self.lookups.get() + 1) < DIRECT_LOOKUPS {
            return self.candidates(length)?.into_iter().find_map(|candidate| {
                let found = candidate
                    .fingerprint
                    .or_else(|| self.compute(candidate.id, &candidate.path))?;
                (found == wanted).then_some(candidate.path)
            });
        }
        self.with_group(length, |group, compute| group.find(wanted, compute))
            .flatten()
    }

    /// この指紋の本の、今のパスをすべて (同じ中身の写しがあれば複数)。パスの昇順
    pub fn find_all(&self, wanted: &str) -> Vec<String> {
        let Some(length) = fingerprint::length_of(wanted).and_then(|len| i64::try_from(len).ok())
        else {
            return Vec::new();
        };
        if self.lookups.replace(self.lookups.get() + 1) < DIRECT_LOOKUPS {
            return self
                .candidates(length)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|candidate| {
                    let found = candidate
                        .fingerprint
                        .or_else(|| self.compute(candidate.id, &candidate.path))?;
                    (found == wanted).then_some(candidate.path)
                })
                .collect();
        }
        self.with_group(length, |group, compute| group.find_all(wanted, compute))
            .unwrap_or_default()
    }

    /// 同じ大きさの本を、DB から読む (パスの昇順)
    fn candidates(&self, length: i64) -> Option<Vec<Candidate>> {
        self.conn
            .prepare_cached(
                "SELECT book_id, path, fingerprint FROM book_files WHERE file_size = ?1 ORDER BY path",
            )
            .and_then(|mut stmt| {
                stmt.query_map([length], |row| {
                    Ok(Candidate {
                        id: row.get(0)?,
                        path: row.get(1)?,
                        fingerprint: row.get(2)?,
                    })
                })?
                .collect()
            })
            .ok()
    }

    /// 大きさ `length` の本のまとまりを、持っているものから使う。まだ読んでいなければ、本棚の
    /// 本を大きさごとに読む。読めなければ None
    fn with_group<T>(
        &self,
        length: i64,
        work: impl FnOnce(&mut Group, &mut dyn FnMut(&Candidate) -> Option<String>) -> T,
    ) -> Option<T> {
        let mut sizes = self.sizes.borrow_mut();
        if sizes.is_none() {
            *sizes = Some(self.load_sizes().ok()?);
        }
        let group = sizes.as_mut()?.get_mut(&length)?;
        Some(work(group, &mut |candidate: &Candidate| {
            self.compute(candidate.id, &candidate.path)
        }))
    }

    fn load_sizes(&self) -> rusqlite::Result<HashMap<i64, Group>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT file_size, book_id, path, fingerprint FROM book_files ORDER BY path",
        )?;
        let mut rows = stmt.query([])?;
        let mut sizes: HashMap<i64, Group> = HashMap::new();
        while let Some(row) = rows.next()? {
            let group = sizes.entry(row.get(0)?).or_insert_with(|| Group {
                books: Vec::new(),
                resolved: 0,
                by_fingerprint: HashMap::new(),
            });
            let fingerprint: Option<String> = row.get(3)?;
            if let Some(fingerprint) = &fingerprint {
                group
                    .by_fingerprint
                    .entry(fingerprint.clone())
                    .or_default()
                    .push(group.books.len());
            }
            group.books.push(Candidate {
                id: row.get(1)?,
                path: row.get(2)?,
                fingerprint,
            });
        }
        Ok(sizes)
    }

    fn compute(&self, id: i64, path: &str) -> Option<String> {
        compute(self.conn, self.root, id, path)
    }
}

/// 本棚にある本の指紋。まだ作っていなければ、本を読んで作り、本棚に残す。
/// 1 冊の分だけを引く (詳細を開いたときなど)。本棚のパスをすべて読む [`Shelf`] は要らない
pub fn fingerprint_of(conn: &Connection, root: &Path, path: &str) -> Option<String> {
    let (id, stored): (i64, Option<String>) = conn
        .prepare_cached(
            "SELECT book_id, fingerprint FROM book_files WHERE path = ?1 ORDER BY book_id LIMIT 1",
        )
        .ok()?
        .query_row([path], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()
        .ok()??;
    stored.or_else(|| compute(conn, root, id, path))
}

/// このパスのファイルがある本の、代表のファイルのパス ([`Shelf::representative_of`])。同じファイルが
/// 2 冊の本にあれば、番号の小さい本を採る
pub fn representative_of(conn: &Connection, path: &str) -> Option<String> {
    conn.prepare_cached(
        "SELECT books.epub_path FROM book_files JOIN books ON books.id = book_files.book_id
         WHERE book_files.path = ?1 ORDER BY book_files.book_id LIMIT 1",
    )
    .ok()?
    .query_row([path], |row| row.get(0))
    .optional()
    .ok()?
}

/// 本を読んで指紋を作り、本棚に残す。ライブラリの外を指すものは読まない
fn compute(conn: &Connection, root: &Path, id: i64, path: &str) -> Option<String> {
    compute_with(conn, root, id, path, || {})
}

/// [`compute`] の本体。`before_read` は、本のファイルを読む直前に呼ぶ (テストが、読んでいる間の
/// 走査を再現するための差し込み口)。残すのは、読む前に引いた更新時刻と大きさが今も同じ本だけ。
/// スキャンは、この 2 つが変わった本の指紋を捨てるので、読んでいる間に差し替えられた本に、
/// 前のファイルの指紋を残さない (本が無ければ、指紋だけを返して残さない)
fn compute_with(
    conn: &Connection,
    root: &Path,
    id: i64,
    path: &str,
    before_read: impl FnOnce(),
) -> Option<String> {
    // 引くのも残すのも、ファイルごと (代表のファイルでなくても、同じ本のほかのファイルの指紋を残す)
    let stamp: Option<(i64, i64)> = conn
        .prepare_cached("SELECT mtime, file_size FROM book_files WHERE book_id = ?1 AND path = ?2")
        .ok()
        .and_then(|mut stmt| {
            stmt.query_row(rusqlite::params![id, path], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .ok()
            .flatten()
        });
    before_read();
    let value = fingerprint_from_file(root, path)?;
    if let Some((mtime, file_size)) = stamp {
        let _ = crate::book_files::write_fingerprint(conn, id, path, mtime, file_size, &value);
    }
    Some(value)
}

/// 本を読んで指紋を作る。本棚には残さない (DB の接続を持たずに読めるように分けてある)。
/// ライブラリの外を指すものは読まない
pub fn fingerprint_from_file(root: &Path, path: &str) -> Option<String> {
    let real = files::resolve_library_file(root, Path::new(path))?;
    fingerprint::of_file(&real)
}

/// 本棚にある 1 つのファイルの、指紋の作り置きと、作った指紋を書き戻すときの手がかり
pub struct StoredFingerprint {
    /// ファイルのある本の番号
    pub id: i64,
    /// ファイルのパス (代表のファイルとは限らない)
    pub path: String,
    /// 作ってあれば、その指紋
    pub fingerprint: Option<String>,
    /// 引いた時点の本のファイルの更新時刻と大きさ。スキャンは、この 2 つが変わった本の
    /// 指紋を捨てる。書き戻すときにこれが同じファイルにだけ当てて、読んでいる間に差し替えられた
    /// ファイルに、前のファイルの指紋を残さない
    pub epub_mtime: i64,
    pub file_size: i64,
}

/// このパスのファイルの指紋の作り置きを、読むだけで引く。本棚に無ければ None (同じファイルが
/// 2 冊の本にあれば、番号の小さい本の行)。ファイルは読まない (読むのは [`fingerprint_from_file`])
pub fn stored_fingerprint(conn: &Connection, path: &str) -> Option<StoredFingerprint> {
    conn.prepare_cached(
        "SELECT book_id, path, fingerprint, mtime, file_size FROM book_files WHERE path = ?1
         ORDER BY book_id LIMIT 1",
    )
    .ok()?
    .query_row([path], |row| {
        Ok(StoredFingerprint {
            id: row.get(0)?,
            path: row.get(1)?,
            fingerprint: row.get(2)?,
            epub_mtime: row.get(3)?,
            file_size: row.get(4)?,
        })
    })
    .optional()
    .ok()?
}

/// 作った指紋 (`StoredFingerprint` の手がかりと指紋) を、1 回の書き込みで本棚に残す。
/// ファイルは (本の番号, パス) で当てる。読んでいる間にスキャンが本を消していた・差し替えていた
/// ときは、当たらないだけで、何もしない。残せなくても指紋は次に要るときに作り直せるので、
/// 失敗は返さない
pub fn store_fingerprints<'a>(
    conn: &Connection,
    built: impl IntoIterator<Item = (&'a StoredFingerprint, &'a str)>,
) {
    let Ok(tx) = conn.unchecked_transaction() else {
        return;
    };
    for (stored, value) in built {
        let _ = crate::book_files::write_fingerprint(
            &tx,
            stored.id,
            &stored.path,
            stored.epub_mtime,
            stored.file_size,
            value,
        );
    }
    let _ = tx.commit();
}

/// 1 冊の指紋を、画面の読み取り用の接続の鍵を持たずに作る。呼ぶ前に、鍵の中で
/// [`stored_fingerprint`] を引いておき、鍵を放してから呼ぶ。作り置きがあればそのまま返し、
/// 無ければ本のファイルを読んで作る (`before_read` は、読む直前にそのパスで呼ぶ。テストが、
/// 指紋を作る途中で止めるための差し込み口)。作った指紋は、取り込み用の接続が空いていれば
/// 本棚に残す。取り込みが使っている間は待たずに残さない (指紋は次に要るときに作り直せる。
/// 詳細や統計は、取り込みの終わりを待たない)。`stored` が None (本棚に無い本) なら None
pub fn complete_fingerprint(
    library: &crate::OpenLibrary,
    path: &str,
    stored: Option<&StoredFingerprint>,
    before_read: &mut dyn FnMut(&str),
) -> Option<String> {
    let stored = stored?;
    if let Some(value) = &stored.fingerprint {
        return Some(value.clone());
    }
    before_read(path);
    let value = fingerprint_from_file(library.path(), path)?;
    if let Ok(conn) = library.ingest_db.try_lock() {
        store_fingerprints(&conn, [(stored, value.as_str())]);
    }
    Some(value)
}

/// この指紋の本の、今のパス (同じ指紋の本があれば、パスの昇順の先頭)。[`Shelf::find`] と同じ結果を、
/// 本のファイルを読む間は画面の読み取り用の接続の鍵を持たずに出す。同じ大きさの本を鍵の中で引き、
/// 鍵を放してから指紋の無い本を読み、作った指紋は取り込み用の接続が空いていれば残す
/// ([`complete_fingerprint`])。`before_read` は、本のファイルを読む直前にそのパスで呼ぶ
pub fn find_outside_lock(
    library: &crate::OpenLibrary,
    wanted: &str,
    before_read: &mut dyn FnMut(&str),
) -> Option<String> {
    let length = i64::try_from(fingerprint::length_of(wanted)?).ok()?;
    let candidates = {
        let conn = library.reader().ok()?;
        same_size_books(&conn, length)?
    };
    let mut built: Vec<(StoredFingerprint, String)> = Vec::new();
    let mut found = None;
    for (path, stored) in candidates {
        let value = match stored.fingerprint.clone() {
            Some(value) => Some(value),
            None => {
                before_read(&path);
                let value = fingerprint_from_file(library.path(), &path);
                if let Some(value) = &value {
                    built.push((stored, value.clone()));
                }
                value
            }
        };
        if value.as_deref() == Some(wanted) {
            found = Some(path);
            break;
        }
    }
    if !built.is_empty() {
        if let Ok(conn) = library.ingest_db.try_lock() {
            store_fingerprints(
                &conn,
                built.iter().map(|(stored, value)| (stored, value.as_str())),
            );
        }
    }
    found
}

/// 大きさが `length` のファイルのパスと指紋の作り置き (パスの昇順)。代表でないファイルも含む
fn same_size_books(conn: &Connection, length: i64) -> Option<Vec<(String, StoredFingerprint)>> {
    conn.prepare_cached(
        "SELECT book_id, path, fingerprint, mtime, file_size FROM book_files
         WHERE file_size = ?1 ORDER BY path, book_id",
    )
    .and_then(|mut stmt| {
        stmt.query_map([length], |row| {
            let path: String = row.get(1)?;
            Ok((
                path.clone(),
                StoredFingerprint {
                    id: row.get(0)?,
                    path,
                    fingerprint: row.get(2)?,
                    epub_mtime: row.get(3)?,
                    file_size: row.get(4)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
    })
    .ok()
}

/// Reader の記録のうち、どのパスも本棚に無いものを、指紋で見つけた今の場所に結びつける
pub fn relink_snapshot(shelf: &Shelf, snapshot: &mut Snapshot) {
    for entry in &mut snapshot.entries {
        if entry.fingerprint.is_empty() || entry.paths.iter().any(|path| shelf.has(path)) {
            continue;
        }
        if let Some(path) = shelf.find(&entry.fingerprint) {
            entry.paths.push(path);
        }
    }
}

/// このアプリの記録のうち、本棚に無いパスのものを、指紋で見つけた今のパスに付け替える。
/// 今のパスにすでに記録があれば、そちら (移動の後に付けたもの) を残す。
///
/// 同じ指紋の古いパスが複数あって、今のパスに記録が無ければ、古いパスの昇順の先頭の記録を
/// 今のパスに置き、残りは捨てる (Reader が移動した本の記録を探す `book_record::find_moved` も、
/// 記録の鍵の昇順の先頭を採る)。記録を作った順や、渡す順には依らない。変えたら true
pub fn relink_keys<V: Fingerprinted>(shelf: &Shelf, records: &mut BTreeMap<String, V>) -> bool {
    let moves: Vec<(String, String)> = records
        .iter()
        .filter(|(path, record)| !record.fingerprint().is_empty() && !shelf.has(path))
        .filter_map(|(path, record)| Some((path.clone(), shelf.find(record.fingerprint())?)))
        .collect();
    for (old, new) in &moves {
        if let Some(record) = records.remove(old) {
            records.entry(new.clone()).or_insert(record);
        }
    }
    !moves.is_empty()
}

/// 手で付けた印を、本の代表のファイルの鍵に寄せた見え方にする (寄せるものが無ければそのまま)。
/// 取り込み・詳細・統計・書き出しは、どれもこれを通して、同じ印を見る
pub fn marks_by_representative(
    shelf: &Shelf,
    marks: &BTreeMap<String, crate::reading_marks::Mark>,
) -> BTreeMap<String, crate::reading_marks::Mark> {
    viewed_by_representative(shelf, marks, crate::reading_marks::Mark::order_key)
        .unwrap_or_else(|| marks.clone())
}

/// 記録の鍵を、その本の代表のファイルのパスに寄せた、表示用の写し。記録のファイルは書き換えない。
/// 本のどのファイルの記録も、その本の記録として読み、各端末は自分の代表に寄せて見せる。
/// 同じ本の記録が複数のファイルにあれば、`order` の値がいちばん大きい (新しい) 記録を採る。
/// 値が同じなら、パスの昇順の先頭の記録を採る (代表のファイルにも記録の並びにも依らない)。外した記録 (取り消し) も記録なので、新しければ古い記録に勝つ。本棚に無い
/// ファイルの鍵はそのまま。寄せるものが無ければ None (写しを作らない)
pub fn viewed_by_representative<V: Clone, K: Ord>(
    shelf: &Shelf,
    records: &BTreeMap<String, V>,
    order: impl Fn(&V) -> K,
) -> Option<BTreeMap<String, V>> {
    // 複数のファイルを持つ本が無ければ、鍵を寄せるものは無い (引かずに済ませる)
    if !shelf.has_other_files() {
        return None;
    }
    let targets: Vec<(&String, String)> = records
        .keys()
        .map(|path| {
            (
                path,
                shelf
                    .representative_of(path)
                    .unwrap_or_else(|| path.clone()),
            )
        })
        .collect();
    if targets.iter().all(|(path, target)| *path == target) {
        return None;
    }
    // パスの昇順に見て、厳密に新しい記録だけが置き換える。同じ順位なら、パスの昇順で先のファイルの
    // 記録が残る (どのファイルが代表かには依らないので、優先の違う端末でも同じ記録に決まる)
    let mut viewed: BTreeMap<String, V> = BTreeMap::new();
    for (path, target) in &targets {
        let record = &records[*path];
        match viewed.get(target) {
            Some(kept) if order(record) <= order(kept) => {}
            _ => {
                viewed.insert(target.clone(), record.clone());
            }
        }
    }
    Some(viewed)
}

/// 指紋の無い記録のうち、本棚にある本のものに付ける指紋。本を読むので、DB の鍵を
/// 持たずに (スキャン用の接続で) 作っておき、書き込みは `fill_fingerprints` で行う
pub fn fingerprints_to_fill<'p>(
    shelf: &Shelf,
    paths: impl IntoIterator<Item = &'p String>,
) -> HashMap<String, String> {
    paths
        .into_iter()
        .filter(|path| shelf.has(path))
        .filter_map(|path| Some((path.clone(), shelf.fingerprint_of(path)?)))
        .collect()
}

/// 作っておいた指紋を、指紋の無い記録に付ける。変えたら true
pub fn fill_fingerprints<V: Fingerprinted>(
    records: &mut BTreeMap<String, V>,
    fingerprints: &HashMap<String, String>,
) -> bool {
    let mut changed = false;
    for (path, record) in records.iter_mut() {
        if !record.fingerprint().is_empty() {
            continue;
        }
        if let Some(value) = fingerprints.get(path) {
            record.set_fingerprint(value.clone());
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading_marks::{Mark, Status};
    use crate::reading_state::Entry;
    use std::fs;
    use std::path::PathBuf;

    /// 本棚に 1 冊だけある状態。本のファイルは中身を指定して作る
    fn shelf_with(dir: &Path, name: &str, bytes: &[u8]) -> (Connection, String) {
        let conn = crate::db::open(&dir.join("t.db")).unwrap();
        let book = dir.join("lib").join(name);
        fs::create_dir_all(book.parent().unwrap()).unwrap();
        fs::write(&book, bytes).unwrap();
        let path = book.to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO books (path, epub_path, file_size) VALUES (?1, ?1, ?2)",
            rusqlite::params![path, bytes.len() as i64],
        )
        .unwrap();
        crate::db::rebuild_book_files(&conn).unwrap();
        (conn, path)
    }

    fn mark(fingerprint: &str) -> Mark {
        Mark {
            status: Some(Status::Finished),
            set_at: "2026-01-01T00:00:00.000Z".into(),
            fingerprint: fingerprint.into(),
        }
    }

    #[test]
    fn a_fingerprint_is_kept_only_for_the_file_that_was_read() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = shelf_with(dir.path(), "a.epub", b"hayate");
        let root = dir.path().join("lib");
        let stored = |conn: &Connection| -> Option<String> {
            conn.query_row("SELECT fingerprint FROM books", [], |row| row.get(0))
                .unwrap()
        };

        // 読んでいる間に走査が本を差し替えた (更新時刻と大きさが変わり、指紋を捨てた) ときは、
        // 前のファイルの指紋を残さない。指紋そのものは返す
        let value = compute_with(&conn, &root, 1, &path, || {
            conn.execute(
                "UPDATE books SET epub_mtime = epub_mtime + 1, fingerprint = NULL",
                [],
            )
            .unwrap();
            // 走査は、本の行を書いたあとにファイルの行も合わせる
            crate::db::rebuild_book_files(&conn).unwrap();
        });
        assert_eq!(value.as_deref(), Some("v1:6:da01564fe7117561"));
        assert_eq!(stored(&conn), None);

        // 更新時刻だけ・大きさだけの変わり方でも残さない
        for change in ["file_size = file_size + 1", "epub_mtime = epub_mtime + 1"] {
            let value = compute_with(&conn, &root, 1, &path, || {
                conn.execute(&format!("UPDATE books SET {change}"), [])
                    .unwrap();
                crate::db::rebuild_book_files(&conn).unwrap();
            });
            assert!(value.is_some());
            assert_eq!(stored(&conn), None, "{change}");
        }

        // 変わらなければ、これまでどおり残す
        let value = compute_with(&conn, &root, 1, &path, || {});
        assert_eq!(value.as_deref(), Some("v1:6:da01564fe7117561"));
        assert_eq!(stored(&conn).as_deref(), Some("v1:6:da01564fe7117561"));
    }

    #[test]
    fn finds_a_moved_book_by_its_fingerprint_and_remembers_it() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = shelf_with(dir.path(), "new/a.epub", b"hayate");
        let root = dir.path().join("lib");
        let shelf = Shelf::new(&conn, &root);

        assert_eq!(shelf.find("v1:6:da01564fe7117561"), Some(path.clone()));
        // 作った指紋は本棚に残る
        let stored: Option<String> = conn
            .query_row("SELECT fingerprint FROM books", [], |row| row.get(0))
            .unwrap();
        assert_eq!(stored.as_deref(), Some("v1:6:da01564fe7117561"));
        // 大きさの違う指紋では、本を読みもしない
        assert_eq!(shelf.find("v1:7:da01564fe7117561"), None);
        assert_eq!(shelf.find("garbage"), None);
    }

    /// 同じ日時の記録が 2 つのファイルにあっても、どのファイルを代表にしている端末でも、同じ記録を
    /// 採る (取り消し → 値 → パスの昇順)。印・読了の控えの両方
    #[test]
    fn equal_stamps_are_decided_the_same_way_whichever_file_is_the_primary() {
        use crate::reading_history::Finished;
        let dir = tempfile::tempdir().unwrap();
        let (conn, epub) = shelf_with(dir.path(), "a.epub", b"hayate");
        let root = dir.path().join("lib");
        let mobi = root.join("a.mobi").to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO book_files (book_id, path, format, file_size, mtime)
             SELECT id, ?1, 'mobi', 7, 0 FROM books",
            [&mobi],
        )
        .unwrap();
        let at = "2026-01-01T00:00:00.000Z";
        let mark = |status: Option<Status>| Mark {
            status,
            set_at: at.into(),
            fingerprint: String::new(),
        };
        let history = |fingerprint: &str| Finished {
            last_read_at: at.into(),
            fingerprint: fingerprint.into(),
        };
        let cases: Vec<(Option<Status>, Option<Status>)> = vec![
            (Some(Status::Reading), Some(Status::Finished)),
            (Some(Status::Finished), None),
            (None, Some(Status::Unread)),
        ];
        for primary in [&epub, &mobi] {
            conn.execute("UPDATE books SET epub_path = ?1", [primary])
                .unwrap();
            let shelf = Shelf::new(&conn, &root);
            for (on_epub, on_mobi) in &cases {
                let marks: BTreeMap<String, Mark> = [
                    (epub.clone(), mark(*on_epub)),
                    (mobi.clone(), mark(*on_mobi)),
                ]
                .into();
                let seen = marks_by_representative(&shelf, &marks);
                let expected = match (on_epub, on_mobi) {
                    (Some(Status::Reading), Some(Status::Finished)) => Some(Status::Reading),
                    (None, _) | (_, None) => None,
                    _ => unreachable!(),
                };
                let expected = if *on_mobi == Some(Status::Unread) {
                    None
                } else {
                    expected
                };
                assert_eq!(
                    seen[primary].status, expected,
                    "{primary} {on_epub:?} {on_mobi:?}"
                );
            }
            // 読了の控え: 日時が同じなら、パスの昇順で先のファイルの控え
            let records: BTreeMap<String, Finished> =
                [(epub.clone(), history("e")), (mobi.clone(), history("m"))].into();
            let seen =
                viewed_by_representative(&shelf, &records, |f| f.last_read_at.clone()).unwrap();
            let first = if epub < mobi { "e" } else { "m" };
            assert_eq!(seen[primary].fingerprint, first);
        }
    }

    #[test]
    fn relinks_the_readers_record_and_this_apps_records() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = shelf_with(dir.path(), "new/a.epub", b"hayate");
        let root = dir.path().join("lib");
        let shelf = Shelf::new(&conn, &root);
        let fp = "v1:6:da01564fe7117561";

        let mut snapshot = Snapshot {
            entries: vec![Entry {
                paths: vec!["/old/a.epub".into()],
                fingerprint: fp.into(),
                progress: 0.5,
                finished: false,
                last_read_at: String::new(),
            }],
        };
        relink_snapshot(&shelf, &mut snapshot);
        assert_eq!(
            snapshot.entries[0].paths,
            ["/old/a.epub".to_string(), path.clone()]
        );

        let mut marks: BTreeMap<String, Mark> = [
            ("/old/a.epub".to_string(), mark(fp)),
            ("/gone.epub".to_string(), mark("")),
        ]
        .into();
        assert!(relink_keys(&shelf, &mut marks));
        assert!(marks.contains_key(&path));
        assert!(!marks.contains_key("/old/a.epub"));
        // 指紋の無い記録は、どこにも付け替えない
        assert!(marks.contains_key("/gone.epub"));
        assert!(!relink_keys(&shelf, &mut marks));
    }

    /// 同じ本の代表でないファイルも、本棚にあるものとして扱う。そのファイルの記録の鍵は書き換えず、
    /// 指紋はファイルごとに残し、記録は代表に寄せて見せる
    #[test]
    fn another_file_of_the_same_book_is_on_the_shelf() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, epub) = shelf_with(dir.path(), "a.epub", b"hayate");
        let root = dir.path().join("lib");
        let mobi = root.join("a.mobi");
        fs::write(&mobi, b"kindles").unwrap();
        let mobi = mobi.to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO book_files (book_id, path, format, file_size, mtime)
             SELECT id, ?1, 'mobi', 7, 0 FROM books",
            [&mobi],
        )
        .unwrap();
        let shelf = Shelf::new(&conn, &root);

        assert!(shelf.has(&mobi));
        assert_eq!(shelf.representative_of(&mobi), Some(epub.clone()));
        assert_eq!(shelf.representative_of(&epub), Some(epub.clone()));
        assert_eq!(shelf.representative_of("/nowhere"), None);

        // どちらのファイルの記録も、鍵を付け替えない
        let fp = fingerprint_from_file(&root, &mobi).unwrap();
        let mut marks: BTreeMap<String, Mark> = [(mobi.clone(), mark(&fp))].into();
        assert!(!relink_keys(&shelf, &mut marks));
        assert!(marks.contains_key(&mobi));

        // 指紋から、代表でないファイルが見つかり、指紋はそのファイルの行に残る
        assert_eq!(shelf.find(&fp), Some(mobi.clone()));
        let stored: Option<String> = conn
            .query_row(
                "SELECT fingerprint FROM book_files WHERE path = ?1",
                [&mobi],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored.as_deref(), Some(fp.as_str()));
        let primary: Option<String> = conn
            .query_row("SELECT fingerprint FROM books", [], |r| r.get(0))
            .unwrap();
        assert_eq!(primary, None);

        // 表示用には、どちらのファイルの記録も、いちばん新しい日時のものを採る。日時が同じなら代表の記録
        let order = |mark: &Mark| (mark.set_at.clone(), mark.status.is_none());
        let at = |stamp: &str, status: Option<Status>| Mark {
            status,
            set_at: stamp.into(),
            fingerprint: String::new(),
        };
        let older = "2026-01-01T00:00:00.000Z";
        let newer = "2026-01-02T00:00:00.000Z";
        let pick = |on_mobi: Mark, on_epub: Mark| {
            let records: BTreeMap<String, Mark> =
                [(mobi.clone(), on_mobi), (epub.clone(), on_epub)].into();
            viewed_by_representative(&shelf, &records, order).unwrap()[&epub].clone()
        };
        // 代表のほうが新しい
        let viewed = pick(
            at(older, Some(Status::Finished)),
            at(newer, Some(Status::Reading)),
        );
        assert_eq!(viewed.status, Some(Status::Reading));
        // 代表でないファイルのほうが新しい
        let viewed = pick(
            at(newer, Some(Status::Finished)),
            at(older, Some(Status::Reading)),
        );
        assert_eq!(viewed.status, Some(Status::Finished));
        // 新しい取り消しは、古い印に勝つ (代表でないファイルが取り消し)
        let viewed = pick(at(newer, None), at(older, Some(Status::Reading)));
        assert_eq!(viewed.status, None);
        // 日時が同じなら、取り消しが勝つ。同じ日時で同じ種類なら代表
        let viewed = pick(at(older, None), at(older, Some(Status::Reading)));
        assert_eq!(viewed.status, None);
        let viewed = pick(
            at(older, Some(Status::Finished)),
            at(older, Some(Status::Reading)),
        );
        assert_eq!(viewed.status, Some(Status::Reading));
        // 日時の無い (古い) 記録は、いちばん古いものとして扱う
        let viewed = pick(
            at("", Some(Status::Finished)),
            at(older, Some(Status::Reading)),
        );
        assert_eq!(viewed.status, Some(Status::Reading));
        let viewed = pick(
            at(older, Some(Status::Finished)),
            at("", Some(Status::Reading)),
        );
        assert_eq!(viewed.status, Some(Status::Finished));

        let only_mobi: BTreeMap<String, Mark> = [(mobi.clone(), mark(&fp))].into();
        let viewed = viewed_by_representative(&shelf, &only_mobi, order).unwrap();
        assert_eq!(viewed[&epub].status, Some(Status::Finished));
        let only_epub: BTreeMap<String, Mark> = [(epub, mark(""))].into();
        assert!(viewed_by_representative(&shelf, &only_epub, order).is_none());
    }

    #[test]
    fn a_record_already_at_the_new_place_wins() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = shelf_with(dir.path(), "a.epub", b"hayate");
        let root = dir.path().join("lib");
        let shelf = Shelf::new(&conn, &root);
        let mut newer = mark("");
        newer.status = Some(Status::Reading);
        let mut marks: BTreeMap<String, Mark> = [
            ("/old/a.epub".to_string(), mark("v1:6:da01564fe7117561")),
            (path.clone(), newer.clone()),
        ]
        .into();
        relink_keys(&shelf, &mut marks);
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[&path], newer);
    }

    /// 同じ中身の本が本棚に 2 冊あるとき、探して返すのはパスの昇順の先頭。登録の順には依らない
    #[test]
    fn a_fingerprint_found_in_two_copies_gives_the_first_path_whatever_the_insert_order() {
        for names in [["z/a.epub", "a/a.epub"], ["a/a.epub", "z/a.epub"]] {
            let dir = tempfile::tempdir().unwrap();
            let (conn, first) = shelf_with(dir.path(), names[0], b"hayate");
            let second = dir.path().join("lib").join(names[1]);
            fs::create_dir_all(second.parent().unwrap()).unwrap();
            fs::write(&second, b"hayate").unwrap();
            let second = second.to_string_lossy().into_owned();
            conn.execute(
                "INSERT INTO books (path, epub_path, file_size) VALUES (?1, ?1, 6)",
                [&second],
            )
            .unwrap();
            crate::db::rebuild_book_files(&conn).unwrap();
            let root = dir.path().join("lib");
            let shelf = Shelf::new(&conn, &root);
            let smaller = first.clone().min(second.clone());
            assert_eq!(shelf.find("v1:6:da01564fe7117561"), Some(smaller));
        }
    }

    /// 同じ指紋の古いパスが複数あって、今のパスに記録が無いときは、古いパスの昇順の先頭の
    /// 記録を今のパスに置き、残りは捨てる。記録の入れ方には依らない
    #[test]
    fn several_old_paths_of_one_fingerprint_give_the_first_records_to_the_new_path() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = shelf_with(dir.path(), "a.epub", b"hayate");
        let root = dir.path().join("lib");
        let shelf = Shelf::new(&conn, &root);
        let fp = "v1:6:da01564fe7117561";
        let with = |status: Status, at: &str| Mark {
            status: Some(status),
            set_at: at.into(),
            fingerprint: fp.into(),
        };
        let old = [
            (
                "/old/a.epub",
                with(Status::Reading, "2026-01-03T00:00:00.000Z"),
            ),
            (
                "/old/b.epub",
                with(Status::Finished, "2026-01-02T00:00:00.000Z"),
            ),
            (
                "/old/c.epub",
                with(Status::Unread, "2026-01-01T00:00:00.000Z"),
            ),
        ];
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            let mut marks: BTreeMap<String, Mark> = order
                .iter()
                .map(|&i| (old[i].0.to_string(), old[i].1.clone()))
                .collect();
            assert!(relink_keys(&shelf, &mut marks));
            assert_eq!(marks.len(), 1, "order {order:?}");
            assert_eq!(marks[&path], old[0].1, "order {order:?}");
        }
    }

    /// 複数の項目が同じ今のパスに結びついても、項目の並びに依らず 1 つが残る
    #[test]
    fn two_snapshot_entries_relinked_to_one_path_keep_one_row_whatever_the_order() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = shelf_with(dir.path(), "a.epub", b"hayate");
        let root = dir.path().join("lib");
        let shelf = Shelf::new(&conn, &root);
        let fp = "v1:6:da01564fe7117561";
        let entry = |old: &str, progress: f64, at: &str| Entry {
            paths: vec![old.into()],
            fingerprint: fp.into(),
            progress,
            finished: false,
            last_read_at: at.into(),
        };
        let a = || entry("/old/a.epub", 0.9, "2026-01-01T00:00:00.000Z");
        let b = || entry("/old/b.epub", 0.1, "2026-01-02T00:00:00.000Z");
        for entries in [vec![a(), b()], vec![b(), a()]] {
            let mut snapshot = Snapshot { entries };
            relink_snapshot(&shelf, &mut snapshot);
            assert!(snapshot.entries.iter().all(|e| e.paths.contains(&path)));
            crate::db::refresh_reading_state(&conn, &format!("{:?}", snapshot.entries), &snapshot)
                .unwrap();
            let (progress, at): (f64, String) = conn
                .query_row(
                    "SELECT progress, last_read_at FROM reading_state WHERE epub_path = ?1",
                    [&path],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            // 後に読んだ方 (b)
            assert_eq!((progress, at.as_str()), (0.1, "2026-01-02T00:00:00.000Z"));
        }
    }

    #[test]
    fn fills_in_the_fingerprints_old_records_lack() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = shelf_with(dir.path(), "a.epub", b"hayate");
        let root = dir.path().join("lib");
        let shelf = Shelf::new(&conn, &root);
        let mut marks: BTreeMap<String, Mark> = [
            (path.clone(), mark("")),
            ("/elsewhere.epub".to_string(), mark("")),
        ]
        .into();

        let found = fingerprints_to_fill(&shelf, marks.keys());
        assert_eq!(found.len(), 1, "本棚に無い本は読まない");
        assert!(fill_fingerprints(&mut marks, &found));
        assert_eq!(marks[&path].fingerprint, "v1:6:da01564fe7117561");
        assert!(!fill_fingerprints(&mut marks, &found));
    }

    #[test]
    fn never_reads_a_file_outside_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = shelf_with(dir.path(), "a.epub", b"hayate");
        // ライブラリの外を指すリンクに差し替えられた
        let outside = dir.path().join("secret");
        fs::write(&outside, b"hayate").unwrap();
        fs::remove_file(&path).unwrap();
        if !crate::test_links::file_symlink(&outside, Path::new(&path)) {
            return;
        }
        let root = dir.path().join("lib");
        let shelf = Shelf::new(&conn, &root);
        assert_eq!(shelf.find("v1:6:da01564fe7117561"), None);
    }

    /// 大きさの同じ本が 12 冊 (2 組は同じ中身の写し。指紋が分かっているものと、これから作るものが
    /// 混ざる) ある本棚。登録は、パスの順とは逆に行う
    fn same_size_shelf(dir: &Path, name: &str) -> (Connection, PathBuf, Vec<String>) {
        let conn = crate::db::open(&dir.join(name)).unwrap();
        let root = dir.join("lib");
        fs::create_dir_all(&root).unwrap();
        let mut fingerprints = Vec::new();
        for i in (0..12).rev() {
            let book = root.join(format!("b{i:02}.epub"));
            fs::write(&book, format!("book{:02}", i % 10)).unwrap();
            let path = book.to_string_lossy().into_owned();
            let known = (i % 3 == 0).then(|| fingerprint::of_file(&book).unwrap());
            conn.execute(
                "INSERT INTO books (path, epub_path, file_size, fingerprint) VALUES (?1, ?1, 6, ?2)",
                rusqlite::params![path, known],
            )
            .unwrap();
            fingerprints.push(fingerprint::of_file(&book).unwrap());
        }
        crate::db::rebuild_book_files(&conn).unwrap();
        (conn, root, fingerprints)
    }

    /// たくさん探すとき (本棚の本を大きさごとに 1 度だけ読む) も、1 回ずつ DB に問い合わせるのと
    /// 同じ答えを返し、作る指紋も同じ
    #[test]
    fn many_lookups_answer_the_same_as_one_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let (direct_conn, root, fingerprints) = same_size_shelf(dir.path(), "direct.db");
        let (bulk_conn, _, _) = same_size_shelf(dir.path(), "bulk.db");
        let mut wanted = fingerprints.clone();
        wanted.push("v1:6:0000000000000000".into());
        wanted.push("v1:7:0000000000000000".into());
        let direct = Shelf::new(&direct_conn, &root);
        let bulk = Shelf::new(&bulk_conn, &root);
        bulk.lookups.set(DIRECT_LOOKUPS);
        for fingerprint in &wanted {
            // 直接の問い合わせは、探すたびに数えるので、いつも 1 回目として扱う
            direct.lookups.set(0);
            assert_eq!(
                bulk.find(fingerprint),
                direct.find(fingerprint),
                "{fingerprint}"
            );
            direct.lookups.set(0);
            assert_eq!(
                bulk.find_all(fingerprint),
                direct.find_all(fingerprint),
                "{fingerprint}"
            );
        }
        // 写しがあるものは、パスの昇順に 2 つ
        let copies = bulk.find_all(&fingerprints[1]);
        assert_eq!(copies.len(), 2);
        assert!(copies[0] < copies[1]);
        assert_eq!(
            bulk.find(&fingerprints[1]).as_deref(),
            Some(copies[0].as_str())
        );
    }

    /// 探す数が多くても、指紋を作るのは見つけるまでに調べた本だけ。見つかったものより後ろの本は読まない
    #[test]
    fn many_lookups_read_only_the_books_before_the_one_found() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, root, _) = same_size_shelf(dir.path(), "t.db");
        conn.execute("UPDATE books SET fingerprint = NULL", [])
            .unwrap();
        crate::db::rebuild_book_files(&conn).unwrap();
        let shelf = Shelf::new(&conn, &root);
        shelf.lookups.set(DIRECT_LOOKUPS);
        let wanted = fingerprint::of_file(&root.join("b02.epub")).unwrap();
        assert_eq!(
            shelf.find(&wanted),
            Some(root.join("b02.epub").to_string_lossy().into_owned())
        );
        let made: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM books WHERE fingerprint IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(made, 3, "b00・b01・b02 だけ");
    }
}
