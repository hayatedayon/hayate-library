//! 表紙を、一覧に出す大きさまで縮めてからメモリに置いておく。
//!
//! 本のフォルダの表紙 (cover.jpg) は 1350x1920 前後の原寸画像で、1 枚 1MB 近くあることも珍しくない。
//! これをそのまま画面に渡すと、160px 幅のカードに描くたびに原寸のビットマップ
//! (1350x1920 なら展開して約 10MB) を縮小することになる。100 枚も並べば展開済みの画像だけで
//! 1GB に達し、速くスクロールすると描画が間に合わず画面が白いまま流れる。
//! そこで、返す前に [`COVER_WIDTH`] まで縮めて JPEG に焼き直す。
//!
//! 縮めた表紙は決めた大きさまでここに置き、同じ本の表紙が何度求められても、NAS を読みに
//! 行くのも縮めるのも 1 回だけにする。あふれたら、長く使われていないものから捨てる (LRU)。
//!
//! 設定で「縮小した表紙を保存する」を入れてあるときは、[`DiskCache`] にも残す。アプリを
//! 開き直しても作り直しが要らなくなり、NAS を読みに行くのは本当に 1 冊 1 回だけになる。
//!
//! 画面には、縮めた表紙を画面の枠の大きさにきっちり合わせて展開して渡す ([`decode_to_fit`])。
//!
//! 置いてあるのは、[`files::resolve_library_file`](crate::files::resolve_library_file) を
//! 通してライブラリの内側だと確かめたファイルから作ったものだけ。スキャンの後とライブラリを
//! 変えたときは、本の ID と中身の対応が変わっているので [`CoverCache::clear`] で空にする。

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Cursor, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::Thread;

use image::{DynamicImage, GrayImage, ImageBuffer, ImageReader, Limits, Pixel, RgbImage};

/// 縮めた表紙の幅。一覧のカードは 160px 前後、詳細の表紙は 180px なので、
/// 高解像度の画面でも足りるよう 2 倍強にとる
pub const COVER_WIDTH: u32 = 400;
/// 縮めた表紙の JPEG の品質
const COVER_QUALITY: u8 = 82;
/// 読み込む画像の縦横の上限。小さいファイルが展開すると巨大になる画像を弾く
const MAX_SOURCE_PIXELS: u32 = 20_000;
/// 画像を展開するときに使ってよいメモリの上限
const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;
/// 枠を埋めるために広げた中間画像の画素数の上限 (8M 画素、RGB で 24MiB)。普通の表紙は枠の数倍までで
/// 収まる。これを超えるのは極端に細長い画像だけで、枠に写る範囲だけを先に切り出してから広げる
const MAX_ENLARGED_PIXELS: u64 = 8 * 1024 * 1024;

/// ためておく表紙の合計の上限。超えたら、長く使われていないものから捨てる
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// ディスクに残した 1 枚を読み込む上限。自分で書いたものだが、壊れていても困らないように
const MAX_STORED_BYTES: u64 = 8 * 1024 * 1024;
/// 小さい (幅が足りている) 表紙を、焼き直さずにそのまま使う大きさの上限。これを超えるものは、
/// 幅が小さくても JPEG に焼き直す。縦に極端に長い画像などが、元のままで 32MiB のメモリのキャッシュと
/// ディスクへの書き込み (上の 8MiB を超えると読み戻せない) を占めないようにする
const MAX_KEPT_ORIGINAL_BYTES: usize = 2 * 1024 * 1024;
/// ディスクに残した 1 枚の頭に付ける印。作り直しの判断に使う鍵と、画像の種類
const STORED_HEADER_BYTES: usize = 9;

/// 画面にそのまま返せる形の表紙 1 枚
pub struct Cover {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

/// 読み込んだ表紙を、一覧に出す大きさまで縮める。
///
/// すでに十分小さければ、読んだものをそのまま返す (焼き直して画質を落とさない)。
/// 画像として読めないものは `None`。ここに渡ってくるのは
/// [`files::image_content_type`](crate::files::image_content_type) が通した拡張子の
/// ファイルだが、中身は `metadata.opf` と同じで誰でも置けるので、上限を決めて読む
pub fn shrink(bytes: Vec<u8>, content_type: &'static str) -> Option<Cover> {
    let source = decode_for(&bytes, COVER_WIDTH, 0)?;
    shrink_decoded(&source, bytes, content_type)
}

/// 展開した表紙 ([`decode_for`]) から、ためておく縮めた表紙 ([`COVER_WIDTH`]) を作る。
/// 画面に渡す画素を同じ展開から先に作り (src/cover_store.rs)、展開を 2 度しないため。
/// すでに十分小さければ、読んだもの (`bytes`) をそのまま使う
pub fn shrink_decoded(
    source: &Source,
    bytes: Vec<u8>,
    content_type: &'static str,
) -> Option<Cover> {
    shrink_source(source, bytes, content_type, COVER_WIDTH)
}

fn shrink_source(
    source: &Source,
    bytes: Vec<u8>,
    content_type: &'static str,
    width: u32,
) -> Option<Cover> {
    // GIF は、アニメーションでも最初のフレームだけを JPEG に焼き直す (ためておく形式にも GIF は無い)。
    // 小さいものは広げない。ただし、バイト数が大きすぎるものは焼き直す
    let small = source.width <= width;
    if small && content_type != "image/gif" && bytes.len() <= MAX_KEPT_ORIGINAL_BYTES {
        return Some(Cover {
            content_type,
            bytes,
        });
    }

    let resized;
    // 広げない画像は、グレースケールなら 1 チャンネルのまま焼き直す (RGB に直さない)
    let (raw, thumb_width, thumb_height, color) = if small {
        let color = if source.raster.channels() == 1 {
            jpeg_encoder::ColorType::Luma
        } else {
            jpeg_encoder::ColorType::Rgb
        };
        (
            source.raster.raw(),
            source.raster.width(),
            source.raster.height(),
            color,
        )
    } else {
        resized = resize_to_width(source, width);
        (
            resized.as_raw().as_slice(),
            resized.width(),
            resized.height(),
            jpeg_encoder::ColorType::Rgb,
        )
    };
    let mut encoded = Vec::new();
    jpeg_encoder::Encoder::new(&mut encoded, COVER_QUALITY)
        .encode(
            raw,
            u16::try_from(thumb_width).ok()?,
            u16::try_from(thumb_height).ok()?,
            color,
        )
        .ok()?;
    Some(Cover {
        content_type: "image/jpeg",
        bytes: encoded,
    })
}

/// 画面に描くために、画像を縦横比のまま幅 `width` 以下の画素の並び (RGB) に展開する
/// (詳細の表紙と、画面の幅までの原寸の表紙)。
///
/// JPEG は展開の途中で縮める ([`decode_jpeg`])。`width` より小さい画像は広げない
pub fn decode_to_width(bytes: &[u8], width: u32) -> Option<RgbImage> {
    decode_to_width_aligned(bytes, width, None)
}

/// [`decode_to_width`] と同じだが、計算した高さが `hint_height` と 1 画素以内の差なら
/// `hint_height` にそろえる (縮小キャッシュの仮表示から原寸版へ差し替えるときの 1px ずれを防ぐ)
pub fn decode_to_width_aligned(
    bytes: &[u8],
    width: u32,
    hint_height: Option<u32>,
) -> Option<RgbImage> {
    let width = width.max(1);
    // 縮める割合が 2 倍より小さいと、面積平均で画素がにじむ ([`decode_size_for_fit`])
    let source = decode_for(bytes, width.saturating_mul(2), 0)?;
    if source.raster.width() <= width {
        return Some(source.raster.into_rgb());
    }
    Some(resize_to_width_aligned(&source, width, hint_height))
}

/// 画像を、幅 `width`・高さ `height` の枠を埋めるのに足りる大きさで展開する (JPEG は、足りる
/// 範囲で縮めながら展開する)。`height` が 0 なら幅だけで決める。画像として読めなければ None
pub fn decode_for(bytes: &[u8], width: u32, height: u32) -> Option<Source> {
    decode_jpeg(bytes, width, height).or_else(|| decode_image(bytes))
}

/// 画面の枠 (`width`×`height`、画面の画素) にきっちり合わせて展開する。枠を埋めるように縮め、
/// はみ出した分は上下か左右の端を同じだけ切る (CSS の object-fit: cover と同じ)。
///
/// 画面は、これを拡大も縮小もせずに 1 画素ずつそのまま描く。描くときに GPU で拡大縮小すると
/// (枠が 173.3px のように端数を持つとき)、画素がにじんで表紙がぼやける
#[cfg(test)]
pub fn decode_to_fit(bytes: &[u8], width: u32, height: u32) -> Option<RgbImage> {
    let (decode_width, decode_height) = decode_size_for_fit(width, height);
    Some(fit(
        &decode_for(bytes, decode_width, decode_height)?,
        width,
        height,
    ))
}

/// 枠 (`width`×`height`) に縮めるときに、展開しておく大きさ。
///
/// 面積平均で縮めるとき、縮める割合が 2 倍より小さいと、1 画素をまたぐ平均で画素がにじむ。
/// JPEG を縮めながら展開する倍率は 1/2・1/4・1/8 なので、枠の 2 倍以上の大きさで展開して
/// から縮める (例: 400px の表紙を 174px の枠に描くとき、200px で展開すると 1.15 倍の縮小で
/// にじむ。400px のまま展開して 2.3 倍で縮める)
pub fn decode_size_for_fit(width: u32, height: u32) -> (u32, u32) {
    (width.saturating_mul(2), height.saturating_mul(2))
}

/// 枠 (`width`×`height`) を埋めるように縮める・広げるときの寸法と切り抜き位置
struct FitPlan {
    width: u32,
    height: u32,
    target_width: u32,
    target_height: u32,
    crop_x: u32,
    crop_y: u32,
}

fn fit_plan(source: &Source, width: u32, height: u32) -> FitPlan {
    let (width, height) = (width.max(1), height.max(1));
    let (full_width, full_height) = (
        f64::from(source.width.max(1)),
        f64::from(source.height.max(1)),
    );
    let scale = (f64::from(width) / full_width).max(f64::from(height) / full_height);
    let target_width = ((full_width * scale).round() as u32).max(width);
    let target_height = ((full_height * scale).round() as u32).max(height);
    FitPlan {
        width,
        height,
        target_width,
        target_height,
        crop_x: (target_width - width) / 2,
        crop_y: (target_height - height) / 2,
    }
}

/// 展開した画像を、枠 (`width`×`height`) を埋める大きさにして、はみ出した分を切る
#[cfg(test)]
pub fn fit(source: &Source, width: u32, height: u32) -> RgbImage {
    let plan = fit_plan(source, width, height);
    let image = &source.raster;
    if image.dimensions() == (plan.target_width, plan.target_height) {
        let rgb = image.to_rgb();
        if plan.width == plan.target_width && plan.height == plan.target_height {
            return rgb;
        }
        return image::imageops::crop_imm(&rgb, plan.crop_x, plan.crop_y, plan.width, plan.height)
            .to_image();
    }
    if image.width() >= plan.target_width && image.height() >= plan.target_height {
        return area_resize_cropped(
            image,
            plan.target_width,
            plan.target_height,
            plan.crop_x,
            plan.crop_y,
            plan.width,
            plan.height,
        );
    }
    // 枠より小さい画像は広げる (面積平均は縮めるためのもの)
    let (enlarged, crop_x, crop_y) = enlarge(image, &plan);
    if (crop_x, crop_y) == (0, 0) && enlarged.dimensions() == (plan.width, plan.height) {
        return enlarged;
    }
    image::imageops::crop_imm(&enlarged, crop_x, crop_y, plan.width, plan.height).to_image()
}

/// 枠より小さい画像を、枠を埋める大きさまで広げる。広げた画像と、そこから枠を切り抜く位置を返す。
///
/// 広げた大きさ (`plan.target_*`) は、画像の縦横比が極端だと枠の何百倍にもなる (幅 1 × 高さ 20,000 の
/// 画像を幅 174 の枠に合わせると 174 × 3,480,000 画素)。全体を作ってから切り抜くと数 GB・十数秒に
/// なるので、[`MAX_ENLARGED_PIXELS`] を超えるときは、枠に写る範囲を元の画像から先に切り出して、
/// 枠の大きさへ直接広げる (切り出しは画素の単位なので、枠の端は最大で 1 画素ずれる。
/// そこまで広げる画像は、もとの絵が分からないほど引き伸ばされている)
fn enlarge(image: &Raster, plan: &FitPlan) -> (RgbImage, u32, u32) {
    match image {
        Raster::Rgb(image) => enlarge_buffer(image, plan),
        Raster::Gray(image) => {
            // 広げたあとは 1 回の上限 ([`MAX_ENLARGED_PIXELS`]) か枠の大きさまでなので、RGB に直す
            let (enlarged, crop_x, crop_y) = enlarge_buffer(image, plan);
            (
                DynamicImage::ImageLuma8(enlarged).into_rgb8(),
                crop_x,
                crop_y,
            )
        }
    }
}

/// [`enlarge`] を、画素の形 (RGB・グレー) のまま行う
fn enlarge_buffer<P: Pixel<Subpixel = u8> + 'static>(
    image: &ImageBuffer<P, Vec<u8>>,
    plan: &FitPlan,
) -> (ImageBuffer<P, Vec<u8>>, u32, u32) {
    let filter = image::imageops::FilterType::CatmullRom;
    let area = u64::from(plan.target_width) * u64::from(plan.target_height);
    if area <= MAX_ENLARGED_PIXELS {
        let resized = image::imageops::resize(image, plan.target_width, plan.target_height, filter);
        return (resized, plan.crop_x, plan.crop_y);
    }
    let window = |crop: u32, length: u32, target: u32, source: u32| -> (u32, u32) {
        let (crop, end) = (u64::from(crop), u64::from(crop + length));
        let source = u64::from(source);
        let start = crop * source / u64::from(target.max(1));
        let end = (end * source)
            .div_ceil(u64::from(target.max(1)))
            .min(source);
        // 1 画素は残す
        let start = start.min(source.saturating_sub(1)) as u32;
        (start, ((end as u32).max(start + 1)) - start)
    };
    let (x, width) = window(plan.crop_x, plan.width, plan.target_width, image.width());
    let (y, height) = window(plan.crop_y, plan.height, plan.target_height, image.height());
    let part = image::imageops::crop_imm(image, x, y, width, height).to_image();
    (
        image::imageops::resize(&part, plan.width, plan.height, filter),
        0,
        0,
    )
}

