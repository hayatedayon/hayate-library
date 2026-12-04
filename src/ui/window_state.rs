//! ウィンドウを、前回閉じたときの大きさと場所で開く。
//!
//! 大きさと場所と最大化は、ウィンドウを作るときの属性として渡す (winit の
//! WindowAttributes。[`attributes`])。既定の大きさで出てから跳ねるように変わらないように。
//! ただし Slint (1.18) は、大きさを Slint の API (`Window::set_size`) で決めていなければ、
//! 窓を作る前と見せる前に画面の preferred の大きさで置き換える。大きさは見せる前に
//! [`WindowState::restore_size`] でも決める。
//! 残す値は小さく、使う前に確かめる。大きさは常識の範囲、場所はいまある画面の上。
//! 画面の一覧はウィンドウを作った後でないと分からないので、場所は作った後に確かめ
//! ([`check_position`])、外した 2 台目の画面の上で閉じたウィンドウは、見える場所に戻す。
//!
//! 大きさは論理ピクセル (画面の拡大率を変えても保たれる)、場所は物理ピクセル (画面の
//! 位置の単位) で残す。最大化して閉じたウィンドウは最大化して開き、戻したときは最大化の
//! 前の大きさになる。Wayland では場所はコンポジタが決めるので、場所を指定しても効かない。

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use slint::winit_030::winit::dpi::{LogicalSize, PhysicalPosition};
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::window::WindowAttributes;
use slint::winit_030::WinitWindowAccessor;
use slint::ComponentHandle;

use crate::private_file;

const FILE_NAME: &str = "window-state.json";
const MAX_FILE_BYTES: u64 = 4096;
/// これより小さいのは誤り、大きいのは手で書き換えたファイル
const MIN_SIDE: f64 = 200.0;
const MAX_SIDE: f64 = 16_384.0;
/// 場所を使うのは、ウィンドウの左上がこれだけ画面に掛かっているとき
const VISIBLE_MARGIN: i32 = 64;
/// 動かす・大きさを変えるのが止まってから、書き出すまでの間。ドラッグの途中では書かない
const SAVE_DELAY: Duration = Duration::from_millis(700);

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    width: f64,
    height: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<i32>,
    maximized: bool,
}

/// 画面の範囲 (物理ピクセル)
#[derive(Clone, Copy, Debug)]
struct Area {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

/// ファイルの場所。`data_dir` はこのアプリのデータフォルダ
pub fn file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// 前回の大きさと場所
pub struct WindowState {
    file: PathBuf,
    saved: Cell<Saved>,
    /// ファイルにあるはずの内容。これと変わったときだけ書く
    written: Cell<Saved>,
    /// 動かし終えてから書くまでの待ち
    timer: slint::Timer,
}

impl WindowState {
    pub fn load(file: PathBuf) -> Rc<Self> {
        let saved = private_file::read_json::<Saved>(&file, MAX_FILE_BYTES)
            .and_then(usable)
            .unwrap_or_default();
        Rc::new(Self {
            file,
            saved: Cell::new(saved),
            written: Cell::new(saved),
            timer: slint::Timer::default(),
        })
    }

    /// ウィンドウを作るときの属性に、前回の大きさと場所を入れる
    pub fn attributes(&self, attributes: WindowAttributes) -> WindowAttributes {
        let saved = self.saved.get();
        let Some(saved) = usable(saved) else {
            return attributes;
        };
        let mut attributes = attributes
            .with_inner_size(LogicalSize::new(saved.width, saved.height))
            .with_maximized(saved.maximized);
        if let (Some(x), Some(y)) = (saved.x, saved.y) {
            attributes = attributes.with_position(PhysicalPosition::new(x, y));
        }
        attributes
    }

    /// 前回の大きさを、Slint の窓に決める。窓を見せる前に呼ぶ。属性の大きさだけでは、
    /// Slint が画面の preferred の大きさ (app-window.slint) で置き換えてしまい、前回の大きさで
    /// 開かなかった。最大化は属性のままで効く (戻したときの大きさがこれになる)
    pub fn restore_size(&self, window: &slint::Window) {
        if let Some(saved) = usable(self.saved.get()) {
            window.set_size(slint::LogicalSize::new(
                saved.width as f32,
                saved.height as f32,
            ));
        }
    }

