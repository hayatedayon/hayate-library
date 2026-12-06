//! フォルダに置いた .zip を本として読む。
//!
//! .zip は本の入れ物の拡張子ではなく、ライブラリのフォルダにほかの用途の zip が置かれても
//! 不思議ではないので、中身が本のものだけを本とする。規則は Hayate Reader の
//! `src-tauri/src/zip_book.rs` と同じで、`shared-format/vectors/zip-kind.json` が見本。
//!
//! 隠しファイルとフォルダは数えない。`.txt` が 1 つで青空文庫形式なら青空文庫。
//! 複数の `.txt` に青空文庫形式の作品が混ざれば、説明か別作品かを決められないので並べない。
//! それ以外は画像が 10 枚以上、または `.txt` が無く画像が 1 枚以上ならコミック。
//! 残る単独のテキストは Reader では直接の `.txt` と同じ経路で開けるが、本棚には並べない
//! (置いただけの `.txt` と同じ)。そのほかも並べず、エラーには数えない。
//!
//! 項目の一覧は中央ディレクトリを 1 回読むだけで得る。各 `.txt` は先頭と末尾だけを覚え
//! (展開する量には、項目 1 つの上限と zip 全体の上限がある。項目と `.txt` の数にも上限があり、
//! 超えた zip は本として並べない)、中の名前はパスとして使わない。

use std::io::Read;
use std::path::Path;

use super::aozora;
use super::archive::{self, Archive, Inside};

/// `.txt` がどれも青空文庫の形式ではないときに、コミックとみなす画像の最少の数
pub const MIN_PAGES_WITH_TEXT: usize = 10;
/// 読む `.txt` の大きさの上限。Hayate Reader の `aozora/text.rs` の `MAX_TEXT_BYTES` と同じ
const MAX_TEXT_BYTES: u64 = 32 * 1024 * 1024;
/// zip 1 つの項目の数の上限。コミックの 1 巻は多くても数千枚。細工した zip に、項目の
/// 一覧を際限なく作らせない。
const MAX_ENTRIES: usize = 20_000;
/// zip 1 つの `.txt` の数の上限。ふつうは作品 1 つ (説明が付いても数個)。
const MAX_TEXT_ENTRIES: usize = 256;
/// zip 1 つで、`.txt` を実際に展開してよい量の合計の上限。青空文庫の長編でも数 MiB なので、
/// 項目 1 つの上限 ([`MAX_TEXT_BYTES`]) の 2 つ分にする。圧縮すると小さい `.txt` を
/// 多数入れた zip に、スキャンの CPU を使い続けさせない。
const MAX_TOTAL_TEXT_BYTES: u64 = 2 * MAX_TEXT_BYTES;
/// 一度に読む大きさ
const CHUNK_BYTES: usize = 64 * 1024;

/// zip の本の種類
#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    /// 青空文庫形式のテキストを 1 つ入れた zip
    Aozora,
    /// 画像の zip (コミック)
    Comic,
}

impl Kind {
    /// 一覧に残す形式 (books.format)。zip の中身が青空文庫のテキストなら "txt"、コミックなら
    /// "cbz"。zip を開くのは Reader だけなので、開き方は拡張子で決める ([`super::walk::is_zip`])
    pub fn format(&self) -> super::Format {
        match self {
            Kind::Aozora => super::Format::Text,
            Kind::Comic => super::Format::Comic,
        }
    }
}

/// 本として読めなかった理由
#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    /// `.txt` が複数あり、青空文庫形式の作品を含むか、コミックにする画像が足りない
    ManyTexts,
    /// `.txt` が 1 つあるが、青空文庫の形式として読めず、画像も足りない
    NotAozora,
    /// `.txt` も画像も無い
    NoBook,
    /// 項目の数、`.txt` の数、または展開した量の合計が上限を超えた (本として並べない。
    /// 本として読めない zip と同じ扱いで、エラーには数えない)
    TooLarge,
}