/// 展開した画像を、枠 (`width`×`height`) に合わせて直接 RGBA (不透明) で `dst` に書き出す。
/// 画面へ渡す `SharedPixelBuffer<Rgba8Pixel>` へ直接書き込めるので、途中の `RgbImage` を作らない
pub fn fit_rgba_into(source: &Source, width: u32, height: u32, dst: &mut [u8]) {
    let plan = fit_plan(source, width, height);
    let expected = plan.width as usize * plan.height as usize * 4;
    assert_eq!(dst.len(), expected);
    let image = &source.raster;
    if image.dimensions() == (plan.target_width, plan.target_height) {
        copy_cropped_to_rgba(
            image,
            plan.crop_x,
            plan.crop_y,
            plan.width,
            plan.height,
            dst,
        );
        return;
    }
    if image.width() >= plan.target_width && image.height() >= plan.target_height {
        let mut cursor = 0;
        area_resize_cropped_with(
            image,
            plan.target_width,
            plan.target_height,
            plan.crop_x,
            plan.crop_y,
            plan.width,
            plan.height,
            |r, g, b| {
                dst[cursor] = r;
                dst[cursor + 1] = g;
                dst[cursor + 2] = b;
                dst[cursor + 3] = 255;
                cursor += 4;
            },
        );
        return;
    }
    let (enlarged, crop_x, crop_y) = enlarge(image, &plan);
    copy_cropped_to_rgba(&enlarged, crop_x, crop_y, plan.width, plan.height, dst);
}

/// `image` の切り抜き範囲を不透明な RGBA として `dst` へ書き出す (グレーは 3 つの値を同じにする)
fn copy_cropped_to_rgba<'a>(
    image: impl Into<View<'a>>,
    crop_x: u32,
    crop_y: u32,
    width: u32,
    height: u32,
    dst: &mut [u8],
) {
    let image = image.into();
    let channels = image.channels;
    let row_stride = image.width * channels;
    let x_start = crop_x as usize * channels;
    let x_len = width as usize * channels;
    let mut dst_pos = 0;
    for y in crop_y as usize..(crop_y + height) as usize {
        let src_row = &image.raw[y * row_stride + x_start..y * row_stride + x_start + x_len];
        if channels == 3 {
            for rgb in src_row.as_chunks::<3>().0 {
                dst[dst_pos] = rgb[0];
                dst[dst_pos + 1] = rgb[1];
                dst[dst_pos + 2] = rgb[2];
                dst[dst_pos + 3] = 255;
                dst_pos += 4;
            }
        } else {
            for &value in src_row {
                dst[dst_pos] = value;
                dst[dst_pos + 1] = value;
                dst[dst_pos + 2] = value;
                dst[dst_pos + 3] = 255;
                dst_pos += 4;
            }
        }
    }
}

/// 展開した画素。グレースケールの JPEG・PNG は 1 チャンネルのまま持つ (RGB に直すと 3 倍になり、
/// 展開したものと両方が同時にメモリに載る)。縮めるとき・枠に合わせるときに、1 画素ずつ RGB に直す
enum Raster {
    Rgb(RgbImage),
    Gray(GrayImage),
}

/// 画素の並びの見え方 (幅・高さ・1 画素のバイト数)。RGB・グレーのどちらも同じ関数で縮める
#[derive(Clone, Copy)]
struct View<'a> {
    raw: &'a [u8],
    width: usize,
    height: usize,
    channels: usize,
}

impl<'a> From<&'a RgbImage> for View<'a> {
    fn from(image: &'a RgbImage) -> Self {
        View {
            raw: image.as_raw(),
            width: image.width() as usize,
            height: image.height() as usize,
            channels: 3,
        }
    }
}

impl<'a> From<&'a GrayImage> for View<'a> {
    fn from(image: &'a GrayImage) -> Self {
        View {
            raw: image.as_raw(),
            width: image.width() as usize,
            height: image.height() as usize,
            channels: 1,
        }
    }
}

impl<'a> From<&'a Raster> for View<'a> {
    fn from(raster: &'a Raster) -> Self {
        match raster {
            Raster::Rgb(image) => image.into(),
            Raster::Gray(image) => image.into(),
        }
    }
}

impl Raster {
    fn width(&self) -> u32 {
        match self {
            Raster::Rgb(image) => image.width(),
            Raster::Gray(image) => image.width(),
        }
    }

    fn height(&self) -> u32 {
        match self {
            Raster::Rgb(image) => image.height(),
            Raster::Gray(image) => image.height(),
        }
    }

    fn dimensions(&self) -> (u32, u32) {
        (self.width(), self.height())
    }

    fn channels(&self) -> usize {
        match self {
            Raster::Rgb(_) => 3,
            Raster::Gray(_) => 1,
        }
    }

    fn raw(&self) -> &[u8] {
        match self {
            Raster::Rgb(image) => image.as_raw(),
            Raster::Gray(image) => image.as_raw(),
        }
    }

    /// RGB にして渡す (画素の数が同じ大きさの RGB を新しく作る。RGB なら作り直さない)
    fn into_rgb(self) -> RgbImage {
        match self {
            Raster::Rgb(image) => image,
            Raster::Gray(image) => DynamicImage::ImageLuma8(image).into_rgb8(),
        }
    }

    #[cfg(test)]
    fn to_rgb(&self) -> RgbImage {
        match self {
            Raster::Rgb(image) => image.clone(),
            Raster::Gray(image) => DynamicImage::ImageLuma8(image.clone()).into_rgb8(),
        }
    }
}

/// 展開した表紙。JPEG は縮めながら展開するので、`image` は元の画像より小さいことがある
pub struct Source {
    raster: Raster,
    /// 元の画像の大きさ
    width: u32,
    height: u32,
}

impl Source {
    /// 展開した画素が使っているメモリ (バイト)
    pub fn bytes(&self) -> usize {
        self.raster.raw().len()
    }
}

/// JPEG を、幅 `width` を下回らない範囲で縮めながら展開する (1/2・1/4・1/8)。
///
/// JPEG は展開の途中 (逆 DCT) で縮められる。1350x1920 の表紙を 400px に縮めるなら半分の
/// 大きさで展開すれば足り、展開したもの (原寸なら約 7.8MB) も、それを縮める手間も 4 分の 1
/// になる。image の展開 (zune-jpeg) はこれができない。
/// JPEG でないもの、RGB・グレーでないもの (CMYK など) は `None` で、[`decode_image`] に回す
fn decode_jpeg(bytes: &[u8], width: u32, height: u32) -> Option<Source> {
    decode_jpeg_within(bytes, width, height, MAX_DECODE_BYTES)
}

