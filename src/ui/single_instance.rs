//! 1 つしか起動しない。2 つ目の起動は、すでに開いているウィンドウを前に出して終わる。
//!
//! 1 つ目はローカルソケット (Linux・macOS は Unix ドメインソケット、Windows は名前付き
//! パイプ) で待ち受け、2 つ目はそこにつないで知らせる。名前はデータフォルダから決める
//! (`fingerprint::hash_hex`)。利用者ごとにデータフォルダが違うので、ほかの利用者の起動とは
//! 混ざらない。開発版は別のデータフォルダ (HAYATE_DEV_DATA_DIR) を使うので、利用者が
//! 開いている Hayate Library とも混ざらない。
//!
//! Unix のソケットは、本人だけが開けるフォルダ ($XDG_RUNTIME_DIR か、データフォルダ。macOS は
//! $TMPDIR) に作る。抽象名前空間のソケットは、ほかの利用者からもつなげるので使わない。
//!
//! 待ち受けは、知らせを読む相手が黙ったままでも止まらない。接続ごとに別のスレッドで読み、
//! 同時に読む数には上限がある ([`MAX_READERS`])。

use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{ListenerOptions, Name};

/// 2 つ目の起動が送る知らせ
const SHOW: &str = "show";
/// 知らせを同時に読む接続の上限。つないだまま何も送らない相手がいても、待ち受けが止まらず、
/// スレッドも増え続けないようにする。超えた接続は、読まずに閉じる
const MAX_READERS: usize = 8;
/// 知らせを読む待ち時間。つないだまま黙っている相手は、これを過ぎたら切る
const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// 知らせを待つあいだに、届いたかを見直す間隔
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// 知らせの長さの上限 (バイト)。「show」と改行より十分長い
const MAX_NOTICE_BYTES: usize = 64;

/// 待ち受けの名前
fn socket_name(data_dir: &Path) -> std::io::Result<Name<'static>> {
    let key = crate::fingerprint::hash_hex(data_dir.to_string_lossy().as_bytes());
    #[cfg(windows)]
    {
        use interprocess::local_socket::GenericNamespaced;
        format!("hayate-library-{key}").to_ns_name::<GenericNamespaced>()
    }
    #[cfg(not(windows))]
    {
        use interprocess::local_socket::GenericFilePath;
        // 長さの上限 (Linux は 108 バイト、macOS は 104 バイト) を超えないよう、短い場所を選ぶ
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(|| fallback_dir(data_dir));
        dir.join(format!("hayate-library-{key}.sock"))
            .to_fs_name::<GenericFilePath>()
    }
}

/// XDG_RUNTIME_DIR が無いときに、ソケットを置くフォルダ。macOS には XDG_RUNTIME_DIR が無く、
/// データフォルダ (~/Library/Application Support/com.hayatedayon.hayatelibrary) では名前が上限を
/// 超えて、待ち受けを始められなかった。$TMPDIR (/var/folders/…/T) は利用者ごとの、本人だけが
/// 開けるフォルダで、パスも短い。$TMPDIR が無いとき、`std::env::temp_dir()` は、ほかの利用者も
/// 書ける /tmp を返すので使わず、データフォルダにする (長すぎれば待ち受けを始められないだけで、
/// 別の利用者に名前を取られはしない)
#[cfg(not(windows))]
fn fallback_dir(data_dir: &Path) -> std::path::PathBuf {
    if cfg!(target_os = "macos") {
        private_tmpdir(std::env::var_os("TMPDIR")).unwrap_or_else(|| data_dir.to_path_buf())
    } else {
        data_dir.to_path_buf()
    }
}

/// 環境変数 TMPDIR が、実在するフォルダを指していればそれを返す
#[cfg(not(windows))]
fn private_tmpdir(tmpdir: Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    tmpdir
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_dir())
}

