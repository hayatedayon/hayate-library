//! 本をまたいだ、しおり・メモ・マーカーの検索 (crate の `search_marks`)。
//!
//! 検索欄の対象を「メモ・マーカー」にすると、入力が止まったところで引き、本の一覧の代わりに
//! 結果を出す (ui/mark-results.slint)。本の一覧の検索語や並びには触らない。対象を「本」に
//! 戻したときに、検索欄の文字を一覧に当てる。結果を押すと、詳細を開かずに、その位置から
//! Hayate Reader で開く (詳細の「ここから読む」と同じ `open_book`。Reader が無ければ押しても
//! 詳細を開くだけ)。本の詳細へも移れる。

use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{
    background, error_status, no_status, status, Controller, Library, MarkHit, MarkSearch,
    StatusKind,
};
use crate::annotation_index::{highlight_parts, Hit};
use crate::annotations::MarkKind;

/// 開いたあと、知らせを出しておく間
const NOTICE_LINGER: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Default)]
pub struct MarkSearchState {
    /// 0: 本、1: しおり・メモ・マーカー
    target: usize,
    /// 検索欄の今の文字
    text: String,
    /// 引くたびに増やす。古い結果は捨てる
    seq: u64,
    /// 今の結果の (本の ID, しおりの名前)
    hits: Vec<(i64, String)>,
    /// 今の結果の検索語
    query: String,
    /// 画面に出している結果の行。取り込みで引き直して同じなら、行を作り直さない (押そうとした
    /// ボタンが消え、押下が届かなくなる)
    shown: Vec<Row>,
}

/// 結果の 1 行。Slint の `MarkHit` は強調の欠片を `ModelRc` で持ち、`ModelRc` は中身ではなく
/// 同じモデルかどうかで比べるので、欠片は別に持って比べる (`MarkHit` の欠片は空にしておく)
#[derive(Clone, PartialEq)]
struct Row {
    hit: MarkHit,
    parts: [Vec<String>; 3],
}

impl Row {
    fn to_slint(&self) -> MarkHit {
        let model = |parts: &[String]| {
            ModelRc::new(VecModel::from(
                parts.iter().map(SharedString::from).collect::<Vec<_>>(),
            ))
        };
        MarkHit {
            passage_parts: model(&self.parts[0]),
            note_parts: model(&self.parts[1]),
            label_parts: model(&self.parts[2]),
            ..self.hit.clone()
        }
    }
}

impl Controller {
    pub(super) fn wire_mark_search(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.window.global::<Library>().on_search_target_selected({
            let weak = weak.clone();
            move |index| {
                if let Some(controller) = weak.upgrade() {
                    controller.search_target_selected(index);
                }
            }
        });
        let search = self.window.global::<MarkSearch>();
        search.on_read({
            let weak = weak.clone();
            move |index| {
                if let Some(controller) = weak.upgrade() {
                    controller.read_hit(index);
                }
            }
        });
        search.on_details(move |index| {
            if let Some(controller) = weak.upgrade() {
                let hit = usize::try_from(index)
                    .ok()
                    .and_then(|index| controller.marks.borrow().hits.get(index).cloned());
                if let Some((book, _)) = hit {
                    controller.open_detail(book);
                }
            }
        });
    }

    pub(super) fn mark_target(&self) -> usize {
        self.marks.borrow().target
    }

    /// 検索欄の文字が変わった (入力が止まった後)
    pub(super) fn remember_search_text(&self, text: &str) {
        self.marks.borrow_mut().text = text.to_string();
    }

    fn search_target_selected(self: &Rc<Self>, index: i32) {
        let target = usize::from(index == 1);
        let text = {
            let mut marks = self.marks.borrow_mut();
            if marks.target == target {
                return;
            }
            marks.target = target;
            marks.text.clone()
        };
        self.window
            .global::<Library>()
            .set_search_target(target as i32);
        if target == 1 {
            self.search_marks(text);
        } else {
            // 本の一覧には、検索欄の文字を当てる
            self.marks.borrow_mut().seq += 1;
            self.apply_book_query(text);
        }
    }