/// [`decode_jpeg`] を、使ってよいメモリを `budget` バイトまでにして行う
fn decode_jpeg_within(bytes: &[u8], width: u32, height: u32, budget: u64) -> Option<Source> {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.set_max_decoding_buffer_size(usize::try_from(budget).ok()?);
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    let (full_width, full_height) = (u32::from(info.width), u32::from(info.height));
    if full_width > MAX_SOURCE_PIXELS || full_height > MAX_SOURCE_PIXELS {
        return None;
    }
    // `set_max_decoding_buffer_size` が数えるのは出力のバッファだけで、プログレッシブとロスレスが
    // 展開の前に原寸ぶん確保する係数の置き場は数えない (縮めながら展開する指定でも原寸ぶん要る)。
    // 辺の上限だけでは通ってしまうので、先に自分で数えて断る。断ったものは、確保に上限が効く
    // [`decode_image`] に回る
    if !matches!(
        info.coding_process,
        jpeg_decoder::CodingProcess::DctSequential
    ) && wide_decode_bytes(full_width, full_height, info.pixel_format) > budget
    {
        return None;
    }
    // 高さ `height` の枠も埋められる幅にする (丸めで 1 画素足りなくならないよう、1 足す)
    let for_height = if height == 0 {
        0
    } else {
        (u64::from(height) * u64::from(full_width)).div_ceil(u64::from(full_height.max(1))) + 1
    };
    let wanted = u64::from(width).max(for_height);
    // 縦は求めない (u16::MAX には届かない) ので、幅が `wanted` 以上になる一番小さい倍率になる
    let requested = u16::try_from(wanted).unwrap_or(u16::MAX);
    let (out_width, out_height) = decoder.scale(requested, u16::MAX).ok()?;
    let pixels = decoder.decode().ok()?;
    let (out_width, out_height) = (u32::from(out_width), u32::from(out_height));
    // グレースケールは 1 チャンネルのまま持つ (RGB に直すと、展開した分と合わせて 4 倍になる)
    let raster = match decoder.info()?.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            Raster::Rgb(RgbImage::from_raw(out_width, out_height, pixels)?)
        }
        jpeg_decoder::PixelFormat::L8 => {
            Raster::Gray(GrayImage::from_raw(out_width, out_height, pixels)?)
        }
        _ => return None,
    };
    Some(Source {
        raster,
        width: full_width,
        height: full_height,
    })
}

/// プログレッシブとロスレスの JPEG が、展開の前に確保する係数の置き場の大きさ (バイト)。
/// 成分ごとに、16 画素に切り上げた幅×高さの 16 ビット。成分の数は、画素の形式の 1 画素のバイト数で
/// 多めに見積もる
fn wide_decode_bytes(width: u32, height: u32, format: jpeg_decoder::PixelFormat) -> u64 {
    let round_up = |value: u32| u64::from(value).div_ceil(16) * 16;
    round_up(width) * round_up(height) * 2 * format.pixel_bytes() as u64
}

/// JPEG 以外 (と [`decode_jpeg`] が扱わない JPEG) を、原寸で展開する
fn decode_image(bytes: &[u8]) -> Option<Source> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_PIXELS);
    limits.max_image_height = Some(MAX_SOURCE_PIXELS);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);

    // 8 ビットのグレースケールは 1 チャンネルのまま持つ
    let raster = match reader.decode().ok()? {
        DynamicImage::ImageLuma8(image) => Raster::Gray(image),
        other => Raster::Rgb(other.into_rgb8()),
    };
    Some(Source {
        width: raster.width(),
        height: raster.height(),
        raster,
    })
}

/// 幅 `width` まで、縦横比を保って縮める。
///
/// 1350x1920 の表紙を image の Triangle で縮めると 40ms 近くかかり、展開 (25ms 前後) より
/// 重かった。縮めるだけなので、出力の 1 画素が覆う入力の画素を、覆う割合で平均する
/// (面積平均。OpenCV の INTER_AREA と同じ考え方) ことにして、数 ms に収める。平均を
/// とるので、間引いたときのようなちらつき (エイリアス) は出ない
fn resize_to_width(source: &Source, width: u32) -> RgbImage {
    resize_to_width_aligned(source, width, None)
}

fn resize_to_width_aligned(source: &Source, width: u32, hint_height: Option<u32>) -> RgbImage {
    // 縦は元の画像の縦横比で決める (縮めて展開した大きさは切り上げで端数がずれる)。
    // 丸めで幅が 1px 足りなくならないよう、縦をここで出す
    let source_width = u64::from(source.width.max(1));
    let calculated = ((u64::from(source.height) * u64::from(width) + source_width / 2)
        / source_width)
        .max(1) as u32;
    let height = match hint_height {
        Some(hint)
            if hint > 0 && hint.abs_diff(calculated) <= 1 && hint <= source.raster.height() =>
        {
            hint
        }
        _ => calculated,
    };
    area_resize(&source.raster, width, height)
}

/// `image` を `width` x `height` に、面積平均で縮める (大きくはしない前提)。
///
/// 先に縦に縮める。行どうしを足すのは連続したメモリの足し算なので、コンパイラがまとめて
/// 計算する命令 (SIMD) にでき、画素の多いうちに済ませると速い。横は縮めた後の少ない行で
/// 行う。途中は小数で持つ
fn area_resize<'a>(image: impl Into<View<'a>>, width: u32, height: u32) -> RgbImage {
    area_resize_cropped(image, width, height, 0, 0, width, height)
}

/// `image` を `target_width` x `target_height` に面積平均で縮めたうち、
/// `(crop_x, crop_y)` から `width` x `height` の範囲だけを直接作る。
/// 切り落とす端の画素を計算せず、切り抜き用の 2 つ目の画像も確保しない。
/// 元がグレーでも、出すのは RGB (縮めたあとの小さい画像なので)
fn area_resize_cropped<'a>(
    image: impl Into<View<'a>>,
    target_width: u32,
    target_height: u32,
    crop_x: u32,
    crop_y: u32,
    width: u32,
    height: u32,
) -> RgbImage {
    let mut out = Vec::with_capacity(width as usize * height as usize * 3);
    area_resize_cropped_with(
        image,
        target_width,
        target_height,
        crop_x,
        crop_y,
        width,
        height,
        |r, g, b| {
            out.push(r);
            out.push(g);
            out.push(b);
        },
    );
    RgbImage::from_raw(width, height, out).unwrap_or_else(|| RgbImage::new(width, height))
}

