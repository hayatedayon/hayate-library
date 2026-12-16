//! 本の詳細と、本を開く。
//!
//! 本文はこのアプリでは表示しない。本は crate の `open_book` で、Hayate Reader が見つかれば
//! それに、見つからなければ OS の既定のアプリに渡す。既定のアプリが別のリーダーでも、
//! 読書位置を連携できる Hayate Reader で開けるように。
//!
//! Hayate Reader で付けたしおり・メモ・マーカーも、ここに並べる (crate の `get_marks`)。

use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::list::{format_index, reading_of};
use super::{
    background, error_status, no_status, status, BookInfo, Controller, Detail, Mark, OtherFile,
    StatusKind,
};
use crate::annotations::MarkKind;
use crate::cover_store;
use crate::library::{BookDetail, BookSummary};
use crate::reading_marks;

/// 詳細の表紙の幅 (論理ピクセル)。ui/book-dialog.slint と同じ
const DETAIL_COVER_WIDTH: f32 = 180.0;

/// 詳細の表紙をキャッシュから用意した結果
enum InitialCover {
    /// キャッシュから最終画質の表紙を作れた (バックグラウンドでの読み込みは不要)
    Ready(slint::Image),
    /// キャッシュから元の縦横比の表紙を作れたが、HiDPI のため原寸から作り直す
    /// (差し替え時の丸め誤差による 1px ずれを防ぐため、表示した寸法を控える)
    NeedsFull {
        image: slint::Image,
        size: (u32, u32),
    },
    /// キャッシュに無かった (バックグラウンドで読む)
    Missing,
}

/// 仮表示した画像の縦横比 `(width, height)` から、幅 `target_width` に合わせた高さを見積もる
fn hint_height_for(size: (u32, u32), target_width: u32) -> u32 {
    let source_width = u64::from(size.0.max(1));
    ((u64::from(size.1) * u64::from(target_width) + source_width / 2) / source_width).max(1) as u32
}

#[derive(Default)]
pub struct DetailState {
    /// 開いている (開こうとしている) 本
    id: Option<i64>,
    /// 一覧の情報だけで先に出した本。読み込んだ詳細が届いたら、先頭に戻さずに埋める
    shown: Option<i64>,
    pub(super) reader_available: bool,
    /// 次の巻
    next: Option<i64>,
    generation: i32,
}

impl Controller {
    pub(super) fn wire_detail(self: &Rc<Self>) {
        let detail = self.window.global::<Detail>();
        let weak = Rc::downgrade(self);
        let this = move || weak.upgrade();

        let c = this.clone();
        detail.on_close(move || {
            if let Some(controller) = c() {
                controller.close_detail();
            }
        });
        let c = this.clone();
        detail.on_read(move || {
            if let Some(controller) = c() {
                let with_reader = controller.detail.borrow().reader_available;
                controller.open_book(with_reader, None);
            }
        });
        let c = this.clone();
        detail.on_open_other(move || {
            if let Some(controller) = c() {
                controller.open_book(false, None);
            }
        });
        let c = this.clone();
        detail.on_reveal(move || {
            if let Some(controller) = c() {
                controller.reveal_book();
            }
        });
        let c = this.clone();
        detail.on_open_mark(move |id| {
            if let Some(controller) = c() {
                controller.open_book(true, Some(id.to_string()));
            }
        });
        let c = this.clone();
        detail.on_mark_selected(move |index| {
            if let Some(controller) = c() {
                controller.change_reading_mark(index);
            }
        });
        let c = this.clone();
        detail.on_next_volume(move || {
            if let Some(controller) = c() {
                let next = controller.detail.borrow().next;
                if let Some(next) = next {
                    controller.open_detail(next);
                }
            }
        });
        let c = this.clone();
        detail.on_open_cover(move || {
            if let Some(controller) = c() {
                controller.open_cover_viewer();
            }
        });
        let c = this;
        detail.on_close_cover(move || {
            if let Some(controller) = c() {
                let detail = controller.window.global::<Detail>();
                detail.set_cover_viewer_open(false);
                // 大きな画像を持ったままにしない
                detail.set_full_cover(slint::Image::default());
            }
        });
    }

