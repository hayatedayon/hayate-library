//! 画面 (ui/*.slint) と、その操作。
//!
//! 画面の値を持って操作を受けるのは [`Controller`] で、画面のスレッドにだけいる。本や
//! ファイルを扱う操作 (crate の `list_books` など) は [`background`] で別のスレッドで行い、
//! 結果を画面のスレッドに戻して表示する。画面のスレッドでは待たない。
//!
//!   list/              本の一覧・シリーズ・絞り込み・キーボードでの移動 (読み込み・表紙・操作ごとに分けてある)
//!   images.rs          一覧のカードに描く表紙
//!   shelf.rs           一覧の上の「続きを読む」
//!   detail.rs          本の詳細と、本を開く
//!   settings.rs        設定とライセンス
//!   scan.rs            ライブラリの走査
//!   reading.rs         読書状態の取り込みと、一覧・詳細への反映
//!   i18n.rs            表示言語
//!   preferences.rs     並べ替え・見せ方・表示言語・テーマを残す
//!   window_state.rs    ウィンドウの大きさと場所を残す
//!   single_instance.rs 2 つ目の起動を 1 つ目に知らせる
//!   text_scale.rs      デスクトップの文字の大きさに合わせる
//!   html_text.rs       説明文の HTML を文字にする
//!   nav.rs             矢印キーでのカードの移り先
//!   duplicates.rs      同じ本が複数ある候補の画面 (設定から。消す操作は持たない)
//!   export.rs          書誌の書き出し (設定。保存の場所はダイアログで選ぶ)
//!   mark_search.rs     本をまたいだ、しおり・メモ・マーカーの検索
//!   stats.rs           読書の記録 (読み終えた日と読んだ時間の統計) と、詳細の読んだ時間

mod detail;
mod duplicates;
mod export;
mod html_text;
pub(crate) mod i18n;
mod images;
mod list;
mod mark_search;
mod markup_guard;
mod nav;
mod organization;
mod preferences;
mod reading;
mod scan;
mod settings;
mod shelf;
mod single_instance;
mod stats;
mod text_scale;
mod version_report;
mod window_state;

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};

use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::window::WindowAttributes;
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, SharedString};

use crate::error::UserError;
use crate::AppState;

slint::include_modules!();

/// 画面の値と操作。画面のスレッドにだけいる
pub(crate) struct Controller {
    state: Arc<AppState>,
    window: AppWindow,
    preferences: RefCell<preferences::Preferences>,
    list: Rc<RefCell<list::ListState>>,
    images: Rc<RefCell<images::CoverImages>>,
    /// 一覧の行のモデル。一覧を入れ替えるたびに作り直す ([`Controller::replace_rows`])
    grid: RefCell<Rc<list::GridModel>>,
    detail: RefCell<detail::DetailState>,
    settings: RefCell<settings::SettingsState>,
    stats: RefCell<stats::StatsState>,
    duplicates: RefCell<duplicates::DuplicatesState>,
    scan: RefCell<scan::ScanState>,
    /// 検索欄の入力が止まるのを待つ
    search_timer: slint::Timer,
    /// 画面の拡大率。表紙を展開する幅に使う
    scale: Cell<f32>,
    /// 「続きを読む」を読み込むたびに増やす (古い結果を捨てる)
    shelf_seq: RefCell<u64>,
    /// 「続きを読む」の本を開いている最中か、知らせを消すまでの時間 (shelf.rs)
    shelf_open: shelf::ShelfOpen,
    /// 読書状態の取り込み (reading.rs)
    reading: reading::ReadingState,
    organization_edits: organization::OrganizationEdits,
    /// 本をまたいだ、しおり・メモ・マーカーの検索 (mark_search.rs)
    marks: RefCell<mark_search::MarkSearchState>,
}

thread_local! {
    static CONTROLLER: RefCell<Option<Rc<Controller>>> = const { RefCell::new(None) };
}

/// 画面のスレッドで、[`Controller`] があれば `f` を呼ぶ
fn with_controller(f: impl FnOnce(&Rc<Controller>)) {
    let controller = CONTROLLER.with(|controller| controller.borrow().clone());
    if let Some(controller) = controller {
        f(&controller);
    }
}

/// 画面の操作 ([`background`]) を行うスレッドの数。一覧の続き・検索・詳細・表紙の場所などが
/// 並んで動ける数で、操作ごとにスレッドを起こさない (速いスクロールや検索の打ち直しで、
/// 待つだけのスレッドが何十本も溜まらないように)
const COMMAND_WORKERS: usize = 4;

type Command = Box<dyn FnOnce() + Send>;

