//! 一覧のカードに描く表紙の画像。
//!
//! 表紙は、カードの表紙の枠の大きさ (画面の画素) にきっちり合わせて展開して持つ
//! (crate::cover_store::card_cover)。画面はそれを拡大も縮小もせずに描くので、にじまない。
//! 持つのは見えている行とその前後の少しの行の分だけで、スクロールで離れた行の分は手放す
//! ([`CoverImages::keep_only`])。何万冊を流しても、持っている画像は画面に並ぶ分のおよそ数倍で済む。
//!
//! 表紙を作るのは表紙のスレッド (crate::cover_store の待ち行列) で、後から求めたものほど先に
//! 作る。速くスクロールして通り過ぎた行の表紙は、作る前にもう要らないと分かれば作らない
//! ([`Wanted`])。
//!
//! ウィンドウの大きさを変えて枠の大きさが変わったときは、前の大きさの画像を、新しい大きさの
//! 画像が届くまで出しておく (画面はそれを枠に合わせて描く)。表紙が一度消えてちらつかないように。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// 表紙の枠の大きさ (画面の画素)
pub type Size = (u32, u32);

/// 画面に渡す表紙の画素。RGBA (不透明) で持つ。RGB のまま渡すと、GPU に送るときに
/// OpenGL のドライバ (Mesa) が 1 画素ずつ並べ替えるので、速いスクロールで新しいカードを
/// 描くのが遅くなる
pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

/// 表紙の画素を、画面に出す画像にする
pub fn to_image(pixels: Pixels) -> Image {
    // 不透明なので、アルファを掛けた値と同じ
    Image::from_rgba8_premultiplied(pixels)
}

/// 画面がまだ欲しがっている表紙 (本の ID)。表紙のスレッドが、作る前に確かめる
#[derive(Clone, Default)]
pub struct Wanted(Arc<Mutex<HashSet<i64>>>);

impl Wanted {
    pub fn contains(&self, id: i64) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&id)
    }

    fn set(&self, ids: HashSet<i64>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = ids;
    }
}

/// 読めなかった表紙の記録の上限。壊れた表紙が多い大規模ライブラリでもメモリが際限なく増えないようにする
const MAX_FAILED_COVERS: usize = 4096;

#[derive(Default)]
pub struct CoverImages {
    /// 今の枠の大きさ
    size: Size,
    /// 持っている画像と、それを作った枠の大きさ
    images: HashMap<i64, (Image, Size)>,
    /// 表紙のスレッドに頼んで、まだ届いていないもの (頼んだときの枠の大きさ)
    pending: HashMap<i64, Size>,
    /// 読めなかった表紙。スクロールのたびに読み直さない
    failed: HashSet<i64>,
    wanted: Wanted,
}

impl CoverImages {
    pub fn size(&self) -> Size {
        self.size
    }

    pub fn wanted(&self) -> Wanted {
        self.wanted.clone()
    }

    pub fn get(&self, id: i64) -> Option<&Image> {
        self.images.get(&id).map(|(image, _)| image)
    }

    /// 枠の大きさを変える。変わったら true (見えている表紙を今の大きさで作り直す)。
    /// 持っている画像は、作り直したものが届くまで出しておく
    pub fn set_size(&mut self, size: Size) -> bool {
        let size = (size.0.max(1), size.1.max(1));
        if size == self.size {
            return false;
        }
        self.size = size;
        // 前の大きさで頼んだものは、届いても使わない。今の大きさで頼み直す
        self.pending.clear();
        true
    }

    /// 表紙が変わったかもしれないとき (スキャンの後・ライブラリを変えたとき) に、持っている
    /// ものをすべて捨てる
    pub fn clear(&mut self) {
        self.images.clear();
        self.pending.clear();
        self.failed.clear();
        self.wanted.set(HashSet::new());
    }

    /// `keep` の本の表紙だけを残し、`want` の本のうち、今の大きさで持っても頼んでもいないものを、
    /// `want` の順に返す (呼んだ側が表紙のスレッドに頼む)
    pub fn keep_only(&mut self, keep: HashSet<i64>, want: &[i64]) -> Vec<i64> {
        self.images.retain(|id, _| keep.contains(id));
        self.pending.retain(|id, _| keep.contains(id));
        if self.images.capacity() > 256
            && self.images.capacity() > self.images.len().saturating_mul(4)
        {
            self.images.shrink_to_fit();
        }
        if self.pending.capacity() > 256
            && self.pending.capacity() > self.pending.len().saturating_mul(4)
        {
            self.pending.shrink_to_fit();
        }
        let size = self.size;
        let missing: Vec<i64> = want
            .iter()
            .copied()
            .filter(|id| {
                let current = self.images.get(id).is_some_and(|(_, made)| *made == size);
                !current && !self.pending.contains_key(id) && !self.failed.contains(id)
            })
            .collect();
        for id in &missing {
            self.pending.insert(*id, size);
        }
        self.wanted.set(keep);
        missing
    }

