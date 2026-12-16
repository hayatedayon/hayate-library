//! お気に入り・評価・コレクションの正本。ローカルではパス、同期では指紋で本を指す。

use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::moved_books::Shelf;
use crate::reading_marks::{self, Limit};
use crate::{fingerprint, private_file};

pub const FILE_NAME: &str = "book-organization.json";
pub const FORMAT_VERSION: u32 = 1;
pub const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_NAME_CHARS: usize = 100;

/// 値が null なら取り消し。同じ日時なら取り消しを優先し、値同士も一定の順にする。
/// 取り込んだ記録を再び書き出すので、どの端末のファイルに載ったかには依らない。
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change<T> {
    pub value: Option<T>,
    pub updated_at: String,
}

impl<T: Ord> Change<T> {
    /// ほかの端末の変更 `other` を合わせる。日時が先すぎる (`limit`) `other` は使わない。この端末の
    /// 変更 (`self`) の先すぎる日時は、あらかじめ今に直しておく ([`Self::clamp`])
    fn update(&mut self, other: &Self, limit: &Limit) -> bool
    where
        T: Clone,
    {
        if limit.is_future(&other.updated_at) {
            return false;
        }
        let rank = |change: &Self| change.value.is_none();
        let ours = (self.updated_at.as_str(), rank(self), &self.value);
        let theirs = (other.updated_at.as_str(), rank(other), &other.value);
        if theirs > ours {
            self.clone_from(other);
            return true;
        }
        false
    }

    /// この端末の変更の日時が先すぎるなら、消さずに今に直す。直したら true
    fn clamp(&mut self, limit: &Limit) -> bool {
        limit.clamp(&mut self.updated_at)
    }

    pub fn new(value: Option<T>, now: &str, previous: Option<&Self>) -> Self {
        let after = previous.map_or("", |change| change.updated_at.as_str());
        Self {
            value,
            updated_at: reading_marks::stamp_after(now, after),
        }
    }
}

fn merge_slot<T: Ord + Clone>(
    ours: &mut Option<Change<T>>,
    theirs: &Option<Change<T>>,
    limit: &Limit,
) -> bool {
    match (ours.as_mut(), theirs) {
        (Some(ours), Some(theirs)) => ours.update(theirs, limit),
        (None, Some(theirs)) if !limit.is_future(&theirs.updated_at) => {
            *ours = Some(theirs.clone());
            true
        }
        _ => false,
    }
}

fn merge_map<T: Ord + Clone>(
    ours: &mut BTreeMap<String, Change<T>>,
    theirs: &BTreeMap<String, Change<T>>,
    limit: &Limit,
) -> bool {
    use std::collections::btree_map::Entry;
    let mut changed = false;
    for (id, change) in theirs {
        match ours.entry(id.clone()) {
            Entry::Occupied(mut entry) => changed |= entry.get_mut().update(change, limit),
            Entry::Vacant(entry) => {
                if !limit.is_future(&change.updated_at) {
                    entry.insert(change.clone());
                    changed = true;
                }
            }
        }
    }
    changed
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BookChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite: Option<Change<bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<Change<u8>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub memberships: BTreeMap<String, Change<bool>>,
}

impl BookChanges {
    /// この端末の変更のうち、日時が先すぎるものの日時を今に直す。直したら true
    fn clamp(&mut self, limit: &Limit) -> bool {
        let mut changed = false;
        if let Some(change) = &mut self.favorite {
            changed |= change.clamp(limit);
        }
        if let Some(change) = &mut self.rating {
            changed |= change.clamp(limit);
        }
        for change in self.memberships.values_mut() {
            changed |= change.clamp(limit);
        }
        changed
    }

    pub(crate) fn merge(&mut self, other: &Self, limit: &Limit) -> bool {
        merge_slot(&mut self.favorite, &other.favorite, limit)
            | merge_slot(&mut self.rating, &other.rating, limit)
            | merge_map(&mut self.memberships, &other.memberships, limit)
    }