/// 画面の操作の待ち行列。はじめて使うときに [`COMMAND_WORKERS`] 本のスレッドを起こす
fn commands() -> Option<&'static Mutex<Sender<Command>>> {
    static COMMANDS: OnceLock<Option<Mutex<Sender<Command>>>> = OnceLock::new();
    COMMANDS
        .get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<Command>();
            let receiver = Arc::new(Mutex::new(receiver));
            let mut started = 0;
            for index in 0..COMMAND_WORKERS {
                let receiver = Arc::clone(&receiver);
                let spawned = std::thread::Builder::new()
                    .name(format!("command-{index}"))
                    .spawn(move || run_commands(&receiver));
                match spawned {
                    Ok(_) => started += 1,
                    Err(err) => eprintln!("hayate-library: スレッドを起こせません: {err}"),
                }
            }
            (started > 0).then(|| Mutex::new(sender))
        })
        .as_ref()
}

fn run_commands(receiver: &Mutex<Receiver<Command>>) {
    loop {
        let next = receiver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recv();
        let Ok(command) = next else { return };
        // 1 つの操作の失敗で、操作を行うスレッドが減らないように
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(command));
    }
}

/// `work` を画面の操作のスレッドで行い、終わったら画面のスレッドで `done` に結果を渡す
fn background<T: Send + 'static>(
    state: &Arc<AppState>,
    work: impl FnOnce(&Arc<AppState>) -> T + Send + 'static,
    done: impl FnOnce(&Rc<Controller>, T) + Send + 'static,
) {
    let state = Arc::clone(state);
    let command: Command = Box::new(move || {
        let result = work(&state);
        let _ = slint::invoke_from_event_loop(move || with_controller(|c| done(c, result)));
    });
    let queued = commands().map(|commands| {
        commands
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(command)
    });
    match queued {
        Some(Ok(())) => {}
        // スレッドを 1 本も起こせなかった
        Some(Err(mpsc::SendError(command))) => run_alone(command),
        None => eprintln!("hayate-library: 操作を行うスレッドがありません"),
    }
}

/// 長くかかる操作 (スキャン・読書状態の取り込み) を、画面の操作のスレッドとは別のスレッドで
/// 行う。画面の操作のスレッドを 1 本ふさがないように
fn background_long<T: Send + 'static>(
    state: &Arc<AppState>,
    work: impl FnOnce(&Arc<AppState>) -> T + Send + 'static,
    done: impl FnOnce(&Rc<Controller>, T) + Send + 'static,
) {
    let state = Arc::clone(state);
    run_alone(Box::new(move || {
        let result = work(&state);
        let _ = slint::invoke_from_event_loop(move || with_controller(|c| done(c, result)));
    }));
}

fn run_alone(command: Command) {
    let spawned = std::thread::Builder::new()
        .name("command-long".into())
        .spawn(command);
    if let Err(err) = spawned {
        eprintln!("hayate-library: スレッドを起こせません: {err}");
    }
}

/// 画面の知らせ (ui/state.slint の Status)
fn status(kind: StatusKind, code: &str) -> Status {
    Status {
        kind,
        code: code.into(),
        detail: SharedString::new(),
    }
}

fn error_status(err: &UserError) -> Status {
    Status {
        kind: StatusKind::Error,
        code: err.code.into(),
        detail: err.detail.clone().unwrap_or_default().into(),
    }
}

fn no_status() -> Status {
    status(StatusKind::None, "")
}

/// Wayland の app_id と X11 の WM_CLASS。デスクトップの項目 (.desktop) と結びつける
#[cfg(target_os = "linux")]
fn with_app_id(attributes: WindowAttributes) -> WindowAttributes {
    use slint::winit_030::winit::platform::wayland::WindowAttributesExtWayland;
    use slint::winit_030::winit::platform::x11::WindowAttributesExtX11;
    let attributes =
        WindowAttributesExtWayland::with_name(attributes, "hayate-library", "hayate-library");
    WindowAttributesExtX11::with_name(attributes, "hayate-library", "hayate-library")
}

#[cfg(not(target_os = "linux"))]
fn with_app_id(attributes: WindowAttributes) -> WindowAttributes {
    attributes
}

