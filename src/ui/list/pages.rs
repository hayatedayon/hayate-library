//! 一覧に読み込んだ本・まとまりのページ単位キャッシュ。
//!
//! 冊数が何万冊に増えてもメモリが際限なく膨らまないよう、一覧の項目は [`PAGE_SIZE`] 件ごとの
//! ページに分けて持ち、最大 [`MAX_CACHED_PAGES`] ページまでに抑える。スクロールで離れた古い
//! ページは手放し、戻ってきたときに DB から読み直す。

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::{Item, ItemKey};

/// 1 ページあたりの件数 (SQL の LIMIT / OFFSET と揃える)
pub(super) const PAGE_SIZE: usize = 100;

/// メモリに持っておくページ数の上限 (1,600 件分)。見えている行の前後を残しつつ、
/// 2 万冊以上を端までスクロールしても一覧側の常駐メモリを一定に保つ
pub(super) const MAX_CACHED_PAGES: usize = 16;

struct CachedPage {
    items: Vec<Item>,
    used_at: u64,
}

#[derive(Default)]
pub(super) struct ItemPages {
    /// これまでに読み込んで到達した一覧の件数 (スクロール領域と行数の基準)
    len: usize,
    pages: HashMap<usize, CachedPage>,
    /// 追い出した後に再読み込み中のページ番号
    loading: HashSet<usize>,
    clock: u64,
}

