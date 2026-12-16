//! EPUB・CBZ (どちらも ZIP) の中を読む。
//!
//! OPF の本のフォルダでは書誌を metadata.opf から、表紙を cover.jpg から読む。
//! フォルダに置いただけの本にはそのどちらも無いので、本のファイルの中から読む。
//!
//! - EPUB: META-INF/container.xml が指す OPF の書誌 (crate::scanner::opf) と、
//!   マニフェストで表紙とされた画像
//! - CBZ: ComicInfo.xml (コミックの書誌の事実上の標準) と、名前順で最初のページ
//!
//! OPF の本のフォルダでも、cover.jpg が無ければ本のファイルの中の表紙を使う。
//! 中身は誰でも作れるので、読む大きさには上限を設け、実体宣言のある XML は読まない。
//! 表紙の画像を画面に返すときも、ここ (`read_entry`) を通す。

use std::borrow::Cow;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use quick_xml::events::Event;
use zip::ZipArchive;

use super::opf::{parse_opf, OpfMetadata};
use super::MAX_OPF_BYTES;

/// container.xml として読む最大サイズ
const MAX_CONTAINER_BYTES: u64 = 64 * 1024;
/// ComicInfo.xml として読む最大サイズ
const MAX_COMIC_INFO_BYTES: u64 = 1024 * 1024;

/// 本のファイルの中から読んだもの
#[derive(Debug, Default, PartialEq)]
pub struct Inside {
    pub metadata: OpfMetadata,
    /// 表紙の画像の、アーカイブの中の名前
    pub cover_entry: Option<String>,
}

pub(super) type Archive = ZipArchive<BufReader<File>>;

/// EPUB・CBZ の項目の数の上限。実在の本は多くても数千 (コミックの 1 巻の頁数、EPUB の部品)。
/// `.zip` を本として読むときの上限 (`zipbook.rs`。Hayate Reader と共通) はこれより小さいが、
/// そちらは開いた後に数えるので、開く前に断るこの上限が先に効く
pub(super) const MAX_ARCHIVE_ENTRIES: u64 = 100_000;
/// 末尾の目録 (中央ディレクトリ) の大きさの上限。項目 1 つが 100 バイトほどなので、
/// [`MAX_ARCHIVE_ENTRIES`] の項目は 10 MB ほどになる
pub(super) const MAX_CENTRAL_DIRECTORY_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn open(path: &Path) -> Result<Archive, String> {
    let mut file = File::open(path).map_err(|err| format!("本のファイルを開けません: {err}"))?;
    check_directory(&mut file, MAX_ARCHIVE_ENTRIES, MAX_CENTRAL_DIRECTORY_BYTES)?;
    ZipArchive::new(BufReader::new(file)).map_err(|err| format!("ZIP として読めません: {err}"))
}

/// ZIP の目録 (中央ディレクトリ) を読む前に、末尾の記録に書かれた項目の数と目録の大きさを
/// 上限と比べる。`ZipArchive::new` は目録を全部読んで項目の一覧をメモリに作るので、数百万の
/// 項目を持つファイルは、開くだけで数百 MB と数秒を使う。記録を読めないものは、`ZipArchive::new` が
/// 読めないものとして断るので、ここでは通す
fn check_directory(file: &mut File, max_entries: u64, max_bytes: u64) -> Result<(), String> {
    let Some((entries, bytes)) = directory_size(file) else {
        return Ok(());
    };
    file.seek(SeekFrom::Start(0))
        .map_err(|err| format!("本のファイルを読めません: {err}"))?;
    if entries > max_entries || bytes > max_bytes {
        return Err(format!(
            "ZIP の項目が多すぎます (項目 {entries}、目録 {bytes} バイト)"
        ));
    }
    Ok(())
}

