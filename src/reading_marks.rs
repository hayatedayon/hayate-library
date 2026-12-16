//! 本棚で手で付けた読書状態 (未読・読書中・読了)。
//!
//! 読書位置の共有ファイル (crate::reading_state) は Hayate Reader だけが書き、
//! こちらは読むだけという決まりがある。紙の本や他のリーダーで読んだ本にも
//! 状態を付けられるよう、手で付けた状態はこのアプリのデータフォルダの
//! 別のファイルに残し、取り込むときに Reader の記録へ重ねる (`apply`)。
//!
//! どちらを採るかは「後からした方」で決める。手で付けた日時より後に Reader で
//! 読めば Reader の記録が勝ち、その後に手で付け直せばまたそちらが勝つ。
//! 日時はどちらも `2026-01-01T00:00:00.000Z` の形 (JavaScript の toISOString と
//! 同じ) なので、文字列のまま比べられる。
//!
//! DB は作り直せるキャッシュなので、ここに置いたものは DB には持たせない。
//!
//! 本はパスで覚え、ファイルの指紋も添える。本が移動したら、指紋で今の場所を探して
//! 付け直す (crate::moved_books)。
//!
//! 手で付けた状態を外しても、記録は消さずに「外した」(`status` が null) として日時ごと
//! 残す。ほかの端末の記録と合わせるときに、外す前に付けた状態が戻ってこないように。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::moved_books::Fingerprinted;
use crate::private_file;
use crate::reading_state::{Entry, Snapshot};

const FILE_NAME: &str = "reading-marks.json";
/// これより大きいものは壊れているとみなして読まない。1 冊の状態は数百バイトなので、
/// 数十万冊分になる。本の数には上限を設けず、付けた状態を捨てることはしない。この
/// 大きさを超える保存は書かない (書くと次に読めず、付けた状態がすべて消えるので)
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// 本のパスとして受け付ける長さの上限
const MAX_PATH_BYTES: usize = 4096;
/// 形を変えたら上げる。2 で、外した状態 (`status` が null) を残すようになった
const FORMAT_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Unread,
    Reading,
    Finished,
}

/// 1 冊に手で付けた状態と、付けた日時
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    /// None は手で付けた状態を外したこと (Reader の記録に戻す)
    pub status: Option<Status>,
    pub set_at: String,
    /// 本のファイルの指紋 (crate::fingerprint)。付けたときに本を読めなければ無い
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
}

impl Status {
    /// 日時が同じ印のどちらを採るかの順位。読了、読書中、未読の順に大きい (進んでいる方を採る)。
    /// 印の順 ([`Mark::order_key`]) と、1 つの記録に当たる印の選び方 (`prefer_mark`) が同じ順位を使う
    fn rank(self) -> u8 {
        match self {
            Status::Finished => 2,
            Status::Reading => 1,
            Status::Unread => 0,
        }
    }
}

impl Mark {
    /// 同じ本の印が複数のファイルにあるときの、新しさの順。日時、同じなら外した印、
    /// それでも同じなら進んでいる状態 ([`Status::rank`])。大きいほうが採られる (端末の優先には依らない)
    pub fn order_key(&self) -> (String, bool, u8) {
        (
            self.set_at.clone(),
            self.status.is_none(),
            self.status.map_or(0, Status::rank),
        )
    }
}

impl Fingerprinted for Mark {
    fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    fn set_fingerprint(&mut self, fingerprint: String) {
        self.fingerprint = fingerprint;
    }
}

/// EPUB のパス (本棚の epub_path) → 手で付けた状態
pub type Marks = BTreeMap<String, Mark>;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct StoredMarks {
    version: u32,
    books: Marks,
}

/// ファイルの場所。`data_dir` はこのアプリのデータフォルダ
pub fn file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// 手で付けた状態を、表示のために読む。無い・壊れている・大きすぎる・読めない場合は空として返す
pub fn load(file: &Path) -> Marks {
    private_file::read_versioned::<StoredMarks>(file, MAX_FILE_BYTES, FORMAT_VERSION)
        .map(|stored| stored.books)
        .unwrap_or_default()
}

/// 書き直すために読む。今読めなければエラー (空として上書きし、付けた状態をすべて
/// 失わないように)。壊れていれば脇へ移して空から始める (crate::private_file)
pub fn load_for_update(file: &Path) -> std::io::Result<Marks> {
    private_file::read_versioned_for_update::<StoredMarks>(file, MAX_FILE_BYTES, FORMAT_VERSION)
        .map(|stored| stored.books)
}

