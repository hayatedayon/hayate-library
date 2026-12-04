//! 設定画面の「ライセンス」に出す、このアプリと同梱したソフトウェアのライセンス。
//!
//! 条文は実行ファイルに埋め込む。インストーラにも同じファイルを入れてあるが
//! (`Cargo.toml` の `package.metadata.packager` の `resources`)、Portable 版や AppImage では
//! ファイルの置き場所が変わるので、どの配り方でも同じように出せるようにする。
//!
//! AppImage はシステムのライブラリも同梱していて、その表示
//! (`BUNDLED_LIBRARIES.txt`) はリリースのときに作って AppImage の中に入れる
//! (`scripts/licenses/appimage.sh`)。ビルドの時点では無いので、AppImage で
//! 動いているときだけ、中から読む。

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// このアプリの MIT ライセンスと、名称とロゴ・アイコンがその対象外であることの注記。
/// 注記の詳しい中身は、インストーラと Portable 版に同梱する `TRADEMARKS.md` にある
const APP_LICENSE: &str = concat!(
    include_str!("../LICENSE"),
    "\n",
    "The name \"Hayate Library\" and its logos and icons are not covered by the MIT License\n",
    "above. See TRADEMARKS.md, which comes with this app, for how they may be used.\n",
    "\n",
    "「Hayate Library」の名称とロゴ・アイコンは、上の MIT ライセンスの対象ではありません。\n",
    "使える範囲は、このアプリに同梱した TRADEMARKS.md をご覧ください。\n",
);
/// `npm run licenses` が作る、組み込んだソフトウェアの表示
const THIRD_PARTY_LICENSES: &str = include_str!("../THIRD_PARTY_LICENSES.txt");
/// AppImage の中の `BUNDLED_LIBRARIES.txt` の場所 (AppImage の根からの相対)
const BUNDLED_LIBRARIES: &str = "usr/share/doc/hayate-library/BUNDLED_LIBRARIES.txt";
/// `BUNDLED_LIBRARIES.txt` を読む上限。リリースで作るものは 2MB ほど
const MAX_BUNDLED_LIBRARIES_BYTES: u64 = 16 * 1024 * 1024;

/// 画面に渡すライセンスの条文
pub struct Licenses {
    pub app: &'static str,
    pub third_party: &'static str,
    /// AppImage で動いているときだけ、同梱したライブラリの表示
    pub bundled_libraries: Option<String>,
}

pub fn licenses() -> Licenses {
    // AppImage のランタイムが、展開した中身の場所を APPDIR に入れる
    let appdir = std::env::var_os("APPIMAGE").and(std::env::var_os("APPDIR"));
    Licenses {
        app: APP_LICENSE,
        third_party: THIRD_PARTY_LICENSES,
        bundled_libraries: appdir.and_then(|dir| bundled_libraries(Path::new(&dir))),
    }
}

/// AppImage の中の `BUNDLED_LIBRARIES.txt`。無い・読めない・大きすぎるときは `None`
fn bundled_libraries(appdir: &Path) -> Option<String> {
    let file = File::open(appdir.join(BUNDLED_LIBRARIES)).ok()?;
    let mut text = String::new();
    file.take(MAX_BUNDLED_LIBRARIES_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_BUNDLED_LIBRARIES_BYTES).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeds_the_app_license_and_the_third_party_notices() {
        let licenses = licenses();
        assert!(licenses.app.starts_with("MIT License"));
        assert!(licenses.app.contains("TRADEMARKS.md"));
        assert!(licenses
            .third_party
            .starts_with("Hayate Library - Third-party software notices"));
    }

    #[test]
    fn reads_the_bundled_libraries_from_the_appimage() {
        let appdir = tempfile::tempdir().unwrap();
        assert_eq!(bundled_libraries(appdir.path()), None);

        let file = appdir.path().join(BUNDLED_LIBRARIES);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            "Hayate Library - Libraries bundled in the Linux AppImage\n",
        )
        .unwrap();
        assert_eq!(
            bundled_libraries(appdir.path()).as_deref(),
            Some("Hayate Library - Libraries bundled in the Linux AppImage\n")
        );
    }

    #[test]
    fn leaves_out_a_bundled_libraries_file_over_the_limit() {
        let appdir = tempfile::tempdir().unwrap();
        let file = appdir.path().join(BUNDLED_LIBRARIES);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let too_big = File::create(&file).unwrap();
        too_big.set_len(MAX_BUNDLED_LIBRARIES_BYTES + 1).unwrap();
        assert_eq!(bundled_libraries(appdir.path()), None);
    }
}
