//! テストで、ライブラリの外を指すリンクを作る道具。
//!
//! フォルダのリンクは、Unix ではシンボリックリンク、Windows ではジャンクションにする。
//! ジャンクションは権限が無くても誰でも作れるので、Windows ではこちらのほうが起こりやすい。
//! ファイルのシンボリックリンクは、Windows では開発者モードか管理者の権限が要る。作れない
//! ときはそう知らせて、呼んだ側は確かめを飛ばす。

use std::path::Path;

/// `link` に、フォルダ `target` を指すリンクを作る
pub fn dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // 標準ライブラリにはジャンクションを作る関数が無い
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(
            status.success(),
            "ジャンクションを作れません: {}",
            link.display()
        );
    }
}

/// `link` に、ファイル `target` を指すシンボリックリンクを作る。作れない環境なら false
pub fn file_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_file(target, link);
    /// ERROR_PRIVILEGE_NOT_HELD
    const PRIVILEGE_NOT_HELD: i32 = 1314;
    match result {
        Ok(()) => true,
        Err(err) if cfg!(windows) && err.raw_os_error() == Some(PRIVILEGE_NOT_HELD) => {
            eprintln!(
                "ファイルのシンボリックリンクを作れないので、その確かめを飛ばします (Windows では開発者モードか管理者の権限が要ります): {}",
                link.display()
            );
            false
        }
        Err(err) => panic!("{}: {err}", link.display()),
    }
}