/// アプリを起動する。ウィンドウを閉じるまで戻らない
pub fn run(local_data_dir: &Path, home: PathBuf) -> Result<(), Box<dyn Error>> {
    let data_dir = local_data_dir.join(crate::IDENTIFIER);
    crate::private_file::ensure_private_dir(&data_dir)?;
    // 2 つ目の起動は、すでに開いているウィンドウを前に出して終わる
    let first = single_instance::acquire(&data_dir, || {
        let _ = slint::invoke_from_event_loop(|| with_controller(|c| c.raise()));
    });
    if !first {
        return Ok(());
    }

    // デスクトップの文字の大きさ。窓を作るまでの間に読んでおく
    let text_scale = text_scale::start();
    let state = Arc::new(AppState::open(local_data_dir, home)?);
    let window_state = window_state::WindowState::load(window_state::file_path(state.data_dir()));
    let attributes = Rc::clone(&window_state);
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_window_attributes_hook(move |attrs| with_app_id(attributes.attributes(attrs)))
        .select()?;

    let window = AppWindow::new()?;
    let controller = Controller::new(state, window.clone_strong());
    CONTROLLER.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&controller)));

    let closing = Rc::clone(&window_state);
    window.window().on_close_requested(move || {
        let mut response = slint::CloseRequestResponse::HideWindow;
        with_controller(|c| {
            closing.save(c.window.window());
            if c.close_after_organization_edits() {
                response = slint::CloseRequestResponse::KeepWindowShown;
            }
        });
        response
    });
    let text_scale = text_scale.wait();
    window_state.restore_size(window.window());
    window.show()?;
    // winit のウィンドウは、イベントループが回り始めてから触れる
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        with_controller(|c| {
            let window = c.window.window();
            window_state.check_position(window);
            follow_text_scale(window, text_scale);
            window.on_winit_window_event(move |window, event| {
                window_state.window_event(window, event);
                // Hayate Reader から戻ってきたら、そこで読んだところを取り込む
                if let WindowEvent::Focused(true) = event {
                    with_controller(|c| c.ingest());
                }
                // 画面の拡大率が変わった (ほかの画面へ移した) ときも、文字の大きさを掛けた
                // ものにする。Slint に任せると、画面の拡大率そのものになる
                if let WindowEvent::ScaleFactorChanged { scale_factor, .. } = event {
                    if text_scale != 1.0 {
                        set_scale(window, *scale_factor, text_scale);
                        return EventResult::PreventDefault;
                    }
                }
                EventResult::Propagate
            });
            c.scale.set(window.scale_factor());
            // 一覧にフォーカスを置く。矢印キーですぐにカードを選べるように。初回起動の設定の窓が
            // 開いていれば、そちらに任せる
            if !c.window.global::<Prefs>().get_open() {
                c.window.invoke_focus_grid();
            }
        });
    });
    controller.start();
    slint::run_event_loop()?;
    CONTROLLER.with(|slot| slot.borrow_mut().take());
    Ok(())
}

/// Slint の拡大率を、画面の拡大率 (winit の拡大率) に文字の大きさを掛けたものにする
/// (text_scale.rs)。1 なら何もしない
fn follow_text_scale(window: &slint::Window, text_scale: f32) {
    if text_scale == 1.0 {
        return;
    }
    if let Some(screen) = window.with_winit_window(|window| window.scale_factor()) {
        set_scale(window, screen, text_scale);
    }
}

fn set_scale(window: &slint::Window, screen: f64, text_scale: f32) {
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
        scale_factor: screen as f32 * text_scale,
    });
}

impl Controller {
    fn new(state: Arc<AppState>, window: AppWindow) -> Rc<Self> {
        let preferences = preferences::Preferences::load(state.data_dir());
        let list = Rc::new(RefCell::new(list::ListState::new(&preferences)));
        let images = Rc::new(RefCell::new(images::CoverImages::default()));
        let grid = Rc::new(list::GridModel::new(Rc::clone(&list), Rc::clone(&images)));
        let controller = Rc::new(Controller {
            state,
            window,
            preferences: RefCell::new(preferences),
            list,
            images,
            grid: RefCell::new(grid),
            detail: RefCell::default(),
            settings: RefCell::default(),
            stats: RefCell::default(),
            duplicates: RefCell::default(),
            scan: RefCell::default(),
            search_timer: slint::Timer::default(),
            scale: Cell::new(1.0),
            shelf_seq: RefCell::new(0),
            shelf_open: shelf::ShelfOpen::default(),
            reading: reading::ReadingState::default(),
            organization_edits: organization::OrganizationEdits::default(),
            marks: RefCell::default(),
        });
        controller.wire_list();
        controller.wire_detail();
        controller.wire_organization();
        controller.wire_settings();
        controller.wire_stats();
        controller.wire_export();
        controller.wire_duplicates();
        controller.wire_shelf();
        controller.wire_mark_search();
        controller
    }

    /// 起動したときの読み込み
    fn start(self: &Rc<Self>) {
        i18n::apply(self.preferences.borrow().language());
        self.replace_rows();
        self.apply_saved_view();
        self.start_loading();
        self.start_ingest_timer();
    }

    /// 2 つ目の起動から知らされたとき、ウィンドウを前に出す
    fn raise(&self) {
        let window = self.window.window();
        let _ = self.window.show();
        window.set_minimized(false);
        window.with_winit_window(|window| window.focus_window());
    }

    /// 画面の拡大率。表紙を展開する幅に使う
    fn scale(&self) -> f32 {
        let scale = self.window.window().scale_factor();
        self.scale.set(scale);
        scale
    }
}
