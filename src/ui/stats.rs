//! 読書の記録 (統計) の画面。Hayate Reader が記録した、読み終えた日と読んだ時間を、年・月・日ごとに
//! 出す。設定の上に重ねて開く。足し合わせは別のスレッド (`background`) で行い、年・月を選ぶ
//! 操作は、足し合わせた結果 ([`crate::reading_log::Summary`]) から画面の値を作り直すだけ。

use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use super::{
    background, error_status, no_status, Controller, Detail, StatDay, StatFinish, StatPeriod,
    Stats, StatusKind,
};
use crate::reading_log::Summary;

/// 画面に出す、読み終えた日の数の上限 (詳細。新しい日から)
pub(super) const DETAIL_FINISH_DAYS: usize = 6;

/// 統計を開いている間、足し合わせた結果を持つ
#[derive(Default)]
pub struct StatsState {
    summary: Option<Summary>,
    /// 開くたびに増やす (古い読み込みの結果を捨てる)
    seq: u64,
    /// 年と月の一覧のモデル。選び直しても行を作り直さない (押した行からフォーカスが離れないように)
    years: PeriodModel,
    months: PeriodModel,
}

/// 年か月の一覧。同じ行数なら、行の値だけを入れ替える
struct PeriodModel(Rc<VecModel<StatPeriod>>);

impl Default for PeriodModel {
    fn default() -> Self {
        Self(Rc::new(VecModel::default()))
    }
}

impl PeriodModel {
    fn fill(&self, rows: &[StatPeriod]) {
        if self.0.row_count() == rows.len() {
            for (index, row) in rows.iter().enumerate() {
                if self.0.row_data(index).as_ref() != Some(row) {
                    self.0.set_row_data(index, row.clone());
                }
            }
        } else {
            self.0.set_vec(rows.to_vec());
        }
    }
}

impl Controller {
    pub(super) fn wire_stats(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let this = move || weak.upgrade();

        let stats = self.window.global::<Stats>();
        let c = this.clone();
        stats.on_show(move || {
            if let Some(controller) = c() {
                controller.open_stats();
            }
        });
        stats.set_years(ModelRc::from(Rc::clone(&self.stats.borrow().years.0)));
        stats.set_months(ModelRc::from(Rc::clone(&self.stats.borrow().months.0)));
        let c = this.clone();
        stats.on_close(move || {
            if let Some(controller) = c() {
                controller.close_stats();
            }
        });
        let c = this.clone();
        stats.on_select_year(move |year| {
            if let Some(controller) = c() {
                controller.select_stats_year(year);
            }
        });
        let c = this.clone();
        stats.on_select_month(move |month| {
            if let Some(controller) = c() {
                controller.select_stats_month(month);
            }
        });
        let c = this;
        stats.on_open_book(move |key| {
            if let Some(controller) = c() {
                controller.open_book_from_stats(key.to_string());
            }
        });
    }

    fn open_stats(self: &Rc<Self>) {
        let stats = self.window.global::<Stats>();
        let seq = {
            let mut state = self.stats.borrow_mut();
            state.seq += 1;
            state.summary = None;
            state.seq
        };
        stats.set_loaded(false);
        stats.set_error(no_status());
        stats.set_status(no_status());
        self.stats.borrow().years.fill(&[]);
        self.stats.borrow().months.fill(&[]);
        stats.set_days(ModelRc::default());
        stats.set_finished(ModelRc::default());
        stats.set_year(0);
        stats.set_month(0);
        stats.set_open(true);
        background(
            &self.state,
            |state| crate::get_reading_stats(state),
            move |c, result: Result<Summary, crate::error::UserError>| {
                if c.stats.borrow().seq != seq {
                    return;
                }
                let stats = c.window.global::<Stats>();
                match result {
                    Ok(summary) => {
                        c.stats.borrow_mut().summary = Some(summary);
                        c.show_stats_totals();
                        // 最新の年の、記録のある最新の月を開く
                        let latest = c.stats.borrow().summary.as_ref().and_then(latest_month);
                        match latest {
                            Some((year, month)) => {
                                c.show_stats_year(year, Some(month));
                            }
                            None => c.show_stats_year(0, None),
                        }
                        stats.set_loaded(true);
                    }
                    Err(err) => {
                        eprintln!("hayate-library: 読書の記録を読めません: {err}");
                        stats.set_error(error_status(&err));
                    }
                }
            },
        );
    }

    fn close_stats(&self) {
        {
            let mut state = self.stats.borrow_mut();
            state.seq += 1;
            state.summary = None;
        }
        let stats = self.window.global::<Stats>();
        stats.set_open(false);
        self.stats.borrow().years.fill(&[]);
        self.stats.borrow().months.fill(&[]);
        stats.set_days(ModelRc::default());
        stats.set_finished(ModelRc::default());
    }

    /// 全期間の合計と、年ごとの一覧
    fn show_stats_totals(&self) {
        let state = self.stats.borrow();
        let Some(summary) = state.summary.as_ref() else {
            return;
        };
        let stats = self.window.global::<Stats>();
        let years = summary.years();
        let total_finished: u32 = years.iter().map(|(_, period)| period.finished).sum();
        let total_seconds: u64 = years.iter().map(|(_, period)| period.seconds).sum();
        let total_chars: u64 = years.iter().map(|(_, period)| period.chars).sum();
        stats.set_total_finished(count(u64::from(total_finished)));
        stats.set_total_seconds(count(total_seconds));
        stats.set_total_chars(grouped(total_chars).into());
        stats.set_max_year_finished(count(
            years
                .iter()
                .map(|(_, period)| u64::from(period.finished))
                .max()
                .unwrap_or(0),
        ));
        stats.set_max_year_seconds(count(
            years
                .iter()
                .map(|(_, period)| period.seconds)
                .max()
                .unwrap_or(0),
        ));
    }