/// 末尾の記録 (EOCD。項目の数が 65,535 以上なら ZIP64 の記録) にある、項目の数と目録の大きさ
fn directory_size(file: &mut File) -> Option<(u64, u64)> {
    const EOCD_LEN: u64 = 22;
    let len = file.metadata().ok()?.len();
    // 記録の後ろには最大 65,535 バイトのコメントが続きうる
    let tail_len = len.min(EOCD_LEN + 65_535);
    file.seek(SeekFrom::Start(len - tail_len)).ok()?;
    let mut tail = vec![0u8; usize::try_from(tail_len).ok()?];
    file.read_exact(&mut tail).ok()?;
    let at = tail.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let record = tail.get(at..at + EOCD_LEN as usize)?;
    let entries = u64::from(u16::from_le_bytes([record[10], record[11]]));
    let bytes = u64::from(u32::from_le_bytes([
        record[12], record[13], record[14], record[15],
    ]));
    if entries != 0xFFFF && bytes != 0xFFFF_FFFF {
        return Some((entries, bytes));
    }
    // ZIP64: EOCD の 20 バイト前の位置指定が、ZIP64 の記録を指す
    let eocd_at = len - tail_len + at as u64;
    let mut locator = [0u8; 20];
    file.seek(SeekFrom::Start(eocd_at.checked_sub(20)?)).ok()?;
    file.read_exact(&mut locator).ok()?;
    if &locator[..4] != b"PK\x06\x07" {
        return Some((entries, bytes));
    }
    let zip64_at = u64::from_le_bytes(locator[8..16].try_into().ok()?);
    let mut zip64 = [0u8; 56];
    file.seek(SeekFrom::Start(zip64_at)).ok()?;
    file.read_exact(&mut zip64).ok()?;
    if &zip64[..4] != b"PK\x06\x06" {
        return Some((entries, bytes));
    }
    Some((
        u64::from_le_bytes(zip64[32..40].try_into().ok()?),
        u64::from_le_bytes(zip64[40..48].try_into().ok()?),
    ))
}

/// アーカイブの中の 1 つを、上限までの大きさなら読む
fn read_capped(archive: &mut Archive, name: &str, max_bytes: u64) -> Option<Vec<u8>> {
    let entry = archive.by_name(name).ok()?;
    let mut data = Vec::new();
    entry.take(max_bytes + 1).read_to_end(&mut data).ok()?;
    (data.len() as u64 <= max_bytes).then_some(data)
}

/// 本のファイルの中の 1 つ (表紙の画像) を読む。無い・大きすぎる・読めないときは None
pub fn read_entry(path: &Path, name: &str, max_bytes: u64) -> Option<Vec<u8>> {
    read_capped(&mut open(path).ok()?, name, max_bytes)
}

/// [`read_entry`] の、読む前に中身の大きさを `admit` に知らせる版。`admit` が返したもの
/// (読んだバイト列を持っているあいだ手放さない札) を、バイト列と一緒に返す。
///
/// `admit` は待ってよい (呼んでいるあいだ、まだ中身を読んでいない)。大きさは ZIP が書いて
/// いるもので、嘘も書ける。知らせた大きさより多く出てきたら、数えていない分を持たないよう
/// そこで読むのをやめて None にする
pub fn read_entry_admitted<T>(
    path: &Path,
    name: &str,
    max_bytes: u64,
    admit: impl FnOnce(u64) -> T,
) -> Option<(Vec<u8>, T)> {
    let mut archive = open(path).ok()?;
    let entry = archive.by_name(name).ok()?;
    let size = entry.size();
    if size > max_bytes {
        return None;
    }
    let admitted = admit(size);
    let mut data = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    entry.take(size + 1).read_to_end(&mut data).ok()?;
    (data.len() as u64 <= size).then_some((data, admitted))
}

/// EPUB の書誌と表紙
pub fn read_epub(path: &Path) -> Result<Inside, String> {
    let mut archive = open(path)?;
    let container = read_capped(&mut archive, "META-INF/container.xml", MAX_CONTAINER_BYTES)
        .ok_or("META-INF/container.xml を読めません")?;
    let opf_path = rootfile(&String::from_utf8_lossy(&container))
        .ok_or("container.xml に OPF の場所がありません")?;
    let opf = read_capped(&mut archive, &opf_path, MAX_OPF_BYTES)
        .ok_or_else(|| format!("{opf_path} を読めません"))?;
    let mut metadata = parse_opf(&String::from_utf8_lossy(&opf))?;
    let cover_entry = metadata
        .cover_href
        .take()
        .map(|href| resolve_href(&opf_path, &href))
        .filter(|name| is_image(name) && archive.index_for_name(name).is_some());
    Ok(Inside {
        metadata,
        cover_entry,
    })
}

/// CBZ の書誌と表紙 (最初のページ)
pub fn read_comic(path: &Path) -> Result<Inside, String> {
    let inside = comic_inside(&mut open(path)?);
    if inside.cover_entry.is_none() {
        return Err("画像が 1 枚もありません".into());
    }
    Ok(inside)
}

