// ==================================================
// 動作確認用のライブラリ
// ==================================================
//
// app.js の `start --fixture` と e2e/ のテストが使う。中身は固定で、テストは
// FIXTURE_BOOKS の件数や題名を当てにしている。本を足すときはテストも見直すこと。
//
// 画面で確かめたいことを 1 冊ずつに割り当ててある。
// - 吾輩は猫である: 説明文に危険な HTML (src/ui/html_text.rs が落とすもの)、読みかけ、
//   Reader で付けたしおり・メモ・マーカー
// - こころ: 読了
// - 銀河鉄道の夜: 表紙なし (代わりの表示)
// - 風の旅人 1〜3: metadata.opf の calibre:series によるシリーズ。1 巻は読了 (続きは 2 巻)
// - The Quiet Harbor: 英語の本、文字参照を含む出版社名
// - 注文の多い料理店: EPUB が無く、青空文庫形式のテキストだけがある本
// - 春と修羅: metadata.opf の無い、フォルダに置いただけの EPUB (書誌と表紙は中から読む)
// - はやて図書室 1: フォルダに置いただけのコミック (CBZ、題名は ComicInfo.xml から)
// - 走れメロス: フォルダに置いただけの青空文庫形式のテキスト (題名と著者は見出しから)。
//   同じフォルダの、青空文庫形式でない .txt は本として並ばない
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import path from "node:path";

import { epub, escapeXml, png, zip } from "./formats.js";

/** 読書位置の共有ファイルの置き場所 (Reader の SHARED_DIR と同じ) */
export const SHARED_DIR = "com.hayatedayon.hayate-shared";

export const FIXTURE_BOOKS = [
  {
    id: 1,
    title: "吾輩は猫である",
    author: "夏目漱石",
    publisher: "青空文庫",
    date: "1905-01-01",
    tags: ["小説", "古典"],
    color: [52, 101, 164],
    description:
      '<p>名前はまだ無い<b>猫</b>の話。</p><script>window.__fixtureXss = 1</script><img src="x" onerror="window.__fixtureXss = 2">',
    reading: {
      progress: 0.4,
      finished: false,
      lastReadAt: "2026-09-01T10:00:00+09:00",
      highlights: [
        {
          id: "hl-fixture-1",
          chapterIndex: 0,
          start: 7,
          end: 14,
          text: "名前はまだ無い。",
          label: "第一章",
          color: "green",
          page: 1,
          progress: 0.2,
          createdAt: "2026-09-01T09:30:00.000Z",
          note: "マーカーのメモ",
        },
      ],
      bookmarks: [
        {
          id: "bm-fixture-1",
          chapterIndex: 0,
          pageInChapter: 0,
          label: "第一章",
          excerpt: "吾輩は猫である。名前はまだ無い。",
          page: 1,
          progress: 0.1,
          createdAt: "2026-09-01T09:00:00.000Z",
          note: "書き出しが有名\n<b>太字ではない</b>",
        },
      ],
    },
  },
  {
    id: 2,
    title: "こころ",
    author: "夏目漱石",
    publisher: "青空文庫",
    date: "1914-01-01",
    tags: ["小説"],
    color: [78, 154, 6],
    description: "<p>先生と私。</p>",
    reading: { progress: 1, finished: true, lastReadAt: "2026-08-01T10:00:00+09:00" },
    log: {
      finishes: [
        { at: "2026-03-14T12:00:00.000Z", day: "2026-03-14" },
        { at: "2026-08-01T01:00:00.000Z", day: "2026-08-01" },
      ],
      days: {
        "2026-03-12": { seconds: 5400, chars: 40000 },
        "2026-03-14": { seconds: 3600, chars: 30000 },
        "2026-07-30": { seconds: 7260, chars: 52000 },
        "2026-08-01": { seconds: 1800, chars: 12000 },
      },
    },
  },
  {
    id: 3,
    title: "銀河鉄道の夜",
    author: "宮沢賢治",
    publisher: "青空文庫",
    date: "1934-01-01",
    tags: ["童話"],
    color: null,
    description: "<p>ジョバンニとカムパネルラ。</p>",
    // Reader が記録した、読んだ時間 (reading-log.json)。まだ読み終えていない本。日付はその端末のローカルの日付
    log: {
      finishes: [],
      days: { "2026-08-30": { seconds: 1260, chars: 9800 }, "2026-09-02": { seconds: 2700, chars: 21000 } },
    },
  },
  ...[1, 2, 3].map((volume) => ({
    id: 3 + volume,
    title: `風の旅人 ${volume}`,
    author: "山田花子",
    publisher: "テスト出版",
    date: `2020-0${volume}-01`,
    tags: ["ファンタジー"],
    color: [117, 80, 123 + volume * 30],
    description: `<p>第${volume}巻。</p>`,
    series: { name: "風の旅人", index: volume },
    ...(volume === 1 ? { reading: { progress: 1, finished: true, lastReadAt: "2026-07-01T10:00:00+09:00" } } : {}),
    ...(volume === 1
      ? {
          log: {
            finishes: [{ at: "2026-07-01T01:00:00.000Z", day: "2026-07-01" }],
            days: { "2026-06-30": { seconds: 2400, chars: 15000 }, "2026-07-01": { seconds: 900, chars: 6000 } },
          },
        }
      : {}),
  })),
  {
    id: 7,
    title: "The Quiet Harbor",
    author: "Jane Roe",
    publisher: "Nobody's Press",
    date: "2019-05-01",
    tags: ["Fiction"],
    color: [204, 0, 0],
    description: "<p>A <i>quiet</i> story &amp; a harbor.</p>",
    language: "en",
  },
  {
    id: 8,
    title: "注文の多い料理店",
    author: "宮沢賢治",
    publisher: "青空文庫",
    date: "1924-12-01",
    tags: ["童話"],
    color: [193, 125, 17],
    description: "<p>山猫軒の注文。</p>",
    format: "txt",
  },
  {
    id: 9,
    title: "春と修羅",
    author: "宮沢賢治",
    publisher: "青空文庫",
    date: "1924-04-20",
    tags: ["詩"],
    color: [92, 53, 102],
    description: "",
    // metadata.opf の無いフォルダに置く
    loose: "本棚",
  },
  {
    id: 10,
    title: "はやて図書室 1",
    author: "疾風三郎",
    publisher: "",
    date: "",
    tags: ["漫画"],
    color: [245, 121, 0],
    description: "",
    format: "cbz",
    loose: "コミック",
  },
  {
    id: 11,
    title: "走れメロス",
    author: "太宰治",
    publisher: "",
    date: "",
    tags: [],
    description: "",
    format: "txt",
    loose: "青空文庫",
  },
];

