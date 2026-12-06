//! 一覧の上の「続きを読む」(ui/shelf.slint)。読みかけの本を、最近読んだ順に数冊。
//!
//! 一覧とは別に問い合わせる (一覧は検索や絞り込みで変わるが、こちらはライブラリ全体から)。
//! 読み込み直すのは、統計を読み直すとき (起動・スキャンの後・ライブラリを変えたとき) と、
//! 読書状態を取り込み直したとき。表紙は小さいので、縮めた表紙 (`grid_cover`) を枠の大きさ
//! ちょうどで展開して、一緒に渡す。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, VecModel};

use super::list::{reading_of, tint_for};
use super::{
    background, error_status, images, no_status, status, Controller, Library, ShelfItem, Status,
    StatusKind,
};
use crate::cover_store;
use crate::library::QueryParams;

/// 並べる冊数
const SHELF_SIZE: i64 = 8;
/// 表紙の枠 (論理ピクセル。ui/shelf.slint と同じ)
const COVER_WIDTH: f32 = 40.0;
const COVER_HEIGHT: f32 = 60.0;

/// 開いたあと、知らせを出しておく間
pub(in crate::ui) const NOTICE_LINGER: Duration = Duration::from_secs(5);

/// 「続きを読む」の本を直接開く操作の状態
#[derive(Default)]
pub struct ShelfOpen {
    /// 開いている最中か。続けて押しても、二重に開かない
    pub(super) opening: Cell<bool>,
    /// 知らせを消す
    pub(super) notice: slint::Timer,
}

/// 表紙のスレッドから戻す 1 冊
struct Loaded {
    id: i64,
    title: String,
    authors: String,
    creators: Vec<crate::creators::Creator>,
    percent: i32,
    has_cover: bool,
    cover: Option<images::Pixels>,
}

impl Controller {
    pub(super) fn wire_shelf(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.window
            .global::<Library>()
            .on_shelf_activated(move |id| {
                if let Some(controller) = weak.upgrade() {
                    controller.open_shelf_book(i64::from(id));
                }
            });
        let weak = Rc::downgrade(self);
        self.window.global::<Library>().on_shelf_details(move |id| {
            if let Some(controller) = weak.upgrade() {
                controller.open_detail(i64::from(id));
            }
        });
    }

    /// 統計バーの知らせを更新する (`linger` があれば一定時間後に消す)
    pub(in crate::ui) fn show_open_status(
        self: &Rc<Self>,
        notice: Status,
        linger: Option<Duration>,
    ) {
        self.shelf_open.notice.stop();
        self.window.global::<Library>().set_open_status(notice);
        if let Some(duration) = linger {
            let weak = Rc::downgrade(self);
            self.shelf_open
                .notice
                .start(slint::TimerMode::SingleShot, duration, move || {
                    if let Some(c) = weak.upgrade() {
                        c.window.global::<Library>().set_open_status(no_status());
                    }
                });
        }
    }

    pub(in crate::ui) fn clear_open_status(&self) {
        self.shelf_open.notice.stop();
        self.window.global::<Library>().set_open_status(no_status());
    }

    /// 詳細を開かずに、前回の位置から本を開く。詳細の「続きを読む」と同じ経路で、Hayate Reader が
    /// 見つかれば Reader で、見つからなければ OS の既定のアプリで開く
    fn open_shelf_book(self: &Rc<Self>, id: i64) {
        if self.shelf_open.opening.replace(true) {
            return;
        }
        self.show_open_status(status(StatusKind::Busy, "opening"), None);
        background(
            &self.state,
            move |state| {
                let with_reader = crate::reader_app_available(state);
                crate::open_book(state, id, with_reader, None)
            },
            move |c, result| {
                c.shelf_open.opening.set(false);
                let notice = match result {
                    Ok(()) => status(StatusKind::Ok, "opened"),
                    Err(err) => error_status(&err),
                };
                c.show_open_status(notice, Some(NOTICE_LINGER));
            },
        );
    }

    /// 「続きを読む」を読み込み直す
    pub(in crate::ui) fn load_shelf(self: &Rc<Self>) {
        let seq = {
            let mut seq = self.shelf_seq.borrow_mut();
            *seq += 1;
            *seq
        };
        let scale = self.scale();
        let size = (
            (COVER_WIDTH * scale).round() as u32,
            (COVER_HEIGHT * scale).round() as u32,
        );
        background(
            &self.state,
            move |state| {
                let query = QueryParams {
                    status: Some("reading".to_string()),
                    sort: Some("last_read_at".to_string()),
                    order: Some("desc".to_string()),
                    limit: Some(SHELF_SIZE),
                    offset: Some(0),
                    ..QueryParams::default()
                };
                let library = state.library();
                let books = match crate::list_books(state, query) {
                    Ok(list) => list.books,
                    Err(err) => {
                        eprintln!("hayate-library: 読みかけの本を読み込めません: {err}");
                        Vec::new()
                    }
                };
                books
                    .into_iter()
                    .map(|book| {
                        let cover = book
                            .has_cover
                            .then(|| cover_store::grid_cover(&library, book.id))
                            .flatten()
                            .and_then(|cover| {
                                images::decode_to_fit_pixels(&cover.bytes, size.0, size.1)
                            });
                        Loaded {
                            id: book.id,
                            percent: reading_of(&book).1,
                            title: book.title,
                            authors: book.authors,
                            creators: book.creators,
                            has_cover: book.has_cover,
                            cover,
                        }
                    })
                    .collect::<Vec<_>>()
            },
            move |c, books| {
                if *c.shelf_seq.borrow() != seq {
                    return;
                }
                let items: Vec<ShelfItem> = books
                    .into_iter()
                    .map(|book| ShelfItem {
                        id: book.id as i32,
                        tint: tint_for(&book.title),
                        title: book.title.into(),
                        authors: crate::creators::authors_text(
                            &book.creators,
                            &book.authors,
                            super::i18n::current(),
                        )
                        .into(),
                        percent: book.percent,
                        has_cover: book.has_cover && book.cover.is_some(),
                        cover: book.cover.map(images::to_image).unwrap_or_default(),
                    })
                    .collect();
                c.window
                    .global::<Library>()
                    .set_shelf(ModelRc::new(VecModel::from(items)));
            },
        );
    }
}