    pub(super) fn current_book_id(&self) -> Option<i64> {
        self.detail.borrow().id
    }

    /// 本の詳細を開く。開いているときは、中身だけを入れ替える (次の巻へ移るとき)
    pub(super) fn open_detail(self: &Rc<Self>, id: i64) {
        self.detail.borrow_mut().id = Some(id);
        // 一覧に並んでいる本なら、分かっているところだけで待たずに開く。説明文やしおりは、
        // 読み込んだら埋める (読書位置の取り込みやしおりのファイルを読むのを待たせない)
        if let Some(summary) = self.book_summary(id) {
            self.show_summary(&summary);
        }
        background(
            &self.state,
            move |state| crate::get_book_view(state, id),
            move |c, loaded: Result<crate::BookDetailView, crate::error::UserError>| {
                // 読み込んでいる間に別の本を開いたときは、後から届いたこちらを出さない
                if c.detail.borrow().id != Some(id) {
                    return;
                }
                match loaded {
                    Ok(loaded) => c.show_detail(loaded),
                    Err(err) => {
                        eprintln!("hayate-library: 本の詳細を読めません: {err}");
                        // 先に開いていれば、読めなかったことを伝える
                        if c.detail.borrow().shown == Some(id) {
                            c.window.global::<Detail>().set_status(error_status(&err));
                        }
                    }
                }
            },
        );
    }

    fn show_detail(self: &Rc<Self>, loaded: crate::BookDetailView) {
        let detail = self.window.global::<Detail>();
        let book = &loaded.book;
        let (generation, already_shown) = {
            let mut state = self.detail.borrow_mut();
            state.reader_available = loaded.reader_available;
            state.next = book.next_volume.as_ref().map(|volume| volume.id);
            let already_shown = state.shown == Some(book.summary.id);
            if !already_shown {
                state.generation += 1;
            }
            state.shown = Some(book.summary.id);
            (state.generation, already_shown)
        };
        detail.set_reader_available(loaded.reader_available);
        let mut info = book_info(book);
        let mut cover_load = None;
        if already_shown {
            // 先に出した表紙 (くっきりしたものに差し替えてあることもある) をそのまま使う
            info.cover = detail.get_book().cover;
        } else if book.summary.has_cover {
            match self.initial_detail_cover(book.summary.id) {
                InitialCover::Ready(image) => info.cover = image,
                InitialCover::NeedsFull { image, size } => {
                    info.cover = image;
                    cover_load = Some(Some(size));
                }
                InitialCover::Missing => {
                    cover_load = Some(None);
                }
            }
        }
        detail.set_book(info);
        detail.set_other_files(ModelRc::new(VecModel::from(
            book.other_files
                .iter()
                .map(|file| OtherFile {
                    format: file.format.into(),
                    name: file.name.as_str().into(),
                })
                .collect::<Vec<_>>(),
        )));
        self.show_book_organization(&book.organization);
        detail.set_loaded(true);
        self.show_book_reading(&loaded.reading);
        detail.set_marks(ModelRc::new(VecModel::from(
            loaded.marks.iter().map(mark_row).collect::<Vec<_>>(),
        )));
        detail.set_status(no_status());
        detail.set_opening(false);
        detail.set_generation(generation);
        detail.set_open(true);
        if let Some(expected) = cover_load {
            self.load_detail_cover(book.summary.id, expected);
        }
    }

    /// 一覧に並べた本の情報だけで、詳細を開く (または次の巻に入れ替える)
    fn show_summary(self: &Rc<Self>, summary: &BookSummary) {
        let detail = self.window.global::<Detail>();
        let (generation, reader_available) = {
            let mut state = self.detail.borrow_mut();
            state.generation += 1;
            state.shown = Some(summary.id);
            state.next = None;
            (state.generation, state.reader_available)
        };
        let mut info = summary_info(summary);
        let mut cover_load = None;
        if summary.has_cover {
            match self.initial_detail_cover(summary.id) {
                InitialCover::Ready(image) => info.cover = image,
                InitialCover::NeedsFull { image, size } => {
                    info.cover = image;
                    cover_load = Some(Some(size));
                }
                InitialCover::Missing => {
                    cover_load = Some(None);
                }
            }
        }
        detail.set_reader_available(reader_available);
        detail.set_book(info);
        detail.set_other_files(ModelRc::default());
        detail.set_loaded(false);
        self.clear_book_reading();
        self.show_book_organization(&Default::default());
        detail.set_organization_status(no_status());
        detail.set_marks(ModelRc::default());
        detail.set_status(no_status());
        detail.set_opening(false);
        detail.set_generation(generation);
        detail.set_open(true);
        if let Some(expected) = cover_load {
            self.load_detail_cover(summary.id, expected);
        }
    }