/** 著者の数 (統計の確認用) */
export const FIXTURE_AUTHOR_COUNT = new Set(FIXTURE_BOOKS.map((book) => book.author)).size;

/**
 * OPF の本のフォルダを並べたライブラリを root に作る。
 * 返すのは、作った本の EPUB のパス (実体のパス) を足した一覧
 * @param {string} root
 */
export function createLibraryFixture(root) {
  mkdirSync(root, { recursive: true });
  const created = [];
  for (const book of FIXTURE_BOOKS) {
    if (book.loose) {
      created.push({ ...book, epubPath: createLooseBook(root, book) });
      continue;
    }
    const dir = path.join(root, book.author, `${book.title} (${book.id})`);
    mkdirSync(dir, { recursive: true });
    const cover = book.color ? png(120, 180, book.color) : undefined;
    const epubPath = path.join(dir, `${book.title} - ${book.author}.${book.format === "txt" ? "txt" : "epub"}`);
    if (book.format === "txt") {
      // 青空文庫の形: 題名、著者、空行、本文
      writeFileSync(epubPath, `${book.title}\n${book.author}\n\n\u3000二人の若い紳士が、すっかりイギリスの兵隊のかたちをして、\n`);
    } else {
      writeFileSync(
        epubPath,
        epub({
          identifier: `urn:uuid:hayate-fixture-${book.id}`,
          title: book.title,
          author: book.author,
          language: book.language ?? "ja",
          chapters: [{ title: "第一章", body: `<p>${escapeXml(book.title)}</p>` }],
          cover,
        }),
      );
    }
    writeFileSync(path.join(dir, "metadata.opf"), opf(book));
    if (cover) writeFileSync(path.join(dir, "cover.png"), cover);
    created.push({ ...book, epubPath: realpathSync(epubPath) });
  }
  return created;
}

/**
 * フォルダに置いただけの本 (metadata.opf の無いもの) を作る。書誌と表紙は本のファイルの中に
 * @returns {string} 本のファイルの実体のパス
 */