    fn select_stats_year(&self, year: i32) {
        let first = {
            let state = self.stats.borrow();
            let Some(summary) = state.summary.as_ref() else {
                return;
            };
            // その年で、記録のある最新の月
            let months = summary.months(year);
            (1..=12u32).rev().find(|month| {
                let period = months[*month as usize - 1];
                period.finished > 0 || period.seconds > 0
            })
        };
        self.show_stats_year(year, first);
    }

    fn select_stats_month(&self, month: i32) {
        let year = self.window.global::<Stats>().get_year();
        if let Ok(month) = u32::try_from(month) {
            self.show_stats_year(year, Some(month));
        }
    }

    /// `year` の月ごとの一覧と、`month` の日ごとの一覧・読み終えた本を出す
    fn show_stats_year(&self, year: i32, month: Option<u32>) {
        let state = self.stats.borrow();
        let Some(summary) = state.summary.as_ref() else {
            return;
        };
        let stats = self.window.global::<Stats>();
        stats.set_status(no_status());
        stats.set_year(year);
        stats.set_month(month.map_or(0, |month| month as i32));

        let years: Vec<StatPeriod> = summary
            .years()
            .into_iter()
            .map(|(y, period)| StatPeriod {
                key: y,
                finished: count(u64::from(period.finished)),
                seconds: count(period.seconds),
                selected: y == year,
            })
            .collect();
        self.stats.borrow().years.fill(&years);

        if year == 0 {
            self.stats.borrow().months.fill(&[]);
            stats.set_days(ModelRc::default());
            stats.set_finished(ModelRc::default());
            return;
        }
        let months = summary.months(year);
        stats.set_max_month_finished(count(
            months
                .iter()
                .map(|p| u64::from(p.finished))
                .max()
                .unwrap_or(0),
        ));
        stats.set_max_month_seconds(count(months.iter().map(|p| p.seconds).max().unwrap_or(0)));
        let months: Vec<StatPeriod> = months
            .iter()
            .enumerate()
            .map(|(i, period)| StatPeriod {
                key: i as i32 + 1,
                finished: count(u64::from(period.finished)),
                seconds: count(period.seconds),
                selected: month == Some(i as u32 + 1),
            })
            .collect();
        self.stats.borrow().months.fill(&months);

        let Some(month) = month else {
            stats.set_days(ModelRc::default());
            stats.set_finished(ModelRc::default());
            stats.set_month_chars(SharedString::new());
            return;
        };
        let days = summary.days_in(year, month);
        stats.set_max_day_seconds(count(
            days.iter().map(|(_, t)| t.seconds).max().unwrap_or(0),
        ));
        let chars: u64 = days.iter().map(|(_, t)| t.chars).sum();
        stats.set_month_chars(if chars > 0 {
            grouped(chars).into()
        } else {
            SharedString::new()
        });
        stats.set_days(ModelRc::new(VecModel::from(
            days.iter()
                .map(|(day, total)| StatDay {
                    day: *day as i32,
                    seconds: count(total.seconds),
                })
                .collect::<Vec<_>>(),
        )));
        stats.set_finished(ModelRc::new(VecModel::from(
            summary
                .finished_in(year, month)
                .into_iter()
                .map(|finish| StatFinish {
                    key: finish.fingerprint.as_str().into(),
                    title: finish.title.as_str().into(),
                    day: finish.day.as_str().into(),
                })
                .collect::<Vec<_>>(),
        )));
    }

    /// 統計の読み終えた本を押した。本棚から探して詳細を開く (設定と統計は閉じる)
    fn open_book_from_stats(self: &Rc<Self>, key: String) {
        let seq = self.stats.borrow().seq;
        background(
            &self.state,
            move |state| crate::find_book(state, &key),
            move |c, found: Result<Option<i64>, crate::error::UserError>| {
                if c.stats.borrow().seq != seq {
                    return;
                }
                match found {
                    Ok(Some(id)) => {
                        c.close_stats();
                        c.open_detail(id);
                    }
                    Ok(None) => {
                        c.window
                            .global::<Stats>()
                            .set_status(super::status(StatusKind::Error, "bookNotFound"));
                    }
                    Err(err) => c.window.global::<Stats>().set_status(error_status(&err)),
                }
            },
        );
    }

    /// 詳細に、読んだ時間の合計と読み終えた日を出す
    pub(super) fn show_book_reading(&self, reading: &crate::BookReading) {
        let detail = self.window.global::<Detail>();
        detail.set_read_seconds(count(reading.seconds));
        detail.set_finish_count(reading.finishes.len() as i32);
        // 新しい日から、数件
        detail.set_finish_days(ModelRc::new(VecModel::from(
            reading
                .finishes
                .iter()
                .rev()
                .take(DETAIL_FINISH_DAYS)
                .map(|finish| SharedString::from(finish.day.as_str()))
                .collect::<Vec<_>>(),
        )));
    }

    pub(super) fn clear_book_reading(&self) {
        self.show_book_reading(&crate::BookReading::default());
    }
}

/// 記録のある、最新の (年, 月)
fn latest_month(summary: &Summary) -> Option<(i32, u32)> {
    let (year, _) = summary.years().into_iter().next()?;
    let months = summary.months(year);
    let month = (1..=12u32).rev().find(|month| {
        let period = months[*month as usize - 1];
        period.finished > 0 || period.seconds > 0
    })?;
    Some((year, month))
}

/// 画面の int に収める
fn count(value: u64) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// 3 桁ごとにカンマで区切る
fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped_by_three_digits() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(count(u64::MAX), i32::MAX);
    }
}
