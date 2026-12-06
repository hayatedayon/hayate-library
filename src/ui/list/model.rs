//! 画面に渡す一覧の行 ([`GridModel`]) と、カード 1 枚の中身の作り方。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use slint::{Model, ModelNotify, ModelRc, ModelTracker, VecModel};

use super::super::images::CoverImages;
use super::super::{Card, CardRow};
use super::*;
use crate::library::{BookSummary, SeriesGroup};

/// 画面に渡す一覧の行。読み込んだ本から、行ごとのカードを作る。
///
/// 行のカードの一覧 (`VecModel`) は、作ったら同じものを渡し続け、カードが変わったら
/// その中の 1 枚だけを差し替える ([`GridModel::card_changed`])。行を渡し直すたびに新しい一覧を
/// 作ると、画面はその行のカードをすべて作り直す。表紙が 1 枚届くたびに行のカードが作り直され、
/// マウスを乗せていたカードの強調が消えたり、押そうとしたカードが消えたりする。
/// 持つのは見えている行の近くだけ ([`GridModel::keep_rows`])。離れた行は、また見えたときに作る
pub struct GridModel {
    list: Rc<RefCell<ListState>>,
    images: Rc<RefCell<CoverImages>>,
    notify: ModelNotify,
    rows: RefCell<HashMap<usize, Rc<VecModel<Card>>>>,
}

impl GridModel {
    pub fn new(list: Rc<RefCell<ListState>>, images: Rc<RefCell<CoverImages>>) -> Self {
        GridModel {
            list,
            images,
            notify: ModelNotify::default(),
            rows: RefCell::default(),
        }
    }

    /// 一覧をまるごと入れ替えた (1 行の枚数が変わったときも)
    pub(super) fn reset(&self) {
        self.rows.borrow_mut().clear();
        self.notify.reset();
    }

    /// `index` 番目のカードの中身が変わった (表紙が届いた・読書状態が変わった)
    pub(super) fn card_changed(&self, index: usize) {
        let (row, column, card) = {
            let list = self.list.borrow();
            let Some(item) = list.items.get(index) else {
                return;
            };
            let columns = list.columns.max(1);
            let images = self.images.borrow();
            let image = item.cover_id().and_then(|id| images.get(id));
            (
                index / columns,
                index % columns,
                card(index, item, image, list.is_selected(item)),
            )
        };
        let cards = self.rows.borrow().get(&row).cloned();
        match cards {
            Some(cards) if column < cards.row_count() => cards.set_row_data(column, card),
            // まだ作っていない行は、次に渡すときに今の中身で作る
            _ => self.notify.row_changed(row),
        }
    }

    /// 一覧の末尾に `from` 番目からの本を足した (続きのページを読んだ)
    pub(super) fn appended(&self, from: usize) {
        let (columns, len) = {
            let list = self.list.borrow();
            (list.columns.max(1), list.items.len())
        };
        let old_rows = from.div_ceil(columns);
        let new_rows = len.div_ceil(columns);
        // 最後の行が埋まっていなかったら、その行に足す
        if !from.is_multiple_of(columns) && old_rows > 0 {
            let row = old_rows - 1;
            let cards = self.rows.borrow().get(&row).cloned();
            match cards {
                Some(cards) => {
                    for index in from..len.min(old_rows * columns) {
                        if let Some(card) = self.make_card(index) {
                            cards.push(card);
                        }
                    }
                }
                None => self.notify.row_changed(row),
            }
        }
        if new_rows > old_rows {
            self.notify.row_added(old_rows, new_rows - old_rows);
        }
    }

    /// `rows` の範囲の外の行のカードを手放す (表紙を手放す範囲と同じにする)
    pub(super) fn keep_rows(&self, rows: std::ops::RangeInclusive<usize>) {
        let mut map = self.rows.borrow_mut();
        map.retain(|row, _| rows.contains(row));
        if map.capacity() > 64 && map.capacity() > map.len().saturating_mul(4) {
            map.shrink_to_fit();
        }
    }

    /// 追い出されていたページを再取得したとき、その範囲に掛かる実体化済みの行だけ差し替える
    pub(super) fn refresh_range(&self, range: std::ops::Range<usize>) {
        if range.is_empty() {
            return;
        }
        let columns = self.list.borrow().columns.max(1);
        let first_row = range.start / columns;
        let last_row = (range.end - 1) / columns;
        let rows: Vec<(usize, Rc<VecModel<Card>>)> = self
            .rows
            .borrow()
            .iter()
            .filter(|(&row, _)| row >= first_row && row <= last_row)
            .map(|(&row, cards)| (row, Rc::clone(cards)))
            .collect();
        if rows.is_empty() {
            return;
        }
        let list = self.list.borrow();
        let images = self.images.borrow();
        for (row, cards) in rows {
            let start = row * columns;
            let end = (start + columns).min(list.items.len());
            for (column, index) in (start..end).enumerate() {
                if index < range.start || index >= range.end || column >= cards.row_count() {
                    continue;
                }
                if let Some(item) = list.items.get(index) {
                    let image = item.cover_id().and_then(|id| images.get(id));
                    cards.set_row_data(column, card(index, item, image, list.is_selected(item)));
                }
            }
        }
    }

