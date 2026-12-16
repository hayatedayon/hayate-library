//! 表紙を読んで、縮めて、ためておく。
//!
//! - 一覧の大きさまで縮めた表紙 ([`grid_cover`])。一度読んだものはメモリ ([`CoverCache`]) と
//!   ディスク ([`crate::covers::DiskCache`]) にためて、2 度目からはそこから返す。NAS の上の
//!   ライブラリを、スクロールのたびに読みに行かないため
//! - 画面に描く表紙 ([`card_cover`])。上の表紙から、画面の枠の大きさにきっちり合わせて作る
//! - 原寸の表紙 ([`full_cover`]。詳細で表紙を押したとき)。縮めず、ためない
//!
//! 画面は、これを描く大きさで展開してから受け取る (src/ui/images.rs)。
//!
//! 表紙は本のフォルダの cover.jpg か、本のファイル (EPUB・CBZ) の中の画像。ライブラリの外の
//! ファイル (例: cover.jpg を ~/.ssh の鍵へのリンクに差し替えたもの) を返さないよう、
//! どちらも読むたびに実体の場所を確かめる (`files::resolve_library_file`)。
//!
//! [`CoverCache`]: crate::covers::CoverCache

use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Once, PoisonError};

#[cfg(test)]
use image::RgbImage;

use crate::covers::{self, Cover};
use crate::library::{self, CoverSource};
use crate::scanner::archive;
use crate::{files, memory, OpenLibrary};

/// 表紙として読み込む最大サイズ。巨大なファイルを置かれてもメモリを使い切らないように
const MAX_COVER_BYTES: u64 = 20 * 1024 * 1024;

/// CPU の数
fn cpus() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// 展開している画像の、展開後の大きさの見積もり ([`covers::decode_cost`]) の合計の上限。
/// 1 枚の展開の上限 (256MiB) と同じにしてある。ふつうの表紙 (1350x1920 の JPEG で見積もりは
/// 10MB 前後) なら CPU の数が先に効いて、この上限には届かない。大きな画像ばかりのときは、
/// CPU の数 × 256MiB まで高くなる山を、この上限で抑える
const SHRINK_BYTES: u64 = 256 * 1024 * 1024;

/// 表紙のファイルを読んでから、展開し終える (または後回しの列に渡す) までのあいだ、読んだ
/// バイト列を持っておける合計の上限。表紙のスレッドは CPU の数の 2 倍いて、読み終えてから
/// 展開 ([`SHRINKS`]) の順番を待つあいだ、1 本ずつバイト列 (1 枚 20MiB まで) を持つ。数えないと、
/// 20MiB に近い表紙ばかりのとき 12 本で 240MiB になり、展開の上限 ([`SHRINK_BYTES`]) と後回しの列
/// ([`MAX_LATER_BYTES`]) の外に積もる。ふつうの表紙 (数百 KB) なら 12 本でも 10MB に届かない。
/// 読む前に大きさを申告させて待たせるので、待っているあいだは何も持たない。後回しの列に渡した
/// 分は、列のほうが数える
const READ_BYTES: u64 = 64 * 1024 * 1024;

/// 表紙のファイルを読むところ。数は縛らず (表紙のスレッドの数が上限)、バイト数の合計だけを抑える
static READS: LazyLock<covers::Gate> = LazyLock::new(|| covers::Gate::new(usize::MAX, READ_BYTES));

/// 表紙を展開して縮めるところ。CPU の数までで、展開後の大きさの合計は [`SHRINK_BYTES`] まで。
/// 展開した原寸の画像を持つのは、この範囲まで
static SHRINKS: LazyLock<covers::Gate> = LazyLock::new(|| covers::Gate::new(cpus(), SHRINK_BYTES));

// --------------------------------------------------
// 表紙の要求の待ち行列
// --------------------------------------------------
//
// 一覧を速くスクロールすると、通り過ぎたカードの分まで何百もの表紙が一度に求められる。
// 要求ごとにスレッドを起こすと (spawn_blocking)、スレッドは数百本になり、glibc はその分の
// メモリ領域 (アリーナ) に展開した画像の跡を抱えたままになる (2 万冊を流すと 1GB を超えた)。
// そのうえ今見ているカードの表紙が、通り過ぎたカードの表紙の後ろで待たされる。
//
// そこで決まった数のスレッドで順に作り、新しく求められたものから作る (後入れ先出し)。
// 通り過ぎたカードの要求は、作る前に画面がもう要らないと分かれば捨てる (src/ui/images.rs)。
// 後回しにしておけば、今見ている表紙が先に出る。手が空いたら、使い終えたメモリを OS に返す。
//
// 初めての表紙は、画面に描くもの (展開して枠の大きさに縮める。1 枚 6ms ほど) を先に渡し、
// ためておく縮めた表紙 (400px に縮めて JPEG に焼き直す。7ms ほど) は後回しの列に積む
// ([`submit_later`])。後回しの列は、画面に描く表紙の要求が無いときにだけ作る。速くスクロール
// しても、画面の表紙を作る手が、ためておく表紙の焼き直しに取られない
//
// 後回しの列には、件数 ([`MAX_LATER`]) と、持っているバイト数の合計 ([`MAX_LATER_BYTES`]) の
// 上限がある。超えるときは、入れる側のスレッドが列の一番古い仕事を代わりに作って空けてから
// 入れる ([`Queue::push_later`])。眠って待つと、表紙のスレッドがみな待って、列を空ける者が
// いなくなるため。ただし件数が多いだけで、画面に描く表紙の待ちも溜まっている
// ([`SCREEN_BACKLOG`]) ときは、画面の表紙を先にするため、作らずに古いものを捨てる
//
// 表紙のファイルは、読む前に大きさを申告して待つ ([`READS`])。読み終えて展開の順番を待つ
// あいだに持つバイト列を、後回しの列や展開の上限の外に積まないため。待つのは読む前なので、
// 待たせるために同じバイト列を持つことはない

/// 表紙を作るスレッドの数。NAS のように 1 回の読み込みの待ちが長いところでも間が空かないよう、
/// CPU の数より多くする (展開して縮めるのは [`SHRINKS`] で CPU の数まで)
fn workers() -> usize {
    (cpus() * 2).clamp(2, 16)
}