/// [`area_resize_cropped`] の本体。計算した RGB 画素を 1 画素ずつ `emit` へ渡す。
/// 元の画素が 1 チャンネル (グレー) か 3 チャンネル (RGB) かで、計算の型を分ける
#[allow(clippy::too_many_arguments)]
fn area_resize_cropped_with<'a>(
    image: impl Into<View<'a>>,
    target_width: u32,
    target_height: u32,
    crop_x: u32,
    crop_y: u32,
    width: u32,
    height: u32,
    emit: impl FnMut(u8, u8, u8),
) {
    let image = image.into();
    if image.channels == 1 {
        area_resize_channels::<1>(
            image,
            target_width,
            target_height,
            crop_x,
            crop_y,
            width,
            height,
            emit,
        );
    } else {
        area_resize_channels::<3>(
            image,
            target_width,
            target_height,
            crop_x,
            crop_y,
            width,
            height,
            emit,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn area_resize_channels<const C: usize>(
    image: View<'_>,
    target_width: u32,
    target_height: u32,
    crop_x: u32,
    crop_y: u32,
    width: u32,
    height: u32,
    mut emit: impl FnMut(u8, u8, u8),
) {
    debug_assert_eq!(image.channels, C);
    let (source_width, source_height) = (image.width, image.height);
    let (target_width, target_height) = (target_width as usize, target_height as usize);
    let (crop_x, crop_y) = (crop_x as usize, crop_y as usize);
    let (width, height) = (width as usize, height as usize);
    let down = area_taps_range(source_height, target_height, crop_y..crop_y + height);
    let across = area_taps_range(source_width, target_width, crop_x..crop_x + width);
    let raw = image.raw;
    let row_len = source_width * C;
    // 横方向で実際に参照する入力列の範囲だけを縦に足す
    let (min_x, max_x) = match (across.taps.first(), across.taps.last()) {
        (Some(&(first, _)), Some(&(last, _))) => (first, last + 1),
        _ => (0, 0),
    };
    let byte_start = min_x * C;
    let byte_end = max_x * C;
    let mut shortened = vec![0f32; byte_end - byte_start];

    for row_idx in 0..down.len() {
        shortened.fill(0.0);
        for &(y, weight) in down.get(row_idx) {
            let row = &raw[y * row_len + byte_start..y * row_len + byte_end];
            for (sum, &value) in shortened.iter_mut().zip(row) {
                *sum += weight * f32::from(value);
            }
        }
        for col_idx in 0..across.len() {
            let mut pixel = [0f32; C];
            for &(x, weight) in across.get(col_idx) {
                let offset = (x - min_x) * C;
                let from = &shortened[offset..offset + C];
                for (sum, &value) in pixel.iter_mut().zip(from) {
                    *sum += weight * value;
                }
            }
            // 値は 0 以上なので、0.5 を足して切り捨てれば四捨五入になる (浮動小数から整数への `as` は
            // 0〜255 に収める)。round() は x86-64 の既定の命令では関数呼び出しになり、画素ごとには重い
            if C == 1 {
                let gray = (pixel[0] + 0.5) as u8;
                emit(gray, gray, gray);
            } else {
                emit(
                    (pixel[0] + 0.5) as u8,
                    (pixel[1] + 0.5) as u8,
                    (pixel[2] + 0.5) as u8,
                );
            }
        }
    }
}

/// 面積平均の重みの表を平坦な配列 2 つで持つ (出力の 1 画素ごとに `Vec` を確保しない)
struct AreaTaps {
    taps: Vec<(usize, f32)>,
    ranges: Vec<(usize, usize)>,
}

impl AreaTaps {
    fn len(&self) -> usize {
        self.ranges.len()
    }

    fn get(&self, index: usize) -> &[(usize, f32)] {
        let (start, end) = self.ranges[index];
        &self.taps[start..end]
    }
}

/// 長さ `from` の並びを `to` に縮めるとき、出力の `out_range` の 1 つずつが覆う入力の位置と、
/// その覆う割合 (出力 1 つにつき合計 1)
fn area_taps_range(from: usize, to: usize, out_range: Range<usize>) -> AreaTaps {
    let scale = from as f64 / to.max(1) as f64;
    let count = out_range.end.saturating_sub(out_range.start);
    let mut taps = Vec::with_capacity(count * (from / to.max(1) + 2));
    let mut ranges = Vec::with_capacity(count);
    for out in out_range {
        let tap_start = taps.len();
        let start = out as f64 * scale;
        let end = (start + scale).min(from as f64);
        for at in start.floor() as usize..(end.ceil() as usize).min(from) {
            let covered = end.min(at as f64 + 1.0) - start.max(at as f64);
            if covered > 0.0 {
                taps.push((at, (covered / scale) as f32));
            }
        }
        ranges.push((tap_start, taps.len()));
    }
    AreaTaps { taps, ranges }
}

/// 長さ `from` の並びを `to` に縮めるときの重み (全出力分)
#[cfg(test)]
fn area_taps(from: usize, to: usize) -> AreaTaps {
    area_taps_range(from, to, 0..to)
}

/// 同時に行う数と、展開後の大きさの合計を、決めた上限までに抑える。
///
/// 一覧は画面の手前の表紙までまとめて求めるので、表紙の要求は一度に何十も届く。そのまま
/// 全部を並べて読んで展開すると、原寸の画像を展開したもの (1 枚 5MB ほど) が要求の数だけ
/// 同時にメモリに載る。CPU の数より多く並べても速くはならないので、ここで待たせる。
///
/// 数だけでは、大きな画像ばかりのときに山が高くなる (8000x8000 の PNG は 1 枚で 192MB。数が
/// CPU の数なら、その何倍にもなる)。そこで入るときに、展開後の大きさの見積もり
/// ([`decode_cost`]) を申告させ、いま入っているものの合計と足して上限を超えるなら待たせる。
/// 上限より大きい 1 枚は、ほかに入っているものが無いときに限って、単独で通す
/// (表紙が永久に出ないことを防ぐ)。
///
/// 待っているものがいるときに、後から来たものが空いた席に先に着けるのは、そのものが入っても
/// 待っている先頭が (大きさの合計の上限で) 入れなくならないときだけ。大きい 1 枚が、小さいものに
/// 追い越され続けて、入れる機会 (何も入っていない時) を失わないため。先頭が入れるなら、空いた
/// 席に先に着いたものが入る (出る側が席を決めて起こすと、起きるまで席が空いたままになり、
/// 展開が遅れる)。待つものは来た順に並び、先頭だけを起こす (全員を起こすと、スレッドの数だけ
/// CPU が展開から奪われる)。
///
/// 先頭が入れるかを見ずに空いた席に着けると、大きい画像が並ぶときに、後から来た後回しの
/// 仕事が、待っている画面に描く表紙の仕事より先に入り続け、画面の表紙が出るのが遅れる
/// (8000x8000 の PNG の 100 冊で、全部が出るまでが 13 秒から 22 秒になった)
pub struct Gate {
    state: Mutex<GateState>,
    /// 同時に入れる数
    limit: usize,
    /// 入っているものの展開後の大きさの合計の上限
    budget: u64,
}

struct GateState {
    /// 入っている数
    active: usize,
    /// 入っているものの見積もりの合計
    used: u64,
    /// 入れずに待っているもの。来た順
    waiting: VecDeque<Arc<Waiter>>,
}

/// [`Gate`] の前で待っているもの
struct Waiter {
    /// 申告した見積もり
    cost: u64,
    thread: Thread,
}

impl Gate {
    pub fn new(limit: usize, budget: u64) -> Self {
        Self {
            state: Mutex::new(GateState {
                active: 0,
                used: 0,
                waiting: VecDeque::new(),
            }),
            limit: limit.max(1),
            budget,
        }
    }

    /// 空きができるまで待って入る。`cost` は展開後の大きさの見積もり (バイト)。
    /// 返したものを手放すと出る
    pub fn enter(&self, cost: u64) -> GatePass<'_> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if self.fits(&state, cost) && !self.holds_up_front(&state, cost) {
            state.admit(cost);
            return GatePass { gate: self, cost };
        }
        let me = Arc::new(Waiter {
            cost,
            thread: std::thread::current(),
        });
        state.waiting.push_back(Arc::clone(&me));
        loop {
            // 入るのは先頭だけ。席を取られていたり、起こされただけなら、眠り直す
            let is_front = state
                .waiting
                .front()
                .is_some_and(|front| Arc::ptr_eq(front, &me));
            if is_front && self.fits(&state, cost) {
                state.waiting.pop_front();
                state.admit(cost);
                // 次の先頭も入れるなら起こす
                self.wake_front(&state);
                return GatePass { gate: self, cost };
            }
            drop(state);
            std::thread::park();
            state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// 数が上限に達していなくて、大きさの合計も上限に収まる (何も入っていなければ、
    /// 上限より大きくても入る)
    fn fits(&self, state: &GateState, cost: u64) -> bool {
        state.active < self.limit && self.fits_budget(state, cost)
    }

    fn fits_budget(&self, state: &GateState, cost: u64) -> bool {
        state.active == 0 || state.used.saturating_add(cost) <= self.budget
    }

    /// いま入ると、待っている先頭が、大きさの合計の上限で入れなくなる (もう入れずに待って
    /// いるときを含む)
    fn holds_up_front(&self, state: &GateState, cost: u64) -> bool {
        state.waiting.front().is_some_and(|front| {
            state.used.saturating_add(cost).saturating_add(front.cost) > self.budget
        })
    }

    /// 先頭が入れるなら起こす
    fn wake_front(&self, state: &GateState) {
        if let Some(front) = state.waiting.front() {
            if self.fits(state, front.cost) {
                front.thread.unpark();
            }
        }
    }
}

impl GateState {
    fn admit(&mut self, cost: u64) {
        self.active += 1;
        self.used = self.used.saturating_add(cost);
    }
}

/// [`Gate`] に入っている間持つもの
pub struct GatePass<'a> {
    gate: &'a Gate,
    cost: u64,
}

impl Drop for GatePass<'_> {
    fn drop(&mut self) {
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.active -= 1;
        state.used = state.used.saturating_sub(self.cost);
        self.gate.wake_front(&state);
    }
}

/// 画像を展開するときに使うメモリの見積もり (バイト)。ヘッダから縦横だけを読み、1 画素 4 バイト
/// (RGBA) として掛ける。読めない画像は `u64::MAX` で、[`Gate`] は単独でしか通さない。
///
/// 上から見積もる。JPEG は縮めながら展開する ([`decode_jpeg`]) ので実際はもっと小さく、PNG
/// は RGB なら 4 分の 3 で済むが、RGBA の PNG は RGB に直すあいだ両方を持つので、これより
/// 大きくなりうる。正確な値でなくてよい。合計に上限を設けて、巨大な画像が並ぶ山を抑えるための
/// 目安にする
pub fn decode_cost(bytes: &[u8]) -> u64 {
    quick_dimensions(bytes)
        .or_else(|| {
            ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .ok()
                .and_then(|reader| reader.into_dimensions().ok())
        })
        .map_or(u64::MAX, |(width, height)| {
            u64::from(width)
                .saturating_mul(u64::from(height))
                .saturating_mul(4)
        })
}

/// PNG と JPEG の縦横を、ヘッダのバイト列から直接読む。表紙 1 枚ごとに何度も呼ぶので、
/// 画像の読み出し器を作らずに済ませる (作る分の時間が、表紙の数だけ積もる)。ほかの形式や、
/// 読めないものは `None` で、呼んだ側が読み出し器に任せる
fn quick_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    let be32 = |from: usize| -> Option<u32> {
        Some(u32::from_be_bytes(
            bytes.get(from..from + 4)?.try_into().ok()?,
        ))
    };
    let be16 = |from: usize| -> Option<u32> {
        Some(u32::from(u16::from_be_bytes(
            bytes.get(from..from + 2)?.try_into().ok()?,
        )))
    };
    let (width, height) = if bytes.starts_with(PNG_SIGNATURE) {
        // 署名 (8) の次が IHDR の塊: 長さ (4)、名前 (4)、幅 (4)、高さ (4)
        if bytes.get(12..16)? != b"IHDR" {
            return None;
        }
        (be32(16)?, be32(20)?)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        // マーカーを読み進めて、フレームの印 (SOF) の高さ・幅に着く
        let mut at = 2;
        loop {
            if *bytes.get(at)? != 0xFF {
                return None;
            }
            match *bytes.get(at + 1)? {
                // 詰め物と、長さの無いマーカー
                0xFF => at += 1,
                0x01 | 0xD0..=0xD7 => at += 2,
                // 表紙の本体 (走査) や終わりまで来たのに、フレームが無い
                0xD9 | 0xDA => return None,
                // フレームの印 (DHT・JPG・DAC は除く)
                marker @ 0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                    break (be16(at + 7)?, be16(at + 5)?);
                }
                _ => at += 2 + usize::try_from(be16(at + 2)?).ok()?,
            }
        }
    } else {
        return None;
    };
    // 0 は読み出し器に任せる (JPEG の高さを後で決める形式など)
    (width > 0 && height > 0).then_some((width, height))
}

struct Entry {
    cover: Arc<Cover>,
    /// 最後に使った順番。小さいほど古い
    used_at: u64,
}

/// 表紙のキャッシュ。ロックが壊れているときは、ためずに素通しする
pub struct CoverCache {
    inner: Mutex<Inner>,
    max_bytes: usize,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<i64, Entry>,
    /// 長く使われていないものから取り出す最小ヒープ ((used_at, id))。
    /// 使い直して古くなった項目はそのまま残し、追い出し時に `entries[id].used_at` と照らして捨てる
    lru: BinaryHeap<Reverse<(u64, i64)>>,
    bytes: usize,
    /// 使った順番を付けるための番号
    clock: u64,
}

impl Default for CoverCache {
    fn default() -> Self {
        Self::with_capacity(MAX_CACHE_BYTES)
    }
}

impl CoverCache {
    pub fn with_capacity(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            max_bytes,
        }
    }

    /// ためてあれば返す。返した表紙は「今使った」ことにする
    pub fn get(&self, id: i64) -> Option<Arc<Cover>> {
        let mut inner = self.inner.lock().ok()?;
        inner.clock += 1;
        let clock = inner.clock;
        let cover = {
            let entry = inner.entries.get_mut(&id)?;
            entry.used_at = clock;
            Arc::clone(&entry.cover)
        };
        inner.lru.push(Reverse((clock, id)));
        inner.compact_lru_if_needed();
        Some(cover)
    }

    /// 読んだ表紙をためる。上限を超えるぶんは古いものから捨てる
    pub fn insert(&self, id: i64, cover: Arc<Cover>) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        // 1 枚で上限を超える表紙は、ためると他をすべて追い出してしまうので置かない
        if cover.bytes.len() > self.max_bytes {
            return;
        }
        inner.clock += 1;
        let used_at = inner.clock;
        let size = cover.bytes.len();
        if let Some(old) = inner.entries.insert(id, Entry { cover, used_at }) {
            inner.bytes -= old.cover.bytes.len();
        }
        inner.bytes += size;
        inner.lru.push(Reverse((used_at, id)));
        inner.evict_until(self.max_bytes);
        inner.compact_lru_if_needed();
    }

    /// 中身を空にする。ライブラリを変えたときとスキャンの後に呼ぶ
    pub fn clear(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.entries.clear();
            inner.lru.clear();
            inner.bytes = 0;
        }
    }
}