function createLooseBook(root, book) {
  const dir = path.join(root, book.loose);
  mkdirSync(dir, { recursive: true });
  if (book.format === "txt") {
    // 青空文庫の形 (見出し、凡例、本文、底本)。改行は配布物と同じ CRLF
    const file = path.join(dir, "hashire_merosu.txt");
    const rule = "-".repeat(55);
    const lines = [
      book.title,
      book.author,
      "",
      rule,
      "【テキスト中に現れる記号について】",
      "《》：ルビ",
      rule,
      "",
      "\u3000メロスは激怒《げきど》した。",
      "",
      "底本：「走れメロス」",
    ];
    writeFileSync(file, lines.join("\r\n") + "\r\n");
    // 青空文庫形式でないテキストは、本として並ばない
    writeFileSync(path.join(dir, "readme.txt"), "このフォルダは青空文庫の本を置く場所です。\n");
    return realpathSync(file);
  }
  const cover = png(120, 180, book.color);
  if (book.format === "cbz") {
    // シリーズは書かない (1 冊だけのシリーズがまとまって、シリーズのテストの数が変わらないように)
    const file = path.join(dir, "hayate-01.cbz");
    const info = `<?xml version="1.0" encoding="utf-8"?>
<ComicInfo><Title>${escapeXml(book.title)}</Title><Writer>${escapeXml(book.author)}</Writer>
<Genre>${escapeXml(book.tags.join(","))}</Genre><Manga>YesAndRightToLeft</Manga></ComicInfo>`;
    writeFileSync(
      file,
      zip([
        { name: "p1.png", data: cover },
        { name: "p2.png", data: png(120, 180, [0, 0, 0]) },
        { name: "ComicInfo.xml", data: info },
      ]),
    );
    return realpathSync(file);
  }
  const file = path.join(dir, `${book.title}.epub`);
  writeFileSync(
    file,
    epub({
      identifier: `urn:uuid:hayate-fixture-${book.id}`,
      title: book.title,
      author: book.author,
      language: "ja",
      chapters: [{ title: "序", body: `<p>${escapeXml(book.title)}</p>` }],
      cover,
    }),
  );
  return realpathSync(file);
}

/**
 * zip に入れた本だけを置いたライブラリを root に作る (FIXTURE_BOOKS には入れない。冊数が増えると
 * 一覧が窓に収まらず、カードの数を当てにするテストが変わるため)。
 * - 蜘蛛の糸 (kumo.zip): 青空文庫形式のテキストと使わない挿絵。表紙は無い
 * - zip のコミック (scans.zip): 画像だけ。ComicInfo.xml の題名と、最初のページの表紙
 * - scans-notes.zip: 説明 .txt が 2 つと画像 10 枚。コミックとして並ぶ
 * - plain-text.zip: 青空文庫形式ではない作品 1 つ。Reader では開けるが、棚には並べない
 * - backup.zip (画像もテキストも入っていない)・two.zip (テキストが 2 つ)・broken.zip (zip ではない):
 *   本ではないので、並ばず、エラーにも数えない
 * @param {string} root
 * @returns {{ aozora: string, comic: string }} 2 冊のファイルの実体のパス
 */
export function createZipLibrary(root) {
  mkdirSync(root, { recursive: true });
  const rule = "-".repeat(55);
  const text = [
    "蜘蛛の糸",
    "芥川龍之介",
    "",
    rule,
    "【テキスト中に現れる記号について】",
    "《》：ルビ",
    rule,
    "",
    "\u3000ある日のことでございます。",
    "",
    "底本：「蜘蛛の糸」",
  ].join("\r\n");
  writeFileSync(
    path.join(root, "kumo.zip"),
    zip([
      { name: "kumo/kumo.txt", data: `${text}\r\n` },
      { name: "kumo/fig01.png", data: png(60, 40, [200, 200, 200]) },
    ]),
  );
  const info = `<?xml version="1.0" encoding="utf-8"?>
<ComicInfo><Title>zip のコミック</Title><Writer>疾風三郎</Writer><Manga>YesAndRightToLeft</Manga></ComicInfo>`;
  writeFileSync(
    path.join(root, "scans.zip"),
    zip([
      { name: "p2.png", data: png(120, 180, [0, 0, 0]) },
      { name: "p1.png", data: png(120, 180, [117, 80, 123]) },
      { name: "ComicInfo.xml", data: info },
    ]),
  );
  writeFileSync(
    path.join(root, "scans-notes.zip"),
    zip([
      { name: "readme.txt", data: "画像の説明です。\n" },
      { name: "license.txt", data: "配布の説明です。\n" },
      { name: "ComicInfo.xml", data: info.replace("zip のコミック", "説明が 2 つのコミック") },
      ...Array.from({ length: 10 }, (_, i) => ({
        name: `pages/${i + 1}.png`,
        data: png(120, 180, [80 + i * 10, 110, 150]),
      })),
    ]),
  );
  writeFileSync(
    path.join(root, "plain-text.zip"),
    zip([{ name: "work.txt", data: "凡例のない作品\n作者\n\n　風が吹いた。\n" }]),
  );
  writeFileSync(path.join(root, "backup.zip"), zip([{ name: "memo.docx", data: "not a book" }]));
  writeFileSync(
    path.join(root, "two.zip"),
    zip([
      { name: "a.txt", data: "a" },
      { name: "b.txt", data: "b" },
      { name: "1.png", data: png(10, 10, [0, 0, 0]) },
    ]),
  );
  writeFileSync(path.join(root, "broken.zip"), "this is not a zip");
  return { aozora: realpathSync(path.join(root, "kumo.zip")), comic: realpathSync(path.join(root, "scans.zip")) };
}

