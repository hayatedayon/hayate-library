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

/// 表紙を展開して縮めるところ。CPU の数まで。展開した原寸の画像を持つのはこの数まで
static SHRINKS: LazyLock<covers::Gate> = LazyLock::new(|| covers::Gate::new(cpus()));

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

/// 表紙を作るスレッドの数。NAS のように 1 回の読み込みの待ちが長いところでも間が空かないよう、
/// CPU の数より多くする (展開して縮めるのは [`SHRINKS`] で CPU の数まで)
fn workers() -> usize {
    (cpus() * 2).clamp(2, 16)
}

type Job = Box<dyn FnOnce() + Send>;

/// 後回しの列に積んでおける数
const MAX_LATER: usize = 64;

/// 表紙の要求の待ち行列
struct Queue {
    jobs: Mutex<Jobs>,
    added: Condvar,
}

struct Jobs {
    /// 画面に描く表紙。後から入れたものほど先に作る
    now: Vec<Job>,
    /// 後回しのもの (ためておく縮めた表紙)。`now` が空のときに、入れた順に作る
    later: VecDeque<Job>,
}

impl Jobs {
    fn is_empty(&self) -> bool {
        self.now.is_empty() && self.later.is_empty()
    }
}

static QUEUE: Queue = Queue {
    jobs: Mutex::new(Jobs {
        now: Vec::new(),
        later: VecDeque::new(),
    }),
    added: Condvar::new(),
};
static START_WORKERS: Once = Once::new();
/// 動いているスレッドの数。1 本も起こせなければ、求めた側で作る
static RUNNING_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// 表紙の要求を待ち行列に入れる。後から入れたものほど先に作る
pub fn submit(job: impl FnOnce() + Send + 'static) {
    push(Box::new(job), false);
}

/// 後回しの列に入れる。画面に描く表紙の要求が無いときに、入れた順に作る
fn submit_later(job: impl FnOnce() + Send + 'static) {
    push(Box::new(job), true);
}

fn push(job: Job, later: bool) {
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
    {
        let mut jobs = QUEUE.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if later {
            // 速くスクロールし続けると、後回しの仕事がたまっていく (1 つずつ読んだファイルを
            // 持つ)。多すぎれば古いものから捨てる。捨てた表紙は、次に見たときに作り直す
            if jobs.later.len() >= MAX_LATER {
                jobs.later.pop_front();
            }
            jobs.later.push_back(job);
        } else {
            jobs.now.push(job);
        }
    }
    QUEUE.added.notify_one();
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
    fn work(&self) {
        lower_priority();
        // 前に OS へメモリを返してから、何か作ったか
        let mut worked = false;
        loop {
            let next = {
                let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
                jobs.now.pop().or_else(|| jobs.later.pop_front())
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
    let (bytes, content_type) = read_cover(library, &source)?;
    // 原寸のままためると、メモリもディスクも大きくなり、描くたびに展開するのも重い
    let cover = {
        let _shrinking = SHRINKS.enter();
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
        let _shrinking = SHRINKS.enter();
        return deliver(from_bytes(&cover.bytes, width, height));
    }
    let Some(source) = source_of(library, id) else {
        return deliver(None);
    };
    // 残してあれば、ライブラリには触らない
    if let Some(stored) = library.thumbnails.get(id, source.key) {
        let image = {
            let _shrinking = SHRINKS.enter();
            from_bytes(&stored.bytes, width, height)
        };
        library.covers.insert(id, Arc::new(stored));
        return deliver(image);
    }
    let Some((bytes, content_type)) = read_cover(library, &source) else {
        return deliver(None);
    };
    let generation = GENERATION.load(Ordering::SeqCst);
    let decoded = {
        let _shrinking = SHRINKS.enter();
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
    // ためておく縮めた表紙は後回しにする。展開したものを持っておける数を超えたら、
    // 読んだファイルだけを持っておき、作るときに展開し直す (メモリを食わないように)
    let held = Held::new(decoded);
    let library = Arc::clone(library);
    let key = source.key;
    submit_later(move || {
        // スキャンした後は、もう合っていないかもしれない (ライブラリを変えたときは、ためる先も
        // 前のライブラリのもので、もう使われない)
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let _shrinking = SHRINKS.enter();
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
static HELD: AtomicUsize = AtomicUsize::new(0);

/// 後回しの仕事が持っている、展開した表紙。手放すと数を戻す
struct Held(Option<covers::Source>);

impl Held {
    /// 持っておける数を超えていれば None
    fn new(source: covers::Source) -> Option<Self> {
        if HELD.fetch_add(1, Ordering::SeqCst) >= MAX_HELD {
            HELD.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Held(Some(source)))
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
            crate::scanner::scan_library(&library.db_path, &self.root, &|_| {}).unwrap();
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
        let progress = crate::scanner::scan_library(&library.db_path, &env.root, &|_| {}).unwrap();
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
}
