#!/usr/bin/env node
// ==================================================
// README のスクリーンショット (docs/*.png) を撮り直す
// ==================================================
//
// `node scripts/agent/screenshots.js` (`npm run screenshots`)。画面を変えたら撮り直して、
// docs/ の差分を見てからコミットする。
//
// - 見本のライブラリ (パブリックドメインの作品) を .agent-run/showcase/ に作り、
//   初回起動の画面からその場所を登録して、スキャンの後の画面を撮る
// - 表紙の画像は ImageMagick (`magick`) で描く。日本語の題名は Noto Serif CJK JP で
//   縦に書く。どちらも入っている環境で動かす (撮り直すのはメンテナーの手元だけ)
// - 画面は app.js と同じく、Slint の MCP サーバー越しに操作して撮る。ウィンドウの大きさは固定する
import { execFileSync } from "node:child_process";
import { mkdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";

import { DATA_HOME, ROOT, RUN_DIR, connectApp, startApp, stopApp } from "./app.js";
import { opf, writeReadingState } from "./fixtures.js";
import { epub } from "./formats.js";

const SHOWCASE_LIBRARY = path.join(RUN_DIR, "showcase", "library");
const DOCS = path.join(ROOT, "docs");
const WINDOW = { width: 1200, height: 820 };
const COVER = { width: 400, height: 600 };

/** 読んだ日時。新しいものほど「最近読んだ」の前に並ぶ */
const readAt = (day, hour = 21) => `2026-09-${String(day).padStart(2, "0")}T${hour}:00:00+09:00`;

/** 詳細に並べる、Hayate Reader のしおり・メモ・マーカー */
const NEKO_MARKS = {
  bookmarks: [
    {
      id: "bm-showcase-1",
      chapterIndex: 0,
      pageInChapter: 0,
      label: "第一章",
      excerpt: "吾輩は猫である。名前はまだ無い。",
      page: 1,
      progress: 0.002,
      createdAt: "2026-09-02T20:00:00.000Z",
      note: "有名な書き出し。",
    },
    {
      id: "bm-showcase-2",
      chapterIndex: 0,
      pageInChapter: 2,
      label: "第一章",
      excerpt: "掌の上で少し落ちついて書生の顔を見たのがいわゆる人間というものの見始であろう。",
      page: 3,
      progress: 0.006,
      createdAt: "2026-09-02T20:10:00.000Z",
    },
  ],
  highlights: [
    {
      id: "hl-showcase-1",
      chapterIndex: 0,
      start: 36,
      end: 71,
      text: "何でも薄暗いじめじめした所でニャーニャー泣いていた事だけは記憶している。",
      label: "第一章",
      color: "yellow",
      page: 1,
      progress: 0.003,
      createdAt: "2026-09-02T20:05:00.000Z",
      note: "猫のいちばん古い記憶",
    },
    {
      id: "hl-showcase-2",
      chapterIndex: 0,
      start: 120,
      end: 149,
      text: "この書生というのは時々我々を捕えて煮て食うという話である。",
      label: "第一章",
      color: "blue",
      page: 2,
      progress: 0.004,
      createdAt: "2026-09-02T20:07:00.000Z",
    },
  ],
};

/**
 * 見本の本。color は表紙の地の色。series があればシリーズの 1 冊
 * @type {Array<{ title: string, author: string, date: string, tags: string[], color: number[],
 *   language?: string, description?: string, series?: { name: string, index: number },
 *   reading?: object }>}
 */
const SHOWCASE_BOOKS = [
  {
    title: "吾輩は猫である",
    author: "夏目漱石",
    date: "1905-10-06",
    tags: ["小説", "近代文学"],
    color: [48, 66, 102],
    description:
      "<p>中学校の英語教師、珍野苦沙弥の家に飼われている猫の「吾輩」が、主人とその家に集まる人々を眺めて語る。漱石の最初の長編小説。</p>",
    reading: { progress: 0.42, finished: false, lastReadAt: readAt(24), ...NEKO_MARKS },
  },
  {
    title: "こころ",
    author: "夏目漱石",
    date: "1914-09-20",
    tags: ["小説", "近代文学"],
    color: [128, 50, 46],
    reading: { progress: 1, finished: true, lastReadAt: readAt(20) },
  },
  ...["三四郎", "それから", "門"].map((title, i) => ({
    title,
    author: "夏目漱石",
    date: ["1909-05-01", "1910-01-01", "1911-01-01"][i],
    tags: ["小説", "近代文学"],
    color: [[42, 92, 80], [54, 104, 92], [66, 116, 104]][i],
    series: { name: "前期三部作", index: i + 1 },
    ...(i === 0 ? { reading: { progress: 1, finished: true, lastReadAt: readAt(12) } } : {}),
    ...(i === 1 ? { reading: { progress: 0.63, finished: false, lastReadAt: readAt(23) } } : {}),
  })),
  { title: "坊っちゃん", author: "夏目漱石", date: "1907-01-01", tags: ["小説"], color: [176, 108, 44] },
  {
    title: "羅生門",
    author: "芥川龍之介",
    date: "1915-11-01",
    tags: ["短編"],
    color: [72, 60, 58],
    reading: { progress: 1, finished: true, lastReadAt: readAt(15) },
  },
  { title: "蜘蛛の糸", author: "芥川龍之介", date: "1918-07-01", tags: ["短編", "童話"], color: [150, 124, 70] },
  {
    title: "銀河鉄道の夜",
    author: "宮沢賢治",
    date: "1934-10-01",
    tags: ["童話"],
    color: [30, 58, 110],
    reading: { progress: 0.18, finished: false, lastReadAt: readAt(22) },
  },
  { title: "注文の多い料理店", author: "宮沢賢治", date: "1924-12-01", tags: ["童話"], color: [110, 76, 50] },
  {
    title: "走れメロス",
    author: "太宰治",
    date: "1940-05-01",
    tags: ["短編"],
    color: [168, 64, 52],
    reading: { progress: 1, finished: true, lastReadAt: readAt(8) },
  },
  { title: "人間失格", author: "太宰治", date: "1948-07-25", tags: ["小説"], color: [40, 40, 44] },
  { title: "山月記", author: "中島敦", date: "1942-02-01", tags: ["短編"], color: [86, 96, 70] },
  { title: "檸檬", author: "梶井基次郎", date: "1925-01-01", tags: ["短編"], color: [196, 164, 48] },
  ...["Alice's Adventures in Wonderland", "Through the Looking-Glass"].map((title, i) => ({
    title,
    author: "Lewis Carroll",
    date: ["1865-11-26", "1871-12-27"][i],
    tags: ["Fiction", "Fantasy"],
    color: [[120, 70, 140], [96, 64, 132]][i],
    language: "en",
    series: { name: "Alice", index: i + 1 },
    ...(i === 0 ? { reading: { progress: 0.75, finished: false, lastReadAt: readAt(18) } } : {}),
  })),
  ...["The Adventures of Sherlock Holmes", "The Memoirs of Sherlock Holmes", "The Return of Sherlock Holmes"].map(
    (title, i) => ({
      title,
      author: "Arthur Conan Doyle",
      date: ["1892-10-14", "1893-12-13", "1905-02-07"][i],
      tags: ["Fiction", "Mystery"],
      color: [[96, 70, 52], [84, 62, 48], [72, 54, 44]][i],
      language: "en",
      series: { name: "Sherlock Holmes", index: i + 1 },
    }),
  ),
  { title: "Pride and Prejudice", author: "Jane Austen", date: "1813-01-28", tags: ["Fiction"], color: [36, 110, 106], language: "en" },
  { title: "Frankenstein", author: "Mary Shelley", date: "1818-01-01", tags: ["Fiction"], color: [44, 70, 52], language: "en" },
  { title: "The Time Machine", author: "H. G. Wells", date: "1895-01-01", tags: ["Fiction"], color: [34, 88, 120], language: "en" },
  { title: "Dracula", author: "Bram Stoker", date: "1897-05-26", tags: ["Fiction"], color: [112, 24, 32], language: "en" },
].map((book, i) => ({
  id: i + 1,
  publisher: "Hayate サンプル",
  description: "<p>パブリックドメインの作品を使った見本のデータです。</p>",
  ...book,
}));

// --------------------------------------------------
// 表紙 (ImageMagick で描く)
// --------------------------------------------------

/**
 * ImageMagick が知っているフォントのうち、候補の最初のもの。無いフォントを渡すと、ImageMagick は
 * 何も言わずに既定のフォント (和文を持たない) で描き、題名が消える。Noto CJK の太さは配り方で
 * 違う (Debian / Ubuntu の fonts-noto-cjk は Regular と Bold だけ) ので、近い太さを並べておく
 */
let knownFonts;
function pickFont(...candidates) {
  knownFonts ??= new Set(
    execFileSync("magick", ["-list", "font"], { encoding: "utf8" })
      .split("\n")
      .map((line) => line.match(/^\s*Font:\s*(\S+)/)?.[1])
      .filter(Boolean),
  );
  const found = candidates.find((name) => knownFonts.has(name));
  if (!found) throw new Error(`None of these fonts is known to ImageMagick (magick -list font): ${candidates.join(", ")}`);
  return found;
}

const SERIF_JP = pickFont("Noto-Serif-CJK-JP-SemiBold", "Noto-Serif-CJK-JP-Bold");
const SERIF_JP_LIGHT = pickFont("Noto-Serif-CJK-JP");
const SERIF = pickFont("Noto-Serif-Regular", "DejaVu-Serif", "Noto-Serif-CJK-JP");
/** 右上に寄せる小さい仮名 */
const SMALL_KANA = new Set([..."ぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮ"]);

/** 表紙 1 枚の PNG。地は斜めの濃淡、二重の枠、縦書き (日本語) か横書きの題名と著者 */
function drawCover({ title, author, color, vertical }) {
  const { width: w, height: h } = COVER;
  const shade = (k) => `rgb(${color.map((c) => Math.round(Math.min(255, c * k))).join(",")})`;
  const args = [
    "-size", `${w}x${h}`, `gradient:${shade(1.18)}-${shade(0.78)}`,
    "-fill", "none", "-stroke", "rgba(255,255,255,0.45)", "-strokewidth", "2",
    "-draw", `rectangle 20,20 ${w - 20},${h - 20}`,
    "-stroke", "rgba(255,255,255,0.22)", "-strokewidth", "1",
    "-draw", `rectangle 28,28 ${w - 28},${h - 28}`,
    "-stroke", "none", "-fill", "white", "-gravity", "center",
  ];
  // 画像の真ん中からのずれで、文字を 1 つずつ置く
  const at = (x, y) => `${x >= 0 ? "+" : ""}${Math.round(x)}${y >= 0 ? "+" : ""}${Math.round(y)}`;
  if (vertical) {
    // 縦書き: 題名を右寄りに大きく、著者を左下に。小さい仮名は右上に寄せる
    const column = (text, x, top, size, step) =>
      [...text].flatMap((ch, i) => {
        const shift = SMALL_KANA.has(ch) ? size * 0.14 : 0;
        return ["-annotate", at(x + shift - w / 2, top + i * step - shift - h / 2), ch];
      });
    const size = [...title].length > 6 ? 40 : 48;
    args.push("-font", SERIF_JP, "-pointsize", String(size), ...column(title, w * 0.6, 96, size, size * 1.12));
    const authorChars = [...author].length;
    args.push("-font", SERIF_JP_LIGHT, "-pointsize", "22", ...column(author, w * 0.3, h - 92 - (authorChars - 1) * 26, 22, 26));
  } else {
    // 横書き: 題名を上の方に折り返して、細い線の下に著者
    const lines = [];
    for (const word of title.split(" ")) {
      const last = lines.at(-1);
      if (last && `${last} ${word}`.length <= 14) lines[lines.length - 1] = `${last} ${word}`;
      else lines.push(word);
    }
    const top = h * 0.36 - ((lines.length - 1) * 48) / 2;
    args.push("-font", SERIF, "-pointsize", "38");
    lines.forEach((line, i) => args.push("-annotate", at(0, top + i * 48 - h / 2), line));
    const rule = top + lines.length * 48 + 4;
    args.push("-draw", `rectangle ${w / 2 - 36},${rule} ${w / 2 + 36},${rule + 2}`);
    args.push("-gravity", "center", "-pointsize", "20", "-annotate", at(0, h - 96 - h / 2), author.toUpperCase());
  }
  args.push("png:-");
  return execFileSync("magick", args, { maxBuffer: 16 * 1024 * 1024 });
}

function renderCovers() {
  const covers = new Map();
  for (const book of SHOWCASE_BOOKS) {
    covers.set(
      book.id,
      drawCover({ title: book.title, author: book.author, color: book.color, vertical: (book.language ?? "ja") === "ja" }),
    );
  }
  return covers;
}

// --------------------------------------------------
// ライブラリ
// --------------------------------------------------

/**
 * OPF の本のフォルダを並べたライブラリを作る。返すのは本の EPUB の実体のパスを足した一覧
 * (writeReadingState に渡す形)
 */
function createShowcaseLibrary(root, covers) {
  rmSync(root, { recursive: true, force: true });
  return SHOWCASE_BOOKS.map((book) => {
    const dir = path.join(root, book.author, `${book.title} (${book.id})`);
    mkdirSync(dir, { recursive: true });
    const cover = covers.get(book.id);
    const epubPath = path.join(dir, `${book.title} - ${book.author}.epub`);
    writeFileSync(
      epubPath,
      epub({
        // writeReadingState が共有ファイルに書く identifier と同じ形
        identifier: `urn:uuid:hayate-fixture-${book.id}`,
        title: book.title,
        author: book.author,
        language: book.language ?? "ja",
        chapters: [{ title: book.title, body: "<p></p>" }],
        cover,
      }),
    );
    writeFileSync(path.join(dir, "metadata.opf"), opf(book));
    writeFileSync(path.join(dir, "cover.png"), cover);
    // 共有ファイルの鍵にするので、fixtures と同じく実体のパスにする
    return { ...book, epubPath: realpathSync(epubPath) };
  });
}

/** Reader が居ることにする (詳細のボタンが「Hayate Reader で…」になる)。押しても何もしない */
function registerFakeReader() {
  if (process.platform === "win32") return;
  const executable = path.join(RUN_DIR, "fake-reader", "hayate-reader");
  mkdirSync(path.dirname(executable), { recursive: true });
  writeFileSync(executable, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  const shared = path.join(DATA_HOME, "com.hayatedayon.hayate-shared");
  mkdirSync(shared, { recursive: true });
  writeFileSync(path.join(shared, "reader-app.json"), JSON.stringify({ version: 1, executable }));
}

// --------------------------------------------------
// 撮る
// --------------------------------------------------

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** @param {import("./mcp.js").Session} app */
async function shoot(app, name) {
  // 表紙の読み込みと、開いた窓が落ち着くのを待つ
  await sleep(2_000);
  // HAYATE_SHOT_THEME=dark|light: テーマを決めた画面。README が使う既存の画像は上書きせず、-dark を付けた名前で撮る
  const file = path.join(EN ? path.join(DOCS, "en") : DOCS, SHOT_THEME ? name.replace(/\.png$/, `-${SHOT_THEME}.png`) : name);
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, await app.screenshot());
  console.log(path.relative(ROOT, file));
}

// 英語の画面 (紹介ページの英語版用): HAYATE_SHOT_LANG=en で、docs/ ではなく docs/en/ に撮る。
// 操作で探す文言は、表示言語の訳 (translations/ja) の元の英語と日本語
const EN = process.env.HAYATE_SHOT_LANG === "en";
const SHOT_THEME = ["dark", "light"].includes(process.env.HAYATE_SHOT_THEME ?? "") ? process.env.HAYATE_SHOT_THEME : "";
const L = EN
  ? { place: "Library location", save: "Save and scan", count: " books", done: "Done: ", sort: "Sort", recent: "Recently read", series: /^Series /,
      detail: /^Details (of|for) 吾輩は猫である/, marks: "Bookmarks, notes and highlights", view: "View", list: "List", env: { LANG: "en_US.UTF-8", LANGUAGE: "en" } }
  : { place: "ライブラリの場所", save: "保存してスキャン", count: " 冊", done: "完了: ", sort: "並べ替え", recent: "最近読んだ", series: /^シリーズ /,
      detail: /^吾輩は猫である の詳細/, marks: "しおり・メモ・マーカー", view: "表示", list: "リスト", env: { LANG: "ja_JP.UTF-8", LANGUAGE: "ja" } };

async function main() {
  // 表紙は先に描く (ImageMagick が無ければ、アプリを起動する前に止まる)
  const covers = renderCovers();
  await startApp({
    windowSize: WINDOW,
    env: L.env,
    onProgress: (line) => console.error(`…${line}`),
  });
  const app = await connectApp();
  try {
    const books = createShowcaseLibrary(SHOWCASE_LIBRARY, covers);
    writeReadingState(DATA_HOME, books);
    registerFakeReader();

    // 初回起動の画面から、見本のライブラリを登録する
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 1);
    await app.fill({ label: L.place, role: "TextInput" }, SHOWCASE_LIBRARY);
    await app.click({ type: "AppButton", label: L.save });
    await app.waitFor(async () => (await app.texts()).some((text) => text.startsWith(`${SHOWCASE_BOOKS.length}${L.count}`)), {
      timeoutMs: 60_000,
    });
    // スキャンの結果の行は、しばらくすると消える
    await app.waitFor(async () => !(await app.texts()).some((text) => text.startsWith(L.done)), { timeoutMs: 20_000 });

    // 一覧: シリーズでまとめ、最近読んだ順
    await app.pick(L.sort, L.recent);
    // シリーズでまとめるのは既定 (押すと外れる)
    await app.waitFor(async () => (await app.findAll({ type: "BookCard", label: L.series })).length > 0);
    await shoot(app, "screenshot-library.png");

    // 詳細: しおり・メモ・マーカーの並ぶ本
    await app.click({ type: "BookCard", label: L.detail });
    await app.waitFor(async () => (await app.texts("BookDialog")).some((text) => text.startsWith(L.marks)));
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: /Hayate Reader/ })).length > 0);
    await shoot(app, "screenshot-detail.png");
    // 詳細の下の方: しおり・メモ・マーカーの一覧
    const panel = await app.find({ id: "BookDialog::panel" });
    await app.tool("scroll_element", { elementHandle: panel.handle, deltaX: 0, deltaY: -5_000 });
    await shoot(app, "screenshot-marks.png");
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 0);

    // リスト表示
    await app.pick(L.view, L.list);
    await shoot(app, "screenshot-list.png");
  } finally {
    await stopApp();
  }
}

main().catch((err) => {
  console.error(err.message);
  process.exitCode = 1;
});