    fn is_empty(&self) -> bool {
        self.favorite.is_none() && self.rating.is_none() && self.memberships.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct BookRecord {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
    #[serde(flatten)]
    pub changes: BookChanges,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Records {
    version: u32,
    pub collections: BTreeMap<String, Change<String>>,
    pub books: BTreeMap<String, BookRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Synced {
    pub collections: BTreeMap<String, Change<String>>,
    pub books: BTreeMap<String, BookChanges>,
}

/// 書き出す間だけ正本の値を借りる。同じ指紋で複数のパスがある場合だけ合流した値を作る。
#[derive(Serialize)]
pub(crate) struct SyncedForWrite<'a> {
    collections: &'a BTreeMap<String, Change<String>>,
    books: BTreeMap<&'a str, Cow<'a, BookChanges>>,
}

pub fn valid_collection_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control)
}

fn valid_change<T>(change: &Change<T>, valid: impl FnOnce(&T) -> bool) -> bool {
    reading_marks::is_canonical_stamp(&change.updated_at) && change.value.as_ref().is_none_or(valid)
}

fn sanitize_collections(collections: &mut BTreeMap<String, Change<String>>) {
    collections.retain(|id, change| {
        valid_collection_id(id) && valid_change(change, |name| valid_name(name))
    });
}

fn sanitize_book(book: &mut BookChanges) {
    if book
        .favorite
        .as_ref()
        .is_some_and(|change| !valid_change(change, |v| *v))
    {
        book.favorite = None;
    }
    if book
        .rating
        .as_ref()
        .is_some_and(|change| !valid_change(change, |v| (1..=5).contains(v)))
    {
        book.rating = None;
    }
    book.memberships
        .retain(|id, change| valid_collection_id(id) && valid_change(change, |v| *v));
}

impl Synced {
    pub fn sanitize(mut self) -> Self {
        sanitize_collections(&mut self.collections);
        self.books.retain(|fp, book| {
            sanitize_book(book);
            fingerprint::is_valid(fp) && !book.is_empty()
        });
        self
    }

    /// ほかの端末の変更のうち、日時が先すぎる (`limit`) ものを除く。先すぎる日時は、合わせるときに
    /// 無いものとして扱う (`reading_marks::Limit`)
    pub fn without_future(mut self, limit: &Limit) -> Self {
        self.collections
            .retain(|_, change| !limit.is_future(&change.updated_at));
        self.books.retain(|_, book| {
            if book
                .favorite
                .as_ref()
                .is_some_and(|change| limit.is_future(&change.updated_at))
            {
                book.favorite = None;
            }
            if book
                .rating
                .as_ref()
                .is_some_and(|change| limit.is_future(&change.updated_at))
            {
                book.rating = None;
            }
            book.memberships
                .retain(|_, change| !limit.is_future(&change.updated_at));
            !book.is_empty()
        });
        self
    }

    /// この端末の変更のうち、日時が先すぎるものの日時を今に直す (消さない)。直したら true
    #[cfg(test)]
    pub fn clamp(&mut self, limit: &Limit) -> bool {
        let mut changed = false;
        for change in self.collections.values_mut() {
            changed |= change.clamp(limit);
        }
        for book in self.books.values_mut() {
            changed |= book.clamp(limit);
        }
        changed
    }

    /// ほかの端末の変更 1 台分を、これまでに集めたものに足す。先すぎる日時の変更は足さない
    pub fn absorb(&mut self, other: Self, limit: &Limit) {
        let other = other.without_future(limit);
        for (id, change) in other.collections {
            match self.collections.entry(id) {
                Entry::Occupied(mut entry) => {
                    entry.get_mut().update(&change, limit);
                }
                Entry::Vacant(entry) => {
                    entry.insert(change);
                }
            }
        }
        for (fp, book) in other.books {
            match self.books.entry(fp) {
                Entry::Occupied(mut entry) => {
                    entry.get_mut().merge(&book, limit);
                }
                Entry::Vacant(entry) => {
                    entry.insert(book);
                }
            }
        }
    }
}

pub fn load_for_update(file: &Path) -> io::Result<Records> {
    let mut records =
        private_file::read_versioned_for_update::<Records>(file, MAX_FILE_BYTES, FORMAT_VERSION)?;
    sanitize_collections(&mut records.collections);
    records.books.retain(|path, book| {
        if !fingerprint::is_valid(&book.fingerprint) {
            book.fingerprint.clear();
        }
        sanitize_book(&mut book.changes);
        valid_path(path) && !book.changes.is_empty()
    });
    Ok(records)
}

/// 正本への書き込みを直列にしている間だけ使う。置き換わったファイルはその都度読み直す。
#[derive(Default)]
pub(crate) struct LoadedRecords {
    cached: Option<(String, Records)>,
}

impl LoadedRecords {
    pub fn take(&mut self, file: &Path) -> io::Result<(Option<String>, Records)> {
        let stamp = file_stamp(file);
        if let Some((previous, records)) = self.cached.take() {
            if stamp.as_ref() == Some(&previous) {
                return Ok((stamp, records));
            }
        }
        Ok((stamp, load_for_update(file)?))
    }