/// 1 冊の状態を付ける。`status` が None なら手で付けた状態を外し、Reader の記録に戻す
/// (外したことも日時ごと残す)。`fingerprint` はその本のファイルの指紋 (読めなければ空)
pub fn set(
    file: &Path,
    epub_path: &str,
    siblings: &[String],
    status: Option<Status>,
    fingerprint: String,
    now: &str,
) -> std::io::Result<()> {
    if epub_path.is_empty() || epub_path.len() > MAX_PATH_BYTES {
        return Err(std::io::Error::other("unacceptable epub path"));
    }
    let mut books = load_for_update(file)?;
    if write_mark(&mut books, epub_path, siblings, status, fingerprint, now) {
        save(file, &books)?;
    }
    Ok(())
}

/// `epub_path` (本の代表のファイル) の鍵に印を書く。同じ本のほかのファイルの鍵 (`siblings`) にも
/// 印があるときは、その中でいちばん新しい日時より後にする (取り消しが、ほかのファイルの古い印に
/// 負けない)。外す (`status` が None) のは、どの鍵にも付けた状態が無ければ何もしない。
/// 書いたら true
fn write_mark(
    books: &mut BTreeMap<String, Mark>,
    epub_path: &str,
    siblings: &[String],
    status: Option<Status>,
    fingerprint: String,
    now: &str,
) -> bool {
    // 見えている印 = どのファイルの鍵の印でも、いちばん新しいもの (日時が同じなら外した印)
    let visible = std::iter::once(epub_path)
        .chain(siblings.iter().map(String::as_str))
        .filter_map(|key| books.get(key))
        .max_by_key(|mark| mark.order_key());
    // 前に付けた日時より後にする (ほかの端末の時計が進んでいても、付け直しが負けないように)
    let now = stamp_after(now, visible.map_or("", |mark| mark.set_at.as_str()));
    // 見えている印が無い本の状態を外すのは、何もしないのと同じ
    if status.is_none() && visible.is_none_or(|mark| mark.status.is_none()) {
        return false;
    }
    books.insert(
        epub_path.to_string(),
        Mark {
            status,
            set_at: now,
            fingerprint,
        },
    );
    true
}

/// 複数の本に印を付ける。`siblings` は、代表のファイルのパスから、同じ本のほかのファイルのパスへ
/// (無ければ空)
pub fn set_many(
    file: &Path,
    updates: &[(String, Option<Status>, String, String)],
    siblings: &HashMap<String, Vec<String>>,
) -> std::io::Result<()> {
    for (epub_path, _, _, _) in updates {
        if epub_path.is_empty() || epub_path.len() > MAX_PATH_BYTES {
            return Err(std::io::Error::other("unacceptable epub path"));
        }
    }
    let mut books = load_for_update(file)?;
    let mut changed = false;
    for (epub_path, status, fingerprint, now) in updates {
        let others = siblings.get(epub_path).map_or(&[][..], Vec::as_slice);
        changed |= write_mark(
            &mut books,
            epub_path,
            others,
            *status,
            fingerprint.clone(),
            now,
        );
    }
    if changed {
        save(file, &books)?;
    }
    Ok(())
}

#[derive(Serialize)]
struct StoredMarksRef<'a> {
    version: u32,
    books: &'a Marks,
}

/// 手で付けた状態を書き出す
pub fn save(file: &Path, books: &Marks) -> std::io::Result<()> {
    private_file::write_json_within(
        file,
        &StoredMarksRef {
            version: FORMAT_VERSION,
            books,
        },
        MAX_FILE_BYTES,
    )
}

/// 同じパスを指す Reader の記録が複数あるときの、どちらを採るか。後に読んだ記録、日時が同じなら
/// 本の中で進んでいる方 (読了が先、次に進み具合)。`db::refresh_reading_state` と同じ規則で、
/// 記録の並びに依らない。ここまでが同じなら指紋の大きい方、それも同じならパスの並びの小さい方
/// (どれも同じ値の記録は、どちらでも同じ)。`Greater` が採る方
fn prefer_entry(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    a.last_read_at
        .cmp(&b.last_read_at)
        .then(a.finished.cmp(&b.finished))
        .then(
            a.progress
                .partial_cmp(&b.progress)
                .unwrap_or(std::cmp::Ordering::Equal),
        )
        .then(a.fingerprint.cmp(&b.fingerprint))
        .then(b.paths.cmp(&a.paths))
}

/// 1 つの記録に複数の状態が当たるとき (記録が 2 つのパスを持ち、どちらにも状態を付けた) の、
/// どちらを採るか。後から付けた方、日時が同じなら進んでいる方 (読了、読書中、未読の順)、
/// それも同じならパスの小さい方。`Greater` が採る方
fn prefer_mark(a: (&String, &Mark, Status), b: (&String, &Mark, Status)) -> std::cmp::Ordering {
    a.1.set_at
        .cmp(&b.1.set_at)
        .then(a.2.rank().cmp(&b.2.rank()))
        .then(b.0.cmp(a.0))
}