    /// 詳細の表紙の幅 (物理ピクセル)
    fn detail_cover_width(&self) -> u32 {
        (DETAIL_COVER_WIDTH * self.scale()).round().max(1.0) as u32
    }

    /// メモリまたはローカルのディスクキャッシュにある、切り抜いていない表紙から詳細の表紙を作る。
    ///
    /// 一覧のカード用画像 (`self.images`) は 2:3 の枠に切り抜いてあるため流用しない (元の
    /// 縦横比の画像へ差し替わる瞬間に表紙が縮んだり構図が変わって動いて見えるため)
    fn initial_detail_cover(&self, id: i64) -> InitialCover {
        let width = self.detail_cover_width();
        let Some(cover) = cover_store::cached_grid_cover(&self.state.library(), id) else {
            return InitialCover::Missing;
        };
        let Some(decoded) = crate::covers::decode_to_width(&cover.bytes, width) else {
            return InitialCover::Missing;
        };
        let size = decoded.dimensions();
        let image = super::images::to_image(super::images::to_buffer(&decoded));
        // 縮めた表紙 (幅 400px) の半分以下の幅なら、原寸から作り直しても画質は変わらない。
        // 元画像自体が 400px 未満のまま保存されている場合も、原寸と同じなので作り直さない
        let sufficient = width.saturating_mul(2) <= crate::covers::COVER_WIDTH
            || (size.0 < width && size.0 < crate::covers::COVER_WIDTH);
        if sufficient {
            InitialCover::Ready(image)
        } else {
            InitialCover::NeedsFull { image, size }
        }
    }

    /// Hayate Reader があるか。詳細を先に出すときの、開くボタンの文言に使う (詳細を読み込む
    /// たびに確かめ直す)。起動したときに呼ぶ
    pub(super) fn check_reader_app(self: &Rc<Self>) {
        background(
            &self.state,
            |state| crate::reader_app_available(state),
            |c, available| {
                c.detail.borrow_mut().reader_available = available;
                c.window.global::<Detail>().set_reader_available(available);
            },
        );
    }

    /// 詳細の表紙を読む。切らずに元の縦横比のまま、幅 [`DETAIL_COVER_WIDTH`] (の画面の画素)
    /// で展開する。`expected` が `Some` のときは、すでにキャッシュから同じ縦横比の仮表紙を
    /// 出してあるため、原寸の画像だけから同じ高さにそろえて作り直す
    fn load_detail_cover(self: &Rc<Self>, id: i64, expected: Option<(u32, u32)>) {
        let width = self.detail_cover_width();
        let hint_height = expected.map(|size| hint_height_for(size, width));
        background(
            &self.state,
            move |state| {
                // 仮表示が無いときだけ、ためておいた縮めた表紙 (幅 400px) を試す
                let shrunk = (expected.is_none()
                    && width.saturating_mul(2) <= crate::covers::COVER_WIDTH)
                    .then(|| cover_store::grid_cover(&state.library(), id))
                    .flatten()
                    .and_then(|cover| crate::covers::decode_to_width(&cover.bytes, width));
                shrunk
                    .or_else(|| {
                        cover_store::full_cover(&state.library(), id).and_then(|bytes| {
                            crate::covers::decode_to_width_aligned(&bytes, width, hint_height)
                        })
                    })
                    .map(|image| super::images::to_buffer(&image))
            },
            move |c, pixels| {
                let Some(pixels) = pixels else { return };
                if c.detail.borrow().id != Some(id) {
                    return;
                }
                let detail = c.window.global::<Detail>();
                let mut book = detail.get_book();
                book.cover = super::images::to_image(pixels);
                detail.set_book(book);
            },
        );
    }