    /// 前回の場所が今ある画面の上になければ、既定の場所 (主な画面の左上寄り) に戻す。
    /// ウィンドウを作った後に呼ぶ
    pub fn check_position(&self, window: &slint::Window) {
        let saved = self.saved.get();
        window.with_winit_window(|window| {
            let monitors: Vec<Area> = window
                .available_monitors()
                .map(|monitor| Area {
                    x: monitor.position().x,
                    y: monitor.position().y,
                    width: monitor.size().width,
                    height: monitor.size().height,
                })
                .collect();
            if saved.x.is_some() && position_on(&saved, &monitors).is_none() {
                if let Some(primary) = window
                    .primary_monitor()
                    .or_else(|| window.current_monitor())
                {
                    let at = primary.position();
                    window.set_outer_position(PhysicalPosition::new(
                        at.x + VISIBLE_MARGIN,
                        at.y + VISIBLE_MARGIN,
                    ));
                }
            }
        });
    }

    /// ウィンドウの大きさと場所を追う。winit のウィンドウのできごとを受ける所 (mod.rs) から
    /// 呼ぶ。最大化・全画面・最小化の間は覚えない (そのときの大きさは画面のもので、戻したいのは
    /// その前の大きさ)
    ///
    /// 変わったら、止まってから [`SAVE_DELAY`] 後に 1 度だけ書く (動いている間は待ちを延ばす)。
    /// 閉じるときにしか書かないと、強制終了や OS の終了で直前の変更が失われる
    pub fn window_event(self: &Rc<Self>, window: &slint::Window, event: &WindowEvent) {
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Moved(_)) {
            self.remember(window);
            let mut now = self.saved.get();
            now.maximized = window.is_maximized();
            if self.needs_write(now) {
                let this = Rc::downgrade(self);
                self.timer
                    .start(slint::TimerMode::SingleShot, SAVE_DELAY, move || {
                        if let Some(this) = this.upgrade() {
                            super::with_controller(|c| this.save(c.window.window()));
                        }
                    });
            }
        }
    }

    fn remember(&self, window: &slint::Window) {
        if window.is_maximized() || window.is_fullscreen() || window.is_minimized() {
            return;
        }
        // 大きさは、開くときに掛ける拡大率で割る。ふだんは winit の拡大率 (画面の拡大率) で、
        // SLINT_SCALE_FACTOR があれば Slint はそれを掛ける。Slint の拡大率には文字の大きさも
        // 掛けてある (text_scale.rs) ので、そちらで割ると、開き直すたびに大きさが変わっていく
        let scale = slint_scale_override().unwrap_or_else(|| {
            window
                .with_winit_window(|window| window.scale_factor())
                .unwrap_or_else(|| f64::from(window.scale_factor()))
        });
        let size = window.size();
        let mut saved = self.saved.get();
        saved.width = f64::from(size.width) / scale;
        saved.height = f64::from(size.height) / scale;
        // Wayland では場所が分からない (0, 0 が返る) ので残さない
        let position = window
            .with_winit_window(|window| window.outer_position().ok())
            .flatten();
        if let Some(position) = position {
            saved.x = Some(position.x);
            saved.y = Some(position.y);
        }
        self.saved.set(saved);
    }

    /// 書き出す。閉じるときと、動かし終えて少し経ったときに呼ぶ
    pub fn save(&self, window: &slint::Window) {
        self.timer.stop();
        self.remember(window);
        let mut saved = self.saved.get();
        saved.maximized = window.is_maximized();
        self.write(saved);
    }

    /// ファイルにあるものと違い、残せる値のときだけ true
    fn needs_write(&self, saved: Saved) -> bool {
        saved != self.written.get() && usable(saved).is_some()
    }

    fn write(&self, saved: Saved) {
        if let Some(saved) = usable(saved) {
            match private_file::write_json(&self.file, &saved) {
                Ok(()) => self.written.set(saved),
                Err(err) => eprintln!("hayate-library: ウィンドウの大きさを残せません: {err}"),
            }
        }
    }
}