/// つないできた相手から、知らせの 1 行を読む。[`READ_TIMEOUT`] のうちに「show」が届いたときだけ true。
/// 知らせは短い 1 行だけなので、長いものは読まない
fn read_notice(mut stream: LocalSocketStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let deadline = Instant::now() + READ_TIMEOUT;
    let mut line = Vec::with_capacity(MAX_NOTICE_BYTES);
    let mut chunk = [0u8; MAX_NOTICE_BYTES];
    while line.len() < MAX_NOTICE_BYTES {
        match stream.read(&mut chunk[..MAX_NOTICE_BYTES - line.len()]) {
            // 送り終えて閉じた
            Ok(0) => break,
            Ok(read) => {
                line.extend_from_slice(&chunk[..read]);
                if line.contains(&b'\n') {
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
    let notice = String::from_utf8_lossy(&line);
    notice
        .lines()
        .next()
        .is_some_and(|first| first.trim() == SHOW)
}

/// 1 つ目なら待ち受けを始め、2 つ目の起動から知らせが届くたびに `on_show` を呼ぶ
/// (待ち受けのスレッドで)。すでに起動していれば、それを前に出すよう知らせて false
pub fn acquire(data_dir: &Path, on_show: impl Fn() + Send + 'static) -> bool {
    let name = match socket_name(data_dir) {
        Ok(name) => name,
        Err(err) => {
            // 名前を作れなくても起動はする (2 つ開けてしまうだけ)
            eprintln!("hayate-library: 起動の確認に使う名前を作れません: {err}");
            return true;
        }
    };
    if let Ok(mut stream) = LocalSocketStream::connect(name.clone()) {
        if let Err(err) = writeln!(stream, "{SHOW}") {
            eprintln!("hayate-library: 起動中のウィンドウに知らせられません: {err}");
        }
        return false;
    }
    // つなげなければ、前の起動が残したソケットのファイルは使われていない。置き換える
    let listener = match ListenerOptions::new()
        .name(name)
        .try_overwrite(true)
        .create_sync()
    {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("hayate-library: 起動の確認の待ち受けを始められません: {err}");
            return true;
        }
    };
    // 知らせは、読み終えたスレッドから 1 つのスレッドへ集めて、そこで `on_show` を呼ぶ
    let (shown, wanted) = std::sync::mpsc::channel::<()>();
    let notifier = std::thread::Builder::new()
        .name("single-instance-show".into())
        .spawn(move || {
            for () in wanted {
                on_show();
            }
        });
    if let Err(err) = notifier {
        eprintln!("hayate-library: 起動の確認のスレッドを起こせません: {err}");
        return true;
    }
    let spawned = std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            let readers = Arc::new(AtomicUsize::new(0));
            for stream in listener.incoming().flatten() {
                if readers.fetch_add(1, Ordering::AcqRel) >= MAX_READERS {
                    readers.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let shown = shown.clone();
                let readers_done = Arc::clone(&readers);
                let reader = std::thread::Builder::new()
                    .name("single-instance-read".into())
                    .spawn(move || {
                        if read_notice(stream) {
                            let _ = shown.send(());
                        }
                        readers_done.fetch_sub(1, Ordering::AcqRel);
                    });
                if reader.is_err() {
                    readers.fetch_sub(1, Ordering::AcqRel);
                }
            }
        });
    if let Err(err) = spawned {
        eprintln!("hayate-library: 起動の確認のスレッドを起こせません: {err}");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_second_start_tells_the_first_to_show() {
        let dir = tempfile::tempdir().unwrap();
        let (sent, received) = mpsc::channel();
        assert!(acquire(dir.path(), move || {
            let _ = sent.send(());
        }));
        assert!(!acquire(dir.path(), || {}));
        received.recv_timeout(Duration::from_secs(5)).unwrap();

        // データフォルダが違えば、別に起動できる
        let other = tempfile::tempdir().unwrap();
        assert!(acquire(other.path(), || {}));
    }

    #[test]
    fn silent_connections_are_cut_off_so_the_next_notice_still_arrives() {
        let dir = tempfile::tempdir().unwrap();
        let (sent, received) = mpsc::channel();
        assert!(acquire(dir.path(), move || {
            let _ = sent.send(());
        }));

        // つないだまま何も送らない相手で、読む枠を使い切る (閉じずに持っておく)
        let name = socket_name(dir.path()).unwrap();
        let _silent: Vec<_> = (0..MAX_READERS + 4)
            .map(|_| LocalSocketStream::connect(name.clone()).unwrap())
            .collect();

        // 黙った相手が切られて枠が空くまで待てば、知らせは届く
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(!acquire(dir.path(), || {}));
            if received.recv_timeout(Duration::from_secs(1)).is_ok() {
                break;
            }
            assert!(Instant::now() < deadline, "知らせが届かない");
        }
    }

    #[test]
    fn only_a_short_show_line_counts_as_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (sent, received) = mpsc::channel();
        assert!(acquire(dir.path(), move || {
            let _ = sent.send(());
        }));
        let name = socket_name(dir.path()).unwrap();
        for junk in [
            &b"hide\n"[..],
            &b"showshowshow\n"[..],
            &[b'x'; 200][..],
            &b""[..],
        ] {
            let mut stream = LocalSocketStream::connect(name.clone()).unwrap();
            let _ = stream.write_all(junk);
        }
        assert!(received.recv_timeout(Duration::from_millis(500)).is_err());

        let mut stream = LocalSocketStream::connect(name).unwrap();
        stream.write_all(b"show\n").unwrap();
        received.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn the_first_start_keeps_listening_while_silent_connections_are_open() {
        let dir = tempfile::tempdir().unwrap();
        let (sent, received) = mpsc::channel();
        assert!(acquire(dir.path(), move || {
            let _ = sent.send(());
        }));
        let name = socket_name(dir.path()).unwrap();
        // 上限より少ない数の、黙った接続を開けたまま
        let _silent: Vec<_> = (0..MAX_READERS - 1)
            .map(|_| LocalSocketStream::connect(name.clone()).unwrap())
            .collect();

        assert!(!acquire(dir.path(), || {}));
        received.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn never_falls_back_to_the_shared_temp_folder() {
        let dir = tempfile::tempdir().unwrap();
        let own = std::ffi::OsString::from(dir.path());
        assert_eq!(private_tmpdir(Some(own)), Some(dir.path().to_path_buf()));
        // TMPDIR が無い、または実在しないフォルダなら、使わない (/tmp にはしない)
        assert_eq!(private_tmpdir(None), None);
        assert_eq!(
            private_tmpdir(Some(dir.path().join("missing").into_os_string())),
            None
        );
    }
}