    /// 開いている詳細を読み込み直す (表示言語を変えたとき。しおりの日付の書き方が変わる)
    pub(super) fn refresh_detail(self: &Rc<Self>) {
        let open = self.window.global::<Detail>().get_open();
        let id = self.detail.borrow().id.filter(|_| open);
        if let Some(id) = id {
            self.open_detail(id);
        }
    }

    /// 開いている詳細の中身を読み直す (読書位置を取り込み直したとき)。表紙と、開いた窓は
    /// そのまま (先頭に戻さない)
    pub(in crate::ui) fn reload_detail(self: &Rc<Self>) {
        let open = self.window.global::<Detail>().get_open();
        let Some(id) = self.detail.borrow().id.filter(|_| open) else {
            return;
        };
        background(
            &self.state,
            move |state| crate::get_book_view(state, id),
            move |c, loaded| {
                // 読み直している間に閉じた・別の本にした・まだ最初の読み込みが届いていない
                let current = {
                    let state = c.detail.borrow();
                    state.id == Some(id) && state.shown == Some(id)
                };
                if !current || !c.window.global::<Detail>().get_loaded() {
                    return;
                }
                match loaded {
                    Ok(loaded) => c.show_detail(loaded),
                    Err(err) => eprintln!("hayate-library: 本の詳細を読み直せません: {err}"),
                }
            },
        );
    }

    fn close_detail(&self) {
        {
            let mut state = self.detail.borrow_mut();
            state.id = None;
            state.shown = None;
        }
        let detail = self.window.global::<Detail>();
        detail.set_open(false);
        // 表紙の画像を持ったままにしない
        detail.set_book(BookInfo::default());
        self.clear_book_reading();
        detail.set_marks(ModelRc::default());
        detail.set_status(no_status());
    }

    /// 原寸の表紙。一度見るだけのものなので、閉じたら手放す
    fn open_cover_viewer(self: &Rc<Self>) {
        let Some(id) = self.detail.borrow().id else {
            return;
        };
        let window = self.window.window();
        // 画面より大きくは展開しない
        let width = window.size().width.max(1);
        background(
            &self.state,
            move |state| {
                cover_store::full_cover(&state.library(), id)
                    .and_then(|bytes| crate::covers::decode_to_width(&bytes, width))
                    .map(|image| super::images::to_buffer(&image))
            },
            move |c, pixels| {
                let Some(pixels) = pixels else { return };
                if c.detail.borrow().id != Some(id) {
                    return;
                }
                let detail = c.window.global::<Detail>();
                detail.set_full_cover(super::images::to_image(pixels));
                detail.set_cover_viewer_open(true);
            },
        );
    }

    /// 本を開く。`with_reader` なら Hayate Reader で、そうでなければ OS の既定のアプリで。
    /// `bookmark` を渡すと、Hayate Reader はそのしおりの位置で開く
    fn open_book(self: &Rc<Self>, with_reader: bool, bookmark: Option<String>) {
        let Some(id) = self.detail.borrow().id else {
            return;
        };
        let detail = self.window.global::<Detail>();
        detail.set_opening(true);
        detail.set_status(status(StatusKind::Busy, "opening"));
        background(
            &self.state,
            move |state| crate::open_book(state, id, with_reader, bookmark.as_deref()),
            move |c, result| {
                let detail = c.window.global::<Detail>();
                detail.set_opening(false);
                if c.detail.borrow().id != Some(id) {
                    return;
                }
                detail.set_status(match result {
                    Ok(()) => status(StatusKind::Ok, "opened"),
                    Err(err) => error_status(&err),
                });
            },
        );
    }

    /// 本のファイルのある場所を、ファイルマネージャで開く
    fn reveal_book(self: &Rc<Self>) {
        let Some(id) = self.detail.borrow().id else {
            return;
        };
        let detail = self.window.global::<Detail>();
        detail.set_opening(true);
        detail.set_status(status(StatusKind::Busy, "revealing"));
        background(
            &self.state,
            move |state| crate::reveal_book(state, id),
            move |c, result| {
                let detail = c.window.global::<Detail>();
                detail.set_opening(false);
                if c.detail.borrow().id != Some(id) {
                    return;
                }
                detail.set_status(match result {
                    Ok(()) => status(StatusKind::Ok, "revealed"),
                    Err(err) => error_status(&err),
                });
            },
        );
    }