/// 1 つの `.txt` を読んだ結果
enum TextRead {
    /// 青空文庫形式
    Aozora(Box<super::opf::OpfMetadata>),
    /// 青空文庫形式ではない
    Other,
    /// 展開した量の合計の上限に達した
    OverBudget,
}

/// zip を読んだ結果
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Book(Kind, Box<Inside>),
    Rejected(Rejected),
}

/// `.zip` を本として読む。ZIP として読めなければ Err
pub fn read(path: &Path) -> Result<Outcome, String> {
    let mut archive = archive::open(path)?;
    if archive.len() > MAX_ENTRIES {
        return Ok(Outcome::Rejected(Rejected::TooLarge));
    }
    // 名前が UTF-8 でも CP437 でも読めない項目は、名前で見分けられないので数えない
    let mut texts = Vec::new();
    let mut pictures = 0;
    for index in 0..archive.len() {
        let Some(Ok(name)) = archive.name_for_index(index) else {
            continue;
        };
        if is_text_entry(&name) {
            texts.push(index);
        } else if is_page(&name) {
            pictures += 1;
        }
    }
    if texts.len() > MAX_TEXT_ENTRIES {
        return Ok(Outcome::Rejected(Rejected::TooLarge));
    }
    let mut budget = MAX_TOTAL_TEXT_BYTES;
    for &index in &texts {
        let metadata = match read_text(&mut archive, index, &mut budget)? {
            TextRead::Aozora(metadata) => *metadata,
            TextRead::Other => continue,
            TextRead::OverBudget => return Ok(Outcome::Rejected(Rejected::TooLarge)),
        };
        // 凡例や底本の無い別作品を、説明と決めて黙って捨てない。
        return Ok(if texts.len() == 1 {
            Outcome::Book(
                Kind::Aozora,
                Box::new(Inside {
                    metadata,
                    cover_entry: None,
                }),
            )
        } else {
            Outcome::Rejected(Rejected::ManyTexts)
        });
    }
    Ok(
        if pictures >= MIN_PAGES_WITH_TEXT || (texts.is_empty() && pictures > 0) {
            Outcome::Book(Kind::Comic, Box::new(archive::comic_inside(&mut archive)))
        } else if texts.len() == 1 {
            Outcome::Rejected(Rejected::NotAozora)
        } else if texts.len() > 1 {
            Outcome::Rejected(Rejected::ManyTexts)
        } else {
            Outcome::Rejected(Rejected::NoBook)
        },
    )
}

/// 隠しファイル (`__MACOSX/`・`._x`・`.hidden/x`) か。名前は信頼できないので、
/// 見分けにだけ使い、パスとしては使わない
fn is_hidden(name: &str) -> bool {
    name.split(['/', '\\'])
        .any(|part| part.starts_with('.') || part == "__MACOSX")
}

/// 数える `.txt` の項目か
fn is_text_entry(name: &str) -> bool {
    !name.ends_with('/')
        && !is_hidden(name)
        && Path::new(name)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("txt"))
}