    pub fn remember(&mut self, stamp: Option<String>, records: Records) {
        self.cached = stamp.map(|stamp| (stamp, records));
    }
}

/// 原子的な置き換えと、外からの書き換え・読み取り権限の変更を検出する。
pub(crate) fn file_stamp(file: &Path) -> Option<String> {
    let meta = match fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() => fs::File::open(file).ok()?.metadata().ok()?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Some("missing".into()),
        _ => return None,
    };
    let stamp = format!("{:?}:{}", meta.modified().ok()?, meta.len());
    #[cfg(unix)]
    let stamp = {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{stamp}:{}:{}:{}:{}",
            meta.dev(),
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec()
        )
    };
    Some(stamp)
}

pub fn valid_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 4096
}

pub fn save(file: &Path, records: &mut Records) -> io::Result<()> {
    records.version = FORMAT_VERSION;
    if let Some(dir) = file.parent() {
        private_file::ensure_private_dir(dir)?;
    }
    private_file::replace_private_file(file, |temporary| {
        private_file::write_json_to(temporary, records, MAX_FILE_BYTES)?;
        Ok(true)
    })
}

impl Records {
    pub(crate) fn synced_for_write(&self) -> SyncedForWrite<'_> {
        let mut synced = SyncedForWrite {
            collections: &self.collections,
            books: BTreeMap::new(),
        };
        for book in self
            .books
            .values()
            .filter(|book| !book.fingerprint.is_empty())
        {
            match synced.books.entry(book.fingerprint.as_str()) {
                Entry::Occupied(mut entry) => {
                    entry
                        .get_mut()
                        .to_mut()
                        .merge(&book.changes, &Limit::unlimited());
                }
                Entry::Vacant(entry) => {
                    entry.insert(Cow::Borrowed(&book.changes));
                }
            }
        }
        synced
    }

    /// 生きているパスはそのまま。移動先の選び方は moved_books に従い、合流した項目は別々に比べる。
    pub fn relink(&mut self, shelf: &Shelf<'_>, still_at_old_path: impl Fn(&Path) -> bool) -> bool {
        let mut moves = Vec::new();
        let mut found = HashMap::new();
        let mut changed = false;
        for (path, book) in &mut self.books {
            if shelf.has(path) {
                if book.fingerprint.is_empty() {
                    if let Some(fp) = shelf.fingerprint_of(path) {
                        book.fingerprint = fp;
                        changed = true;
                    }
                }
            } else if !book.fingerprint.is_empty() {
                let target = found
                    .entry(book.fingerprint.clone())
                    .or_insert_with(|| shelf.find(&book.fingerprint));
                if let Some(target) = target {
                    // 別のライブラリに本が残っているなら、同じ内容の別の写し。
                    if !still_at_old_path(Path::new(path)) {
                        moves.push((path.clone(), target.clone()));
                    }
                }
            }
        }
        for (from, to) in moves {
            let Some(record) = self.books.remove(&from) else {
                continue;
            };
            let book = self.books.entry(to).or_default();
            if book.fingerprint.is_empty() {
                book.fingerprint = record.fingerprint;
            }
            book.changes.merge(&record.changes, &Limit::unlimited());
            changed = true;
        }
        changed
    }

    /// この端末の変更のうち、日時が先すぎるものの日時を今に直す (消さない)。直したら true
    fn clamp_future(&mut self, limit: &Limit) -> bool {
        let mut changed = false;
        for change in self.collections.values_mut() {
            changed |= change.clamp(limit);
        }
        for book in self.books.values_mut() {
            changed |= book.changes.clamp(limit);
        }
        changed
    }

    /// 同じ指紋を既に記録したパスにはそれぞれ重ね、未登録ならパスの昇順の先頭に結ぶ。
    pub fn merge(&mut self, remote: &Synced, shelf: &Shelf<'_>, limit: &Limit) -> bool {
        // この端末の変更の日時が先すぎるとき (前に時計が狂っていた) は、消さずに今に直す
        let mut changed = self.clamp_future(limit);
        changed |= merge_map(&mut self.collections, &remote.collections, limit);
        if remote.books.is_empty() {
            return changed;
        }
        let mut known: HashMap<String, Vec<String>> = HashMap::new();
        for (path, record) in &self.books {
            if !record.fingerprint.is_empty() && shelf.has(path) {
                known
                    .entry(record.fingerprint.clone())
                    .or_default()
                    .push(path.clone());
            }
        }
        for (fp, other) in &remote.books {
            let paths = known
                .remove(fp)
                .unwrap_or_else(|| shelf.find(fp).into_iter().collect());
            for path in paths {
                let book = self.books.entry(path).or_default();
                if book.fingerprint.is_empty() {
                    book.fingerprint.clone_from(fp);
                }
                if book.fingerprint == *fp {
                    changed |= book.changes.merge(other, limit);
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared_format;
    use std::fs;

    #[test]
    fn local_file_matches_the_sample_and_round_trips() {
        shared_format::assert_writes::<Records>("book-organization.json");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let mut records = shared_format::read("book-organization.json");
        save(&file, &mut records).unwrap();
        assert_eq!(load_for_update(&file).unwrap(), records);
        let constants = shared_format::vectors("constants");
        assert_eq!(
            constants["formatVersions"]["bookOrganization"],
            FORMAT_VERSION
        );
        assert_eq!(constants["limits"]["bookOrganizationBytes"], MAX_FILE_BYTES);
    }

    #[test]
    fn writing_by_fingerprint_borrows_unique_books_and_merges_aliases() {
        let input: Records = serde_json::from_value(serde_json::json!({
            "books": {
                "/first.epub": {
                    "fingerprint": "v1:2:00000000000000aa",
                    "favorite": { "value": true, "updatedAt": "2026-11-19T00:00:00.000Z" },
                    "rating": { "value": 3, "updatedAt": "2026-11-19T00:00:00.000Z" }
                },
                "/copy.epub": {
                    "fingerprint": "v1:2:00000000000000aa",
                    "favorite": { "value": null, "updatedAt": "2026-11-19T00:00:00.000Z" }
                },
                "/different.epub": {
                    "fingerprint": "v1:2:00000000000000bb",
                    "rating": { "value": 5, "updatedAt": "2026-11-19T00:00:00.000Z" }
                },
                "/no-fingerprint.epub": {
                    "rating": { "value": 1, "updatedAt": "2026-11-19T00:00:00.000Z" }
                }
            }
        }))
        .unwrap();
        let output = input.synced_for_write();
        assert_eq!(output.books.len(), 2);
        assert!(matches!(
            output.books["v1:2:00000000000000bb"],
            Cow::Borrowed(_)
        ));
        let merged = &output.books["v1:2:00000000000000aa"];
        assert_eq!(merged.favorite.as_ref().unwrap().value, None);
        assert_eq!(merged.rating.as_ref().unwrap().value, Some(3));
    }

    #[test]
    fn preserves_a_newer_file_and_backs_up_an_unusable_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let newer = shared_format::newer_file("bookOrganization");
        fs::write(&file, &newer).unwrap();
        assert_eq!(
            load_for_update(&file).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), newer);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        fs::write(&file, "{").unwrap();
        assert_eq!(load_for_update(&file).unwrap(), Records::default());
        let backup = fs::read_dir(dir.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(backup.to_string_lossy().ends_with(".broken.json"));
        assert_eq!(fs::read_to_string(backup).unwrap(), "{");
    }

    #[test]
    fn merges_fields_and_tombstones_in_all_orders() {
        let fixture = shared_format::vectors("merge-book-organization");
        let limit = Limit::from_now_text(shared_format::string(&fixture["now"], "now")).unwrap();
        let inputs: Vec<Synced> = serde_json::from_value(fixture["records"].clone()).unwrap();
        let expected: Synced = serde_json::from_value(fixture["expected"].clone()).unwrap();
        for order in shared_format::orders(inputs.len(), true) {
            let mut actual = Synced::default();
            for index in order {
                actual.absorb(inputs[index].clone().sanitize(), &limit);
            }
            assert_eq!(actual, expected);
            actual.absorb(inputs[0].clone(), &limit);
            assert_eq!(actual, expected);
        }
    }

    /// 日時が先すぎる変更は、ほかの端末のものも (`absorb`)、この端末の記録に重ねるときも (`merge`) 使わない。
    /// この端末の先すぎる変更は、使えるほかの端末の変更に置き換わる
    #[test]
    fn changes_dated_too_far_ahead_are_left_out_in_all_orders() {
        let fixture = shared_format::vectors("merge-book-organization");
        for case in shared_format::array(&fixture["futureCases"], "futureCases") {
            let name = shared_format::string(&case["name"], "name");
            let now = case["now"]
                .as_str()
                .unwrap_or_else(|| shared_format::string(&fixture["now"], "now"));
            let limit = Limit::from_now_text(now).unwrap();
            let inputs: Vec<Synced> = serde_json::from_value(case["records"].clone()).unwrap();
            let expected: Synced = serde_json::from_value(case["expected"].clone()).unwrap();
            // この端末の変更 (あれば)。先すぎる日時は、消さずに今に直す
            let local: Synced = if case["local"].is_null() {
                Synced::default()
            } else {
                serde_json::from_value(case["local"].clone()).unwrap()
            };
            for order in shared_format::orders(inputs.len(), true) {
                let mut actual = local.clone();
                actual.clamp(&limit);
                for index in order.clone() {
                    actual.absorb(inputs[index].clone().sanitize(), &limit);
                }
                assert_eq!(actual, expected, "{name} (order {order:?})");
            }
        }
    }

    #[test]
    fn this_computers_far_future_change_is_kept_and_counts_as_now() {
        let limit = Limit::from_now_text("2026-01-10T00:00:00.000Z").unwrap();
        let change = |value, at: &str| Change {
            value: Some(value),
            updated_at: at.to_string(),
        };
        let mut records = Records::default();
        records.books.insert(
            "/b/a.epub".into(),
            BookRecord {
                fingerprint: "v1:2:00000000000000aa".into(),
                changes: BookChanges {
                    favorite: Some(change(true, "2099-01-01T00:00:00.000Z")),
                    ..BookChanges::default()
                },
            },
        );
        records.collections.insert(
            "0123456789abcdef0123456789abcdef".into(),
            Change {
                value: Some("読書会".to_string()),
                updated_at: "9999-12-31T23:59:59.999Z".to_string(),
            },
        );
        // ほかの端末の、今より前の変更には勝ち、日時は今になる (消さない)
        let mut ours = records.books["/b/a.epub"].changes.favorite.clone();
        assert!(ours.as_mut().unwrap().clamp(&limit));
        assert!(!merge_slot(
            &mut ours,
            &Some(change(false, "2026-01-02T00:00:00.000Z")),
            &limit
        ));
        assert_eq!(ours, Some(change(true, "2026-01-10T00:00:00.000Z")));
        // 今より後 (24 時間以内) の変更には負ける
        assert!(merge_slot(
            &mut ours,
            &Some(change(false, "2026-01-10T12:00:00.000Z")),
            &limit
        ));
        assert_eq!(ours, Some(change(false, "2026-01-10T12:00:00.000Z")));
        // 記録をまとめて直すと、先すぎる変更すべてが今になる
        assert!(records.clamp_future(&limit));
        assert_eq!(
            records.books["/b/a.epub"].changes.favorite,
            Some(change(true, "2026-01-10T00:00:00.000Z"))
        );
        assert_eq!(
            records.collections["0123456789abcdef0123456789abcdef"].updated_at,
            "2026-01-10T00:00:00.000Z"
        );
        assert!(!records.clamp_future(&limit));
        // 変更を付け直すと (stampAfter は先すぎる日時を無いものとして扱う)、今の日時が付いて勝つ
        let now = "2026-01-10T00:00:00.000Z";
        let edited = Change::new(
            Some(false),
            now,
            Some(&change(true, "2099-01-01T00:00:00.000Z")),
        );
        assert_eq!(edited.updated_at, now);
    }
}