impl Inner {
    /// 合計が上限に収まるまで、長く使われていないものから捨てる
    fn evict_until(&mut self, max_bytes: usize) {
        while self.bytes > max_bytes {
            let Some(Reverse((used_at, id))) = self.lru.pop() else {
                break;
            };
            let is_current = self
                .entries
                .get(&id)
                .is_some_and(|entry| entry.used_at == used_at);
            if !is_current {
                continue;
            }
            if let Some(entry) = self.entries.remove(&id) {
                self.bytes -= entry.cover.bytes.len();
            }
        }
    }

    /// 古い項目がたまってヒープが膨らみすぎたら、いま残っている分だけで作り直す
    fn compact_lru_if_needed(&mut self) {
        let limit = self.entries.len().saturating_mul(4).max(64);
        if self.lru.len() > limit {
            self.lru = self
                .entries
                .iter()
                .map(|(&id, entry)| Reverse((entry.used_at, id)))
                .collect();
        }
    }
}

// --------------------------------------------------
// ディスクに残す
// --------------------------------------------------
//
// 1 冊につき 1 ファイル (<ID>.thumb)。頭に、作り直しが要るかを判断する鍵と、画像の種類を
// 置いてある。鍵には表紙ファイルの印 (cover_stamp。本のファイルの中の表紙は epub_mtime) を使う:
// 差分スキャンが「変わっていない」と判断するのと同じ値なので、表紙が差し替われば鍵がずれて
// 自然に作り直される。
//
// 鍵をファイルの中に持たせているのは、NAS を読まずに判断するため。表紙のファイルを
// 確かめに行くと、ディスクに残した意味が無くなる。
//
// ここに置くのはライブラリの内側だと確認済みのファイルから作ったものだけで、置き場所は
// アプリのデータディレクトリ (本人だけが読める) の中。読むときも、この形に合わない
// ファイルは黙って捨てて作り直す。

/// 画像の種類。ファイルに入れる番号は変えない (変えると読めなくなる)
const STORED_TYPES: &[(u8, &str)] = &[(1, "image/jpeg"), (2, "image/png"), (3, "image/webp")];

fn stored_tag(content_type: &str) -> Option<u8> {
    STORED_TYPES
        .iter()
        .find(|(_, name)| *name == content_type)
        .map(|(tag, _)| *tag)
}

fn stored_type(tag: u8) -> Option<&'static str> {
    STORED_TYPES
        .iter()
        .find(|(value, _)| *value == tag)
        .map(|(_, name)| *name)
}

/// 縮小した表紙の置き場所。設定をオフにしてあるときは何もしない。
/// ライブラリごとに 1 つ (crate::OpenLibrary)。ライブラリを切り替えても前の置き場所はそのまま残すので、
/// 戻ってきたときに縮小し直さずに済む
pub struct DiskCache {
    dir: PathBuf,
    enabled: AtomicBool,
}

impl DiskCache {
    pub fn new(dir: PathBuf, enabled: bool) -> Self {
        Self {
            dir,
            enabled: AtomicBool::new(enabled),
        }
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// 設定を変える。オフにしたときは、残してあるものを消す
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if !enabled {
            self.clear();
        }
    }

    fn file(&self, id: i64) -> PathBuf {
        self.dir.join(format!("{id}.thumb"))
    }