/// コミックのページとして数える画像か。Hayate Reader がページにする形式 (JPEG・PNG・WebP・GIF)。
/// 表紙にできる画像 (`archive::is_image`) と同じ種類
fn is_page(name: &str) -> bool {
    !name.ends_with('/')
        && !name
            .split('/')
            .any(|part| part.starts_with('.') || part == "__MACOSX")
        && Path::new(name).extension().is_some_and(|extension| {
            ["jpg", "jpeg", "png", "webp", "gif"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// 項目の `.txt` の先頭と末尾だけを覚えて、青空文庫形式かを見分ける。
/// 項目 1 つが上限 ([`MAX_TEXT_BYTES`]) を超えたら Err。展開した量は `budget` (zip 全体の残り)
/// から引き、`budget` を使い切ったら展開をそこで止めて `OverBudget` にする。
fn read_text(archive: &mut Archive, index: usize, budget: &mut u64) -> Result<TextRead, String> {
    let entry = archive
        .by_index(index)
        .map_err(|err| format!("ZIP の項目を読めません: {err}"))?;
    // 宣言された大きさは信じず、読み出した量で止める
    let mut entry = entry.take(MAX_TEXT_BYTES.min(*budget) + 1);
    let mut head: Vec<u8> = Vec::new();
    let mut recent: Vec<u8> = Vec::with_capacity(aozora::TAIL_KEEP_BYTES * 2);
    let mut total: u64 = 0;
    let mut chunk = vec![0u8; CHUNK_BYTES];
    loop {
        let read = entry
            .read(&mut chunk)
            .map_err(|err| format!("ZIP の項目を読めません: {err}"))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > *budget && total <= MAX_TEXT_BYTES {
            return Ok(TextRead::OverBudget);
        }
        if total > MAX_TEXT_BYTES {
            return Err(format!(
                "テキストが大きすぎます (上限 {MAX_TEXT_BYTES} バイト)"
            ));
        }
        let fresh = &chunk[..read];
        if head.len() < aozora::HEAD_KEEP_BYTES {
            let take = (aozora::HEAD_KEEP_BYTES - head.len()).min(read);
            head.extend_from_slice(&fresh[..take]);
        }
        // チャンクごとに 64 KiB を詰める memmove を避け、末尾分が 1 チャンクに収まるなら
        // 後ろだけを上書きし、小さいチャンクは 2 倍に達したときだけ詰める
        if fresh.len() >= aozora::TAIL_KEEP_BYTES {
            recent.clear();
            recent.extend_from_slice(&fresh[fresh.len() - aozora::TAIL_KEEP_BYTES..]);
        } else {
            if recent.len() + fresh.len() > aozora::TAIL_KEEP_BYTES * 2 {
                let keep = aozora::TAIL_KEEP_BYTES - fresh.len();
                let drop_len = recent.len() - keep;
                recent.drain(..drop_len);
            }
            recent.extend_from_slice(fresh);
        }
    }
    let keep = recent.len().min(aozora::TAIL_KEEP_BYTES);
    let recent_tail = &recent[recent.len() - keep..];
    let tail = aozora::tail_start(total).map_or(&[][..], |start| {
        let from = recent_tail.len() - usize::try_from(total - start).unwrap_or(recent_tail.len());
        &recent_tail[from..]
    });
    let tail = &tail[..tail.len().min(aozora::TAIL_KEEP_BYTES - 1)];
    *budget -= total;
    Ok(match aozora::classify(&head, tail) {
        Some(metadata) => TextRead::Aozora(Box::new(metadata)),
        None => TextRead::Other,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::shared_format::{array, string, vectors, zip_entries};
    use std::io::Write;

    /// 項目 (名前と中身) を入れた zip。`/` で終わる名前はフォルダの項目
    pub(crate) fn zip_with(path: &Path, entries: &[(String, Vec<u8>)]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            if name.ends_with('/') {
                zip.add_directory(name.as_str(), options).unwrap();
            } else {
                zip.start_file(name.as_str(), options).unwrap();
                zip.write_all(data).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    fn read_entries(entries: &[(&str, &[u8])]) -> Outcome {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        let owned: Vec<(String, Vec<u8>)> = entries
            .iter()
            .map(|(name, data)| (name.to_string(), data.to_vec()))
            .collect();
        zip_with(&path, &owned);
        read(&path).unwrap()
    }

    const AOZORA: &str = "吾輩は猫である\n夏目漱石\n\n底本：「吾輩は猫である」\n";

    /// 計算の見本 (shared-format/vectors/zip-kind.json) に従う。Hayate Reader の zip_book.rs も同じ見本を読む
    #[test]
    fn tells_a_book_from_a_zip_the_shared_way() {
        let file = vectors("zip-kind");
        let cases = array(&file["cases"], "cases");
        assert!(cases.len() >= 57);
        for case in cases {
            let name = string(&case["name"], "name");
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("a.zip");
            zip_with(&path, &zip_entries(case));
            let outcome = read(&path).unwrap();
            let label = format!("zip-kind.json: {name}");
            let expected = &case["library"];
            match string(&expected["kind"], "kind") {
                "aozora" => {
                    let Outcome::Book(Kind::Aozora, inside) = outcome else {
                        panic!("{label}: {outcome:?}");
                    };
                    assert_eq!(
                        inside.metadata.title,
                        string(&expected["title"], "title"),
                        "{label}"
                    );
                    assert_eq!(inside.cover_entry, None, "{label}");
                }
                "comic" => {
                    assert!(
                        matches!(outcome, Outcome::Book(Kind::Comic, _)),
                        "{label}: {outcome:?}"
                    );
                }
                "none" => {
                    let expected = match string(&expected["error"], "error") {
                        "manyTexts" => Rejected::ManyTexts,
                        "notAozora" => Rejected::NotAozora,
                        "noBook" => Rejected::NoBook,
                        other => panic!("{label}: 知らない error {other}"),
                    };
                    assert_eq!(outcome, Outcome::Rejected(expected), "{label}");
                }
                other => panic!("{label}: 知らない kind {other}"),
            }
        }
    }

    #[test]
    fn a_comic_zip_reads_comic_info_and_takes_the_first_page_as_the_cover() {
        let info =
            r#"<ComicInfo><Title>はやて 1</Title><Writer>誰か</Writer></ComicInfo>"#.as_bytes();
        let Outcome::Book(Kind::Comic, inside) =
            read_entries(&[("p10.png", b"x"), ("p2.png", b"x"), ("ComicInfo.xml", info)])
        else {
            panic!("comic");
        };
        assert_eq!(inside.metadata.title, "はやて 1");
        assert_eq!(inside.metadata.authors, ["誰か"]);
        assert_eq!(inside.cover_entry.as_deref(), Some("p2.png"));
    }

    #[test]
    fn a_zip_of_only_gifs_is_a_comic_whose_cover_is_the_first_gif() {
        let Outcome::Book(Kind::Comic, inside) =
            read_entries(&[("p10.gif", b"x"), ("p2.gif", b"x")])
        else {
            panic!("comic");
        };
        assert_eq!(inside.cover_entry.as_deref(), Some("p2.gif"));
    }

    #[test]
    fn every_text_has_the_same_32_mib_limit_even_in_a_comic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limit.zip");
        for size in [MAX_TEXT_BYTES - 1, MAX_TEXT_BYTES, MAX_TEXT_BYTES + 1] {
            let mut entries = vec![("large.txt".into(), vec![b'a'; size as usize])];
            zip_with(&path, &entries);
            let outcome = read(&path);
            if size <= MAX_TEXT_BYTES {
                assert_eq!(
                    outcome.unwrap(),
                    Outcome::Rejected(Rejected::NotAozora),
                    "{size}"
                );
            } else {
                assert!(outcome.unwrap_err().contains("大きすぎ"), "{size}");
            }
            entries.insert(0, ("readme.txt".into(), b"notes".to_vec()));
            entries.extend((1..=10).map(|n| (format!("{n}.png"), b"x".to_vec())));
            zip_with(&path, &entries);
            let outcome = read(&path);
            if size <= MAX_TEXT_BYTES {
                assert!(
                    matches!(outcome.unwrap(), Outcome::Book(Kind::Comic, _)),
                    "{size}"
                );
            } else {
                assert!(outcome.unwrap_err().contains("大きすぎ"), "{size}");
            }
        }
    }

    #[test]
    fn a_text_is_judged_from_its_head_and_tail_only_and_has_a_limit() {
        // 先頭 16 KiB に凡例が無く、末尾 8 KiB の外にある底本は、見つからない
        let middle = format!(
            "題名\n著者\n\n{}底本：「x」\n{}",
            "本文。\n".repeat(7000),
            "後ろ。\n".repeat(7000)
        );
        assert_eq!(
            read_entries(&[("a.txt", middle.as_bytes())]),
            Outcome::Rejected(Rejected::NotAozora)
        );
        // 宣言を信じず、読んだ量で止める
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.zip");
        let big = vec![b'a'; MAX_TEXT_BYTES as usize + 1];
        zip_with(&path, &[("big.txt".to_string(), big)]);
        assert!(read(&path).unwrap_err().contains("大きすぎ"));
    }

    /// 上限を超えた zip は本として並べない (エラーではなく `Ok`)
    #[test]
    fn a_zip_over_a_count_or_total_limit_is_not_a_book_and_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many.zip");
        // `.txt` の数
        let texts: Vec<(String, Vec<u8>)> = (0..=MAX_TEXT_ENTRIES)
            .map(|n| (format!("{n}.txt"), b"x".to_vec()))
            .collect();
        zip_with(&path, &texts);
        assert_eq!(read(&path).unwrap(), Outcome::Rejected(Rejected::TooLarge));
        // ちょうど上限ならこれまでどおり (画像が無く `.txt` が複数)
        zip_with(&path, &texts[..MAX_TEXT_ENTRIES]);
        assert_eq!(read(&path).unwrap(), Outcome::Rejected(Rejected::ManyTexts));
        // 項目の数 (コミックの画像も数える)
        let pages: Vec<(String, Vec<u8>)> = (0..=MAX_ENTRIES)
            .map(|n| (format!("{n}.png"), Vec::new()))
            .collect();
        zip_with(&path, &pages);
        assert_eq!(read(&path).unwrap(), Outcome::Rejected(Rejected::TooLarge));
        zip_with(&path, &pages[..MAX_ENTRIES]);
        assert!(matches!(
            read(&path).unwrap(),
            Outcome::Book(Kind::Comic, _)
        ));
    }

    /// 上限は Hayate Reader の `zip_book.rs` と同じ (constants.json が見本)
    #[test]
    fn the_zip_limits_are_the_shared_ones() {
        let c = vectors("constants");
        let limit = |name: &str| crate::shared_format::number(&c["limits"][name], name);
        assert_eq!(MAX_ENTRIES as u64, limit("zipEntries"), "zipEntries");
        assert_eq!(
            MAX_TEXT_ENTRIES as u64,
            limit("zipTextEntries"),
            "zipTextEntries"
        );
        assert_eq!(
            MAX_TOTAL_TEXT_BYTES,
            limit("zipTextTotalBytes"),
            "zipTextTotalBytes"
        );
    }

    #[test]
    fn texts_stop_being_expanded_at_the_total_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("total.zip");
        // 1 つずつは上限内で、圧縮すると小さい 24 MiB の `.txt` (合計は 64 MiB を超える)
        let text = |n: usize| (format!("{n}.txt"), vec![b'a'; 24 * 1024 * 1024]);
        zip_with(&path, &[text(0), text(1), text(2)]);
        assert_eq!(read(&path).unwrap(), Outcome::Rejected(Rejected::TooLarge));
        // 合計が上限内なら、これまでどおり判定する
        zip_with(&path, &[text(0), text(1)]);
        assert_eq!(read(&path).unwrap(), Outcome::Rejected(Rejected::ManyTexts));
    }

    #[test]
    fn the_name_of_an_entry_is_never_used_as_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        // 絶対パスや Windows のパスの形の名前でも、読むのは項目の中身だけで、何も書き出さない
        zip_with(
            &path,
            &[("/abs/escape.txt".to_string(), AOZORA.as_bytes().to_vec())],
        );
        assert!(matches!(
            read(&path).unwrap(),
            Outcome::Book(Kind::Aozora, _)
        ));
        zip_with(
            &path,
            &[(
                "C:\\evil\\escape.txt".to_string(),
                AOZORA.as_bytes().to_vec(),
            )],
        );
        assert!(matches!(
            read(&path).unwrap(),
            Outcome::Book(Kind::Aozora, _)
        ));
        // `..` の部分を持つ名前は、隠しファイルと同じに数えない
        zip_with(
            &path,
            &[("../escape.txt".to_string(), AOZORA.as_bytes().to_vec())],
        );
        assert_eq!(read(&path).unwrap(), Outcome::Rejected(Rejected::NoBook));
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(names.len(), 1, "a.zip のほかに何も作らない");
    }

    #[test]
    fn something_that_is_not_a_zip_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        std::fs::write(&path, "plain").unwrap();
        assert!(read(&path).is_err());
    }
}