/**
 * 著者に役割 (訳・絵・編) のある本だけを置いたライブラリを root に作る (FIXTURE_BOOKS には入れない。
 * 冊数や著者の数を当てにするテストが変わるため)。役割の読み方は shared-format/vectors/creators.json
 * - 貧しき人々 (フォルダに置いただけの EPUB): EPUB 2 の opf:role の著者と、EPUB 3 の refines の訳者、
 *   opf:role の絵の人
 * - 夢十夜 (metadata.opf のある本のフォルダ): 著者と、opf:role の編者
 * - 役割の無い本 (フォルダに置いただけの EPUB): 役割を書かない著者 2 人
 * @param {string} root
 */
export function createCreatorsLibrary(root) {
  mkdirSync(root, { recursive: true });
  const cover = png(120, 180, [90, 120, 60]);
  writeFileSync(
    path.join(root, "貧しき人々.epub"),
    epub({
      identifier: "urn:uuid:hayate-fixture-creators-1",
      title: "貧しき人々",
      author: "フョードル・ドストエフスキー",
      creators: [
        { name: "フョードル・ドストエフスキー", role: "aut" },
        { name: "神西清", id: "tr", refinedRole: "trl" },
        { name: "Jane Roe", role: "ill" },
      ],
      language: "ja",
      chapters: [{ title: "序", body: "<p>貧しき人々</p>" }],
      cover,
    }),
  );
  writeFileSync(
    path.join(root, "役割なし.epub"),
    epub({
      identifier: "urn:uuid:hayate-fixture-creators-3",
      title: "役割なし",
      author: "山田花子",
      creators: [{ name: "山田花子" }, { name: "山田太郎" }],
      language: "ja",
      chapters: [{ title: "序", body: "<p>役割なし</p>" }],
      cover,
    }),
  );
  const dir = path.join(root, "夏目漱石", "夢十夜 (2)");
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, "夢十夜.epub"), epub({
    identifier: "urn:uuid:hayate-fixture-creators-2",
    title: "夢十夜",
    author: "夏目漱石",
    language: "ja",
    chapters: [{ title: "第一夜", body: "<p>こんな夢を見た。</p>" }],
    cover,
  }));
  writeFileSync(
    path.join(dir, "metadata.opf"),
    `<?xml version='1.0' encoding='utf-8'?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uuid_id" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:identifier opf:scheme="uuid" id="uuid_id">hayate-fixture-creators-2</dc:identifier>
    <dc:title>夢十夜</dc:title>
    <dc:creator opf:role="aut">夏目漱石</dc:creator>
    <dc:creator opf:role="edt">Max Poe</dc:creator>
    <dc:language>jpn</dc:language>
  </metadata>
</package>`,
  );
  writeFileSync(path.join(dir, "cover.png"), cover);
}

/**
 * 同じ本の複数の形式を置いたライブラリを root に作る (FIXTURE_BOOKS には入れない。冊数を当てにする
 * テストが変わるため)。metadata.opf のある本のフォルダに EPUB・MOBI・PDF が 1 つずつ。
 * 優先の設定で、一覧に出る形式が替わる。MOBI と PDF は中身を読まないので、先頭の数バイトだけの見本
 * @param {string} root
 */