impl ItemPages {
    pub(super) fn from_first_page(items: Vec<Item>) -> Self {
        let mut pages = Self::default();
        if !items.is_empty() {
            pages.append_page(items);
        }
        pages
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(super) fn get(&self, index: usize) -> Option<&Item> {
        if index >= self.len {
            return None;
        }
        let page = index / PAGE_SIZE;
        self.pages
            .get(&page)
            .and_then(|cached| cached.items.get(index % PAGE_SIZE))
    }

    /// 現在キャッシュに読み込まれている全項目の鍵を返す
    pub(super) fn loaded_keys(&self) -> Vec<ItemKey> {
        let mut keys = Vec::new();
        for cached in self.pages.values() {
            for item in &cached.items {
                keys.push(item.key());
            }
        }
        keys
    }

    /// 末尾に次のページの項目を加え、加え始めた位置を返す
    pub(super) fn append_page(&mut self, items: Vec<Item>) -> usize {
        let from = self.len;
        if items.is_empty() {
            return from;
        }
        self.clock += 1;
        let used_at = self.clock;
        if from.is_multiple_of(PAGE_SIZE) && items.len() <= PAGE_SIZE {
            let page = from / PAGE_SIZE;
            self.len += items.len();
            self.loading.remove(&page);
            self.pages.insert(page, CachedPage { items, used_at });
            return from;
        }
        // 境界がそろわない場合 (直前のページが端数だった後に増えたなど) でも正しく割り当てる
        for (offset, item) in items.into_iter().enumerate() {
            let index = from + offset;
            let page = index / PAGE_SIZE;
            let slot = index % PAGE_SIZE;
            let entry = self.pages.entry(page).or_insert_with(|| CachedPage {
                items: Vec::with_capacity(PAGE_SIZE),
                used_at,
            });
            entry.used_at = used_at;
            if slot == entry.items.len() {
                entry.items.push(item);
            } else if slot < entry.items.len() {
                entry.items[slot] = item;
            }
            self.len = self.len.max(index + 1);
        }
        from
    }

    /// 追い出されていたページ `page` を再読み込みした結果を入れる。画面に映す範囲を返す
    pub(super) fn insert_refetched(
        &mut self,
        page: usize,
        mut items: Vec<Item>,
    ) -> Option<Range<usize>> {
        self.loading.remove(&page);
        let start = page.checked_mul(PAGE_SIZE)?;
        if start >= self.len || items.is_empty() {
            return None;
        }
        let max_len = (self.len - start).min(PAGE_SIZE);
        items.truncate(max_len);
        let end = start + items.len();
        self.clock += 1;
        self.pages.insert(
            page,
            CachedPage {
                items,
                used_at: self.clock,
            },
        );
        Some(start..end)
    }

    /// 再読み込み中として印を付ける。すでに読み込み済み・読み込み中なら false
    pub(super) fn mark_loading(&mut self, page: usize) -> bool {
        if self.pages.contains_key(&page) {
            return false;
        }
        self.loading.insert(page)
    }

    /// 再読み込みに失敗した・打ち切った印を外す
    pub(super) fn finish_loading(&mut self, page: usize) {
        self.loading.remove(&page);
    }

    /// 前の世代で残っていた再読み込み中の印をすべて消す
    pub(super) fn clear_loading(&mut self) {
        self.loading.clear();
    }

    /// 保持中のページから、本またはシリーズの識別子が一致する項目の位置を探す
    pub(super) fn find_index_by_key(&self, key: &ItemKey) -> Option<usize> {
        self.iter_loaded()
            .filter_map(|(index, item)| (item.key() == *key).then_some(index))
            .min()
    }

    #[cfg(test)]
    pub(super) fn cached_page_count(&self) -> usize {
        self.pages.len()
    }

    /// `range` に掛かるキャッシュ済みページの最終使用時刻を進める
    pub(super) fn touch_range(&mut self, range: Range<usize>) {
        let Some(page_range) = self.page_range(range) else {
            return;
        };
        self.clock += 1;
        let used_at = self.clock;
        for page in page_range {
            if let Some(cached) = self.pages.get_mut(&page) {
                cached.used_at = used_at;
            }
        }
    }

    /// `range` に掛かるページのうち、まだ手元に無く再読み込み中でもないページ番号を返す
    pub(super) fn missing_pages(&self, range: Range<usize>) -> Vec<usize> {
        let Some(page_range) = self.page_range(range) else {
            return Vec::new();
        };
        page_range
            .filter(|page| !self.pages.contains_key(page) && !self.loading.contains(page))
            .collect()
    }

    /// 上限を超えたページを、`keep_range` に掛かるページを除いて古い順に手放す。
    /// 1 ページ以上手放したら true
    pub(super) fn evict_outside(&mut self, keep_range: Range<usize>) -> bool {
        if self.pages.len() <= MAX_CACHED_PAGES {
            return false;
        }
        let keep_pages = self.page_range(keep_range);
        let mut removable: Vec<(u64, usize)> = self
            .pages
            .iter()
            .filter(|(page, _)| !keep_pages.as_ref().is_some_and(|keep| keep.contains(page)))
            .map(|(&page, cached)| (cached.used_at, page))
            .collect();
        if removable.is_empty() {
            return false;
        }
        removable.sort_unstable();
        let to_remove = self.pages.len().saturating_sub(MAX_CACHED_PAGES);
        let mut evicted = false;
        for (_, page) in removable.into_iter().take(to_remove) {
            self.pages.remove(&page);
            evicted = true;
        }
        if evicted && self.pages.capacity() > MAX_CACHED_PAGES * 4 {
            self.pages.shrink_to_fit();
        }
        evicted
    }

    /// `range` のうち、キャッシュに載っている `(位置, 項目)` を順に返す
    pub(super) fn range_loaded(&self, range: Range<usize>) -> impl Iterator<Item = (usize, &Item)> {
        let start = range.start.min(self.len);
        let end = range.end.min(self.len);
        (start..end).filter_map(|index| self.get(index).map(|item| (index, item)))
    }

    /// キャッシュに載っているすべての `(位置, 項目)`
    pub(super) fn iter_loaded(&self) -> impl Iterator<Item = (usize, &Item)> {
        self.pages.iter().flat_map(|(&page, cached)| {
            let base = page * PAGE_SIZE;
            cached
                .items
                .iter()
                .enumerate()
                .map(move |(offset, item)| (base + offset, item))
        })
    }

    /// キャッシュに載っているすべての `(位置, 項目)` (書き換え用)
    pub(super) fn iter_loaded_mut(&mut self) -> impl Iterator<Item = (usize, &mut Item)> {
        self.pages.iter_mut().flat_map(|(&page, cached)| {
            let base = page * PAGE_SIZE;
            cached
                .items
                .iter_mut()
                .enumerate()
                .map(move |(offset, item)| (base + offset, item))
        })
    }

    fn page_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        let start = range.start.min(self.len);
        let end = range.end.min(self.len);
        if start >= end {
            return None;
        }
        Some(start / PAGE_SIZE..(end - 1) / PAGE_SIZE + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::BookSummary;

    fn dummy_item(id: i64) -> Item {
        Item::Book(BookSummary {
            id,
            title: format!("Book {id}"),
            authors: String::new(),
            creators: Vec::new(),
            publisher: String::new(),
            series: String::new(),
            series_index: None,
            tags: Vec::new(),
            published_date: String::new(),
            has_cover: false,
            format: "epub".into(),
            reading: None,
        })
    }

    fn page_items(page: usize) -> Vec<Item> {
        let base = (page * PAGE_SIZE) as i64;
        (0..PAGE_SIZE)
            .map(|i| dummy_item(base + i as i64))
            .collect()
    }

    #[test]
    fn evicts_oldest_pages_beyond_limit_while_keeping_total_length() {
        let mut pages = ItemPages::default();
        for page in 0..(MAX_CACHED_PAGES + 4) {
            let from = pages.append_page(page_items(page));
            assert_eq!(from, page * PAGE_SIZE);
        }
        assert_eq!(pages.len(), (MAX_CACHED_PAGES + 4) * PAGE_SIZE);

        let keep_start = (MAX_CACHED_PAGES + 3) * PAGE_SIZE;
        assert!(pages.evict_outside(keep_start..keep_start + PAGE_SIZE));
        assert_eq!(pages.pages.len(), MAX_CACHED_PAGES);
        assert_eq!(pages.len(), (MAX_CACHED_PAGES + 4) * PAGE_SIZE);

        // 先頭 4 ページは追い出され、残りは保持されている
        for page in 0..4 {
            assert!(pages.get(page * PAGE_SIZE).is_none());
        }
        for page in 4..(MAX_CACHED_PAGES + 4) {
            assert_eq!(
                pages.get(page * PAGE_SIZE).map(|item| item.book().id),
                Some((page * PAGE_SIZE) as i64)
            );
        }
    }

    #[test]
    fn detects_missing_pages_and_restores_them_on_refetch() {
        let mut pages = ItemPages::default();
        for page in 0..(MAX_CACHED_PAGES + 2) {
            pages.append_page(page_items(page));
        }
        let tail = (MAX_CACHED_PAGES + 1) * PAGE_SIZE;
        assert!(pages.evict_outside(tail..tail + PAGE_SIZE));

        assert_eq!(pages.missing_pages(0..PAGE_SIZE * 2), vec![0, 1]);
        assert!(pages.mark_loading(0));
        assert_eq!(pages.missing_pages(0..PAGE_SIZE * 2), vec![1]);

        let restored = pages.insert_refetched(0, page_items(0));
        assert_eq!(restored, Some(0..PAGE_SIZE));
        assert_eq!(pages.get(42).map(|item| item.book().id), Some(42));
        assert_eq!(pages.missing_pages(0..PAGE_SIZE * 2), vec![1]);
    }

    #[test]
    fn keeps_protected_range_even_when_older() {
        let mut pages = ItemPages::default();
        for page in 0..(MAX_CACHED_PAGES + 3) {
            pages.append_page(page_items(page));
        }
        // ページ 0 を保護範囲にすると、ページ 0 は残ってページ 1..=3 が追い出される
        assert!(pages.evict_outside(0..PAGE_SIZE));
        assert!(pages.get(0).is_some());
        assert!(pages.get(PAGE_SIZE).is_none());
        assert!(pages.get(PAGE_SIZE * 2).is_none());
        assert!(pages.get(PAGE_SIZE * 3).is_none());
    }
}