/// Reader の記録に、手で付けた状態を重ねる。後からした方が勝つ。
///
/// 記録の並びに依らない。同じパスを指す記録が複数あれば [`prefer_entry`] の方に重ね、1 つの記録に
/// 複数の状態が当たるときは [`prefer_mark`] の 1 つだけを使う (前は、先に処理した状態が記録を
/// 消すと、同じ記録に当たる次の状態が、記録が無いものとして新しい記録を足していた)
pub fn apply(snapshot: &mut Snapshot, marks: &Marks) {
    // 本が何万冊あっても、状態ごとに記録を端から探さずに済むように、パス → 記録の番号を
    // 先に作る
    let mut by_path: HashMap<&str, usize> = HashMap::new();
    for (i, entry) in snapshot.entries.iter().enumerate() {
        for path in &entry.paths {
            match by_path.get(path.as_str()) {
                Some(&held) if prefer_entry(entry, &snapshot.entries[held]).is_le() => {}
                _ => {
                    by_path.insert(path, i);
                }
            }
        }
    }
    // 記録ごとに、重ねる状態を 1 つに決める。記録の無い本の状態は、新しい記録にする
    let mut chosen: HashMap<usize, (&String, &Mark, Status)> = HashMap::new();
    let mut fresh: Vec<(&String, &Mark, Status)> = Vec::new();
    for (path, mark) in marks {
        // 外した状態は、Reader の記録をそのまま使う
        let Some(status) = mark.status else {
            continue;
        };
        let candidate = (path, mark, status);
        match by_path.get(path.as_str()) {
            Some(&i) => {
                let held = chosen.entry(i).or_insert(candidate);
                if prefer_mark(candidate, *held).is_gt() {
                    *held = candidate;
                }
            }
            None => fresh.push(candidate),
        }
    }
    let mut removed = vec![false; snapshot.entries.len()];
    for (&i, &(_, mark, status)) in &chosen {
        let entry = &mut snapshot.entries[i];
        // 手で付けた後に Reader で読んでいれば、Reader の記録をそのまま使う
        if entry.last_read_at > mark.set_at {
            continue;
        }
        if status == Status::Unread {
            removed[i] = true;
            continue;
        }
        entry.finished = status == Status::Finished;
        if entry.finished {
            entry.progress = 1.0;
        }
        entry.last_read_at = mark.set_at.clone();
    }
    let mut i = 0;
    snapshot.entries.retain(|_| {
        let keep = !removed[i];
        i += 1;
        keep
    });
    // 記録の無い本に付けた状態 (未読は、隠す記録が無いので何もしない)
    for (path, mark, status) in fresh {
        if status == Status::Unread {
            continue;
        }
        snapshot.entries.push(Entry {
            paths: vec![path.clone()],
            fingerprint: mark.fingerprint.clone(),
            progress: if status == Status::Finished { 1.0 } else { 0.0 },
            finished: status == Status::Finished,
            last_read_at: mark.set_at.clone(),
        });
    }
}

/// 今の日時を、Reader の lastReadAt と同じ形 (UTC、ミリ秒まで) で返す
pub fn now_iso() -> String {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_iso(since_epoch.as_millis() as i64)
}

/// 許す先の時間 (ミリ秒)。今より 24 時間先までは、時計のずれとして受け入れる。それより先の日時は、
/// 同期の合わせ方が無いものとして扱う ([`Limit`])。`shared-format/vectors/constants.json` の
/// `limits.futureSeconds` と、Hayate Reader の `FUTURE_LIMIT_MS`・`clock.rs` と同じ値
pub const FUTURE_LIMIT_MS: i64 = 24 * 60 * 60 * 1000;

/// 「今 + 24 時間」の日時。同期の合わせ方は「日時の新しい方を採る」ので、ほかの端末のフォルダ
/// (または時計が大きく進んだ端末) に `9999-12-31T…` のような日時の記録があると、それがいつまでも
/// 勝ち、その後の変更も負け続ける。そこで、これより後の日時は、次のように扱う。
/// - ほかの端末の記録の先すぎる項目は、合わせるときに無いものとして扱う (捨てて書き直すのではなく、
///   今回の取り込みで使わないだけ。時間が追いつけば、次の取り込みで普通に使われる)。
/// - この端末の記録の先すぎる項目は、消さない。合わせる前に日時を今の時刻に直し ([`Limit::clamp`])、
///   比べるときも保存するときも今の時刻として扱う。内容は残り、ほかの端末のこの後の変更には負けられる。
///
/// 狙いは「先すぎる日時でいつまでも勝ち続けないこと」で、利用者の記録を消すことではない。
/// 読み込みのたびに今の時刻で作る。日時は、ほかの比べ方と同じく文字列として比べる。
///
/// 使わなかった先すぎる日時のうち、いちばん早いものを覚える ([`Limit::earliest_future`])。取り込みは、
/// それを取り込みの印に添え、その日時が限度の内に入るまでは (ファイルが変わっていなくても)
/// 読み直さず、入ったら次の取り込みで読み直す (時間が追いついたら普通に使うため)。
#[derive(Debug)]
pub struct Limit {
    /// 今の日時 (この端末の先すぎる日時の代わりに使う)
    now: String,
    cutoff: String,
    earliest: std::cell::RefCell<Option<String>>,
}

