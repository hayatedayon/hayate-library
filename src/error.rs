//! 画面に返すエラー。
//!
//! 文言は画面側 (`ui/messages.slint` の `Messages.error`) が持ち、訳は `.po` に置くので、
//! Rust からはコードと、文言に埋め込む値だけを返す。コードを追加したら `messages.slint` にも
//! 足す (`src/ui/i18n.rs` のテストが確認する)。

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserError {
    /// `ui/messages.slint` の `Messages.error` で文言を引くコード
    pub code: &'static str,
    /// 文言に埋め込む値 (判定したファイルの種類など)
    pub detail: Option<String>,
}

impl UserError {
    pub const fn new(code: &'static str) -> Self {
        UserError { code, detail: None }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn with_detail(code: &'static str, detail: impl Into<String>) -> Self {
        UserError {
            code,
            detail: Some(detail.into()),
        }
    }
}

impl std::fmt::Display for UserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.detail {
            Some(detail) => write!(f, "{} ({detail})", self.code),
            None => f.write_str(self.code),
        }
    }
}