export function createFormatsLibrary(root) {
  const dir = path.join(root, "夏目漱石", "二つの形式 (1)");
  mkdirSync(dir, { recursive: true });
  const cover = png(120, 180, [60, 90, 120]);
  writeFileSync(
    path.join(dir, "book.epub"),
    epub({
      identifier: "urn:uuid:hayate-fixture-formats-1",
      title: "二つの形式",
      author: "夏目漱石",
      language: "ja",
      chapters: [{ title: "序", body: "<p>二つの形式</p>" }],
      cover,
    }),
  );
  // 先頭の印だけを持つ見本 (MOBI は 60 バイト目から BOOKMOBI)
  writeFileSync(path.join(dir, "book.mobi"), Buffer.concat([Buffer.alloc(60), Buffer.from("BOOKMOBI")]));
  writeFileSync(path.join(dir, "book.azw"), Buffer.concat([Buffer.alloc(60), Buffer.from("BOOKMOBI"), Buffer.from("x")]));
  writeFileSync(path.join(dir, "book.pdf"), "%PDF-1.4\n%%EOF\n");
  writeFileSync(
    path.join(dir, "metadata.opf"),
    `<?xml version='1.0' encoding='utf-8'?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uuid_id" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:identifier opf:scheme="uuid" id="uuid_id">hayate-fixture-formats-1</dc:identifier>
    <dc:title>二つの形式</dc:title>
    <dc:creator opf:role="aut">夏目漱石</dc:creator>
    <dc:language>jpn</dc:language>
  </metadata>
</package>`,
  );
  writeFileSync(path.join(dir, "cover.png"), cover);
}

/**
 * フォルダに置いただけの MOBI・KFX・PDF・CBT・.kepub を置いたライブラリを root に作る (FIXTURE_BOOKS には
 * 入れない。冊数を当てにするテストが変わるため)。中身は読まず、先頭の印だけを確かめて並べるので、
 * どれも先頭の印だけの見本。題名はファイルの名前になり、表紙は代わりの表示になる。
 * 読めない .kepub は ZIP でありさえすれば並ぶ。印の無い script.pdf は並ばず、読めなかった本としてエラーに数える
 * @param {string} root
 */
export function createUnreadLibrary(root) {
  mkdirSync(root, { recursive: true });
  writeFileSync(path.join(root, "置いただけの MOBI.azw3"), Buffer.concat([Buffer.alloc(60), Buffer.from("BOOKMOBI"), Buffer.alloc(20)]));
  writeFileSync(path.join(root, "置いただけの KFX.kfx"), Buffer.concat([Buffer.from("CONT"), Buffer.alloc(8)]));
  writeFileSync(path.join(root, "置いただけの PDF.pdf"), "%PDF-1.4\n%%EOF\n");
  const header = Buffer.alloc(512);
  header.write("page1.png");
  header.write("        ", 148);
  const sum = header.reduce((total, byte) => total + byte, 0);
  header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148);
  writeFileSync(path.join(root, "置いただけの CBT.cbt"), header);
  writeFileSync(path.join(root, "置いただけの kepub.kepub"), zip([{ name: "note.xml", data: "<x/>" }]));
  writeFileSync(path.join(root, "script.pdf"), "#!/bin/sh\necho pwned\n");
}

/** Reader は記録の見出しに fs::canonicalize したパスを使う。Windows ではそれが \\?\C:\… の形になる */
function readerKey(file) {
  return process.platform === "win32" && !file.startsWith("\\\\") ? `\\\\?\\${file}` : file;
}

/**
 * Reader が残す形の読書位置と、しおり・メモ・マーカーの共有ファイルを dataHome の下に書く。
 * 形式は Reader 側の src-tauri/src/reading_state.rs と annotations.rs
 * @param {string} dataHome XDG_DATA_HOME にあたる場所
 * @param {ReturnType<typeof createLibraryFixture>} books
 */