impl Limit {
    /// `now_ms` (UNIX 時刻のミリ秒) を今としたときの限度
    pub fn at(now_ms: i64) -> Self {
        Self {
            now: format_iso(now_ms),
            cutoff: format_iso(now_ms.saturating_add(FUTURE_LIMIT_MS)),
            earliest: std::cell::RefCell::new(None),
        }
    }

    /// どの日時も先すぎない限度。この端末の記録どうしを合わせるとき (同じ本の別名など) に使う
    pub fn unlimited() -> Self {
        Self {
            now: String::new(),
            cutoff: "\u{10ffff}".to_string(),
            earliest: std::cell::RefCell::new(None),
        }
    }

    /// 今の時刻での限度
    pub fn now() -> Self {
        let since_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self::at(i64::try_from(since_epoch.as_millis()).unwrap_or(i64::MAX / 2))
    }

    /// 見本の「今」(`YYYY-MM-DDTHH:MM:SS.sssZ`) から作る。形が違えば None
    #[cfg(test)]
    pub fn from_now_text(now: &str) -> Option<Self> {
        parse_iso(now).map(Self::at)
    }

    /// `at` は限度より後か (その記録は、今回の取り込みでは無いものとして扱う)。そうなら、
    /// 使わなかった日時として覚える
    pub fn is_future(&self, at: &str) -> bool {
        let future = at > self.cutoff.as_str();
        if future {
            let mut earliest = self.earliest.borrow_mut();
            if earliest.as_deref().is_none_or(|known| at < known) {
                *earliest = Some(at.to_string());
            }
        }
        future
    }

    /// 使わなかった先すぎる日時のうち、いちばん早いもの
    pub fn earliest_future(&self) -> Option<String> {
        self.earliest.borrow().clone()
    }

    /// `at` はまだ先すぎるか (覚えるだけの `is_future` と違い、何も覚えない)
    pub fn still_future(&self, at: &str) -> bool {
        at > self.cutoff.as_str()
    }

    /// この端末の記録の日時 `at` を直す。先すぎるなら今の日時にして true を返す (消さない)。
    /// ほかの端末の記録に使う [`Limit::is_future`] と違い、何も覚えない
    pub fn clamp(&self, at: &mut String) -> bool {
        if self.still_future(at) {
            at.clone_from(&self.now);
            true
        } else {
            false
        }
    }
}

/// `now`、または `previous` が `now` より前でなければ、その 1 ミリ秒後。ただし `previous` が
/// 「`now` + 24 時間」より後なら、先すぎる日時として無いものと扱い、`now`。
///
/// 端末の記録は「後からした方」で合わせる (crate::sync)。時計の進んだ端末が書いた日時は
/// 未来になっていることがあり、それより前の日時で付け直すと負けてしまう。付け直しは
/// 前の記録より後に起きたことなので、日時もそれより後にする (Reader 側の stampAfter と同じ)。
/// 先すぎる日時 (時計の大きく狂った端末など) は合わせるときに使わないので ([`Limit`])、それに
/// 合わせる必要は無い
pub fn stamp_after(now: &str, previous: &str) -> String {
    if previous < now {
        return now.to_string();
    }
    match parse_iso(previous) {
        Some(millis)
            if parse_iso(now).is_none_or(|now| millis <= now.saturating_add(FUTURE_LIMIT_MS)) =>
        {
            format_iso(millis + 1)
        }
        _ => now.to_string(),
    }
}

/// 保存する日時の形 (`YYYY-MM-DDTHH:MM:SS.sssZ`) で、暦にある日時か。
/// 文字列の書き戻し (`format_iso`) をせずに各桁と暦の日数を直接確かめる
pub fn is_canonical_stamp(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 24
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
        || b[23] != b'Z'
    {
        return false;
    }
    let digits = |from: usize, len: usize| -> Option<u32> {
        let mut acc = 0u32;
        for &byte in &b[from..from + len] {
            if !byte.is_ascii_digit() {
                return None;
            }
            acc = acc * 10 + u32::from(byte - b'0');
        }
        Some(acc)
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second), Some(_millis)) = (
        digits(0, 4),
        digits(5, 2),
        digits(8, 2),
        digits(11, 2),
        digits(14, 2),
        digits(17, 2),
        digits(20, 3),
    ) else {
        return false;
    };
    if !(1..=12).contains(&month) || day == 0 || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    day <= max_day
}