type Job = Box<dyn FnOnce() + Send>;

/// 後回しの列に積んでおける数
const MAX_LATER: usize = 64;

/// 後回しの列が件数で一杯のとき、画面に描く表紙の待ちがこれを超えていれば、古い後回しの仕事を
/// 作らずに捨てる (超えていなければ、入れる側が作って空ける)。画面が一度に求める表紙
/// (見えている行と前後の行。数十枚) より多く、つまみを引いて何千行も通り過ぎるときの何千件より
/// 十分に少ない。画面が追いついているうちは、ためておく縮めた表紙を捨てずに作り、追いつけない
/// ほど溜まったら、画面の表紙を先にする
const SCREEN_BACKLOG: usize = 128;

/// 後回しの列に積んでおけるバイト数の合計。仕事ごとに、読んだファイル (1 枚 20MiB まで) と、
/// 持っておく展開した画像の分を数える。ふつうの表紙 (数百 KB から数 MB) なら 64 件が収まる
/// 大きさで、20MiB の表紙は 3 枚で一杯になる。件数だけでは 64 × 20MiB = 1.28GiB まで積める
const MAX_LATER_BYTES: usize = 64 * 1024 * 1024;

/// 表紙の要求の待ち行列
struct Queue {
    jobs: Mutex<Jobs>,
    added: Condvar,
}

struct Jobs {
    /// 画面に描く表紙。後から入れたものほど先に作る
    now: Vec<Job>,
    /// 後回しのもの (ためておく縮めた表紙)。`now` が空のときに、入れた順に作る
    later: VecDeque<Later>,
    /// `later` が持っているバイト数の合計
    later_bytes: usize,
}

/// 後回しの仕事と、それが持っているバイト数 (読んだファイルと展開した画像)
struct Later {
    job: Job,
    bytes: usize,
}

impl Jobs {
    fn is_empty(&self) -> bool {
        self.now.is_empty() && self.later.is_empty()
    }

    /// 後回しの列の先頭 (一番古いもの) を取り出す
    fn pop_later(&mut self) -> Option<Job> {
        let later = self.later.pop_front()?;
        self.later_bytes -= later.bytes;
        Some(later.job)
    }

    /// 後回しの列に入れる。`bytes` は、その仕事が持っているバイト数。
    ///
    /// 列が一杯 (バイト数の合計が `budget` を超える、または [`MAX_LATER`] 件) のときは、入れずに
    /// 仕事を返す。あわせて列の一番古い仕事を返すので、呼んだ側がそれを作って列を空けてから、
    /// もう一度入れる。仕事の持つバイト列は、呼んだ側が持ったままで、別に写さない。
    /// `budget` より大きい 1 件は、列に何も無いときだけ入れる。
    ///
    /// 件数が多いだけのときは、画面に描く表紙の待ちが [`SCREEN_BACKLOG`] 件を超えているなら、
    /// 古い仕事を作らずに捨てる (捨てた表紙は、次に見たときに作り直す)。画面の表紙が溜まって
    /// いるときに、入れる側のスレッドを後回しの仕事に取られないため。バイト数が多いときは、
    /// 表紙を失わないよう、必ず作って空ける
    fn try_push_later(&mut self, job: Job, bytes: usize, budget: usize) -> Result<(), (Job, Job)> {
        let over_bytes = self.later_bytes.saturating_add(bytes) > budget;
        let full = self.later.len() >= MAX_LATER;
        if (over_bytes || full) && !self.later.is_empty() {
            if !over_bytes && self.now.len() > SCREEN_BACKLOG {
                self.pop_later();
            } else if let Some(oldest) = self.pop_later() {
                return Err((job, oldest));
            }
        }
        self.later.push_back(Later { job, bytes });
        self.later_bytes += bytes;
        Ok(())
    }
}

static QUEUE: Queue = Queue::new();
static START_WORKERS: Once = Once::new();
/// 動いているスレッドの数。1 本も起こせなければ、求めた側で作る
static RUNNING_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// 表紙の要求を待ち行列に入れる。後から入れたものほど先に作る
pub fn submit(job: impl FnOnce() + Send + 'static) {
    push(Box::new(job), None);
}

/// 後回しの列に入れる。画面に描く表紙の要求が無いときに、入れた順に作る。
/// `bytes` は、その仕事が持っているバイト数 ([`MAX_LATER_BYTES`] の数え方)
fn submit_later(bytes: usize, job: impl FnOnce() + Send + 'static) {
    push(Box::new(job), Some(bytes));
}

fn push(job: Job, later: Option<usize>) {
    START_WORKERS.call_once(|| {
        for index in 0..workers() {
            let spawned = std::thread::Builder::new()
                .name(format!("cover-{index}"))
                .spawn(|| QUEUE.work());
            match spawned {
                Ok(_) => {
                    RUNNING_WORKERS.fetch_add(1, Ordering::SeqCst);
                }
                Err(err) => eprintln!("hayate-library: 表紙のスレッドを起こせません: {err}"),
            }
        }
    });
    if RUNNING_WORKERS.load(Ordering::SeqCst) == 0 {
        job();
        return;
    }
    match later {
        Some(bytes) => QUEUE.push_later(job, bytes, MAX_LATER_BYTES),
        None => {
            QUEUE
                .jobs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .now
                .push(job);
            QUEUE.added.notify_one();
        }
    }
}

/// 表紙を作るスレッドの優先度を下げる (Linux)。速いスクロールでは表紙の展開が CPU を
/// 使い切ることがあり、画面を描くスレッドが待たされてコマが落ちる。描くほうを先に回す。
/// Linux の優先度 (nice) はスレッドごとなので、このスレッドだけが下がる
fn lower_priority() {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn setpriority(
                which: std::os::raw::c_int,
                who: std::os::raw::c_uint,
                prio: std::os::raw::c_int,
            ) -> std::os::raw::c_int;
        }
        const PRIO_PROCESS: std::os::raw::c_int = 0;
        // SAFETY: 呼んだスレッドの優先度を変えるだけで、メモリには触らない。失敗しても
        // 優先度がそのままになるだけ
        unsafe {
            setpriority(PRIO_PROCESS, 0, 10);
        }
    }
}

