//! 画面 (ui/*.slint) を Rust に変換する。翻訳 (translations/<言語>/LC_MESSAGES/hayate-library.po)
//! も実行ファイルに埋め込み、設定の「表示言語」で切り替える (src/ui/i18n.rs)。

fn main() {
    let mut config = slint_build::CompilerConfiguration::new()
        // 明るいテーマと暗いテーマがあるので、std-widgets (スクロールバーなど) も Palette の
        // color-scheme で切り替わる fluent にする (app-window.slint が Theme に合わせる)
        .with_style("fluent".into())
        .with_bundled_translations("translations")
        // 訳は文言だけで引く (同じ英語の文言は、どの部品にあっても同じ訳)
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    // 開発用 (dev-tools) の MCP で、要素を ID で探して操作できるようにする
    if std::env::var_os("CARGO_FEATURE_DEV_TOOLS").is_some() {
        config = config.with_debug_info(true);
    }
    slint_build::compile_with_config("ui/app-window.slint", config)
        .expect("ui/app-window.slint をコンパイルできません");

    // Windows の実行ファイルのアイコン (エクスプローラー・タスクバー) と、プロパティの版
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("icons/icon.ico")
            .set("ProductName", "Hayate Library")
            .set("FileDescription", "Hayate Library");
        resource
            .compile()
            .expect("Windows のリソース (アイコン) を埋め込めません");
    }
}