    /// 残してあるものを返す。鍵が合わない (本が更新された) ときは None
    pub fn get(&self, id: i64, key: i64) -> Option<Cover> {
        if !self.enabled() {
            return None;
        }
        let file = self.file(id);
        let meta = fs::symlink_metadata(&file).ok()?;
        let len = meta.len();
        if !meta.file_type().is_file() || len > MAX_STORED_BYTES || len < STORED_HEADER_BYTES as u64
        {
            return None;
        }
        let mut handle = fs::File::open(&file).ok()?;
        // 先頭の印だけを先に読んで照合する。鍵が合わなければ画像本体は読まず、
        // 合ったときも drain で画像全体を前に詰め直さずに済む
        let mut header = [0u8; STORED_HEADER_BYTES];
        handle.read_exact(&mut header).ok()?;
        if i64::from_le_bytes(header[..8].try_into().ok()?) != key {
            return None;
        }
        let content_type = stored_type(header[8])?;
        let limit = MAX_STORED_BYTES - STORED_HEADER_BYTES as u64;
        let expected = usize::try_from(len - STORED_HEADER_BYTES as u64).unwrap_or(0);
        let mut bytes = Vec::with_capacity(expected);
        handle.take(limit + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > limit {
            return None;
        }
        Some(Cover {
            content_type,
            bytes,
        })
    }

    /// 縮小した表紙を残す。書けなくても表示には困らないので、失敗は黙って諦める
    pub fn put(&self, id: i64, key: i64, cover: &Cover) {
        if !self.enabled() {
            return;
        }
        let Some(tag) = stored_tag(cover.content_type) else {
            return;
        };
        let mut header = [0u8; STORED_HEADER_BYTES];
        header[..8].copy_from_slice(&key.to_le_bytes());
        header[8] = tag;
        let _ = self.write_atomically(id, &header, &cover.bytes);
    }

    /// 書きかけのファイルを読まないよう、一時ファイルに書いてから置き換える
    fn write_atomically(
        &self,
        id: i64,
        header: &[u8; STORED_HEADER_BYTES],
        body: &[u8],
    ) -> std::io::Result<()> {
        crate::private_file::ensure_private_dir(&self.dir)?;
        let tmp = self.dir.join(format!(".{id}.{}.tmp", std::process::id()));
        let result = (|| {
            let mut options = fs::OpenOptions::new();
            // create_new: 既存のファイルやシンボリックリンクを経由して書き込まない
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut handle = options.open(&tmp)?;
            handle.write_all(header)?;
            handle.write_all(body)?;
            fs::rename(&tmp, self.file(id))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// キャッシュから消えた本の分を捨てる。スキャンの後に呼ぶ
    pub fn retain(&self, ids: &HashSet<i64>) {
        if !self.enabled() {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_cache_file(&path) {
                continue;
            }
            // <ID>.thumb 以外 (書きかけの一時ファイルなど) は、残しておく意味が無い
            let keep = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<i64>().ok())
                .is_some_and(|id| ids.contains(&id));
            if !keep {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// 残してあるものをすべて消す。ライブラリを変えたときと、設定をオフにしたときに呼ぶ
    pub fn clear(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            if is_cache_file(&entry.path()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// 自分で作ったファイルだけを消す。利用者が置いたものには触らない
fn is_cache_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext == "thumb" || ext == "tmp")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 与えた大きさの JPEG を作る
    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        use image::codecs::jpeg::JpegEncoder;
        let image = image::DynamicImage::new_rgb8(width, height);
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, COVER_QUALITY)
            .encode_image(&image.to_rgb8())
            .unwrap();
        bytes
    }

    /// 色の違う `colors` の枠を並べた GIF (2 枠以上ならアニメーション)
    fn gif(width: u32, height: u32, colors: &[[u8; 3]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            for [r, g, b] in colors {
                let frame =
                    image::RgbaImage::from_pixel(width, height, image::Rgba([*r, *g, *b, 255]));
                encoder.encode_frame(image::Frame::new(frame)).unwrap();
            }
        }
        bytes
    }

    #[test]
    fn a_gif_cover_becomes_a_jpeg_even_when_small() {
        for (width, height) in [(100, 150), (900, 1200)] {
            let shrunk = shrink(gif(width, height, &[[200, 30, 30]]), "image/gif").unwrap();
            assert_eq!(shrunk.content_type, "image/jpeg");
            let decoded = image::load_from_memory(&shrunk.bytes).unwrap();
            assert_eq!(decoded.width(), width.min(COVER_WIDTH));
        }
    }

    #[test]
    fn an_animated_gif_cover_uses_the_first_frame() {
        let bytes = gif(60, 80, &[[220, 20, 20], [20, 20, 220]]);
        let source = decode_for(&bytes, COVER_WIDTH, 0).unwrap();
        let pixel = source.raster.to_rgb().get_pixel(30, 40).0;
        assert!(
            pixel[0] > 150 && pixel[2] < 100,
            "最初の枠 (赤) のはず: {pixel:?}"
        );
        let shrunk = shrink(bytes, "image/gif").unwrap();
        assert_eq!(shrunk.content_type, "image/jpeg");
    }

    #[test]
    fn a_broken_gif_is_not_a_cover_and_does_not_panic() {
        let good = gif(60, 80, &[[0, 0, 0]]);
        assert!(shrink(b"GIF89a".to_vec(), "image/gif").is_none());
        assert!(shrink(good[..good.len() / 2].to_vec(), "image/gif").is_none());
        let mut garbled = good.clone();
        for byte in garbled.iter_mut().skip(13) {
            *byte = 0xff;
        }
        let _ = shrink(garbled, "image/gif");
    }

    #[test]
    fn gate_lets_in_only_up_to_its_limit_at_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let gate = Gate::new(2, u64::MAX);
        let inside = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let _pass = gate.enter(1);
                    let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    inside.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert!((1..=2).contains(&most.load(Ordering::SeqCst)));
        // 出た後はまた入れる
        drop(gate.enter(1));
    }

    #[test]
    fn gate_holds_back_what_does_not_fit_in_its_byte_budget() {
        use std::sync::atomic::{AtomicU64, Ordering};

        // 数は足りる (8) が、大きさの合計は 100 まで。40 の仕事は同時に 2 つしか入れない
        let gate = Gate::new(8, 100);
        let inside = AtomicU64::new(0);
        let most = AtomicU64::new(0);
        let finished = AtomicU64::new(0);
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    let _pass = gate.enter(40);
                    let now = inside.fetch_add(40, Ordering::SeqCst) + 40;
                    most.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    inside.fetch_sub(40, Ordering::SeqCst);
                    finished.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        assert!(most.load(Ordering::SeqCst) <= 100);
        // 待たされたものも、空いたら流れて全部が終わる
        assert_eq!(finished.load(Ordering::SeqCst), 6);
    }

    #[test]
    fn gate_lets_a_cover_over_its_budget_through_only_when_nothing_else_is_in() {
        use std::sync::mpsc;
        use std::time::Duration;

        let gate = Gate::new(4, 100);
        std::thread::scope(|scope| {
            // 何も入っていなければ、上限より大きくても入る。入っている間は、小さいものも待つ
            let big = gate.enter(500);
            let (entered, arrived) = mpsc::channel();
            let gate = &gate;
            scope.spawn(move || {
                let _pass = gate.enter(10);
                entered.send(()).unwrap();
            });
            assert!(arrived.recv_timeout(Duration::from_millis(200)).is_err());
            drop(big);
            arrived
                .recv_timeout(Duration::from_secs(10))
                .expect("a small cover waited forever behind a big one");

            // 小さいものが入っている間は、大きいものは待つ。出たら入る
            let small = gate.enter(10);
            let (entered, arrived) = mpsc::channel();
            scope.spawn(move || {
                let _pass = gate.enter(500);
                entered.send(()).unwrap();
            });
            assert!(arrived.recv_timeout(Duration::from_millis(200)).is_err());
            drop(small);
            arrived
                .recv_timeout(Duration::from_secs(10))
                .expect("a cover over the budget never got in");
        });
    }

    #[test]
    fn gate_does_not_let_small_covers_overtake_a_waiting_big_one() {
        use std::sync::mpsc;
        use std::time::Duration;

        let gate = Gate::new(4, 100);
        let first = gate.enter(10);
        let (events, seen) = mpsc::channel();
        let (leave, leaving) = mpsc::channel::<()>();
        // 待つ列に並ぶまで待つ
        let queued = |count: usize| {
            while gate.state.lock().unwrap().waiting.len() < count {
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        std::thread::scope(|scope| {
            let gate = &gate;
            let big_events = events.clone();
            scope.spawn(move || {
                let _pass = gate.enter(500);
                big_events.send("big").unwrap();
                let _ = leaving.recv();
            });
            queued(1);
            scope.spawn(move || {
                let _pass = gate.enter(10);
                events.send("small").unwrap();
            });
            queued(2);
            // あとから来た小さいものは、入れる空きがあっても、待っている大きいものを追い越さない
            assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
            drop(first);
            assert_eq!(seen.recv_timeout(Duration::from_secs(10)).unwrap(), "big");
            assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
            leave.send(()).unwrap();
            assert_eq!(seen.recv_timeout(Duration::from_secs(10)).unwrap(), "small");
        });
    }

    #[test]
    fn gate_does_not_seat_a_newcomer_that_would_keep_the_waiting_front_out() {
        // 入れずに待っている先頭 (80) は、いまは入れる (何も入っていない) が、30 が先に入ると
        // 合計が上限 (100) を超えて入れなくなる。10 なら先頭も入れる
        let gate = Gate::new(4, 100);
        let mut state = gate.state.lock().unwrap();
        state.waiting.push_back(Arc::new(Waiter {
            cost: 80,
            thread: std::thread::current(),
        }));
        assert!(gate.holds_up_front(&state, 30));
        assert!(!gate.holds_up_front(&state, 10));
        // 待っているものがいなければ、誰も止めない
        state.waiting.clear();
        assert!(!gate.holds_up_front(&state, 500));
    }

    #[test]
    fn gate_keeps_to_its_limits_and_lets_everyone_through_under_a_mixed_load() {
        use std::sync::mpsc;
        use std::time::Duration;

        // 数は 4、合計は 100。5・30・150 (上限より大きい) を取り混ぜて、16 本が 40 回ずつ入る
        let gate = Gate::new(4, 100);
        let inside = Mutex::new((0usize, 0u64));
        let (done, finished) = mpsc::channel();
        std::thread::scope(|scope| {
            for thread in 0..16usize {
                let (gate, inside, done) = (&gate, &inside, done.clone());
                scope.spawn(move || {
                    for round in 0..40usize {
                        let cost = [5, 30, 150][(thread + round) % 3];
                        let pass = gate.enter(cost);
                        {
                            let mut inside = inside.lock().unwrap();
                            inside.0 += 1;
                            inside.1 += cost;
                            assert!(inside.0 <= 4, "数の上限を超えた");
                            assert!(inside.1 <= 100 || inside.0 == 1, "合計の上限を超えた");
                        }
                        std::thread::yield_now();
                        {
                            let mut inside = inside.lock().unwrap();
                            inside.0 -= 1;
                            inside.1 -= cost;
                        }
                        drop(pass);
                    }
                    done.send(()).unwrap();
                });
            }
            drop(done);
            for _ in 0..16 {
                finished
                    .recv_timeout(Duration::from_secs(60))
                    .expect("a thread waited at the gate forever");
            }
        });
    }

    fn png_of(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(width, height)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn decode_cost_is_four_bytes_a_pixel_read_from_the_header_alone() {
        assert_eq!(decode_cost(&png_of(30, 20)), 30 * 20 * 4);
        assert_eq!(decode_cost(&jpeg(1350, 1920)), 1350 * 1920 * 4);
        // ヘッダだけで足りる。本体が途切れていても見積もれる
        let big = png_of(2500, 2500);
        assert_eq!(decode_cost(&big[..64]), 2500 * 2500 * 4);
        // 読めない画像は単独でしか通さない
        assert_eq!(decode_cost(b"not an image"), u64::MAX);
        assert_eq!(decode_cost(&[]), u64::MAX);
    }

    #[test]
    fn quick_dimensions_agree_with_the_image_reader() {
        let samples = [
            png_of(30, 20),
            png_of(1, 1),
            jpeg(1350, 1920),
            jpeg(8, 8),
            jpeg(641, 479),
        ];
        for bytes in &samples {
            let expected = ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .unwrap();
            assert_eq!(quick_dimensions(bytes), Some(expected));
        }
        // 読めないものと、途中で切れたものは None (呼んだ側が読み出し器に任せる)
        assert_eq!(quick_dimensions(b""), None);
        assert_eq!(quick_dimensions(b"GIF89a"), None);
        assert_eq!(quick_dimensions(&png_of(30, 20)[..20]), None);
        assert_eq!(quick_dimensions(&jpeg(641, 479)[..20]), None);
        assert_eq!(quick_dimensions(&[0xFF, 0xD8, 0xFF, 0xDA, 0, 2]), None);
    }

    fn size_of(bytes: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory(bytes).unwrap();
        (image.width(), image.height())
    }

    #[test]
    fn shrinks_a_full_size_cover_to_the_grid_size() {
        // 本のフォルダの表紙によくある大きさ
        let shrunk = shrink(jpeg(1350, 1920), "image/jpeg").unwrap();

        assert_eq!(size_of(&shrunk.bytes), (COVER_WIDTH, 569), "縦横比を保つ");
        assert_eq!(shrunk.content_type, "image/jpeg");
    }

    #[test]
    fn decodes_a_cover_at_the_width_it_is_drawn() {
        let shrunk = shrink(jpeg(1350, 1920), "image/jpeg").unwrap();
        let drawn = decode_to_width(&shrunk.bytes, 176).unwrap();
        assert_eq!(drawn.dimensions(), (176, 250), "縦横比を保つ");
        // 描く幅より小さい画像は広げない
        let small = decode_to_width(&jpeg(120, 180), 176).unwrap();
        assert_eq!(small.dimensions(), (120, 180));
        assert!(decode_to_width(b"not an image", 176).is_none());
    }

    #[test]
    fn fits_a_cover_exactly_into_the_box_it_is_drawn_in() {
        let shrunk = shrink(jpeg(1350, 1920), "image/jpeg").unwrap();
        // 枠の縦横比が違えば、はみ出した分を切って、枠の大きさちょうどにする
        assert_eq!(
            decode_to_fit(&shrunk.bytes, 174, 262).unwrap().dimensions(),
            (174, 262)
        );
        assert_eq!(
            decode_to_fit(&shrunk.bytes, 48, 72).unwrap().dimensions(),
            (48, 72)
        );
        // 枠より小さい画像は、広げて枠を埋める
        assert_eq!(
            decode_to_fit(&jpeg(120, 180), 174, 262)
                .unwrap()
                .dimensions(),
            (174, 262)
        );
        assert!(decode_to_fit(b"not an image", 174, 262).is_none());
    }

    #[test]
    fn keeps_the_middle_of_a_cover_that_does_not_fit() {
        // 左半分が黒、右半分が白の横長の画像を、正方形の枠に合わせる: 真ん中の境目が残る
        let mut image = RgbImage::new(200, 100);
        for (x, _, pixel) in image.enumerate_pixels_mut() {
            *pixel = image::Rgb(if x < 100 { [0; 3] } else { [255; 3] });
        }
        let source = Source {
            width: 200,
            height: 100,
            raster: Raster::Rgb(image),
        };
        let fitted = fit(&source, 50, 50);
        assert_eq!(fitted.dimensions(), (50, 50));
        assert!(fitted.get_pixel(5, 25)[0] < 20);
        assert!(fitted.get_pixel(44, 25)[0] > 235);
    }

    #[test]
    fn decodes_large_enough_to_shrink_without_smearing() {
        // 400x569 の表紙を 174x247 の枠に: 1/2 (200px) ではなく、そのまま展開してから縮める
        let shrunk = shrink(jpeg(1350, 1920), "image/jpeg").unwrap();
        let (width, height) = decode_size_for_fit(174, 247);
        let source = decode_for(&shrunk.bytes, width, height).unwrap();
        assert_eq!(source.raster.width(), COVER_WIDTH);
    }

    #[test]
    fn an_area_average_keeps_the_colours() {
        // 幅 1 画素の縞は、2 色のどちらかではなく灰色に平均される
        let mut stripes = RgbImage::new(9, 4);
        for (x, _, pixel) in stripes.enumerate_pixels_mut() {
            *pixel = if x % 2 == 0 {
                image::Rgb([0, 0, 0])
            } else {
                image::Rgb([200, 200, 200])
            };
        }
        let halved = area_resize(&stripes, 4, 2);
        assert_eq!(halved.dimensions(), (4, 2));
        // 9 列を 4 列に: それぞれが 2.25 列分をとるので、灰色は少しずつ違う
        for pixel in halved.pixels() {
            assert!((80..=120).contains(&pixel.0[0]), "{:?}", pixel.0);
        }
        // 一様な色は、ちょうどその色のまま
        let flat = RgbImage::from_pixel(1350, 1920, image::Rgb([12, 200, 99]));
        let shrunk = area_resize(&flat, 400, 569);
        assert!(shrunk.pixels().all(|pixel| pixel.0 == [12, 200, 99]));
    }

    #[test]
    fn area_taps_cover_the_whole_source_once() {
        for (from, to) in [(1350, 400), (1920, 569), (10, 3), (7, 7)] {
            let taps = area_taps(from, to);
            assert_eq!(taps.len(), to);
            for i in 0..taps.len() {
                let total: f32 = taps.get(i).iter().map(|(_, weight)| weight).sum();
                assert!((total - 1.0).abs() < 1e-4, "{from}->{to}: {total}");
            }
            let mut coverage = vec![0f64; from];
            for (at, weight) in &taps.taps {
                coverage[*at] += f64::from(*weight) * from as f64 / to as f64;
            }
            assert!(
                coverage.iter().all(|c| (c - 1.0).abs() < 1e-3),
                "{from}->{to}"
            );
        }
    }

    #[test]
    fn area_resize_cropped_matches_full_resize_then_crop_pixel_for_pixel() {
        let mut image = RgbImage::new(257, 389);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = image::Rgb([
                ((x * 13 + y * 7) % 256) as u8,
                ((x * 5 + y * 19) % 256) as u8,
                ((x * 23 + y * 3) % 256) as u8,
            ]);
        }
        for (tw, th, cx, cy, w, h) in [
            (180, 272, 10, 20, 160, 232),
            (120, 181, 0, 15, 120, 151),
            (200, 150, 25, 0, 150, 150),
            (257, 389, 30, 40, 100, 120),
        ] {
            let full = area_resize(&image, tw, th);
            let expected = image::imageops::crop_imm(&full, cx, cy, w, h).to_image();
            let cropped = area_resize_cropped(&image, tw, th, cx, cy, w, h);
            assert_eq!(
                cropped.as_raw(),
                expected.as_raw(),
                "{tw}x{th} crop ({cx},{cy}) {w}x{h}"
            );
        }
    }

    #[test]
    fn fit_rgba_into_matches_fit_pixel_for_pixel() {
        // 縮小・等倍・拡大・縦長・横長の各経路を確かめる
        let mut image = RgbImage::new(160, 220);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = image::Rgb([
                ((x * 17 + y * 3) % 256) as u8,
                ((x * 11 + y * 29) % 256) as u8,
                ((x * 7 + y * 13) % 256) as u8,
            ]);
        }
        let source = Source {
            width: 160,
            height: 220,
            raster: Raster::Rgb(image),
        };
        for (w, h) in [
            (80, 110),  // 縮小 (同じ縦横比)
            (80, 120),  // 縮小 + 左右切り抜き
            (100, 100), // 縮小 + 上下切り抜き
            (160, 220), // 等倍 (切り抜きなし)
            (120, 220), // 等倍 + 左右切り抜き
            (200, 260), // 拡大 + 上下切り抜き
        ] {
            let rgb = fit(&source, w, h);
            let mut rgba = vec![0u8; w as usize * h as usize * 4];
            fit_rgba_into(&source, w, h, &mut rgba);
            let expected: Vec<u8> = rgb
                .as_raw()
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|&[r, g, b]| [r, g, b, 255])
                .collect();
            assert_eq!(rgba, expected, "{w}x{h}");
        }
    }

    #[test]
    fn a_large_jpeg_is_decoded_at_a_reduced_size() {
        // 1350 の半分の 675 は 400 以上、4 分の 1 の 338 は足りないので半分で展開する
        let source = decode_jpeg(&jpeg(1350, 1920), COVER_WIDTH, 0).unwrap();
        assert_eq!(source.raster.dimensions(), (675, 960));
        assert_eq!(
            (source.width, source.height),
            (1350, 1920),
            "元の大きさも覚えておく"
        );
    }

    #[test]
    fn a_grey_jpeg_is_shrunk_too() {
        let grey = image::GrayImage::from_pixel(1200, 1600, image::Luma([90]));
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, COVER_QUALITY)
            .encode_image(&grey)
            .unwrap();
        let shrunk = shrink(bytes, "image/jpeg").unwrap();
        let image = image::load_from_memory(&shrunk.bytes).unwrap().to_rgb8();
        assert_eq!(image.dimensions(), (COVER_WIDTH, 533));
        let pixel = image.get_pixel(200, 260).0;
        assert!(
            pixel.iter().all(|&value| value.abs_diff(90) <= 2),
            "{pixel:?}"
        );
    }

    /// 縞と傾きのあるグレースケールの画像 (縮めたときの値の違いが見えるように、一様にしない)
    fn grey_pattern(width: u32, height: u32) -> GrayImage {
        GrayImage::from_fn(width, height, |x, y| {
            image::Luma([((x * 7 + y * 13 + (x / 5) * 31) % 256) as u8])
        })
    }

    fn grey_jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, COVER_QUALITY)
            .encode_image(&grey_pattern(width, height))
            .unwrap();
        bytes
    }

    #[test]
    fn a_grey_jpeg_is_decoded_into_one_byte_a_pixel_within_the_decode_budget() {
        // グレースケールを RGB に直すと、展開した分と合わせて 4 倍のメモリが、予算の外で同時に要った。
        // 持つのは 1 画素 1 バイトの分だけで、予算 (出力のバッファ) とぴったり同じになる
        let bytes = grey_jpeg(300, 200);
        let needed = 300 * 200;
        let source = decode_jpeg_within(&bytes, 300, 0, needed).unwrap();
        assert_eq!(u64::try_from(source.bytes()).unwrap(), needed);
        assert_eq!((source.width, source.height), (300, 200));
        assert!(decode_jpeg_within(&bytes, 300, 0, needed - 1).is_none());
        // 縮めながら展開しても、1 画素 1 バイト
        let half = decode_jpeg_within(&bytes, 100, 0, needed).unwrap();
        assert_eq!(half.bytes(), 150 * 100);
        // 同じ大きさのカラーの JPEG は、1 画素 3 バイト
        let colour = decode_jpeg_within(&jpeg(300, 200), 300, 0, 300 * 200 * 3).unwrap();
        assert_eq!(colour.bytes(), 300 * 200 * 3);
    }

    #[test]
    fn a_grey_cover_comes_out_the_same_as_the_same_picture_in_rgb() {
        let grey = grey_pattern(160, 220);
        let rgb = DynamicImage::ImageLuma8(grey.clone()).into_rgb8();
        // 縮める (面積平均) ・切り抜く・同じ大きさ・広げる、のどの道でも、RGB に直してから処理した
        // ときと 1 画素も違わない
        assert_eq!(area_resize(&grey, 80, 110), area_resize(&rgb, 80, 110));
        assert_eq!(
            area_resize_cropped(&grey, 100, 140, 7, 11, 60, 90),
            area_resize_cropped(&rgb, 100, 140, 7, 11, 60, 90)
        );
        let of_grey = Source {
            width: 160,
            height: 220,
            raster: Raster::Gray(grey),
        };
        let of_rgb = Source {
            width: 160,
            height: 220,
            raster: Raster::Rgb(rgb),
        };
        for (w, h) in [
            (80, 110),
            (50, 50),
            (160, 220),
            (160, 100),
            (200, 280),
            (400, 300),
        ] {
            let mut from_grey = vec![0u8; w * h * 4];
            let mut from_rgb = vec![0u8; w * h * 4];
            fit_rgba_into(&of_grey, w as u32, h as u32, &mut from_grey);
            fit_rgba_into(&of_rgb, w as u32, h as u32, &mut from_rgb);
            assert!(from_grey == from_rgb, "{w}x{h}");
            assert_eq!(
                fit(&of_grey, w as u32, h as u32),
                fit(&of_rgb, w as u32, h as u32),
                "{w}x{h}"
            );
        }
        assert_eq!(resize_to_width(&of_grey, 90), resize_to_width(&of_rgb, 90));
    }

    #[test]
    fn a_small_grey_cover_is_baked_again_as_one_channel_and_a_grey_png_stays_grey() {
        // 幅が足りていて、バイト数だけ大きいもの: グレーのまま焼き直し、読み戻してもグレー
        let source = Source {
            width: 300,
            height: 400,
            raster: Raster::Gray(grey_pattern(300, 400)),
        };
        let cover = shrink_source(
            &source,
            vec![0; MAX_KEPT_ORIGINAL_BYTES + 1],
            "image/jpeg",
            400,
        )
        .unwrap();
        assert_eq!(cover.content_type, "image/jpeg");
        let back = decode_for(&cover.bytes, 300, 0).unwrap();
        assert!(matches!(back.raster, Raster::Gray(_)));
        assert_eq!((back.width, back.height), (300, 400));
        // 8 ビットのグレースケールの PNG も、展開したまま 1 画素 1 バイト
        let mut png = Vec::new();
        grey_pattern(120, 90)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let decoded = decode_for(&png, 400, 0).unwrap();
        assert_eq!(decoded.bytes(), 120 * 90);
    }

    /// 単色の PNG (細長い表紙の再現用。圧縮が効くので小さいファイルのまま)
    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = RgbImage::from_pixel(width, height, image::Rgb([30, 60, 90]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    /// 与えた大きさのプログレッシブ JPEG を作る
    fn progressive_jpeg(width: u16, height: u16) -> Vec<u8> {
        let pixels = vec![120u8; usize::from(width) * usize::from(height) * 3];
        let mut bytes = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, COVER_QUALITY);
        encoder.set_progressive(true);
        encoder
            .encode(&pixels, width, height, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        bytes
    }

    #[test]
    fn a_progressive_jpeg_is_counted_for_the_coefficients_it_holds_before_decoding() {
        // プログレッシブは、展開の前に原寸の係数 (成分ごとに 16 ビット) を確保する。出力のバッファの
        // 上限には数えられないので、自分で数えて断り、断ったものは確保に上限が効く image に回す
        let bytes = progressive_jpeg(200, 200);
        let needed = 208 * 208 * 2 * 3;
        assert!(decode_jpeg_within(&bytes, 100, 0, needed).is_some());
        assert!(decode_jpeg_within(&bytes, 100, 0, needed - 1).is_none());
        // 順次の JPEG は係数を原寸で持たないので、同じ上限でも通る
        assert!(decode_jpeg_within(&jpeg(200, 200), 100, 0, 200 * 200 * 3).is_some());
        // 上限の内側なら、普通に読める (image に回っても読めて、大きさは同じ)
        let source = decode_for(&bytes, COVER_WIDTH, 0).unwrap();
        assert_eq!((source.width, source.height), (200, 200));
        // 辺の上限の内側でも、原寸の係数が展開の上限を超える大きさは断る
        assert!(
            wide_decode_bytes(20_000, 20_000, jpeg_decoder::PixelFormat::RGB24) > MAX_DECODE_BYTES
        );
        assert!(
            wide_decode_bytes(4_000, 6_000, jpeg_decoder::PixelFormat::RGB24) < MAX_DECODE_BYTES
        );
    }

    #[test]
    fn an_extremely_thin_cover_fits_a_frame_without_a_huge_intermediate_image() {
        // 幅 1 × 高さ 20,000 の PNG は 200 バイトに満たない。枠を埋める倍率をそのまま掛けると、
        // 174 × 3,480,000 画素の中間画像を作って数 GB・十数秒かかった
        let started = std::time::Instant::now();
        for (width, height) in [(1, 20_000), (20_000, 1), (2, 4_000)] {
            let source = decode_for(&png(width, height), 174, 261).unwrap();
            let mut rgba = vec![0u8; 174 * 261 * 4];
            fit_rgba_into(&source, 174, 261, &mut rgba);
            let middle = &rgba[(130 * 174 + 87) * 4..][..4];
            assert!(
                middle[..3]
                    .iter()
                    .zip([30, 60, 90])
                    .all(|(&a, b)| a.abs_diff(b) <= 2),
                "{width}x{height}: {middle:?}"
            );
            assert_eq!(fit(&source, 174, 261).dimensions(), (174, 261));
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_large_png_is_shrunk_to_a_jpeg() {
        let png = RgbImage::from_pixel(1000, 1500, image::Rgb([30, 60, 90]));
        let mut bytes = Vec::new();
        png.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let shrunk = shrink(bytes, "image/png").unwrap();
        assert_eq!(shrunk.content_type, "image/jpeg");
        assert_eq!(size_of(&shrunk.bytes), (COVER_WIDTH, 600));
    }

    #[test]
    fn keeps_a_cover_that_is_already_small_enough() {
        let original = jpeg(COVER_WIDTH, 600);
        let kept = shrink(original.clone(), "image/jpeg").unwrap();

        assert_eq!(kept.bytes, original, "焼き直さない");
    }

    /// 乱数のような模様の PNG (圧縮が効かず、画素数の割に大きいファイルになる)
    fn noisy_png(width: u32, height: u32) -> Vec<u8> {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let image = RgbImage::from_fn(width, height, |_, _| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let [a, b, c, ..] = state.to_le_bytes();
            image::Rgb([a, b, c])
        });
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn re_encodes_a_narrow_cover_whose_file_is_too_big_to_keep_as_it_is() {
        // 幅は足りていても、ファイルが大きいままだと、メモリのキャッシュを占め、ディスクにも残せない
        let big = noisy_png(300, 3000);
        assert!(big.len() > MAX_KEPT_ORIGINAL_BYTES, "{}", big.len());

        let cover = shrink(big.clone(), "image/png").unwrap();

        assert_eq!(cover.content_type, "image/jpeg");
        assert!(cover.bytes.len() < big.len());
        assert!(cover.bytes.len() <= MAX_KEPT_ORIGINAL_BYTES);

        // 小さいままで足りるものは、これまでどおり焼き直さない
        let small = noisy_png(100, 100);
        assert!(small.len() <= MAX_KEPT_ORIGINAL_BYTES);
        let kept = shrink(small.clone(), "image/png").unwrap();
        assert_eq!((kept.content_type, kept.bytes), ("image/png", small));
    }

    #[test]
    fn keeps_the_content_type_of_a_small_cover() {
        // 縮めたものは必ず JPEG になるが、そのまま返すものは元の形式のまま
        let kept = shrink(jpeg(100, 150), "image/png").unwrap();
        assert_eq!(kept.content_type, "image/png");
    }

    #[test]
    fn refuses_data_that_is_not_an_image() {
        assert!(shrink(b"<svg>not an image</svg>".to_vec(), "image/jpeg").is_none());
        assert!(shrink(Vec::new(), "image/jpeg").is_none());
    }

    fn cover(size: usize) -> Arc<Cover> {
        Arc::new(Cover {
            content_type: "image/jpeg",
            bytes: vec![0; size],
        })
    }

    #[test]
    fn serves_a_cover_again_without_reading_it_twice() {
        let cache = CoverCache::default();
        assert!(cache.get(1).is_none());

        cache.insert(1, cover(10));
        assert_eq!(cache.get(1).map(|c| c.bytes.len()), Some(10));
        assert_eq!(cache.get(1).map(|c| c.content_type), Some("image/jpeg"));
    }

    #[test]
    fn drops_the_least_recently_used_covers_when_full() {
        let cache = CoverCache::with_capacity(30);
        cache.insert(1, cover(10));
        cache.insert(2, cover(10));
        cache.insert(3, cover(10));

        // 1 を使い直してから 4 を入れると、いちばん古い 2 が捨てられる
        assert!(cache.get(1).is_some());
        cache.insert(4, cover(10));

        assert!(cache.get(2).is_none());
        assert!(cache.get(1).is_some());
        assert!(cache.get(3).is_some());
        assert!(cache.get(4).is_some());
    }

    #[test]
    fn replacing_a_cover_does_not_leak_the_old_size() {
        let cache = CoverCache::with_capacity(30);
        cache.insert(1, cover(20));
        cache.insert(1, cover(10));
        cache.insert(2, cover(20));

        // 1 は 10 バイトぶんとして数えられているので、両方とも残る
        assert!(cache.get(1).is_some());
        assert!(cache.get(2).is_some());
    }

    #[test]
    fn does_not_keep_a_cover_larger_than_the_whole_cache() {
        let cache = CoverCache::with_capacity(30);
        cache.insert(1, cover(10));
        cache.insert(2, cover(31));

        assert!(cache.get(2).is_none(), "大きすぎる表紙は置かない");
        assert!(cache.get(1).is_some(), "他を追い出していない");
    }

    fn disk(dir: &tempfile::TempDir) -> DiskCache {
        DiskCache::new(dir.path().join("thumbnails"), true)
    }

    fn jpeg_cover(size: usize) -> Cover {
        Cover {
            content_type: "image/jpeg",
            bytes: vec![7; size],
        }
    }

    #[test]
    fn keeps_a_cover_on_disk_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        disk(&dir).put(1, 42, &jpeg_cover(10));

        // アプリを開き直しても、同じ場所から読める
        let stored = disk(&dir).get(1, 42).unwrap();
        assert_eq!(stored.bytes, vec![7; 10]);
        assert_eq!(stored.content_type, "image/jpeg");
    }

    #[test]
    fn rebuilds_a_cover_whose_book_changed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = disk(&dir);
        cache.put(1, 42, &jpeg_cover(10));

        // 鍵 (cover_stamp) が変わっていれば、残してあるものは使わない
        assert!(cache.get(1, 43).is_none());
        // 別の本の分も混ざらない
        assert!(cache.get(2, 42).is_none());
    }

    #[test]
    fn keeps_the_content_type_of_a_stored_cover() {
        let dir = tempfile::tempdir().unwrap();
        let cache = disk(&dir);
        cache.put(
            1,
            1,
            &Cover {
                content_type: "image/png",
                bytes: vec![1, 2, 3],
            },
        );

        assert_eq!(cache.get(1, 1).unwrap().content_type, "image/png");
    }

    #[test]
    fn stores_nothing_while_the_setting_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path().join("thumbnails"), false);
        cache.put(1, 1, &jpeg_cover(10));

        assert!(cache.get(1, 1).is_none());
        assert!(!dir.path().join("thumbnails").join("1.thumb").exists());
    }

    #[test]
    fn turning_the_setting_off_deletes_what_was_stored() {
        let dir = tempfile::tempdir().unwrap();
        let cache = disk(&dir);
        cache.put(1, 1, &jpeg_cover(10));
        // 利用者が置いたものには触らない
        let other = dir.path().join("thumbnails").join("notes.txt");
        fs::write(&other, "keep me").unwrap();

        cache.set_enabled(false);

        assert!(!dir.path().join("thumbnails").join("1.thumb").exists());
        assert!(other.exists());

        // 入れ直せば、また残すようになる
        cache.set_enabled(true);
        cache.put(1, 1, &jpeg_cover(10));
        assert!(cache.get(1, 1).is_some());
    }

    #[test]
    fn drops_what_is_left_of_books_that_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let cache = disk(&dir);
        cache.put(1, 1, &jpeg_cover(10));
        cache.put(2, 1, &jpeg_cover(10));
        let other = dir.path().join("thumbnails").join("notes.txt");
        fs::write(&other, "keep me").unwrap();

        cache.retain(&HashSet::from([1]));

        assert!(cache.get(1, 1).is_some(), "残っている本");
        assert!(cache.get(2, 1).is_none(), "消えた本");
        assert!(other.exists(), "利用者が置いたもの");
    }