export function writeReadingState(dataHome, books) {
  const entries = {};
  const annotations = {};
  for (const book of books) {
    if (!book.reading) continue;
    const key = readerKey(book.epubPath);
    const identity = {
      path: book.epubPath,
      identifier: `urn:uuid:hayate-fixture-${book.id}`,
      fingerprint: fingerprint(readFileSync(book.epubPath)),
      title: book.title,
      author: book.author,
    };
    entries[key] = {
      ...identity,
      chapterIndex: 0,
      pageInChapter: 0,
      progress: book.reading.progress,
      finished: book.reading.finished,
      lastReadAt: book.reading.lastReadAt,
    };
    if (book.reading.bookmarks || book.reading.highlights) {
      annotations[key] = {
        ...identity,
        updatedAt: book.reading.lastReadAt,
        bookmarks: book.reading.bookmarks ?? [],
        highlights: book.reading.highlights ?? [],
      };
    }
  }
  const dir = path.join(dataHome, SHARED_DIR);
  mkdirSync(dir, { recursive: true });
  // 読んだ時間と読み終えた日 (Reader の reading_log.rs。鍵は本の指紋)
  const logBooks = {};
  for (const book of books) {
    if (!book.log) continue;
    logBooks[fingerprint(readFileSync(book.epubPath))] = {
      identifier: `urn:uuid:hayate-fixture-${book.id}`,
      title: book.title,
      author: book.author,
      finishes: book.log.finishes,
      days: book.log.days,
    };
  }
  if (Object.keys(logBooks).length > 0) {
    writeFileSync(path.join(dir, "reading-log.json"), JSON.stringify({ version: 1, books: logBooks }));
  }
  const file = path.join(dir, "reading-state.json");
  writeFileSync(file, JSON.stringify({ version: 1, books: entries }, null, 2));
  // しおり・メモ・マーカーは本 1 冊ずつのファイルと、その索引
  const annotationsDir = path.join(dir, "annotations");
  mkdirSync(annotationsDir, { recursive: true });
  const index = {};
  for (const [key, record] of Object.entries(annotations)) {
    const name = `${nameHash(key)}.json`;
    writeFileSync(path.join(annotationsDir, name), JSON.stringify(record));
    index[key] = { file: name, path: record.path, identifier: record.identifier, fingerprint: record.fingerprint };
  }
  writeFileSync(
    path.join(annotationsDir, "index.json"),
    JSON.stringify({ version: 1, books: index }),
  );
  return file;
}

/**
 * Reader が本ごとのしおりのファイルに付ける名前 (記録の見出しの FNV-1a 64 の 16 進)。
 * 同期のフォルダの本ごとのファイルも、指紋を同じ計算で名前にする (src-tauri/src/sync.rs)。
 * src-tauri/src/fingerprint.rs の hash_hex と同じ計算
 * @param {string} key
 */
export function nameHash(key) {
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(key, "utf8")) {
    hash ^= BigInt(byte);
    hash = (hash * 0x100000001b3n) & 0xffffffffffffffffn;
  }
  return hash.toString(16).padStart(16, "0");
}

/**
 * 本のファイルの指紋。src-tauri/src/fingerprint.rs と同じ計算
 * (長さ 8 バイト LE、先頭 64 KiB、末尾 64 KiB の FNV-1a 64)
 * @param {Buffer} bytes
 */
export function fingerprint(bytes) {
  const sample = 64 * 1024;
  const head = Math.min(bytes.length, sample);
  const tail = Math.min(bytes.length - head, sample);
  const length = Buffer.alloc(8);
  length.writeBigUInt64LE(BigInt(bytes.length));
  let hash = 0xcbf29ce484222325n;
  for (const part of [length, bytes.subarray(0, head), bytes.subarray(bytes.length - tail)]) {
    for (const byte of part) {
      hash ^= BigInt(byte);
      hash = (hash * 0x100000001b3n) & 0xffffffffffffffffn;
    }
  }
  return `v1:${bytes.length.toString(16)}:${hash.toString(16).padStart(16, "0")}`;
}

export function opf(book) {
  const series = book.series
    ? `
    <meta name="calibre:series" content="${escapeXml(book.series.name)}"/>
    <meta name="calibre:series_index" content="${book.series.index}"/>`
    : "";
  const tags = book.tags.map((tag) => `<dc:subject>${escapeXml(tag)}</dc:subject>`).join("\n    ");
  // 説明文は HTML をエスケープして入れる (本を管理するソフトが書くものと同じ)
  return `<?xml version='1.0' encoding='utf-8'?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uuid_id" version="2.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:identifier opf:scheme="uuid" id="uuid_id">hayate-fixture-${book.id}</dc:identifier>
    <dc:title>${escapeXml(book.title)}</dc:title>
    <dc:creator opf:role="aut">${escapeXml(book.author)}</dc:creator>
    <dc:publisher>${escapeXml(book.publisher)}</dc:publisher>
    <dc:language>${book.language ?? "jpn"}</dc:language>
    <dc:date>${book.date}</dc:date>
    <dc:description>${escapeXml(book.description)}</dc:description>
    ${tags}${series}
  </metadata>
  <guide><reference type="cover" title="Cover" href="cover.png"/></guide>
</package>`;
}