    /// 読書状態を手で付ける。0 なら手で付けた状態を外し、Reader の記録に戻す
    fn change_reading_mark(self: &Rc<Self>, index: i32) {
        let Some(id) = self.detail.borrow().id else {
            return;
        };
        let mark = match index {
            1 => Some(reading_marks::Status::Unread),
            2 => Some(reading_marks::Status::Reading),
            3 => Some(reading_marks::Status::Finished),
            _ => None,
        };
        let detail = self.window.global::<Detail>();
        // 選んだものをすぐに映す。保存できなければ、前の状態に戻す
        let mut book = detail.get_book();
        let before = book.mark;
        book.mark = index;
        detail.set_book(book);
        detail.set_marking(true);
        detail.set_status(no_status());
        background(
            &self.state,
            move |state| crate::set_reading_mark(state, id, mark),
            move |c, result| {
                let detail = c.window.global::<Detail>();
                detail.set_marking(false);
                match result {
                    Ok(book) => {
                        if c.detail.borrow().id == Some(id) {
                            // 表紙はそのまま使う
                            let cover = detail.get_book().cover;
                            let mut info = book_info(&book);
                            info.cover = cover;
                            detail.set_book(info);
                        }
                        if !c.reload_for_reading_change() {
                            c.refresh_book(book.summary);
                        }
                        c.load_shelf();
                    }
                    Err(err) => {
                        // 選択を、保存されている状態に戻す
                        if c.detail.borrow().id == Some(id) {
                            let mut book = detail.get_book();
                            book.mark = before;
                            detail.set_book(book);
                        }
                        detail.set_status(error_status(&err));
                    }
                }
            },
        );
    }
}

/// 一覧に並べた本の情報だけで作る詳細 (説明文・手で付けた読書状態・次の巻は、読み込んでから)
fn summary_info(summary: &BookSummary) -> BookInfo {
    let (reading, percent) = reading_of(summary);
    BookInfo {
        id: summary.id as i32,
        title: summary.title.as_str().into(),
        authors: crate::creators::authors_text(
            &summary.creators,
            &summary.authors,
            super::i18n::current(),
        )
        .into(),
        publisher: summary.publisher.as_str().into(),
        series: summary.series.as_str().into(),
        series_index: summary
            .series_index
            .map(format_index)
            .unwrap_or_default()
            .into(),
        published_date: summary.published_date.as_str().into(),
        format: summary.format.as_str().into(),
        reading,
        percent,
        has_cover: summary.has_cover,
        cover: slint::Image::default(),
        mark: 0,
        tags: ModelRc::new(VecModel::from(
            summary
                .tags
                .iter()
                .map(|tag| SharedString::from(tag.as_str()))
                .collect::<Vec<_>>(),
        )),
        description: SharedString::new(),
        has_next: false,
        next_title: SharedString::new(),
        drm: false,
    }
}

fn book_info(book: &BookDetail) -> BookInfo {
    BookInfo {
        mark: match book.reading_mark {
            None => 0,
            Some(reading_marks::Status::Unread) => 1,
            Some(reading_marks::Status::Reading) => 2,
            Some(reading_marks::Status::Finished) => 3,
        },
        description: super::html_text::to_text(&book.description).into(),
        drm: book.drm == crate::book_files::Drm::Protected,
        has_next: book.next_volume.is_some(),
        next_title: book
            .next_volume
            .as_ref()
            .map(|volume| volume.title.as_str())
            .unwrap_or_default()
            .into(),
        ..summary_info(&book.summary)
    }
}

/// マーカーの色 (Reader の HIGHLIGHT_COLORS)。ほかの値は色にしない
const HIGHLIGHT_COLORS: [&str; 4] = ["yellow", "green", "blue", "pink"];

