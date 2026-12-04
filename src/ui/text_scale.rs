//! デスクトップの文字の大きさ (GNOME などの text-scaling-factor) に合わせて、画面全体を
//! 拡大縮小する。
//!
//! GTK のアプリやブラウザは、この設定で画面全体を拡大縮小する (0.91 なら、1 行に並ぶ表紙が
//! 1 枚増える)。Slint はこの設定を見ないので、画面の拡大率 (winit が教えるもの) にこの係数を
//! 掛けたものを Slint の拡大率にする (mod.rs の `follow_text_scale`)。
//!
//! 設定は XDG デスクトップポータル (org.freedesktop.portal.Settings) から読む。ポータルの無い
//! 環境 (Windows・macOS、ポータルを動かしていないデスクトップ) では 1 のまま。ポータルの起動を
//! 待って窓を出すのが遅れないよう、読むのは別のスレッドで、待つのは少しだけにする。

use std::sync::mpsc;
use std::time::Duration;

/// 読めた値を使う範囲。これを外れるのは、設定の誤り
const USABLE: std::ops::RangeInclusive<f32> = 0.5..=3.0;
/// 窓を出す前に、読み終わるのを待つ時間
const WAIT: Duration = Duration::from_millis(300);

/// 読みに行っている係数
pub struct Pending(mpsc::Receiver<f32>);

/// 係数を決める環境変数。動作確認の道具 (scripts/agent/app.js) は 1 にして、ポータルの無い
/// CI と同じ大きさで動かす
const OVERRIDE: &str = "HAYATE_TEXT_SCALE";

/// 読みに行く。起動の早いうちに呼び、窓を作る前に [`Pending::wait`] で受け取る
pub fn start() -> Pending {
    let (sender, receiver) = mpsc::channel();
    if let Some(factor) = std::env::var(OVERRIDE)
        .ok()
        .and_then(|value| value.trim().parse::<f32>().ok())
    {
        let _ = sender.send(factor);
        return Pending(receiver);
    }
    #[cfg(target_os = "linux")]
    {
        let spawned = std::thread::Builder::new()
            .name("text-scale".into())
            .spawn(move || {
                if let Some(factor) = read() {
                    let _ = sender.send(factor);
                }
            });
        if let Err(err) = spawned {
            eprintln!("hayate-library: 文字の大きさの設定を読むスレッドを起こせません: {err}");
        }
    }
    #[cfg(not(target_os = "linux"))]
    drop(sender);
    Pending(receiver)
}

impl Pending {
    /// 係数。読めなかった・間に合わなかったときは 1
    pub fn wait(self) -> f32 {
        self.0
            .recv_timeout(WAIT)
            .ok()
            .filter(|factor| USABLE.contains(factor))
            .unwrap_or(1.0)
    }
}

/// ポータルから読む。ReadOne (ポータルの版 2 から) が無ければ Read で
#[cfg(target_os = "linux")]
fn read() -> Option<f32> {
    use zbus::zvariant::{OwnedValue, Value};

    let connection = zbus::blocking::Connection::session().ok()?;
    let key = ("org.gnome.desktop.interface", "text-scaling-factor");
    let call = |method: &str| {
        connection
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Settings"),
                method,
                &key,
            )
            .ok()
    };
    let reply = call("ReadOne").or_else(|| call("Read"))?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    // Read は値を variant で 2 重に包んで返す
    let mut value: Value<'static> = value.into();
    loop {
        value = match value {
            Value::Value(inner) => *inner,
            Value::F64(factor) => return Some(factor as f32),
            _ => return None,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(factor: Option<f32>) -> Pending {
        let (sender, receiver) = mpsc::channel();
        if let Some(factor) = factor {
            sender.send(factor).unwrap();
        }
        Pending(receiver)
    }

    #[test]
    fn uses_the_factor_read_only_when_it_is_sensible() {
        assert_eq!(pending(Some(0.91)).wait(), 0.91);
        assert_eq!(pending(Some(1.5)).wait(), 1.5);
        // 設定の誤り
        assert_eq!(pending(Some(0.1)).wait(), 1.0);
        assert_eq!(pending(Some(10.0)).wait(), 1.0);
        assert_eq!(pending(Some(f32::NAN)).wait(), 1.0);
    }

    #[test]
    fn is_one_when_nothing_could_be_read() {
        // 読みに行ったスレッドが何も送らずに終わった (ポータルが無い)
        assert_eq!(pending(None).wait(), 1.0);
    }
}
