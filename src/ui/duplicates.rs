//! 同じ本が複数ある候補の画面 (設定から、設定の上に重ねて開く)。
//!
//! 調べるのは別のスレッド (`background`。crate の `duplicates`) で、画面はすぐ開いて
//! 「調べています」を出す。結果の行は閉じたら手放す。消す操作は持たない。

use std::path::Path;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{background, error_status, no_status, Controller, DuplicateRow, Duplicates, Prefs};
use crate::duplicates::{self, Duplicates as Found, Kind};
use crate::scanner::Format;

/// 開くたびに増やす。古い結果が後から届いても捨てる
#[derive(Default)]
pub struct DuplicatesState {
    seq: u64,
}

impl Controller {
    pub(super) fn wire_duplicates(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.window.global::<Prefs>().on_open_duplicates({
            let weak = weak.clone();
            move || {
                if let Some(controller) = weak.upgrade() {
                    controller.open_duplicates();
                }
            }
        });
        let duplicates = self.window.global::<Duplicates>();
        duplicates.on_close({
            let weak = weak.clone();
            move || {
                if let Some(controller) = weak.upgrade() {
                    controller.close_duplicates();
                }
            }
        });
        duplicates.on_open_book(move |id| {
            if let Some(controller) = weak.upgrade() {
                // 設定が下にあるので、詳細が隠れないよう閉じる
                controller.close_duplicates();
                controller.window.global::<Prefs>().set_open(false);
                controller.open_detail(i64::from(id));
            }
        });
    }

    fn open_duplicates(self: &Rc<Self>) {
        let seq = {
            let mut state = self.duplicates.borrow_mut();
            state.seq += 1;
            state.seq
        };
        let duplicates = self.window.global::<Duplicates>();
        duplicates.set_loaded(false);
        duplicates.set_error(no_status());
        duplicates.set_rows(ModelRc::default());
        duplicates.set_open(true);
        background(
            &self.state,
            |state| {
                let found = duplicates::find_duplicates(state)?;
                let root = state.library().path().to_path_buf();
                Ok::<_, crate::error::UserError>((rows_of(&found, &root), counts_of(&found)))
            },
            move |c, result| {
                if c.duplicates.borrow().seq != seq {
                    return;
                }
                let duplicates = c.window.global::<Duplicates>();
                match result {
                    Ok((rows, (same_file, same_title, unreadable))) => {
                        duplicates.set_same_file_groups(same_file);
                        duplicates.set_same_title_groups(same_title);
                        duplicates.set_unreadable(unreadable);
                        duplicates.set_rows(ModelRc::new(VecModel::from(rows)));
                        duplicates.set_loaded(true);
                    }
                    Err(err) => {
                        eprintln!("hayate-library: 重複の候補を調べられません: {err}");
                        duplicates.set_error(error_status(&err));
                    }
                }
            },
        );
    }

    fn close_duplicates(&self) {
        self.duplicates.borrow_mut().seq += 1;
        let duplicates = self.window.global::<Duplicates>();
        duplicates.set_open(false);
        // 行は持ったままにしない
        duplicates.set_rows(ModelRc::default());
        duplicates.set_loaded(false);
        crate::memory::release_freed();
    }
}

fn counts_of(found: &Found) -> (i32, i32, i32) {
    let count = |kind| {
        found
            .groups
            .iter()
            .filter(|group| group.kind == kind)
            .count() as i32
    };
    (
        count(Kind::SameFile),
        count(Kind::SameTitle),
        found.unreadable as i32,
    )
}

/// 見出しと本を 1 列に並べた行
fn rows_of(found: &Found, library: &Path) -> Vec<DuplicateRow> {
    let mut rows = Vec::with_capacity(found.groups.iter().map(|g| g.members.len() + 1).sum());
    for group in &found.groups {
        rows.push(DuplicateRow {
            kind: if group.kind == Kind::SameFile { 0 } else { 1 },
            count: group.members.len() as i32,
            title: SharedString::new(),
            authors: SharedString::new(),
            path: SharedString::new(),
            format: SharedString::new(),
            size: SharedString::new(),
            id: 0,
        });
        for member in &group.members {
            rows.push(DuplicateRow {
                kind: 2,
                count: 0,
                title: member.title.as_str().into(),
                authors: member.authors.as_str().into(),
                path: display_path(&member.path, library).into(),
                format: format_name(&member.format, &member.path).into(),
                size: duplicates::size_text(member.size).into(),
                id: member.id as i32,
            });
        }
    }
    rows
}

/// ライブラリの内側にあれば、そこからの相対のパス
fn display_path(path: &str, library: &Path) -> String {
    Path::new(path)
        .strip_prefix(library)
        .map(|relative| relative.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string())
}

/// 形式の名前 (表示言語に依らない)。拡張子は本のファイルのパスから取る。
/// 知らない形式の値は、EPUB とは見なさず値のまま出す
fn format_name(format: &str, path: &str) -> String {
    let extension = Path::new(path).extension().and_then(|e| e.to_str());
    match Format::from_db(format) {
        Some(format) => format.display_name(extension).to_string(),
        None => format.to_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_a_path_inside_the_library_from_the_library() {
        let library = Path::new("/lib");
        assert_eq!(display_path("/lib/a/b.epub", library), "a/b.epub");
        assert_eq!(
            display_path("/elsewhere/b.epub", library),
            "/elsewhere/b.epub"
        );
        assert_eq!(display_path("/library/b.epub", library), "/library/b.epub");
    }

    #[test]
    fn names_the_formats() {
        assert_eq!(format_name("epub", "/a/b.epub"), "EPUB");
        assert_eq!(format_name("cbz", "/a/b.cbz"), "CBZ");
        assert_eq!(format_name("txt", "/a/b.txt"), "TXT");
        assert_eq!(format_name("mobi", "/a/b.mobi"), "MOBI");
        assert_eq!(format_name("mobi", "/a/b.AZW3"), "AZW3");
        assert_eq!(format_name("kfx", "/a/b.kfx"), "KFX");
        assert_eq!(format_name("pdf", "/a/b.pdf"), "PDF");
        assert_eq!(format_name("cbt", "/a/b.cbt"), "CBT");
        // .kepub は EPUB の値のまま
        assert_eq!(format_name("epub", "/a/b.kepub"), "EPUB");
        // 知らない値は EPUB にしない
        assert_eq!(format_name("zzz", "/a/b.epub"), "ZZZ");
    }
}