    /// しおり・メモ・マーカーを引く
    pub(super) fn search_marks(self: &Rc<Self>, text: String) {
        let query = text.trim().to_string();
        let seq = {
            let mut marks = self.marks.borrow_mut();
            marks.seq += 1;
            marks.seq
        };
        background(
            &self.state,
            move |state| {
                let found = crate::search_marks(state, &query)?;
                Ok::<_, crate::error::UserError>((query, found, crate::reader_app_available(state)))
            },
            move |c, result| {
                if c.marks.borrow().seq != seq {
                    return;
                }
                let search = c.window.global::<MarkSearch>();
                match result {
                    Ok((query, found, reader)) => {
                        let rows: Vec<Row> = found.hits.iter().map(hit_row).collect();
                        {
                            let mut marks = c.marks.borrow_mut();
                            marks.hits = found
                                .hits
                                .iter()
                                .map(|hit| (hit.book_id, hit.mark_id.clone()))
                                .collect();
                            marks.query = query.clone();
                        }
                        search.set_error(no_status());
                        search.set_reader_available(reader);
                        search.set_query(query.into());
                        search.set_total(i32::try_from(found.total).unwrap_or(i32::MAX));
                        search.set_indexed(i32::try_from(found.indexed).unwrap_or(i32::MAX));
                        let same = c.marks.borrow().shown == rows;
                        if !same {
                            c.marks.borrow_mut().shown = rows.clone();
                            let shown: Vec<MarkHit> = rows.iter().map(Row::to_slint).collect();
                            search.set_hits(ModelRc::new(VecModel::from(shown)));
                        }
                        search.set_loaded(true);
                    }
                    Err(err) => {
                        eprintln!("hayate-library: メモ・マーカーを検索できません: {err}");
                        search.set_error(error_status(&err));
                    }
                }
            },
        );
    }

    /// 取り込みで増減したので、結果を引き直す (対象がメモ・マーカーのときだけ)
    pub(super) fn refresh_mark_search(self: &Rc<Self>) {
        let (target, text) = {
            let marks = self.marks.borrow();
            (marks.target, marks.text.clone())
        };
        if target == 1 {
            self.search_marks(text);
        }
    }

    /// 結果の位置から、Hayate Reader で本を開く (詳細は開かない)
    fn read_hit(self: &Rc<Self>, index: i32) {
        let hit = usize::try_from(index)
            .ok()
            .and_then(|index| self.marks.borrow().hits.get(index).cloned());
        let Some((id, mark)) = hit else { return };
        if self.shelf_open.opening.replace(true) {
            return;
        }
        self.shelf_open.notice.stop();
        let library = self.window.global::<Library>();
        library.set_open_status(status(StatusKind::Busy, "opening"));
        background(
            &self.state,
            move |state| crate::open_book(state, id, true, Some(&mark)),
            move |c, result| {
                c.shelf_open.opening.set(false);
                let library = c.window.global::<Library>();
                library.set_open_status(match result {
                    Ok(()) => status(StatusKind::Ok, "opened"),
                    Err(err) => error_status(&err),
                });
                let weak = Rc::downgrade(c);
                c.shelf_open
                    .notice
                    .start(slint::TimerMode::SingleShot, NOTICE_LINGER, move || {
                        if let Some(c) = weak.upgrade() {
                            c.window.global::<Library>().set_open_status(no_status());
                        }
                    });
            },
        );
    }
}

fn hit_row(hit: &Hit) -> Row {
    let date = super::detail::local_date_time(&hit.created_at).unwrap_or_default();
    let hit_data = MarkHit {
        book_id: i32::try_from(hit.book_id).unwrap_or(0),
        mark_id: hit.mark_id.as_str().into(),
        title: hit.title.as_str().into(),
        authors: crate::creators::authors_text(
            &crate::creators::from_column(&hit.creators),
            &hit.authors,
            super::i18n::current(),
        )
        .into(),
        kind: match (hit.kind, hit.note.is_empty()) {
            (MarkKind::Highlight, _) => 2,
            (MarkKind::Bookmark, false) => 1,
            (MarkKind::Bookmark, true) => 0,
        },
        color: if hit.kind == MarkKind::Highlight {
            hit.color.as_str().into()
        } else {
            Default::default()
        },
        label: hit.label.as_str().into(),
        passage: hit.passage.as_str().into(),
        note: hit.note.as_str().into(),
        date: date.into(),
        page: i32::try_from(hit.page).unwrap_or(0),
        percent: (hit.progress * 100.0).round() as i32,
        passage_parts: ModelRc::default(),
        note_parts: ModelRc::default(),
        label_parts: ModelRc::default(),
    };
    Row {
        hit: hit_data,
        parts: [
            highlight_parts(&hit.passage, &hit.passage_marks),
            highlight_parts(&hit.note, &hit.note_marks),
            highlight_parts(&hit.label_found, &hit.label_marks),
        ],
    }
}