/// `YYYY-MM-DDTHH:MM:SS(.sss)Z` を UNIX 時刻 (ミリ秒) にする。形が違えば None
pub(crate) fn parse_iso(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    let digits = |from: usize, len: usize| -> Option<i64> {
        let part = value.get(from..from + len)?;
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let (year, month, day) = (digits(0, 4)?, digits(5, 2)?, digits(8, 2)?);
    let (hour, minute, second) = (digits(11, 2)?, digits(14, 2)?, digits(17, 2)?);
    let millis = match &value[19..] {
        "Z" => 0,
        rest if rest.len() == 5 && rest.starts_with('.') && rest.ends_with('Z') => digits(20, 3)?,
        _ => return None,
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // 暦の日付を 1970-01-01 からの日数にする (Howard Hinnant の days_from_civil)
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hour) * 60 + minute) * 60_000 + second * 1000 + millis)
}

/// UNIX 時刻 (ミリ秒) を `YYYY-MM-DDTHH:MM:SS.sssZ` にする
pub(crate) fn format_iso(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    let ms_of_day = millis.rem_euclid(86_400_000);
    // 1970-01-01 からの日数を暦の日付にする (Howard Hinnant の civil_from_days)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms_of_day / 3_600_000,
        ms_of_day / 60_000 % 60,
        ms_of_day / 1000 % 60,
        ms_of_day % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn entry(path: &str, progress: f64, finished: bool, at: &str) -> Entry {
        Entry {
            paths: vec![path.to_string()],
            fingerprint: String::new(),
            progress,
            finished,
            last_read_at: at.to_string(),
        }
    }

    fn marks(items: &[(&str, Status, &str)]) -> Marks {
        items
            .iter()
            .map(|(path, status, at)| {
                (
                    path.to_string(),
                    Mark {
                        status: Some(*status),
                        set_at: at.to_string(),
                        fingerprint: String::new(),
                    },
                )
            })
            .collect()
    }

    fn snapshot(entries: Vec<Entry>) -> Snapshot {
        Snapshot { entries }
    }

    const EARLY: &str = "2026-01-01T00:00:00.000Z";
    const LATE: &str = "2026-02-01T00:00:00.000Z";
    const LATER: &str = "2026-03-01T00:00:00.000Z";
    /// LATE の少し後 (ほかのファイルの印のすぐ後に操作した今)
    const AFTER: &str = "2026-02-01T00:00:05.000Z";

    #[test]
    fn a_book_never_opened_in_the_reader_can_be_marked_finished() {
        let mut s = snapshot(vec![]);
        apply(&mut s, &marks(&[("/b/a.epub", Status::Finished, LATE)]));
        assert_eq!(s.entries, [entry("/b/a.epub", 1.0, true, LATE)]);
    }

    #[test]
    fn marking_reading_keeps_the_readers_progress() {
        let mut s = snapshot(vec![entry("/b/a.epub", 1.0, true, EARLY)]);
        apply(&mut s, &marks(&[("/b/a.epub", Status::Reading, LATE)]));
        assert_eq!(s.entries, [entry("/b/a.epub", 1.0, false, LATE)]);
    }

    #[test]
    fn marking_unread_hides_the_readers_record() {
        let mut s = snapshot(vec![entry("/b/a.epub", 0.4, false, EARLY)]);
        apply(&mut s, &marks(&[("/b/a.epub", Status::Unread, LATE)]));
        assert!(s.entries.is_empty());
    }

    #[test]
    fn reading_in_the_reader_afterwards_wins() {
        let mut s = snapshot(vec![entry("/b/a.epub", 0.4, false, LATE)]);
        apply(&mut s, &marks(&[("/b/a.epub", Status::Finished, EARLY)]));
        assert_eq!(s.entries, [entry("/b/a.epub", 0.4, false, LATE)]);
    }

    #[test]
    fn matches_either_path_the_reader_recorded() {
        let mut s = snapshot(vec![Entry {
            paths: vec!["/real/a.epub".into(), "/link/a.epub".into()],
            fingerprint: String::new(),
            progress: 0.2,
            finished: false,
            last_read_at: EARLY.into(),
        }]);
        apply(&mut s, &marks(&[("/link/a.epub", Status::Finished, LATE)]));
        assert_eq!(s.entries.len(), 1);
        assert!(s.entries[0].finished);
    }

    /// 記録を並べ替えても、重ねた結果 (記録の並びは除く) が同じ
    fn applied(entries: &[Entry], marks: &Marks) -> Vec<(Vec<String>, String, u64, bool, String)> {
        let mut s = snapshot(
            entries
                .iter()
                .map(|e| Entry {
                    paths: e.paths.clone(),
                    fingerprint: e.fingerprint.clone(),
                    progress: e.progress,
                    finished: e.finished,
                    last_read_at: e.last_read_at.clone(),
                })
                .collect(),
        );
        apply(&mut s, marks);
        let mut out: Vec<_> = s
            .entries
            .into_iter()
            .map(|e| {
                (
                    e.paths,
                    e.fingerprint,
                    e.progress.to_bits(),
                    e.finished,
                    e.last_read_at,
                )
            })
            .collect();
        out.sort();
        out
    }

    fn permutations(len: usize) -> Vec<Vec<usize>> {
        fn go(rest: &mut Vec<usize>, current: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
            if rest.is_empty() {
                out.push(current.clone());
                return;
            }
            for i in 0..rest.len() {
                let item = rest.remove(i);
                current.push(item);
                go(rest, current, out);
                current.pop();
                rest.insert(i, item);
            }
        }
        let mut out = Vec::new();
        go(&mut (0..len).collect(), &mut Vec::new(), &mut out);
        out
    }

    fn with_fingerprint(
        path: &str,
        fingerprint: &str,
        progress: f64,
        finished: bool,
        at: &str,
    ) -> Entry {
        Entry {
            fingerprint: fingerprint.into(),
            ..entry(path, progress, finished, at)
        }
    }

    #[test]
    fn the_result_does_not_depend_on_the_order_of_the_readers_records() {
        // 3 つの記録が同じパスを指す (同じ本の古いパスの記録が、同じ今のパスに結びついたなど)
        let entries = vec![
            with_fingerprint("/b/a.epub", "v1:a", 0.9, false, EARLY),
            with_fingerprint("/b/a.epub", "v1:b", 0.3, false, EARLY),
            with_fingerprint("/b/a.epub", "v1:c", 0.9, true, EARLY),
        ];
        for status in [Status::Finished, Status::Reading, Status::Unread] {
            let marks = marks(&[("/b/a.epub", status, LATE)]);
            let expected = applied(&entries, &marks);
            for order in permutations(entries.len()) {
                let shuffled: Vec<Entry> = order
                    .iter()
                    .map(|&i| {
                        with_fingerprint(
                            &entries[i].paths[0],
                            &entries[i].fingerprint,
                            entries[i].progress,
                            entries[i].finished,
                            &entries[i].last_read_at,
                        )
                    })
                    .collect();
                assert_eq!(applied(&shuffled, &marks), expected, "{status:?} {order:?}");
            }
        }
        // 重ねる先は、読了の記録 (後に読んだ記録、同じなら進んでいる方)
        let result = applied(&entries, &marks(&[("/b/a.epub", Status::Reading, LATE)]));
        assert!(result.iter().any(|e| e.1 == "v1:c" && !e.3 && e.4 == LATE));
        assert!(result.iter().any(|e| e.1 == "v1:a" && e.4 == EARLY));
    }

    #[test]
    fn a_record_with_two_paths_takes_the_later_mark_whatever_the_paths_are_called() {
        for (first, second) in [("/a.epub", "/b.epub"), ("/b.epub", "/a.epub")] {
            let entries = vec![Entry {
                paths: vec![first.into(), second.into()],
                fingerprint: "v1:x".into(),
                progress: 0.2,
                finished: false,
                last_read_at: EARLY.into(),
            }];
            // 先のパスには後から未読を、後のパスには前に読書中を付けた。後から付けた未読が勝ち、
            // 記録は隠れる (前は、パスの並びで先に処理した読書中が記録を直し、次の未読が記録を
            // 消した後で、別の記録が足されることもあった)
            let marks = marks(&[
                (first, Status::Unread, LATER),
                (second, Status::Reading, LATE),
            ]);
            assert!(applied(&entries, &marks).is_empty(), "{first} {second}");
            // 逆に、読書中が後なら読書中
            let marks = marks_of(&[
                (first, Status::Unread, LATE),
                (second, Status::Reading, LATER),
            ]);
            let result = applied(&entries, &marks);
            assert_eq!(result.len(), 1, "{first} {second}");
            assert_eq!(result[0].4, LATER);
        }
    }

    fn marks_of(items: &[(&str, Status, &str)]) -> Marks {
        marks(items)
    }

    #[test]
    fn a_mark_on_an_unread_book_with_no_record_adds_nothing() {
        let mut s = snapshot(vec![]);
        apply(&mut s, &marks(&[("/b/a.epub", Status::Unread, LATE)]));
        assert!(s.entries.is_empty());
    }

    #[test]
    fn saves_privately_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());

        set(
            &file,
            "/b/a.epub",
            &[],
            Some(Status::Finished),
            String::new(),
            LATE,
        )
        .unwrap();
        set(
            &file,
            "/b/c.epub",
            &[],
            Some(Status::Reading),
            String::new(),
            LATE,
        )
        .unwrap();
        assert_eq!(
            load(&file),
            marks(&[
                ("/b/a.epub", Status::Finished, LATE),
                ("/b/c.epub", Status::Reading, LATE),
            ])
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // 外した状態は、外したことと日時が残る
        set(&file, "/b/a.epub", &[], None, String::new(), LATER).unwrap();
        let loaded = load(&file);
        assert_eq!(loaded["/b/a.epub"].status, None);
        assert_eq!(loaded["/b/a.epub"].set_at, LATER);
        assert_eq!(loaded["/b/c.epub"].status, Some(Status::Reading));

        // 付けていない本の状態を外しても、何も残さない
        set(&file, "/b/never.epub", &[], None, String::new(), LATER).unwrap();
        assert!(!load(&file).contains_key("/b/never.epub"));
    }

    #[test]
    fn a_mark_is_set_after_one_from_a_clock_running_ahead() {
        assert_eq!(stamp_after(LATE, EARLY), LATE);
        // 先すぎる日時 (24 時間より先) は無いものと扱う
        assert_eq!(stamp_after(EARLY, LATE), EARLY);
        assert_eq!(
            stamp_after("2026-01-31T12:00:00.000Z", LATE),
            "2026-02-01T00:00:00.001Z"
        );
        assert_eq!(
            stamp_after("2026-01-31T12:00:00.000Z", "2026-02-01T00:00:00Z"),
            "2026-02-01T00:00:00.001Z"
        );
        assert_eq!(stamp_after(EARLY, "zzz"), EARLY);
        assert_eq!(parse_iso("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_iso("2024-02-29T12:34:56.789Z")
                .map(format_iso)
                .as_deref(),
            Some("2024-02-29T12:34:56.789Z")
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        set(
            &file,
            "/b/a.epub",
            &[],
            Some(Status::Reading),
            String::new(),
            LATER,
        )
        .unwrap();
        set(
            &file,
            "/b/a.epub",
            &[],
            Some(Status::Finished),
            String::new(),
            "2026-02-28T12:00:00.000Z",
        )
        .unwrap();
        assert_eq!(load(&file)["/b/a.epub"].set_at, "2026-03-01T00:00:00.001Z");
        // 先すぎる日時 (24 時間より先) の後には付け直せる: 今の日時が付く
        set(
            &file,
            "/b/a.epub",
            &[],
            Some(Status::Unread),
            String::new(),
            "2026-02-01T00:00:00.000Z",
        )
        .unwrap();
        assert_eq!(load(&file)["/b/a.epub"].set_at, "2026-02-01T00:00:00.000Z");
    }

    #[test]
    fn a_mark_taken_off_leaves_the_readers_record_as_it_is() {
        let mut s = snapshot(vec![entry("/b/a.epub", 0.4, false, EARLY)]);
        let mut taken_off = marks(&[("/b/a.epub", Status::Finished, LATE)]);
        taken_off.get_mut("/b/a.epub").unwrap().status = None;
        apply(&mut s, &taken_off);
        assert_eq!(s.entries, [entry("/b/a.epub", 0.4, false, EARLY)]);
    }

    #[test]
    fn a_corrupt_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        fs::write(&file, "{ではない").unwrap();
        assert!(load(&file).is_empty());
    }

    #[test]
    fn every_mark_is_kept_however_many_there_are() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        let books: Marks = (0..30_000)
            .map(|i| {
                (
                    format!("/b/{i}.epub"),
                    Mark {
                        status: Some(Status::Finished),
                        set_at: format_iso(i as i64 * 1000),
                        fingerprint: String::new(),
                    },
                )
            })
            .collect();
        save(&file, &books).unwrap();
        assert_eq!(load(&file), books);

        let mut snapshot = Snapshot::default();
        apply(&mut snapshot, &books);
        assert_eq!(snapshot.entries.len(), 30_000);
    }

    #[test]
    fn formats_times_like_javascript() {
        assert_eq!(format_iso(0), "1970-01-01T00:00:00.000Z");
        // new Date(Date.UTC(2024, 1, 29, 23, 59, 58, 7)).toISOString()
        assert_eq!(format_iso(1_709_251_198_007), "2024-02-29T23:59:58.007Z");
    }

    #[test]
    fn canonical_stamp_matches_round_trip_validation() {
        let cases = [
            "0000-01-01T00:00:00.000Z",
            "1970-01-01T00:00:00.000Z",
            "2024-02-29T23:59:59.999Z",
            "2000-02-29T12:34:56.789Z",
            "9999-12-31T23:59:59.999Z",
            "2023-02-29T00:00:00.000Z",
            "1900-02-29T00:00:00.000Z",
            "2026-04-31T00:00:00.000Z",
            "2026-00-01T00:00:00.000Z",
            "2026-13-01T00:00:00.000Z",
            "2026-01-00T00:00:00.000Z",
            "2026-01-01T24:00:00.000Z",
            "2026-01-01T00:60:00.000Z",
            "2026-01-01T00:00:60.000Z",
            "2026-01-01T00:00:00Z",
            "2026-01-01 00:00:00.000Z",
            "2026-01-01T00-00-00.000Z",
            "2026/01/01T00:00:00.000Z",
            "2026-01-01T00:00:00.000+00:00",
            "",
        ];
        for case in cases {
            let expected = case.len() == 24
                && parse_iso(case).is_some_and(|millis| format_iso(millis) == case);
            assert_eq!(is_canonical_stamp(case), expected, "{case}");
        }
    }

    /// 同じ本のほかのファイルに印があるとき、外す (取り消す) 印は、その印より後の日時で代表の鍵に
    /// 書く。どの鍵にも印が無ければ、何もしない。ほかのファイルの鍵は書き換えない
    #[test]
    fn clearing_a_mark_beats_the_mark_on_another_file_of_the_same_book() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        let epub = "/b/a.epub";
        let mobi = "/b/a.mobi".to_string();
        // 代表は EPUB。MOBI の鍵に、先に付けた印がある
        set(
            &file,
            &mobi,
            &[],
            Some(Status::Finished),
            String::new(),
            LATE,
        )
        .unwrap();
        set(
            &file,
            epub,
            std::slice::from_ref(&mobi),
            None,
            String::new(),
            AFTER,
        )
        .unwrap();
        let marks = load(&file);
        let cancel = &marks[epub];
        assert_eq!(cancel.status, None);
        assert!(cancel.set_at.as_str() > LATE, "{}", cancel.set_at);
        assert_eq!(marks[&mobi].status, Some(Status::Finished));
        assert_eq!(marks[&mobi].set_at, LATE);

        // 表示は、新しい取り消しが勝つ。もう外してあるので、もう一度外しても何も書かない
        let before = std::fs::read(&file).unwrap();
        set(
            &file,
            epub,
            std::slice::from_ref(&mobi),
            None,
            String::new(),
            AFTER,
        )
        .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before);

        // 付け直した印は、取り消しより後になる
        set(
            &file,
            epub,
            std::slice::from_ref(&mobi),
            Some(Status::Reading),
            String::new(),
            AFTER,
        )
        .unwrap();
        let marks = load(&file);
        assert!(marks[epub].set_at > cancel.set_at);
        assert_eq!(marks[epub].status, Some(Status::Reading));

        // まとめて外すときも同じ
        let updates = [(epub.to_string(), None, String::new(), AFTER.to_string())];
        let siblings = HashMap::from([(epub.to_string(), vec![mobi.clone()])]);
        set_many(&file, &updates, &siblings).unwrap();
        assert_eq!(load(&file)[epub].status, None);
    }
}