fn mark_row(mark: &crate::annotations::Mark) -> Mark {
    // 付けた日を、手元のタイムゾーンで表示言語の書き方にする
    let date = local_date(&mark.created_at, &chrono::Local)
        .map(|(year, month, day)| super::i18n::format_date(year, month, day))
        .unwrap_or_default();
    Mark {
        id: mark.id.as_str().into(),
        highlight: mark.kind == MarkKind::Highlight,
        color: if HIGHLIGHT_COLORS.contains(&mark.color.as_str()) {
            mark.color.as_str().into()
        } else {
            SharedString::new()
        },
        label: mark.label.as_str().into(),
        page: i32::try_from(mark.page).unwrap_or(0),
        percent: (mark.progress * 100.0).round() as i32,
        excerpt: mark.excerpt.as_str().into(),
        note: mark.note.as_str().into(),
        date: date.into(),
    }
}

/// しおりを付けた日時 (Hayate Reader が書く ISO 8601。`Z` か `+09:00` のような時差付き) を、
/// `zone` の日付 (年・月・日) にする。夜中に付けたしおりが UTC の日付でずれないように。時差の無い日時はその土地の時刻とみなし、
/// 日付だけならその日。読めなければ None
fn local_date<Tz: chrono::TimeZone>(value: &str, zone: &Tz) -> Option<(u32, u32, u32)> {
    use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime};
    let value = value.trim();
    let date = if let Ok(at) = DateTime::parse_from_rfc3339(value) {
        at.with_timezone(zone).date_naive()
    } else if let Ok(at) = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f") {
        at.date()
    } else {
        NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?
    };
    let year = u32::try_from(date.year()).ok()?;
    Some((year, date.month(), date.day()))
}

/// しおりを付けた日時を、手元のタイムゾーンの、表示言語の書き方の日付と時刻 (HH:MM) にする。
/// 時刻が読めなければ日付だけ。日付も読めなければ None
pub(super) fn local_date_time(value: &str) -> Option<String> {
    let (year, month, day) = local_date(value, &chrono::Local)?;
    let date = super::i18n::format_date(year, month, day);
    match chrono::DateTime::parse_from_rfc3339(value.trim()) {
        Ok(at) => {
            let local = at.with_timezone(&chrono::Local);
            Some(format!("{date} {}", local.format("%H:%M")))
        }
        Err(_) => Some(date),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[test]
    fn dates_a_mark_in_the_local_time_zone() {
        let tokyo = FixedOffset::east_opt(9 * 3600).unwrap();
        let new_york = FixedOffset::west_opt(4 * 3600).unwrap();
        // UTC では 9 月 1 日の夜でも、東京では 9 月 2 日
        assert_eq!(
            local_date("2026-09-01T20:00:00.000Z", &tokyo),
            Some((2026, 9, 2))
        );
        assert_eq!(
            local_date("2026-09-01T02:00:00Z", &new_york),
            Some((2026, 8, 31))
        );
        assert_eq!(
            local_date("2026-09-01T23:30:00+09:00", &tokyo),
            Some((2026, 9, 1))
        );
        // 時差の無いものはそのまま、日付だけでも読む
        assert_eq!(
            local_date("2026-09-01T23:30:00", &tokyo),
            Some((2026, 9, 1))
        );
        assert_eq!(local_date("2026-09-01", &new_york), Some((2026, 9, 1)));
        assert_eq!(local_date("", &tokyo), None);
        assert_eq!(local_date("yesterday", &tokyo), None);
        assert_eq!(local_date("2026-13-01T00:00:00Z", &tokyo), None);
    }

    #[test]
    fn the_drm_mark_shows_in_the_detail_only_when_the_book_is_marked() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("t.db")).unwrap();
        conn.execute(
            "INSERT INTO books (path, epub_path, title) VALUES ('/a', '/a/b.azw3', 'Book')",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        let mut book = crate::library::get_book(&conn, id).unwrap().unwrap();
        assert!(!book_info(&book).drm);
        // 一覧に並べた本の情報だけで出す詳細にも、カードにも印は付かない
        assert!(!summary_info(&book.summary).drm);
        book.drm = crate::book_files::Drm::Protected;
        assert!(book_info(&book).drm);
        assert!(!summary_info(&book.summary).drm);
    }

    #[test]
    fn hints_height_from_initial_cover_aspect_ratio() {
        assert_eq!(hint_height_for((360, 512), 360), 512);
        assert_eq!(hint_height_for((400, 569), 450), 640);
    }
}