/// 開いた ZIP を CBZ として読んだ書誌と表紙 (最初のページ)。zip を本として開くとき
/// (`zipbook.rs`) も、画像だけの zip はこれで読む。表紙にできる画像が無ければ表紙は無い
pub(super) fn comic_inside(archive: &mut Archive) -> Inside {
    let cover_entry = first_page(archive);
    let info_name = archive
        .file_names()
        // 名前が UTF-8 でも CP437 でも読めないエントリは、名前で引けないので飛ばす
        .filter_map(Result::ok)
        .find(|name| name.eq_ignore_ascii_case("ComicInfo.xml"))
        .map(Cow::into_owned);
    let metadata = info_name
        .and_then(|name| read_capped(archive, &name, MAX_COMIC_INFO_BYTES))
        .map(|data| parse_comic_info(&String::from_utf8_lossy(&data)))
        .unwrap_or_default();
    Inside {
        metadata,
        cover_entry,
    }
}

/// OPF の本のフォルダに cover.jpg が無いときの、本のファイルの中の表紙
pub fn cover_entry(path: &Path, format: super::Format) -> Option<String> {
    match format {
        super::Format::Epub => read_epub(path).ok()?.cover_entry,
        super::Format::Comic => first_page(&open(path).ok()?),
        super::Format::Text
        | super::Format::Mobi
        | super::Format::Kfx
        | super::Format::Pdf
        | super::Format::ComicTar => None,
    }
}