/// 計算の見本 (shared-format/vectors/) に従う。Hayate Reader の stampAfter (src/reader/timestamps.ts) も同じ見本を読む
#[cfg(test)]
mod shared_vectors_tests {
    use super::*;
    use crate::shared_format::{array, string, vectors};

    #[test]
    fn stamps_a_change_the_shared_way() {
        let file = vectors("stamp-after");
        for case in array(&file["cases"], "cases") {
            let name = string(&case["name"], "name");
            // 見本の null は「前の日時が無い」。Reader は undefined、こちらは空の文字列
            let previous = case["previous"].as_str().unwrap_or("");
            assert_eq!(
                stamp_after(string(&case["now"], "now"), previous),
                string(&case["expected"], "expected"),
                "stamp-after.json: {name}"
            );
        }
    }
}

/// 自分より新しい版のファイルは、読まず、書き直さない
#[cfg(test)]
mod newer_version_tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_file_from_a_newer_version_is_not_read_or_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE_NAME);
        let body = r#"{"version":99,"books":"a new shape","futureField":1}"#;
        fs::write(&file, body).unwrap();
        assert!(load(&file).is_empty());
        let err = set(
            &file,
            "/a.epub",
            &[],
            Some(Status::Finished),
            String::new(),
            "2026-01-01T00:00:00.000Z",
        )
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(fs::read_to_string(&file).unwrap(), body);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