impl Queue {
    const fn new() -> Self {
        Queue {
            jobs: Mutex::new(Jobs {
                now: Vec::new(),
                later: VecDeque::new(),
                later_bytes: 0,
            }),
            added: Condvar::new(),
        }
    }

    /// 後回しの列に入れる。合計が `budget` を超えるあいだは、入れずに待つ。
    ///
    /// 待つあいだは眠らず、列の一番古い仕事を代わりに作って、列を空ける。表紙のスレッドが
    /// みな入れずに眠ると、列を空ける者がいなくなる。仕事を作って待てば、列は必ず減っていき、
    /// 取りこぼしも出ない。入れる仕事のバイト列は、このスレッドが持ったまま (列には入れない)
    fn push_later(&self, mut job: Job, bytes: usize, budget: usize) {
        loop {
            let oldest = {
                let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
                match jobs.try_push_later(job, bytes, budget) {
                    Ok(()) => {
                        drop(jobs);
                        self.added.notify_one();
                        return;
                    }
                    Err((back, oldest)) => {
                        job = back;
                        oldest
                    }
                }
            };
            // 1 枚の失敗で、表紙を作るスレッドが減らないように
            let _ = panic::catch_unwind(AssertUnwindSafe(oldest));
        }
    }

    fn work(&self) {
        lower_priority();
        // 前に OS へメモリを返してから、何か作ったか
        let mut worked = false;
        loop {
            let next = {
                let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
                jobs.now.pop().or_else(|| jobs.pop_later())
            };
            match next {
                Some(job) => {
                    worked = true;
                    // 1 枚の失敗で、表紙を作るスレッドが減らないように
                    let _ = panic::catch_unwind(AssertUnwindSafe(job));
                }
                None if worked => {
                    worked = false;
                    memory::release_freed();
                }
                None => {
                    let jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
                    let _jobs = self
                        .added
                        .wait_while(jobs, |jobs| jobs.is_empty())
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }
}

/// メモリまたはローカルのディスクキャッシュに既にある、元の縦横比の縮めた表紙を返す。
/// ライブラリのファイル (NAS や本のファイル) には触らない
pub fn cached_grid_cover(library: &OpenLibrary, id: i64) -> Option<Arc<Cover>> {
    if let Some(cover) = library.covers.get(id) {
        return Some(cover);
    }
    let source = source_of(library, id)?;
    let stored = library.thumbnails.get(id, source.key)?;
    let stored = Arc::new(stored);
    library.covers.insert(id, Arc::clone(&stored));
    Some(stored)
}

/// 一覧の大きさまで縮めた表紙。メモリ → ディスク → ライブラリの順に探す
pub fn grid_cover(library: &OpenLibrary, id: i64) -> Option<Arc<Cover>> {
    if let Some(cover) = cached_grid_cover(library, id) {
        return Some(cover);
    }
    let source = source_of(library, id)?;
    // 読んだバイト列を持つあいだは、札を手放さない (縮め終わるまで)
    let (bytes, content_type, _reading) = read_cover_admitted(library, &source)?;
    // 原寸のままためると、メモリもディスクも大きくなり、描くたびに展開するのも重い
    let cover = {
        let _shrinking = SHRINKS.enter(covers::decode_cost(&bytes));
        covers::shrink(bytes, content_type)?
    };
    library.thumbnails.put(id, source.key, &cover);
    let cover = Arc::new(cover);
    library.covers.insert(id, Arc::clone(&cover));
    Some(cover)
}

/// 一覧の大きさの表紙を、画面に求められる前に作っておく (スキャンで足された本。lib.rs)。
/// ディスクに残すかは、画面に求められたときと同じく設定に従う
pub fn warm(library: &OpenLibrary, id: i64) {
    let _ = grid_cover(library, id);
}

/// 一覧や詳細に描く表紙を、画面の枠 (`width`×`height`、画面の画素) にきっちり合わせて作り、
/// `deliver` に渡す (読めなければ None)。
///
/// 縮めた表紙がメモリかディスクにあれば、そこから作る。無ければ元の画像を 1 度だけ展開して、
/// 画面に描くものを先に渡してから、ためておく縮めた表紙を作る。初めての表紙が、縮めた表紙を
/// JPEG に焼き直して展開し直すのを待たずに出る。元の画像から直接縮めるので、画質も落ちない
#[cfg(test)]
pub fn card_cover(
    library: &Arc<OpenLibrary>,
    id: i64,
    width: u32,
    height: u32,
    deliver: impl FnOnce(Option<RgbImage>),
) {
    card_cover_with(
        library,
        id,
        width,
        height,
        covers::decode_to_fit,
        covers::fit,
        deliver,
    );
}

/// [`card_cover`] の、出力の画素の形を呼び出し側で決められる版。
/// 画面は `SharedPixelBuffer<Rgba8Pixel>` に直接書いて、`RgbImage` の途中コピーを省く
pub fn card_cover_with<T>(
    library: &Arc<OpenLibrary>,
    id: i64,
    width: u32,
    height: u32,
    from_bytes: impl FnOnce(&[u8], u32, u32) -> Option<T>,
    from_source: impl FnOnce(&covers::Source, u32, u32) -> T,
    deliver: impl FnOnce(Option<T>),
) {
    if let Some(cover) = library.covers.get(id) {
        let _shrinking = SHRINKS.enter(covers::decode_cost(&cover.bytes));
        return deliver(from_bytes(&cover.bytes, width, height));
    }
    let Some(source) = source_of(library, id) else {
        return deliver(None);
    };
    // 残してあれば、ライブラリには触らない
    if let Some(stored) = library.thumbnails.get(id, source.key) {
        let image = {
            let _shrinking = SHRINKS.enter(covers::decode_cost(&stored.bytes));
            from_bytes(&stored.bytes, width, height)
        };
        library.covers.insert(id, Arc::new(stored));
        return deliver(image);
    }
    // 札は、この関数を出るまで (後回しの列に渡し終えるまで) 手放さない。そのあとは列が数える
    let Some((bytes, content_type, _reading)) = read_cover_admitted(library, &source) else {
        return deliver(None);
    };
    let generation = GENERATION.load(Ordering::SeqCst);
    let decoded = {
        let _shrinking = SHRINKS.enter(covers::decode_cost(&bytes));
        // 画面の表紙と、ためておく縮めた表紙の両方に足りる大きさで展開する
        let (display_width, display_height) = covers::decode_size_for_fit(width, height);
        let Some(decoded) = covers::decode_for(
            &bytes,
            display_width.max(covers::COVER_WIDTH),
            display_height,
        ) else {
            return deliver(None);
        };
        deliver(Some(from_source(&decoded, width, height)));
        decoded
    };
    // ためておく縮めた表紙は後回しにする。展開したものを持っておける数と大きさを超えたら、
    // 読んだファイルだけを持っておき、作るときに展開し直す (メモリを食わないように)
    let held = Held::new(decoded);
    let bytes_held = bytes.len() + held.as_ref().map_or(0, Held::bytes);
    let library = Arc::clone(library);
    let key = source.key;
    submit_later(bytes_held, move || {
        // スキャンした後は、もう合っていないかもしれない (ライブラリを変えたときは、ためる先も
        // 前のライブラリのもので、もう使われない)
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        // 持っていた展開済みの画像は、列を出たので、展開の大きさに数える。持っていなければ、これから展開する
        let cost = match &held {
            Some(held) => held.bytes() as u64,
            None => covers::decode_cost(&bytes),
        };
        let _shrinking = SHRINKS.enter(cost);
        let decoded = match held {
            Some(held) => held.take(),
            None => match covers::decode_for(&bytes, covers::COVER_WIDTH, 0) {
                Some(decoded) => decoded,
                None => return,
            },
        };
        if let Some(cover) = covers::shrink_decoded(&decoded, bytes, content_type) {
            library.thumbnails.put(id, key, &cover);
            library.covers.insert(id, Arc::new(cover));
        }
    });
}

/// 表紙をためておく仕事の、世代。ライブラリを変えた・スキャンした後に上げ、それより前に
/// 積んだ後回しの仕事を捨てる (前のライブラリの表紙を、同じ ID の本の表紙としてためないように)
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// ためておいた表紙が合わなくなったとき (ライブラリを変えた・スキャンした後) に呼ぶ
pub fn invalidate() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// 後回しの仕事が持っておける、展開した表紙の数 (1 枚 2MB 前後)
const MAX_HELD: usize = 16;
/// 後回しの仕事が持っておける、展開した表紙 1 枚の大きさ。1350x1920 を原寸で展開したもの
/// (約 7.8MB) までは持つ。これより大きいものは持たず、作るときに展開し直す。大きな画像を
/// 持たせると、1 枚で [`MAX_LATER_BYTES`] を使い切ってしまう (8000x8000 の PNG は 192MB)。
/// 展開し直すのは後回しの仕事の側で、[`SHRINK_BYTES`] の中で待たせて行う
const MAX_HELD_BYTES: usize = 8 * 1024 * 1024;
static HELD: AtomicUsize = AtomicUsize::new(0);

/// 後回しの仕事が持っている、展開した表紙。手放すと数を戻す
struct Held(Option<covers::Source>);

impl Held {
    /// 持っておける数か大きさを超えていれば None
    fn new(source: covers::Source) -> Option<Self> {
        if source.bytes() > MAX_HELD_BYTES {
            return None;
        }
        if HELD.fetch_add(1, Ordering::SeqCst) >= MAX_HELD {
            HELD.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Held(Some(source)))
    }

    /// 持っている展開した画像のバイト数
    fn bytes(&self) -> usize {
        self.0.as_ref().map_or(0, covers::Source::bytes)
    }

    fn take(mut self) -> covers::Source {
        self.0.take().expect("held source")
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        HELD.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 原寸の表紙。一度見るだけのものなので、メモリにもディスクにもためない
pub fn full_cover(library: &OpenLibrary, id: i64) -> Option<Vec<u8>> {
    source_of(library, id)
        .and_then(|source| read_cover(library, &source))
        .map(|(bytes, _)| bytes)
}

/// 表紙の場所。一覧や読書位置の取り込みとは別の、表紙のための接続で引く
fn source_of(library: &OpenLibrary, id: i64) -> Option<CoverSource> {
    let conn = library.cover_db()?;
    library::cover_source(&conn, id).ok().flatten()
}

/// [`read_cover`] の、読む前にファイルの大きさを [`READS`] に申告して待つ版。読んだバイト列を
/// 持っているあいだは、一緒に返す札を手放さない
fn read_cover_admitted(
    library: &OpenLibrary,
    source: &CoverSource,
) -> Option<(Vec<u8>, &'static str, covers::GatePass<'static>)> {
    let real = files::resolve_library_file(library.path(), Path::new(&source.path))?;
    let admit = |len: u64| READS.enter(len);
    match &source.entry {
        None => {
            let content_type = files::image_content_type(&real)?;
            let (bytes, pass) = files::read_limited_admitted(&real, MAX_COVER_BYTES, admit)?;
            Some((bytes, content_type, pass))
        }
        Some(entry) => {
            let content_type = files::image_content_type(Path::new(entry))?;
            let (bytes, pass) = archive::read_entry_admitted(&real, entry, MAX_COVER_BYTES, admit)?;
            Some((bytes, content_type, pass))
        }
    }
}

/// 表紙の画像を読む。ライブラリの内側の、表紙にできる種類の画像だけ
fn read_cover(library: &OpenLibrary, source: &CoverSource) -> Option<(Vec<u8>, &'static str)> {
    let real = files::resolve_library_file(library.path(), Path::new(&source.path))?;
    match &source.entry {
        None => {
            let content_type = files::image_content_type(&real)?;
            Some((files::read_limited(&real, MAX_COVER_BYTES)?, content_type))
        }
        Some(entry) => {
            let content_type = files::image_content_type(Path::new(entry))?;
            Some((
                archive::read_entry(&real, entry, MAX_COVER_BYTES)?,
                content_type,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::time::Duration;

    use crate::scanner::archive::testing::{write_zip, CONTAINER};

    /// 与えた大きさの画像を、その形式で
    fn image(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
        let image = image::DynamicImage::new_rgb8(width, height);
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    struct Env {
        _dir: tempfile::TempDir,
        data: PathBuf,
        root: PathBuf,
    }

    impl Env {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data");
            let root = dir.path().join("Books");
            fs::create_dir_all(&data).unwrap();
            fs::create_dir_all(&root).unwrap();
            Env {
                _dir: dir,
                data,
                root,
            }
        }

        /// OPF の本のフォルダ。`cover` があれば cover.jpg として置く
        fn opf_book(&self, title: &str, cover: Option<&[u8]>) -> PathBuf {
            let dir = self.root.join("Author").join(title);
            fs::create_dir_all(&dir).unwrap();
            let opf = format!(
                r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title></metadata>
</package>"#
            );
            fs::write(dir.join("metadata.opf"), opf).unwrap();
            fs::write(dir.join("book.epub"), [0x50, 0x4b, 0x03, 0x04]).unwrap();
            if let Some(cover) = cover {
                fs::write(dir.join("cover.jpg"), cover).unwrap();
            }
            dir
        }

        /// フォルダに置いただけの EPUB。表紙は中の PNG
        fn loose_epub(&self, title: &str, cover: &[u8]) {
            let opf = format!(
                r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title></metadata>
 <manifest><item id="c" href="cover.png" media-type="image/png" properties="cover-image"/></manifest>
</package>"#
            );
            write_zip(
                &self.root.join(format!("{title}.epub")),
                &[
                    ("mimetype", b"application/epub+zip"),
                    ("META-INF/container.xml", CONTAINER),
                    ("OEBPS/content.opf", opf.as_bytes()),
                    ("OEBPS/cover.png", cover),
                ],
            );
        }

        /// 走査してから開いたライブラリ (メモリにためた表紙は空)
        fn open(&self) -> Arc<OpenLibrary> {
            let library = OpenLibrary::open(
                &self.data,
                "lib-1",
                self.root.clone(),
                Some(&fs::canonicalize(&self.root).unwrap()),
                true,
            )
            .unwrap();
            crate::scanner::scan_library(
                &library.db_path,
                &self.root,
                &crate::book_files::Priority::default(),
                &|_| {},
            )
            .unwrap();
            Arc::new(library)
        }
    }

    fn id_of(library: &OpenLibrary, title: &str) -> i64 {
        let conn = library.reader().unwrap();
        conn.query_row("SELECT id FROM books WHERE title = ?1", [title], |row| {
            row.get(0)
        })
        .unwrap()
    }

    /// 画面に描く表紙を作り、渡されたものを返す
    fn card(library: &Arc<OpenLibrary>, id: i64, width: u32, height: u32) -> Option<RgbImage> {
        let mut delivered = None;
        card_cover(library, id, width, height, |image| delivered = Some(image));
        delivered.expect("card_cover always delivers")
    }

    #[test]
    fn reads_a_cover_once_and_keeps_it_in_memory_and_on_disk() {
        let env = Env::new();
        let dir = env.opf_book("Alpha", Some(&image(1350, 1920, image::ImageFormat::Jpeg)));
        let library = env.open();
        let id = id_of(&library, "Alpha");

        let cover = grid_cover(&library, id).unwrap();
        assert_eq!(cover.content_type, "image/jpeg");
        let (width, _) = image::load_from_memory(&cover.bytes)
            .unwrap()
            .to_rgb8()
            .dimensions();
        assert_eq!(width, covers::COVER_WIDTH);

        // 本のフォルダを読みに行かずに返す (NAS が外れていても出る)
        fs::remove_file(dir.join("cover.jpg")).unwrap();
        assert_eq!(grid_cover(&library, id).unwrap().bytes, cover.bytes);
        // 開き直しても、ディスクに残した分から返す
        let reopened = OpenLibrary::open(&env.data, "lib-1", env.root.clone(), None, true).unwrap();
        assert_eq!(grid_cover(&reopened, id).unwrap().bytes, cover.bytes);
        // 原寸の表紙はためない
        assert_eq!(full_cover(&reopened, id), None);
    }

    /// 走査し直して、画面が走査の後にすること (lib.rs の scan_library) と同じように、
    /// ためてあるメモリの表紙を捨てる
    fn rescan(env: &Env, library: &OpenLibrary) -> crate::scanner::ScanProgress {
        let progress = crate::scanner::scan_library(
            &library.db_path,
            &env.root,
            &crate::book_files::Priority::default(),
            &|_| {},
        )
        .unwrap();
        invalidate();
        library.covers.clear();
        progress
    }

    fn cover_size(cover: &Cover) -> (u32, u32) {
        image::load_from_memory(&cover.bytes)
            .unwrap()
            .to_rgb8()
            .dimensions()
    }

    #[test]
    fn shows_the_new_cover_after_a_cover_file_is_replaced_and_scanned() {
        let env = Env::new();
        let dir = env.opf_book("Alpha", Some(&image(900, 1200, image::ImageFormat::Jpeg)));
        env.opf_book("Beta", Some(&image(900, 1200, image::ImageFormat::Jpeg)));
        let library = env.open();
        let alpha = id_of(&library, "Alpha");
        let beta = id_of(&library, "Beta");
        let old = grid_cover(&library, alpha).unwrap();
        grid_cover(&library, beta).unwrap();
        assert_eq!(
            cover_size(&old),
            (covers::COVER_WIDTH, covers::COVER_WIDTH * 4 / 3)
        );

        // 変えていないなら、何も作り直さない
        assert_eq!(rescan(&env, &library).updated, 0);

        // 表紙だけを差し替える (metadata.opf と本のファイルはそのまま)
        fs::write(
            dir.join("cover.jpg"),
            image(900, 900, image::ImageFormat::Jpeg),
        )
        .unwrap();
        let progress = rescan(&env, &library);
        assert_eq!((progress.updated, progress.skipped), (1, 1));
        let new = grid_cover(&library, alpha).unwrap();
        assert_eq!(cover_size(&new), (covers::COVER_WIDTH, covers::COVER_WIDTH));
        // 画面に描く表紙も新しい (縦横比が変わる)
        assert_eq!(
            card(&library, alpha, 100, 100).unwrap().dimensions(),
            (100, 100)
        );

        // アプリを開き直しても (ディスクに残した縮小表紙も) 新しいまま。変えていない本は古いまま使える
        let reopened = OpenLibrary::open(&env.data, "lib-1", env.root.clone(), None, true).unwrap();
        assert_eq!(grid_cover(&reopened, alpha).unwrap().bytes, new.bytes);
        assert!(grid_cover(&reopened, beta).is_some());
    }

    #[test]
    fn shows_the_new_cover_after_a_loose_epub_is_replaced_and_scanned() {
        let env = Env::new();
        env.loose_epub("Inside", &image(600, 800, image::ImageFormat::Png));
        let library = env.open();
        let id = id_of(&library, "Inside");
        let old = grid_cover(&library, id).unwrap();

        env.loose_epub("Inside", &image(800, 800, image::ImageFormat::Png));
        assert_eq!(rescan(&env, &library).updated, 1);
        let new = grid_cover(&library, id).unwrap();
        assert_ne!(new.bytes, old.bytes);
        assert_eq!(cover_size(&new), (covers::COVER_WIDTH, covers::COVER_WIDTH));
    }

    fn animated_gif(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for color in [[220, 20, 20, 255], [20, 20, 220, 255]] {
                let frame = image::RgbaImage::from_pixel(width, height, image::Rgba(color));
                encoder.encode_frame(image::Frame::new(frame)).unwrap();
            }
        }
        bytes
    }

    #[test]
    fn a_comic_whose_first_page_is_a_gif_has_a_cover_from_its_first_frame() {
        let env = Env::new();
        write_zip(
            &env.root.join("Gifs.cbz"),
            &[
                ("2.png", &image(100, 150, image::ImageFormat::Png)),
                ("1.gif", &animated_gif(600, 800)),
            ],
        );
        let library = env.open();
        let id = id_of(&library, "Gifs");
        let cover = grid_cover(&library, id).expect("GIF の表紙が出る");
        assert_eq!(cover.content_type, "image/jpeg");
        assert_eq!(cover_size(&cover), (covers::COVER_WIDTH, 533));
        let card = card(&library, id, 120, 160).expect("画面用の表紙");
        let pixel = card.get_pixel(60, 80).0;
        assert!(
            pixel[0] > 150 && pixel[2] < 100,
            "最初の枠 (赤) のはず: {pixel:?}"
        );
    }

    #[test]
    fn a_comic_whose_first_page_is_a_broken_gif_has_no_cover_but_is_shelved() {
        let env = Env::new();
        write_zip(
            &env.root.join("Broken.cbz"),
            &[
                ("1.gif", b"GIF89a-not-really"),
                ("2.png", &image(100, 150, image::ImageFormat::Png)),
            ],
        );
        let library = env.open();
        let id = id_of(&library, "Broken");
        assert!(grid_cover(&library, id).is_none());
        assert!(card(&library, id, 120, 160).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_the_old_cover_when_the_book_could_not_be_read_in_the_scan() {
        use std::os::unix::fs::PermissionsExt;
        let env = Env::new();
        let dir = env.opf_book("Alpha", Some(&image(900, 1200, image::ImageFormat::Jpeg)));
        env.opf_book("Beta", None);
        let library = env.open();
        let id = id_of(&library, "Alpha");
        let old = grid_cover(&library, id).unwrap();

        // 表紙を差し替えたが、走査のときに本のフォルダを読めなかった
        fs::write(
            dir.join("cover.jpg"),
            image(900, 900, image::ImageFormat::Jpeg),
        )
        .unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = fs::read_dir(&dir).is_err();
        let progress = rescan(&env, &library);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        if unreadable {
            assert_eq!((progress.updated, progress.removed), (0, 0));
            // 縮小した表紙は残っている (読めなかっただけでは消さない)
            let reopened =
                OpenLibrary::open(&env.data, "lib-1", env.root.clone(), None, true).unwrap();
            assert_eq!(grid_cover(&reopened, id).unwrap().bytes, old.bytes);
            // 読めるようになった次の走査で、新しい表紙になる
            assert_eq!(rescan(&env, &library).updated, 1);
            let new = grid_cover(&library, id).unwrap();
            assert_eq!(cover_size(&new), (covers::COVER_WIDTH, covers::COVER_WIDTH));
        }
    }

    #[test]
    fn makes_the_cover_for_the_screen_at_exactly_the_size_of_its_frame() {
        let env = Env::new();
        env.opf_book("Alpha", Some(&image(900, 1200, image::ImageFormat::Jpeg)));
        let library = env.open();
        let id = id_of(&library, "Alpha");

        // 初めての表紙は元の画像から、2 度目はためた表紙から作る。どちらも枠の大きさちょうど
        assert_eq!(
            card(&library, id, 150, 213).unwrap().dimensions(),
            (150, 213)
        );
        grid_cover(&library, id).unwrap();
        assert_eq!(
            card(&library, id, 120, 170).unwrap().dimensions(),
            (120, 170)
        );
    }

    #[test]
    fn reads_the_cover_inside_a_book_file() {
        let env = Env::new();
        let png = image(600, 800, image::ImageFormat::Png);
        env.loose_epub("Inside", &png);
        let library = env.open();
        let id = id_of(&library, "Inside");

        assert_eq!(full_cover(&library, id).unwrap(), png);
        assert!(grid_cover(&library, id).is_some());
        assert_eq!(
            card(&library, id, 100, 140).unwrap().dimensions(),
            (100, 140)
        );
    }

    #[test]
    fn has_no_cover_for_a_book_without_one_or_that_is_gone() {
        let env = Env::new();
        env.opf_book("Plain", None);
        let library = env.open();
        let id = id_of(&library, "Plain");
        assert!(grid_cover(&library, id).is_none());
        assert!(full_cover(&library, id).is_none());
        assert!(card(&library, id, 100, 140).is_none());
        assert!(card(&library, 999_999, 100, 140).is_none());
    }

    #[test]
    fn a_cover_that_is_not_a_picture_is_not_shown() {
        let env = Env::new();
        env.opf_book("Broken", Some(b"not a picture"));
        let library = env.open();
        let id = id_of(&library, "Broken");
        assert!(grid_cover(&library, id).is_none());
        assert!(card(&library, id, 100, 140).is_none());
    }

    #[test]
    fn does_not_read_a_cover_swapped_for_a_link_out_of_the_library_after_the_scan() {
        let env = Env::new();
        let dir = env.opf_book("Alpha", Some(&image(300, 400, image::ImageFormat::Jpeg)));
        let library = env.open();
        let id = id_of(&library, "Alpha");

        let secret = env.data.join("secret.jpg");
        fs::write(&secret, image(300, 400, image::ImageFormat::Jpeg)).unwrap();
        fs::remove_file(dir.join("cover.jpg")).unwrap();
        if !crate::test_links::file_symlink(&secret, &dir.join("cover.jpg")) {
            return;
        }

        assert!(full_cover(&library, id).is_none());
        assert!(grid_cover(&library, id).is_none());
        assert!(card(&library, id, 100, 140).is_none());
    }

    #[test]
    fn keeps_working_after_a_request_panics() {
        // どのスレッドも 1 度はパニックする仕事を受けるだけ積む
        for _ in 0..workers() * 2 {
            submit(|| panic!("a broken cover"));
        }
        let (done, finished) = mpsc::channel();
        submit(move || done.send(()).unwrap());
        finished
            .recv_timeout(Duration::from_secs(10))
            .expect("the cover threads stopped after a panic");
    }

    #[test]
    fn cached_grid_cover_reads_only_memory_and_disk_caches() {
        let env = Env::new();
        let dir = env.opf_book("Alpha", Some(&image(1000, 1414, image::ImageFormat::Jpeg)));
        let library = env.open();
        let id = id_of(&library, "Alpha");

        // まだキャッシュに無いときは、本のフォルダを読みに行かず None
        assert!(cached_grid_cover(&library, id).is_none());

        let cover = grid_cover(&library, id).unwrap();
        // 元ファイルを消しても、メモリキャッシュとディスクキャッシュから元の縦横比で取れる
        fs::remove_file(dir.join("cover.jpg")).unwrap();
        assert_eq!(cached_grid_cover(&library, id).unwrap().bytes, cover.bytes);

        let reopened = OpenLibrary::open(&env.data, "lib-1", env.root.clone(), None, true).unwrap();
        let from_disk = cached_grid_cover(&reopened, id).unwrap();
        assert_eq!(from_disk.bytes, cover.bytes);
        assert_eq!(cover_size(&from_disk), (covers::COVER_WIDTH, 566));
    }

    /// 動かした数を数えるだけの仕事
    fn counting_job(counter: &Arc<AtomicUsize>) -> Job {
        let counter = Arc::clone(counter);
        Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn empty_jobs() -> Jobs {
        Jobs {
            now: Vec::new(),
            later: VecDeque::new(),
            later_bytes: 0,
        }
    }

    #[test]
    fn the_later_queue_takes_what_fits_and_hands_back_the_oldest_when_over_budget() {
        let counter = Arc::new(AtomicUsize::new(0));
        let mut jobs = empty_jobs();
        assert!(jobs.try_push_later(counting_job(&counter), 40, 100).is_ok());
        assert!(jobs.try_push_later(counting_job(&counter), 40, 100).is_ok());
        assert_eq!(jobs.later_bytes, 80);

        // 3 つ目は入らない。入れずに返し、一番古い 1 つを取り出して渡す
        let (back, oldest) = match jobs.try_push_later(counting_job(&counter), 40, 100) {
            Err(handed) => handed,
            Ok(()) => panic!("a job over the budget was queued"),
        };
        assert_eq!((jobs.later.len(), jobs.later_bytes), (1, 40));
        oldest();
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        // 空いたので、返された仕事が入る
        assert!(jobs.try_push_later(back, 40, 100).is_ok());
        assert_eq!((jobs.later.len(), jobs.later_bytes), (2, 80));
    }

    #[test]
    fn the_later_queue_takes_one_job_over_the_budget_only_when_it_is_empty() {
        let counter = Arc::new(AtomicUsize::new(0));
        let mut jobs = empty_jobs();
        // 何も無ければ、予算より大きくても入る (入れなければ、その表紙は永久に作られない)
        assert!(jobs
            .try_push_later(counting_job(&counter), 500, 100)
            .is_ok());
        assert_eq!(jobs.later_bytes, 500);
        // 大きいものがいる間は、小さいものも入らない
        let (back, oldest) = match jobs.try_push_later(counting_job(&counter), 10, 100) {
            Err(handed) => handed,
            Ok(()) => panic!("a job was queued behind one over the budget"),
        };
        assert_eq!((jobs.later.len(), jobs.later_bytes), (0, 0));
        oldest();
        assert!(jobs.try_push_later(back, 10, 100).is_ok());
        assert_eq!(jobs.later_bytes, 10);
    }

    #[test]
    fn a_full_later_queue_hands_back_its_oldest_job_while_the_screen_keeps_up() {
        let counter = Arc::new(AtomicUsize::new(0));
        let mut jobs = empty_jobs();
        for _ in 0..MAX_LATER {
            assert!(jobs
                .try_push_later(counting_job(&counter), 3, usize::MAX)
                .is_ok());
        }
        // 画面の表紙の待ちが少ないあいだは、捨てずに、一番古い仕事を作って空けさせる
        for _ in 0..SCREEN_BACKLOG {
            jobs.now.push(Box::new(|| {}));
        }
        let (back, oldest) = match jobs.try_push_later(counting_job(&counter), 3, usize::MAX) {
            Err(handed) => handed,
            Ok(()) => panic!("a job was queued past the limit"),
        };
        assert_eq!(
            (jobs.later.len(), jobs.later_bytes),
            (MAX_LATER - 1, (MAX_LATER - 1) * 3)
        );
        oldest();
        assert!(jobs.try_push_later(back, 3, usize::MAX).is_ok());
        assert_eq!(
            (jobs.later.len(), jobs.later_bytes),
            (MAX_LATER, MAX_LATER * 3)
        );
        // 取りこぼしは無い (1 件は作られ、残りは列にある)
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_full_later_queue_drops_its_oldest_job_only_when_screen_requests_pile_up() {
        let counter = Arc::new(AtomicUsize::new(0));
        let mut jobs = empty_jobs();
        for _ in 0..MAX_LATER {
            assert!(jobs
                .try_push_later(counting_job(&counter), 3, usize::MAX)
                .is_ok());
        }
        // 画面の表紙の待ちが溜まっていれば、古いものを作らずに捨てて、新しいものを入れる
        for _ in 0..=SCREEN_BACKLOG {
            jobs.now.push(Box::new(|| {}));
        }
        assert!(jobs
            .try_push_later(counting_job(&counter), 3, usize::MAX)
            .is_ok());
        assert_eq!(
            (jobs.later.len(), jobs.later_bytes),
            (MAX_LATER, MAX_LATER * 3)
        );
        assert_eq!(counter.load(Ordering::SeqCst), 0, "捨てた分は作られない");
    }

    #[test]
    fn a_later_queue_over_its_bytes_never_drops_a_job_even_when_screen_requests_pile_up() {
        let counter = Arc::new(AtomicUsize::new(0));
        let mut jobs = empty_jobs();
        for _ in 0..=SCREEN_BACKLOG {
            jobs.now.push(Box::new(|| {}));
        }
        assert!(jobs.try_push_later(counting_job(&counter), 60, 100).is_ok());
        // バイト数が合計を超えるときは、画面の表紙が溜まっていても、作って空ける (表紙を失わない)
        assert!(jobs
            .try_push_later(counting_job(&counter), 60, 100)
            .is_err());
        assert_eq!(jobs.later.len(), 0);
    }

    #[test]
    fn jobs_over_the_budget_wait_by_making_room_and_none_is_lost() {
        let counter = Arc::new(AtomicUsize::new(0));
        let queue = Queue::new();
        // 表紙のスレッドが動いていなくても、入れる側が古い仕事を作って空ける。
        // 40 の仕事は 2 つまで積めるので、10 のうち 8 は入れるときに作られ、2 つが残る
        for _ in 0..10 {
            queue.push_later(counting_job(&counter), 40, 100);
            assert!(queue.jobs.lock().unwrap().later_bytes <= 100);
        }
        assert_eq!(counter.load(Ordering::SeqCst), 8);
        {
            let mut jobs = queue.jobs.lock().unwrap();
            assert_eq!((jobs.later.len(), jobs.later_bytes), (2, 80));
            // 空いたら流れる: 残りも取り出して作れば、10 全部が作られる
            while let Some(job) = jobs.pop_later() {
                job();
            }
            assert_eq!(jobs.later_bytes, 0);
        }
        assert_eq!(counter.load(Ordering::SeqCst), 10);
    }

    #[test]
    fn many_threads_queueing_over_the_budget_lose_no_job_and_never_pile_up_over_it() {
        const PRODUCERS: usize = 4;
        const EACH: usize = 25;
        let counter = Arc::new(AtomicUsize::new(0));
        let queue = Arc::new(Queue::new());
        for _ in 0..2 {
            let queue = Arc::clone(&queue);
            std::thread::spawn(move || queue.work());
        }
        let producing = Arc::new(AtomicBool::new(true));
        let watcher = {
            let queue = Arc::clone(&queue);
            let producing = Arc::clone(&producing);
            std::thread::spawn(move || {
                while producing.load(Ordering::SeqCst) {
                    let jobs = queue.jobs.lock().unwrap();
                    assert!(jobs.later_bytes <= 100 || jobs.later.len() <= 1);
                    drop(jobs);
                    std::thread::yield_now();
                }
            })
        };
        let producers: Vec<_> = (0..PRODUCERS)
            .map(|producer| {
                let queue = Arc::clone(&queue);
                let counter = Arc::clone(&counter);
                std::thread::spawn(move || {
                    for index in 0..EACH {
                        // 10 から 130 まで。予算 (100) より大きいものも混ぜる
                        let bytes = 10 + (producer * 31 + index * 17) % 121;
                        queue.push_later(counting_job(&counter), bytes, 100);
                    }
                })
            })
            .collect();
        for producer in producers {
            producer.join().unwrap();
        }
        producing.store(false, Ordering::SeqCst);
        watcher.join().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while counter.load(Ordering::SeqCst) < PRODUCERS * EACH {
            assert!(
                std::time::Instant::now() < deadline,
                "only {} of {} jobs were made",
                counter.load(Ordering::SeqCst),
                PRODUCERS * EACH
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_cover_too_big_to_hold_decoded_is_still_made_and_kept() {
        let env = Env::new();
        // 展開すると約 29MB。持っておける大きさ (8MiB) を超えるので、後回しの仕事は展開し直す
        env.opf_book("Big", Some(&image(3000, 3200, image::ImageFormat::Png)));
        let library = env.open();
        let id = id_of(&library, "Big");
        // 後回しの仕事は、ほかのテストの走査で世代が変わると捨てられる (invalidate)。
        // そのときは頼み直す
        let kept = (0..5).any(|_| {
            assert_eq!(
                card(&library, id, 150, 213).unwrap().dimensions(),
                (150, 213)
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while std::time::Instant::now() < deadline {
                if cached_grid_cover(&library, id).is_some() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        });
        assert!(kept, "the cover was never kept");
    }

    #[test]
    fn a_cover_decoded_too_big_to_hold_is_not_held_but_a_small_one_is() {
        let big = covers::decode_for(&image(3000, 3200, image::ImageFormat::Png), 400, 0).unwrap();
        assert!(big.bytes() > MAX_HELD_BYTES);
        assert!(Held::new(big).is_none());
        let small =
            covers::decode_for(&image(1350, 1920, image::ImageFormat::Jpeg), 400, 0).unwrap();
        assert!(small.bytes() <= MAX_HELD_BYTES);
        if let Some(held) = Held::new(small) {
            assert!(held.bytes() > 0);
        }
    }
}