    /// 表紙のスレッドから届いた。今の大きさで作ったもので、まだ欲しいものだけを持つ。
    /// 持ったら true (その本のカードを描き直す)
    pub fn arrived(&mut self, id: i64, size: Size, pixels: Option<Pixels>) -> bool {
        if size != self.size || self.pending.get(&id) != Some(&size) {
            return false;
        }
        self.pending.remove(&id);
        match pixels {
            Some(pixels) if self.wanted.contains(id) => {
                self.images.insert(id, (to_image(pixels), size));
                true
            }
            Some(_) => false,
            None => {
                if self.failed.len() >= MAX_FAILED_COVERS {
                    self.failed.clear();
                }
                self.failed.insert(id);
                false
            }
        }
    }
}

/// 展開した画素を、画面に渡せる形にする (表紙のスレッドで呼ぶ)
pub fn to_buffer(image: &image::RgbImage) -> Pixels {
    let mut pixels = Pixels::new(image.width(), image.height());
    for (to, from) in pixels
        .make_mut_slice()
        .iter_mut()
        .zip(image.as_raw().as_chunks::<3>().0)
    {
        let [r, g, b] = *from;
        *to = Rgba8Pixel::new(r, g, b, 255);
    }
    pixels
}

/// 展開済みの表紙を、枠 (`width`×`height`) に合わせて直接 RGBA の `Pixels` に書き出す
pub fn fit_pixels(source: &crate::covers::Source, width: u32, height: u32) -> Pixels {
    let (width, height) = (width.max(1), height.max(1));
    let mut pixels = Pixels::new(width, height);
    crate::covers::fit_rgba_into(source, width, height, pixels.make_mut_bytes());
    pixels
}

/// 表紙のバイト列を、枠 (`width`×`height`) に合わせて直接 RGBA の `Pixels` へ展開する
pub fn decode_to_fit_pixels(bytes: &[u8], width: u32, height: u32) -> Option<Pixels> {
    let (decode_width, decode_height) = crate::covers::decode_size_for_fit(width, height);
    let source = crate::covers::decode_for(bytes, decode_width, decode_height)?;
    Some(fit_pixels(&source, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels() -> Pixels {
        SharedPixelBuffer::new(2, 3)
    }

    #[test]
    fn asks_only_for_covers_it_neither_has_nor_waits_for() {
        let mut images = CoverImages::default();
        images.set_size((160, 240));
        let keep: HashSet<i64> = [1, 2, 3].into();
        assert_eq!(images.keep_only(keep.clone(), &[1, 2]), vec![1, 2]);
        // 頼んである間は、もう一度は頼まない
        assert_eq!(images.keep_only(keep.clone(), &[1, 2, 3]), vec![3]);
        assert!(images.arrived(1, images.size(), Some(pixels())));
        assert!(images.get(1).is_some());
        assert_eq!(images.keep_only(keep, &[1, 2, 3]), Vec::<i64>::new());
    }

    #[test]
    fn lets_go_of_covers_that_scrolled_away() {
        let mut images = CoverImages::default();
        images.set_size((160, 240));
        images.keep_only([1].into(), &[1]);
        assert!(images.arrived(1, images.size(), Some(pixels())));
        images.keep_only([2].into(), &[2]);
        assert!(images.get(1).is_none());
        assert!(!images.wanted().contains(1));
        // 手放した後に届いたものは持たない
        assert!(!images.arrived(1, images.size(), Some(pixels())));
    }

    #[test]
    fn keeps_showing_a_cover_until_the_resized_one_arrives() {
        let mut images = CoverImages::default();
        images.set_size((160, 240));
        let old = images.size();
        images.keep_only([1].into(), &[1]);
        assert!(images.arrived(1, old, Some(pixels())));
        assert!(images.set_size((200, 300)));
        // 前の大きさのものは出したまま、今の大きさで頼み直す
        assert!(images.get(1).is_some());
        assert_eq!(images.keep_only([1].into(), &[1]), vec![1]);
        // 前の大きさで作られたものが後から届いても使わない
        assert!(!images.arrived(1, old, Some(pixels())));
        assert!(images.arrived(1, images.size(), Some(pixels())));
    }

    #[test]
    fn does_not_ask_again_for_a_cover_it_could_not_read() {
        let mut images = CoverImages::default();
        images.set_size((160, 240));
        assert_eq!(images.keep_only([1].into(), &[1]), vec![1]);
        assert!(!images.arrived(1, images.size(), None));
        assert_eq!(images.keep_only([1].into(), &[1]), Vec::<i64>::new());
    }
}
