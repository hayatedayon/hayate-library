//! 1 つしか起動しない。2 つ目の起動は、すでに開いているウィンドウを前に出して終わる。
//!
//! 1 つ目はローカルソケット (Linux・macOS は Unix ドメインソケット、Windows は名前付き
//! パイプ) で待ち受け、2 つ目はそこにつないで知らせる。名前はデータフォルダから決める
//! (`fingerprint::hash_hex`)。利用者ごとにデータフォルダが違うので、ほかの利用者の起動とは
//! 混ざらない。開発版は別のデータフォルダ (HAYATE_DEV_DATA_DIR) を使うので、利用者が
//! 開いている Hayate Library とも混ざらない。
//!
//! Unix のソケットは、本人だけが開けるフォルダ ($XDG_RUNTIME_DIR か、データフォルダ) に作る。
//! 抽象名前空間のソケットは、ほかの利用者からもつなげるので使わない。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

use interprocess::local_socket::prelude::*;
use interprocess::local_socket::{ListenerOptions, Name};

/// 2 つ目の起動が送る知らせ
const SHOW: &str = "show";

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
/// 開けるフォルダで、パスも短い
#[cfg(not(windows))]
fn fallback_dir(data_dir: &Path) -> std::path::PathBuf {
    if cfg!(target_os = "macos") {
        std::env::temp_dir()
    } else {
        data_dir.to_path_buf()
    }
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
    let spawned = std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                // 知らせは短い 1 行だけ。長いものは読まない
                let read = BufReader::new(stream.take(64)).read_line(&mut line);
                if read.is_ok() && line.trim() == SHOW {
                    on_show();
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
}