    /// いま画面用に作って持っている行のカードだけを作り直す (表示言語を変えたとき。
    /// 作っていない行は、次に渡すときに今の言語で作られる)
    pub(super) fn refresh_materialized_rows(&self) {
        let rows: Vec<(usize, Rc<VecModel<Card>>)> = self
            .rows
            .borrow()
            .iter()
            .map(|(&row, cards)| (row, Rc::clone(cards)))
            .collect();
        let list = self.list.borrow();
        let images = self.images.borrow();
        let columns = list.columns.max(1);
        for (row, cards) in rows {
            let start = row * columns;
            let end = (start + columns).min(list.items.len());
            for (column, index) in (start..end).enumerate() {
                if column < cards.row_count() {
                    let next = match list.items.get(index) {
                        Some(item) => {
                            let image = item.cover_id().and_then(|id| images.get(id));
                            card(index, item, image, list.is_selected(item))
                        }
                        None => placeholder_card(index),
                    };
                    cards.set_row_data(column, next);
                }
            }
        }
    }

    fn make_card(&self, index: usize) -> Option<Card> {
        let list = self.list.borrow();
        if index >= list.items.len() {
            return None;
        }
        let images = self.images.borrow();
        Some(match list.items.get(index) {
            Some(item) => {
                let image = item.cover_id().and_then(|id| images.get(id));
                card(index, item, image, list.is_selected(item))
            }
            None => placeholder_card(index),
        })
    }
}

impl Model for GridModel {
    type Data = CardRow;

    fn row_count(&self) -> usize {
        self.list.borrow().row_count()
    }

    fn row_data(&self, row: usize) -> Option<CardRow> {
        if let Some(cards) = self.rows.borrow().get(&row) {
            return Some(CardRow {
                cards: ModelRc::from(Rc::clone(cards) as Rc<dyn Model<Data = Card>>),
            });
        }
        let cards: Vec<Card> = {
            let list = self.list.borrow();
            let images = self.images.borrow();
            let columns = list.columns.max(1);
            let start = row * columns;
            if start >= list.items.len() {
                return None;
            }
            let end = (start + columns).min(list.items.len());
            (start..end)
                .map(|index| match list.items.get(index) {
                    Some(item) => {
                        let image = item.cover_id().and_then(|id| images.get(id));
                        card(index, item, image, list.is_selected(item))
                    }
                    None => placeholder_card(index),
                })
                .collect()
        };
        let cards = Rc::new(VecModel::from(cards));
        self.rows.borrow_mut().insert(row, Rc::clone(&cards));
        Some(CardRow {
            cards: ModelRc::from(cards as Rc<dyn Model<Data = Card>>),
        })
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

/// 追い出されたページを DB から読み直している一瞬だけ出す空のカード
fn placeholder_card(index: usize) -> Card {
    Card {
        index: index as i32,
        ..Card::default()
    }
}

/// 巻数の表記。整数ならそのまま、そうでなければ小数で ("2"、"1.5")
pub fn format_index(index: f64) -> String {
    if index.fract() == 0.0 && index.abs() < 1e15 {
        format!("{}", index as i64)
    } else {
        format!("{index}")
    }
}

/// 読書の印 (0: 記録なし、1: 読みかけ、2: 読了) と、読んだ割合
pub fn reading_of(book: &BookSummary) -> (i32, i32) {
    match &book.reading {
        None => (0, 0),
        Some(reading) if reading.finished => (2, 100),
        Some(reading) => (1, (reading.progress * 100.0).round() as i32),
    }
}

fn card(index: usize, item: &Item, image: Option<&slint::Image>, checked: bool) -> Card {
    let book = item.book();
    let series = matches!(
        item,
        Item::Group(SeriesGroup {
            series: Some(_),
            ..
        })
    );
    // シリーズのカードには読書の印を付けない。表紙に使う巻の印を出すと、シリーズを読み終えた
    // ように見える
    let (reading, percent) = if series { (0, 0) } else { reading_of(book) };
    let series_label = match (book.series.as_str(), book.series_index) {
        ("", _) => String::new(),
        (series, Some(index)) => format!("{series} #{}", format_index(index)),
        (series, None) => series.to_string(),
    };
    let (is_series, series_name, count) = match item {
        Item::Group(SeriesGroup {
            series: Some(series),
            book_count,
            ..
        }) => (true, series.as_str(), *book_count),
        _ => (false, "", 0),
    };
    Card {
        index: index as i32,
        id: book.id as i32,
        title: book.title.as_str().into(),
        authors: crate::creators::authors_text(
            &book.creators,
            &book.authors,
            super::super::i18n::current(),
        )
        .into(),
        series_label: series_label.into(),
        format: book.format.as_str().into(),
        has_cover: book.has_cover,
        cover: image.cloned().unwrap_or_default(),
        reading,
        percent,
        is_series,
        series_name: series_name.into(),
        count: count as i32,
        tint: tint_for(if is_series { series_name } else { &book.title }),
        checked,
    }
}

/// 表紙の無い本に作る表紙の地の色。題名から決まるので、同じ本はいつも同じ色になる。
/// どれも白い文字が読める落ち着いた色 (明るいテーマでも暗いテーマでも使う)
const TINTS: [(u8, u8, u8); 10] = [
    (0x2f, 0x4a, 0x6d),
    (0x5a, 0x3d, 0x6e),
    (0x7a, 0x3b, 0x3b),
    (0x2f, 0x5d, 0x50),
    (0x6b, 0x4f, 0x2a),
    (0x3d, 0x55, 0x7a),
    (0x6d, 0x35, 0x55),
    (0x3f, 0x5e, 0x2e),
    (0x4a, 0x4a, 0x5e),
    (0x7a, 0x52, 0x33),
];

pub fn tint_for(title: &str) -> slint::Color {
    // FNV-1a。題名の文字から決まれば何でもよい
    let hash = title.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    let (r, g, b) = TINTS[(hash % TINTS.len() as u64) as usize];
    slint::Color::from_rgb_u8(r, g, b)
}