    #[test]
    fn ignores_a_stored_file_that_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let cache = disk(&dir);
        cache.put(1, 1, &jpeg_cover(10));
        let file = dir.path().join("thumbnails").join("1.thumb");

        for broken in [vec![], vec![0; 4], vec![0; STORED_HEADER_BYTES]] {
            fs::write(&file, &broken).unwrap();
            assert!(cache.get(1, 1).is_none(), "{} バイト", broken.len());
        }
        // 知らない種類の画像も使わない
        let mut unknown = 1i64.to_le_bytes().to_vec();
        unknown.push(99);
        unknown.extend_from_slice(&[1, 2, 3]);
        fs::write(&file, unknown).unwrap();
        assert!(cache.get(1, 1).is_none());
    }

    #[test]
    fn clear_empties_the_cache() {
        let cache = CoverCache::with_capacity(30);
        cache.insert(1, cover(20));
        cache.clear();
        assert!(cache.get(1).is_none());

        // 空にした後も、ためられる大きさは元のまま
        cache.insert(2, cover(20));
        assert!(cache.get(2).is_some());
    }

    #[test]
    fn lru_heap_compacts_stale_entries_and_evicts_in_exact_order() {
        let cache = CoverCache::with_capacity(30);
        cache.insert(1, cover(10));
        cache.insert(2, cover(10));
        cache.insert(3, cover(10));
        // 1 と 2 を何度も読み直して古いヒープ項目を積ませ、圧縮を走らせる
        for _ in 0..100 {
            assert!(cache.get(1).is_some());
            assert!(cache.get(2).is_some());
        }
        assert!(cache.inner.lock().unwrap().lru.len() <= 64);
        // いちばん古い 3 が追い出される
        cache.insert(4, cover(10));
        assert!(cache.get(3).is_none());
        assert!(cache.get(1).is_some());
        assert!(cache.get(2).is_some());
        assert!(cache.get(4).is_some());
    }

    #[test]
    fn decode_to_width_aligned_absorbs_one_pixel_rounding_diff_only() {
        let bytes = jpeg(1000, 1414);
        // 1000x1414 を幅 360 にすると計算上の高さは 509
        assert_eq!(
            decode_to_width(&bytes, 360).unwrap().dimensions(),
            (360, 509)
        );
        // 1 画素以内の差なら仮表示の高さにそろえる
        assert_eq!(
            decode_to_width_aligned(&bytes, 360, Some(508))
                .unwrap()
                .dimensions(),
            (360, 508)
        );
        assert_eq!(
            decode_to_width_aligned(&bytes, 360, Some(510))
                .unwrap()
                .dimensions(),
            (360, 510)
        );
        // 2 画素以上離れていれば本来の縦横比を使う
        assert_eq!(
            decode_to_width_aligned(&bytes, 360, Some(540))
                .unwrap()
                .dimensions(),
            (360, 509)
        );
    }
}
