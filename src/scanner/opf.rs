//! OPF (パッケージ文書) の解析。
//!
//! 本のフォルダに置かれた metadata.opf と、EPUB の中にある OPF のどちらも読む
//! (形は同じ)。書誌 (Dublin Core の dc:title・dc:creator など) と、シリーズを取り出す。
//! シリーズは metadata.opf でよく使われる書き方 (`<meta name="calibre:series" content="…"/>`) と、
//! EPUB 3 の書き方 (`<meta property="belongs-to-collection">` と、それを指す
//! `group-position`) のどちらも読む。EPUB の中の OPF からは、表紙の画像も探す
//! (マニフェストの `properties="cover-image"`、無ければ EPUB 2 の `<meta name="cover">`)。

use std::collections::HashMap;

use quick_xml::escape::{resolve_html5_entity, unescape_with};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::creators::{collapse_whitespace, normalize_role, Creator};
use crate::limits::{
    clamp_chars, MAX_AUTHORS, MAX_DATE_CHARS, MAX_DESCRIPTION_CHARS, MAX_LANGUAGES,
    MAX_LANGUAGE_CHARS, MAX_NAME_CHARS, MAX_TAGS, MAX_TAG_CHARS, MAX_TITLE_CHARS,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OpfMetadata {
    pub title: String,
    /// 著者の名前だけ (並べ替え・絞り込みの鍵。`creators` の名前と同じ並び)
    pub authors: Vec<String>,
    /// 著者と役割。EPUB の OPF の `dc:creator` だけが持つ (ほかは空で、`authors` の名前だけ)
    pub creators: Vec<Creator>,
    pub publisher: String,
    pub languages: Vec<String>,
    pub description: String,
    pub published_date: String,
    pub series: String,
    pub series_index: Option<f64>,
    pub tags: Vec<String>,
    /// 表紙の画像の href (OPF のあるフォルダからの相対パス)。EPUB の中の OPF のときだけ
    pub cover_href: Option<String>,
}

impl OpfMetadata {
    /// 書誌の長さと個数を [`crate::limits`] の上限に収める。書誌は誰でも作れるので、DB に入れる前に
    /// 切り詰める (長い題名はシリーズの推定を、多いタグは DB と絞り込みの一覧を膨らませる)
    pub fn clamp(&mut self) {
        clamp_chars(&mut self.title, MAX_TITLE_CHARS);
        clamp_chars(&mut self.publisher, MAX_NAME_CHARS);
        clamp_chars(&mut self.description, MAX_DESCRIPTION_CHARS);
        clamp_chars(&mut self.published_date, MAX_DATE_CHARS);
        clamp_chars(&mut self.series, MAX_TITLE_CHARS);
        // `authors` と `creators` は同じ並びなので、同じ数で切る
        self.authors.truncate(MAX_AUTHORS);
        for name in &mut self.authors {
            clamp_chars(name, MAX_NAME_CHARS);
        }
        self.creators.truncate(MAX_AUTHORS);
        for creator in &mut self.creators {
            clamp_chars(&mut creator.name, MAX_NAME_CHARS);
        }
        self.languages.truncate(MAX_LANGUAGES);
        for language in &mut self.languages {
            clamp_chars(language, MAX_LANGUAGE_CHARS);
        }
        self.tags.truncate(MAX_TAGS);
        for tag in &mut self.tags {
            clamp_chars(tag, MAX_TAG_CHARS);
        }
    }
}

#[derive(Clone, Copy)]
enum Field {
    Title,
    Creator,
    Publisher,
    Language,
    Description,
    Date,
    Subject,
    /// EPUB 3 の `<meta property="…">値</meta>`
    Property,
}

fn field_for(local_name: &str) -> Option<Field> {
    match local_name {
        "title" => Some(Field::Title),
        "creator" => Some(Field::Creator),
        "publisher" => Some(Field::Publisher),
        "language" => Some(Field::Language),
        "description" => Some(Field::Description),
        "date" => Some(Field::Date),
        "subject" => Some(Field::Subject),
        _ => None,
    }
}

/// EPUB 3 の meta の属性。値 (本文) は読み終えたところで決まる
#[derive(Default)]
struct PropertyMeta {
    property: String,
    id: String,
    refines: String,
}

/// 解析の途中で集める、後から組み合わせるもの
#[derive(Default)]
struct Collected {
    /// belongs-to-collection の id → 名前 (現れた順)
    collections: Vec<(String, String)>,
    /// refines 先の id → (property → 値)
    refinements: HashMap<String, HashMap<String, String>>,
    /// マニフェストの id → href (`<metadata>` より前に `<manifest>` が現れたときと、
    /// `cover_id` に一致した項目だけを覚える)
    manifest: HashMap<String, String>,
    /// EPUB 3 の `properties="cover-image"` を持つ項目の href
    cover_image_href: Option<String>,
    /// EPUB 2 の `<meta name="cover" content="id">`
    cover_id: Option<String>,
    /// `meta.creators` と同じ並びの `dc:creator` の id (EPUB 3 の `refines` が役割を足す宛先)
    creator_ids: Vec<String>,
}

/// OPF から書籍情報を取り出す
pub fn parse_opf(content: &str) -> Result<OpfMetadata, String> {
    // 実体宣言は受け付けない。展開を悪用したメモリ枯渇 (Billion Laughs など) を防ぐ。
    // 本のフォルダの metadata.opf にも、ふつうの EPUB の OPF にも実体宣言は含まれない
    if content
        .as_bytes()
        .windows(b"<!entity".len())
        .any(|w| w.eq_ignore_ascii_case(b"<!entity"))
    {
        return Err("OPF に実体宣言が含まれているため読み込みません".into());
    }

    // trim_text は使わない。文字参照 (&amp; など) は別のイベントとして届くので、
    // 断片ごとに空白を削ると「Bread & Butter」が「Bread&Butter」になる。値の確定時に全体を trim する
    let mut reader = Reader::from_str(content);

    let mut meta = OpfMetadata::default();
    let mut collected = Collected::default();
    let mut in_metadata = false;
    let mut metadata_done = false;
    let mut in_manifest = false;
    let mut current: Option<Field> = None;
    let mut property = PropertyMeta::default();
    // 読んでいる dc:creator の (id, opf:role)
    let mut creator_attrs = (String::new(), String::new());
    // 読み取り中の要素の中に入れ子になった要素の深さ (説明文に XHTML が直接書かれている場合など)
    let mut nested = 0usize;
    let mut text = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name();
                if current.is_some() {
                    nested += 1;
                } else if name.as_ref() == "metadata" {
                    in_metadata = true;
                } else if name.as_ref() == "manifest" {
                    in_manifest = true;
                } else if in_metadata {
                    current = field_for(name.as_ref());
                    if name.as_ref() == "creator" {
                        creator_attrs = creator_attributes(&e);
                    }
                    if name.as_ref() == "meta" {
                        read_meta(&e, &mut meta, &mut collected);
                        property = property_meta(&e);
                        if !property.property.is_empty() {
                            current = Some(Field::Property);
                        }
                    }
                    nested = 0;
                    text.clear();
                }
            }
            Ok(Event::Empty(e)) => {
                if in_metadata && current.is_none() && e.local_name().as_ref() == "meta" {
                    read_meta(&e, &mut meta, &mut collected);
                } else if in_manifest && e.local_name().as_ref() == "item" {
                    read_item(&e, &mut collected, metadata_done);
                }
            }
            Ok(Event::Text(t)) => {
                if current.is_some() {
                    text.push_str(&t);
                }
            }
            Ok(Event::CData(c)) => {
                if current.is_some() {
                    text.push_str(&c.into_inner());
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if current.is_some() {
                    // &#39; のような数値文字参照と、&amp; &nbsp; のような名前付き参照を復号する
                    if let Ok(Some(ch)) = r.resolve_char_ref() {
                        text.push(ch);
                    } else {
                        let name: &str = r.as_ref();
                        match resolve_html5_entity(name) {
                            Some(resolved) => text.push_str(resolved),
                            None => {
                                text.push('&');
                                text.push_str(name);
                                text.push(';');
                            }
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                if let Some(field) = current {
                    if nested > 0 {
                        nested -= 1;
                    } else {
                        match field {
                            Field::Property => collect_property(
                                &std::mem::take(&mut property),
                                text.trim(),
                                &mut collected,
                            ),
                            Field::Creator => add_creator(
                                &mut meta,
                                &mut collected,
                                &collapse_whitespace(&text),
                                std::mem::take(&mut creator_attrs),
                            ),
                            _ => assign(&mut meta, field, text.trim()),
                        }
                        current = None;
                        text.clear();
                    }
                } else if e.local_name().as_ref() == "metadata" {
                    in_metadata = false;
                    metadata_done = true;
                } else if e.local_name().as_ref() == "manifest" {
                    in_manifest = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("OPF を解析できません: {err}")),
            _ => {}
        }
    }

    apply_creator_roles(&mut meta, &collected);
    apply_collections(&mut meta, &collected);
    meta.cover_href = cover_href(&collected);
    Ok(meta)
}

fn assign(meta: &mut OpfMetadata, field: Field, value: &str) {
    if value.is_empty() {
        return;
    }
    let value = value.to_string();
    match field {
        Field::Title if meta.title.is_empty() => meta.title = value,
        Field::Publisher if meta.publisher.is_empty() => meta.publisher = value,
        Field::Description if meta.description.is_empty() => meta.description = value,
        Field::Date if meta.published_date.is_empty() => meta.published_date = value,
        Field::Language => meta.languages.push(value),
        Field::Subject => meta.tags.push(value),
        _ => {}
    }
}

/// `<dc:creator>` の id と、EPUB 2 の `opf:role` (接頭辞は何でもよい。役割コードにそろえる)
fn creator_attributes(e: &BytesStart<'_>) -> (String, String) {
    let id = attribute(e, "id").unwrap_or_default();
    let role = attribute(e, "role")
        .map(|role| normalize_role(&role))
        .unwrap_or_default();
    (id, role)
}

/// 著者を足す。空の名前は数えない (その id を指す `refines` も、何にもならない)
fn add_creator(
    meta: &mut OpfMetadata,
    collected: &mut Collected,
    name: &str,
    (id, role): (String, String),
) {
    if name.is_empty() {
        return;
    }
    meta.authors.push(name.to_string());
    meta.creators.push(Creator {
        name: name.to_string(),
        role,
    });
    collected.creator_ids.push(id);
}

/// EPUB 3 の `<meta refines="#id" property="role">` を、その id の `dc:creator` の役割にする。
/// `opf:role` と両方あれば、こちらが優先 (役割として読めない値なら、役割無しにする)
fn apply_creator_roles(meta: &mut OpfMetadata, collected: &Collected) {
    for (creator, id) in meta.creators.iter_mut().zip(&collected.creator_ids) {
        if id.is_empty() {
            continue;
        }
        if let Some(role) = collected
            .refinements
            .get(id)
            .and_then(|refined| refined.get("role"))
        {
            creator.role = normalize_role(role);
        }
    }
}

/// 属性の値。実体参照を復号する。読めなければ None
fn attribute(e: &BytesStart<'_>, key: &str) -> Option<String> {
    e.attributes().flatten().find_map(|attr| {
        if attr.key.local_name().as_ref() != key {
            return None;
        }
        unescape_with(&attr.value, resolve_html5_entity)
            .ok()
            .map(|value| value.into_owned())
    })
}

/// `<meta name="…" content="…"/>` を読む。`calibre:series` のシリーズと、EPUB 2 の表紙の指定
fn read_meta(e: &BytesStart<'_>, meta: &mut OpfMetadata, collected: &mut Collected) {
    let (Some(name), Some(content)) = (attribute(e, "name"), attribute(e, "content")) else {
        return;
    };
    match name.as_str() {
        "calibre:series" => meta.series = content,
        "calibre:series_index" => {
            meta.series_index = content.trim().parse::<f64>().ok().filter(|n| *n != 0.0);
        }
        "cover" => collected.cover_id = Some(content),
        _ => {}
    }
}

fn property_meta(e: &BytesStart<'_>) -> PropertyMeta {
    PropertyMeta {
        property: attribute(e, "property").unwrap_or_default(),
        id: attribute(e, "id").unwrap_or_default(),
        refines: attribute(e, "refines").unwrap_or_default(),
    }
}

fn collect_property(meta: &PropertyMeta, value: &str, collected: &mut Collected) {
    if value.is_empty() {
        return;
    }
    if meta.property == "belongs-to-collection" {
        collected
            .collections
            .push((meta.id.clone(), value.to_string()));
    } else if let Some(target) = meta.refines.strip_prefix('#') {
        collected
            .refinements
            .entry(target.to_string())
            .or_default()
            .insert(meta.property.clone(), value.to_string());
    }
}

/// マニフェストの `<item id="…" href="…" properties="…"/>` を 1 パスで読む。
/// `<metadata>` を読み終えた後は `cover_id` が確定しているので、表紙に関係しない項目は覚えない
fn read_item(e: &BytesStart<'_>, collected: &mut Collected, metadata_done: bool) {
    let mut raw_id = None;
    let mut raw_href = None;
    let mut raw_properties = None;
    for attr in e.attributes().flatten() {
        match attr.key.local_name().as_ref() {
            "id" if raw_id.is_none() => raw_id = Some(attr.value),
            "href" if raw_href.is_none() => raw_href = Some(attr.value),
            "properties" if raw_properties.is_none() => raw_properties = Some(attr.value),
            _ => {}
        }
    }
    let (Some(raw_id), Some(raw_href)) = (raw_id, raw_href) else {
        return;
    };
    let is_cover_image = raw_properties.as_ref().is_some_and(|props| {
        unescape_with(props, resolve_html5_entity)
            .is_ok_and(|props| props.split_whitespace().any(|p| p == "cover-image"))
    });
    if is_cover_image {
        if collected.cover_image_href.is_none() {
            if let Ok(href) = unescape_with(&raw_href, resolve_html5_entity) {
                collected.cover_image_href = Some(href.into_owned());
            }
        }
        return;
    }
    if metadata_done {
        let Some(cover_id) = collected.cover_id.as_deref() else {
            return;
        };
        let Ok(id) = unescape_with(&raw_id, resolve_html5_entity) else {
            return;
        };
        if id != cover_id {
            return;
        }
        if let Ok(href) = unescape_with(&raw_href, resolve_html5_entity) {
            collected
                .manifest
                .insert(id.into_owned(), href.into_owned());
        }
    } else if let (Ok(id), Ok(href)) = (
        unescape_with(&raw_id, resolve_html5_entity),
        unescape_with(&raw_href, resolve_html5_entity),
    ) {
        collected
            .manifest
            .insert(id.into_owned(), href.into_owned());
    }
}

/// EPUB 3 のコレクションのうち、シリーズのもの (種類の書かれていないものも含む) を、
/// `calibre:series` が無いときのシリーズにする
fn apply_collections(meta: &mut OpfMetadata, collected: &Collected) {
    if !meta.series.is_empty() {
        return;
    }
    let series = collected.collections.iter().find(|(id, _)| {
        let kind = collected
            .refinements
            .get(id)
            .and_then(|refined| refined.get("collection-type"));
        kind.is_none_or(|kind| kind == "series")
    });
    if let Some((id, name)) = series {
        meta.series = name.clone();
        meta.series_index = collected
            .refinements
            .get(id)
            .and_then(|refined| refined.get("group-position"))
            .and_then(|position| position.trim().parse::<f64>().ok())
            .filter(|n| *n != 0.0);
    }
}

/// 表紙の画像。EPUB 3 の cover-image、無ければ EPUB 2 の meta で指した項目
fn cover_href(collected: &Collected) -> Option<String> {
    collected.cover_image_href.clone().or_else(|| {
        let id = collected.cover_id.as_ref()?;
        collected.manifest.get(id).cloned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opf(title: &str, description: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>{title}</dc:title>
    <dc:creator opf:role="aut">Test Author</dc:creator>
    <dc:description>{description}</dc:description>
  </metadata>
</package>"#
        )
    }

    #[test]
    fn parses_series_meta() {
        let meta = parse_opf(
            r#"<?xml version='1.0' encoding='utf-8'?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
  <dc:title>Bread &amp; Butter &lt;Special&gt;</dc:title>
  <dc:creator opf:role="aut">John Doe</dc:creator>
  <dc:creator opf:role="aut">Jane Roe</dc:creator>
  <dc:publisher>Nobody's Press</dc:publisher>
  <dc:language>en</dc:language>
  <dc:language>fr</dc:language>
  <dc:description><![CDATA[<p>A <b>rich</b> description.</p>]]></dc:description>
  <dc:date>2020-01-02</dc:date>
  <dc:subject>Fiction</dc:subject>
  <meta name="calibre:series" content="Test &amp; Series"/>
  <meta name="calibre:series_index" content="1.5"/>
 </metadata>
</package>"#,
        )
        .unwrap();
        assert_eq!(meta.title, "Bread & Butter <Special>");
        assert_eq!(meta.authors, ["John Doe", "Jane Roe"]);
        assert_eq!(meta.publisher, "Nobody's Press");
        assert_eq!(meta.languages, ["en", "fr"]);
        assert_eq!(meta.description, "<p>A <b>rich</b> description.</p>");
        assert_eq!(meta.published_date, "2020-01-02");
        assert_eq!(meta.tags, ["Fiction"]);
        assert_eq!(meta.series, "Test & Series");
        assert_eq!(meta.series_index, Some(1.5));
    }

    #[test]
    fn decodes_numeric_and_html_character_references() {
        let meta = parse_opf(&opf(
            "Alice&#x27;s &#39;Book&#39; It&#8217;s",
            "a&amp;nbsp;b",
        ))
        .unwrap();
        assert_eq!(meta.title, "Alice's 'Book' It\u{2019}s");
    }

    #[test]
    fn rejects_entity_declarations() {
        let bomb = r#"<?xml version="1.0"?>
<!DOCTYPE package [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;">]>
<package><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>&b;</dc:title></metadata></package>"#;
        assert!(parse_opf(bomb).is_err());
        assert!(parse_opf(&bomb.replace("ENTITY", "entity")).is_err());
    }

    #[test]
    fn reads_an_epub3_series_and_cover() {
        let meta = parse_opf(
            r##"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>はやて図書室 2</dc:title>
  <meta property="belongs-to-collection" id="c01">はやて図書室</meta>
  <meta refines="#c01" property="collection-type">series</meta>
  <meta refines="#c01" property="group-position">2</meta>
  <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>
 </metadata>
 <manifest>
  <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
  <item id="c" href="images/cover.jpg" media-type="image/jpeg" properties="cover-image"/>
 </manifest>
</package>"##,
        )
        .unwrap();
        assert_eq!(meta.title, "はやて図書室 2");
        assert_eq!(meta.series, "はやて図書室");
        assert_eq!(meta.series_index, Some(2.0));
        assert_eq!(meta.cover_href.as_deref(), Some("images/cover.jpg"));
    }

    #[test]
    fn reads_an_epub2_cover_and_prefers_the_series_meta() {
        let meta = parse_opf(
            r#"<package><metadata>
  <meta name="cover" content="cover-img"/>
  <meta name="calibre:series" content="Meta Series"/>
  <meta property="belongs-to-collection" id="c">Other</meta>
 </metadata>
 <manifest><item id="cover-img" href="c%20over.png" media-type="image/png"/></manifest>
</package>"#,
        )
        .unwrap();
        assert_eq!(meta.cover_href.as_deref(), Some("c%20over.png"));
        assert_eq!(meta.series, "Meta Series");
    }

    #[test]
    fn reads_an_epub2_cover_even_when_manifest_precedes_metadata() {
        let meta = parse_opf(
            r#"<package>
 <manifest>
  <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  <item id="cover-img" href="cover.jpg" media-type="image/jpeg"/>
 </manifest>
 <metadata>
  <meta name="cover" content="cover-img"/>
 </metadata>
</package>"#,
        )
        .unwrap();
        assert_eq!(meta.cover_href.as_deref(), Some("cover.jpg"));
    }

    #[test]
    fn a_collection_that_is_not_a_series_is_not_one() {
        let meta = parse_opf(
            r##"<package><metadata>
  <meta property="belongs-to-collection" id="c">A Set</meta>
  <meta refines="#c" property="collection-type">set</meta>
 </metadata></package>"##,
        )
        .unwrap();
        assert_eq!(meta.series, "");
    }

    /// 著者・訳者の読み方の見本 (shared-format/vectors/creators.json)。Hayate Reader の
    /// epub/opf.rs も同じ見本を読む。表示は creators.rs が確かめる
    #[test]
    fn creators_follow_the_shared_vectors() {
        use crate::shared_format::{array, string, vectors};
        let found = vectors("creators");
        for case in array(&found["cases"], "cases") {
            let name = string(&case["name"], "name");
            let meta = parse_opf(&format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    {}
  </metadata>
</package>"#,
                string(&case["metadata"], "metadata")
            ))
            .unwrap();
            let expected: Vec<Creator> = array(&case["authors"], "authors")
                .iter()
                .map(|c| Creator {
                    name: string(&c["name"], "name").to_string(),
                    role: string(&c["role"], "role").to_string(),
                })
                .collect();
            assert_eq!(meta.creators, expected, "creators.json: {name}: authors");
            // 並べ替え・絞り込みの鍵になる名前は、役割を除いた同じ並び
            let names: Vec<&str> = expected.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(meta.authors, names, "creators.json: {name}: names");
            assert_eq!(
                meta.authors.first().map_or("", String::as_str),
                string(&case["author"], "author"),
                "creators.json: {name}: author"
            );
        }
    }

    #[test]
    fn clamp_cuts_lengths_and_counts_but_leaves_ordinary_bibliography_alone() {
        use crate::limits::*;
        let ordinary = OpfMetadata {
            title: "あ".repeat(200),
            authors: (0..100).map(|n| format!("著者{n}")).collect(),
            creators: (0..100)
                .map(|n| Creator {
                    name: format!("著者{n}"),
                    role: "aut".into(),
                })
                .collect(),
            publisher: "出版社".into(),
            languages: vec!["ja".into(), "en-US".into()],
            description: "説明".repeat(5_000),
            published_date: "2026-12-12".into(),
            series: "シリーズ".into(),
            tags: (0..50).map(|n| format!("タグ{n}")).collect(),
            ..OpfMetadata::default()
        };
        let mut clamped = ordinary.clone();
        clamped.clamp();
        assert_eq!(clamped, ordinary);

        let mut huge = OpfMetadata {
            title: "a".repeat(MAX_TITLE_CHARS * 3),
            authors: vec!["a".repeat(MAX_NAME_CHARS * 2); MAX_AUTHORS + 10],
            creators: vec![
                Creator {
                    name: "a".repeat(MAX_NAME_CHARS * 2),
                    role: "aut".into(),
                };
                MAX_AUTHORS + 10
            ],
            publisher: "a".repeat(MAX_NAME_CHARS * 2),
            languages: vec!["a".repeat(MAX_LANGUAGE_CHARS * 2); MAX_LANGUAGES + 1],
            description: "a".repeat(MAX_DESCRIPTION_CHARS + 1),
            published_date: "a".repeat(MAX_DATE_CHARS + 1),
            series: "a".repeat(MAX_TITLE_CHARS + 1),
            tags: vec!["a".repeat(MAX_TAG_CHARS + 1); MAX_TAGS + 1],
            ..OpfMetadata::default()
        };
        huge.clamp();
        assert_eq!(huge.title.chars().count(), MAX_TITLE_CHARS);
        assert_eq!(huge.authors.len(), MAX_AUTHORS);
        assert_eq!(huge.creators.len(), MAX_AUTHORS);
        assert!(huge
            .authors
            .iter()
            .all(|a| a.chars().count() == MAX_NAME_CHARS));
        assert_eq!(huge.creators[0].name.chars().count(), MAX_NAME_CHARS);
        assert_eq!(huge.publisher.chars().count(), MAX_NAME_CHARS);
        assert_eq!(huge.languages.len(), MAX_LANGUAGES);
        assert_eq!(huge.languages[0].chars().count(), MAX_LANGUAGE_CHARS);
        assert_eq!(huge.description.chars().count(), MAX_DESCRIPTION_CHARS);
        assert_eq!(huge.published_date.chars().count(), MAX_DATE_CHARS);
        assert_eq!(huge.series.chars().count(), MAX_TITLE_CHARS);
        assert_eq!(huge.tags.len(), MAX_TAGS);
        assert_eq!(huge.tags[0].chars().count(), MAX_TAG_CHARS);
    }
}