/// 環境変数 SLINT_SCALE_FACTOR で決めた拡大率。Slint は、これがあれば画面の拡大率の
/// 代わりに使い、窓を開くときの大きさにも掛ける (Slint と同じく、正の数だけ)
fn slint_scale_override() -> Option<f64> {
    std::env::var("SLINT_SCALE_FACTOR")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|factor| *factor > 0.0)
}

/// ウィンドウにありうる大きさなら、そのまま返す
fn usable(saved: Saved) -> Option<Saved> {
    let side = |value: f64| value.is_finite() && (MIN_SIDE..=MAX_SIDE).contains(&value);
    (side(saved.width) && side(saved.height)).then_some(saved)
}

/// 残した場所が、どれかの画面の上にあるときだけ返す
fn position_on(saved: &Saved, monitors: &[Area]) -> Option<(i32, i32)> {
    let (x, y) = (saved.x?, saved.y?);
    let visible = monitors.iter().any(|area| {
        let right = area
            .x
            .saturating_add(i32::try_from(area.width).unwrap_or(i32::MAX));
        let bottom = area
            .y
            .saturating_add(i32::try_from(area.height).unwrap_or(i32::MAX));
        x >= area.x - VISIBLE_MARGIN
            && x.saturating_add(VISIBLE_MARGIN) <= right
            && y >= area.y - VISIBLE_MARGIN
            && y.saturating_add(VISIBLE_MARGIN) <= bottom
    });
    visible.then_some((x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(x: i32, y: i32) -> Saved {
        Saved {
            width: 1200.0,
            height: 820.0,
            x: Some(x),
            y: Some(y),
            maximized: false,
        }
    }

    const SCREENS: [Area; 2] = [
        Area {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
        Area {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
        },
    ];

    #[test]
    fn uses_a_position_on_a_monitor_that_is_there() {
        assert_eq!(position_on(&saved(100, 100), &SCREENS), Some((100, 100)));
        assert_eq!(position_on(&saved(2500, 300), &SCREENS), Some((2500, 300)));
        assert_eq!(position_on(&saved(2500, 300), &SCREENS[..1]), None);
        assert_eq!(position_on(&saved(-5000, 0), &SCREENS), None);
        assert_eq!(
            position_on(
                &Saved {
                    x: None,
                    ..saved(0, 0)
                },
                &SCREENS
            ),
            None
        );
    }

    #[test]
    fn uses_only_a_sensible_size() {
        assert!(usable(saved(0, 0)).is_some());
        assert!(usable(Saved {
            width: 10.0,
            ..saved(0, 0)
        })
        .is_none());
        assert!(usable(Saved {
            height: f64::INFINITY,
            ..saved(0, 0)
        })
        .is_none());
        assert!(usable(Saved::default()).is_none());
    }

    #[test]
    fn reads_back_what_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        private_file::write_json(&file, &saved(12, 34)).unwrap();
        assert_eq!(
            private_file::read_json::<Saved>(&file, MAX_FILE_BYTES),
            Some(saved(12, 34))
        );
    }

    #[test]
    fn writes_only_what_differs_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = file_path(dir.path());
        private_file::write_json(&file, &saved(12, 34)).unwrap();
        let state = WindowState::load(file.clone());
        // 読み込んだままなら書かない
        assert!(!state.needs_write(saved(12, 34)));
        // 動かしたら書く。書いたあとは、同じ値なら書かない
        assert!(state.needs_write(saved(50, 60)));
        state.write(saved(50, 60));
        assert_eq!(
            private_file::read_json::<Saved>(&file, MAX_FILE_BYTES),
            Some(saved(50, 60))
        );
        assert!(!state.needs_write(saved(50, 60)));
        // 最大化の切り替えも変わりとして数える
        assert!(state.needs_write(Saved {
            maximized: true,
            ..saved(50, 60)
        }));
        // 残せない大きさは書かない
        let bad = Saved {
            width: 1.0,
            ..saved(1, 1)
        };
        assert!(!state.needs_write(bad));
        state.write(bad);
        assert_eq!(
            private_file::read_json::<Saved>(&file, MAX_FILE_BYTES),
            Some(saved(50, 60))
        );
    }
}