/// container.xml の最初の rootfile が指す OPF の場所
fn rootfile(xml: &str) -> Option<String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.local_name().as_ref() == "rootfile" => {
                return e.attributes().flatten().find_map(|attr| {
                    (attr.key.local_name().as_ref() == "full-path").then(|| attr.value.into_owned())
                });
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

/// OPF からの相対パス (パーセントエンコードされていることもある) を、アーカイブの中の名前にする
fn resolve_href(opf_path: &str, href: &str) -> String {
    let href = percent_decode(href.split('#').next().unwrap_or_default());
    let mut parts: Vec<&str> = opf_path.split('/').collect();
    parts.pop();
    for segment in href.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            segment => parts.push(segment),
        }
    }
    parts.join("/")
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        match decoded {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 表紙にできる画像か (crate::files::image_content_type と同じ種類)
fn is_image(name: &str) -> bool {
    crate::files::image_content_type(Path::new(name)).is_some()
}

/// コミックの最初のページ: 画像のうち、名前を人が読む順 (数字は数として) に並べた先頭
fn first_page(archive: &Archive) -> Option<String> {
    archive
        .file_names()
        // 名前が UTF-8 でも CP437 でも読めないエントリは、名前で引けないので飛ばす
        .filter_map(Result::ok)
        .filter(|name| !name.ends_with('/') && is_image(name))
        // macOS の付随ファイルや隠しファイルはページではない
        .filter(|name| {
            !name
                .split('/')
                .any(|part| part.starts_with('.') || part == "__MACOSX")
        })
        .min_by_key(|name| crate::db::natural_key(&name.to_lowercase()))
        .map(Cow::into_owned)
}

/// ComicInfo.xml を書誌にする。題名が無ければ「シリーズ 巻数」にする (シリーズの推測に
/// 乗るように)。どちらも無ければ空のまま (呼び出し側がファイル名を使う)
fn parse_comic_info(xml: &str) -> OpfMetadata {
    if xml
        .as_bytes()
        .windows(b"<!entity".len())
        .any(|w| w.eq_ignore_ascii_case(b"<!entity"))
    {
        return OpfMetadata::default();
    }
    let mut fields: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut depth = 0usize;
    let mut current: Option<String> = None;
    let mut text = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                if depth == 2 {
                    current = Some(e.local_name().as_ref().to_string());
                    text.clear();
                }
            }
            Ok(Event::End(_)) => {
                if depth == 2 {
                    if let Some(name) = current.take() {
                        fields.insert(name, text.trim().to_string());
                    }
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Text(piece)) if depth == 2 => {
                text.push_str(&piece);
            }
            Ok(Event::GeneralRef(reference)) if depth == 2 => {
                if let Ok(Some(c)) = reference.resolve_char_ref() {
                    text.push(c);
                } else if let Some(resolved) =
                    quick_xml::escape::resolve_xml_entity(reference.as_ref())
                {
                    text.push_str(resolved);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    let field = |name: &str| fields.get(name).cloned().unwrap_or_default();
    let list = |names: &[&str]| -> Vec<String> {
        names
            .iter()
            .flat_map(|name| {
                field(name)
                    .split(',')
                    .map(|part| part.trim().to_string())
                    .collect::<Vec<_>>()
            })
            .filter(|part| !part.is_empty())
            .fold(Vec::new(), |mut all, part| {
                if !all.contains(&part) {
                    all.push(part);
                }
                all
            })
    };
    let series = field("Series");
    let number = field("Number");
    let title = match (field("Title"), series.is_empty(), number.is_empty()) {
        (title, _, _) if !title.is_empty() => title,
        (_, false, false) => format!("{series} {number}"),
        (_, false, true) => series.clone(),
        _ => String::new(),
    };
    let published_date = match (field("Year"), field("Month"), field("Day")) {
        (year, _, _) if year.is_empty() => String::new(),
        (year, month, _) if month.is_empty() => year,
        (year, month, day) if day.is_empty() => format!("{year}-{month:0>2}"),
        (year, month, day) => format!("{year}-{month:0>2}-{day:0>2}"),
    };
    OpfMetadata {
        title,
        authors: list(&["Writer", "Penciller"]),
        creators: Vec::new(),
        publisher: field("Publisher"),
        languages: list(&["LanguageISO"]),
        description: field("Summary"),
        published_date,
        series_index: number.trim().parse::<f64>().ok().filter(|n| *n != 0.0),
        series,
        tags: list(&["Genre", "Tags"]),
        cover_href: None,
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::io::Write;
    use std::path::Path;

    /// 中身を指定した ZIP を作る (圧縮しない)
    pub fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    pub const CONTAINER: &[u8] = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

    /// 書誌と表紙のある EPUB
    pub fn epub(path: &Path, title: &str) {
        let opf = format!(
            r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>{title}</dc:title><dc:creator>疾風太郎</dc:creator><dc:subject>小説</dc:subject>
 </metadata>
 <manifest><item id="c" href="../images/cover%201.png" media-type="image/png" properties="cover-image"/></manifest>
</package>"#
        );
        write_zip(
            path,
            &[
                ("mimetype", b"application/epub+zip"),
                ("META-INF/container.xml", CONTAINER),
                ("OEBPS/content.opf", opf.as_bytes()),
                ("images/cover 1.png", b"\x89PNG"),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn reads_an_epubs_metadata_and_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.epub");
        epub(&path, "吾輩は猫である");
        let inside = read_epub(&path).unwrap();
        assert_eq!(inside.metadata.title, "吾輩は猫である");
        assert_eq!(inside.metadata.authors, ["疾風太郎"]);
        assert_eq!(inside.cover_entry.as_deref(), Some("images/cover 1.png"));
        assert_eq!(
            read_entry(&path, "images/cover 1.png", 1024).unwrap(),
            b"\x89PNG"
        );
        assert!(
            read_entry(&path, "images/cover 1.png", 2).is_none(),
            "上限を超えるものは読まない"
        );
        assert_eq!(
            cover_entry(&path, crate::scanner::Format::Epub).as_deref(),
            Some("images/cover 1.png")
        );
    }

    #[test]
    fn tells_an_entrys_size_before_reading_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.epub");
        epub(&path, "吾輩は猫である");
        let (bytes, told) =
            read_entry_admitted(&path, "images/cover 1.png", 1024, |size| size).unwrap();
        assert_eq!(bytes, b"\x89PNG");
        assert_eq!(told, 4);
        // 上限を超えるものと、無いものは、大きさも知らせない
        let mut asked = false;
        assert!(read_entry_admitted(&path, "images/cover 1.png", 2, |_| asked = true).is_none());
        assert!(read_entry_admitted(&path, "images/none.png", 1024, |_| asked = true).is_none());
        assert!(!asked);
        // 大きさを知らせるのは読む前。知らせたあとで中身が読めなくなったら、読めない
        // (知らせるのが読んだあとなら、読めてしまう)
        let unreadable = read_entry_admitted(&path, "images/cover 1.png", 1024, |_| {
            std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .unwrap();
        });
        assert!(unreadable.is_none());
    }

    #[test]
    fn an_epub_without_its_package_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.epub");
        write_zip(&path, &[("mimetype", b"application/epub+zip")]);
        assert!(read_epub(&path).is_err());
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(read_epub(&path).is_err());
    }

    #[test]
    fn reads_a_comics_info_and_takes_its_first_page_as_the_cover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.cbz");
        write_zip(
            &path,
            &[
                ("p10.jpg", b"x"),
                ("p2.jpg", b"x"),
                ("__MACOSX/._p1.jpg", b"x"),
                (
                    "ComicInfo.xml",
                    "<ComicInfo><Series>はやて図書室</Series><Number>3</Number>\
                  <Writer>疾風太郎, 疾風花子</Writer><Penciller>疾風太郎</Penciller>\
                  <Genre>漫画</Genre><Year>2024</Year><Month>5</Month></ComicInfo>"
                        .as_bytes(),
                ),
            ],
        );
        let inside = read_comic(&path).unwrap();
        assert_eq!(inside.cover_entry.as_deref(), Some("p2.jpg"));
        let m = inside.metadata;
        assert_eq!(m.title, "はやて図書室 3");
        assert_eq!(
            (m.series.as_str(), m.series_index),
            ("はやて図書室", Some(3.0))
        );
        assert_eq!(m.authors, ["疾風太郎", "疾風花子"]);
        assert_eq!(m.tags, ["漫画"]);
        assert_eq!(m.published_date, "2024-05");
    }

    #[test]
    fn a_comic_without_pictures_is_an_error_and_one_without_info_has_no_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.cbz");
        write_zip(&path, &[("readme.txt", b"x")]);
        assert!(read_comic(&path).is_err());
        write_zip(&path, &[("001.png", b"x")]);
        assert_eq!(read_comic(&path).unwrap().metadata, OpfMetadata::default());
    }

    #[test]
    fn resolves_paths_relative_to_the_package() {
        assert_eq!(
            resolve_href("OEBPS/content.opf", "images/a.jpg"),
            "OEBPS/images/a.jpg"
        );
        assert_eq!(
            resolve_href("OEBPS/content.opf", "../a%20b.jpg#x"),
            "a b.jpg"
        );
        assert_eq!(resolve_href("content.opf", "./a.jpg"), "a.jpg");
    }

    #[test]
    fn comic_info_with_entities_is_not_read() {
        let info = parse_comic_info(
            r#"<!DOCTYPE c [<!ENTITY x "x">]><ComicInfo><Title>&x;</Title></ComicInfo>"#,
        );
        assert_eq!(info, OpfMetadata::default());
    }

    /// 空の項目を `count` 個持つ ZIP
    fn zip_of_entries(path: &Path, count: usize) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for n in 0..count {
            zip.start_file(format!("{n}"), options).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn an_archive_with_too_many_entries_is_refused_before_its_directory_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.cbz");
        // 目録の大きさと項目の数が、末尾の記録から分かる
        zip_of_entries(&path, 600);
        let mut file = File::open(&path).unwrap();
        let (entries, bytes) = directory_size(&mut file).unwrap();
        assert_eq!(entries, 600);
        assert!((600 * 46..600 * 100).contains(&(bytes as usize)), "{bytes}");

        assert!(check_directory(&mut file, 600, MAX_CENTRAL_DIRECTORY_BYTES).is_ok());
        assert!(check_directory(&mut file, 599, MAX_CENTRAL_DIRECTORY_BYTES).is_err());
        assert!(check_directory(&mut file, 600, bytes - 1).is_err());
        assert!(check_directory(&mut file, 600, bytes).is_ok());
        // 検査のあとも、先頭から読める (`ZipArchive::new` は位置を探すが、念のため)
        assert!(ZipArchive::new(BufReader::new(file)).is_ok());
    }

    #[test]
    fn the_entry_count_of_a_zip64_archive_is_read_too() {
        // 65,535 を超える項目は ZIP64 の記録に書かれる
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many.cbz");
        zip_of_entries(&path, 70_000);
        let mut file = File::open(&path).unwrap();
        assert_eq!(directory_size(&mut file).unwrap().0, 70_000);
        assert!(check_directory(&mut file, 69_999, MAX_CENTRAL_DIRECTORY_BYTES).is_err());
        assert!(check_directory(&mut file, 70_000, MAX_CENTRAL_DIRECTORY_BYTES).is_ok());
    }

    #[test]
    fn what_is_not_a_zip_is_left_for_the_zip_reader_to_refuse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.epub");
        std::fs::write(&path, b"not a zip at all").unwrap();
        let mut file = File::open(&path).unwrap();
        assert!(directory_size(&mut file).is_none());
        assert!(check_directory(&mut file, 0, 0).is_ok());
        assert!(open(&path).unwrap_err().contains("ZIP として読めません"));
        std::fs::write(&path, b"").unwrap();
        assert!(open(&path).is_err());
    }
}
