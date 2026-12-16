// ==================================================
// 本物のアプリを起動して、画面を通しで確かめる (E2E)
// ==================================================
//
// scripts/agent/app.js で開発版 (dev-tools) を起動し、Slint の MCP サーバー越しに操作する
// (scripts/agent/mcp.js)。画面も Rust 側も本物なので、単体テストでは分からない配線を確かめられる。
// 画面の部品は、読み上げ用の名前 (ボタンの文字、カードの「〇〇 の詳細」など) で探す。
//
// Linux・Windows・macOS のデスクトップが要る。CI では Linux の仮想ディスプレイ (Xvfb)・Windows (64 ビットと
// 32 ビット)・macOS で、.github/workflows/ci.yml の rust のジョブが単体テストの後に動かす。
// 実行は `npm run test:e2e` (= node --test e2e/。初回はビルドに数分かかる)。起動中のものは止めてから始める。
//
// テストは上から順に 1 つの画面を操作していく。途中から単独では動かない。
import assert from "node:assert/strict";
import { chmodSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { after, afterEach, before, beforeEach, describe, test } from "node:test";

import { DATA_HOME, EXPORT_DIR, FAKE_FILE_MANAGER_LOG, FIXTURE_LIBRARY, RUN_DIR, connectApp, startApp, stopApp } from "../scripts/agent/app.js";
import { countColor, decodePng } from "../scripts/agent/png.js";
import { FIXTURE_AUTHOR_COUNT, FIXTURE_BOOKS, SHARED_DIR, createCreatorsLibrary, createFormatsLibrary, createUnreadLibrary, createZipLibrary, fingerprint, nameHash } from "../scripts/agent/fixtures.js";

/** @type {import("../scripts/agent/mcp.js").Session} */
let app;

const APP_DIR = path.join(DATA_HOME, "com.hayatedayon.hayatelibrary");
const js = JSON.stringify;

/**
 * 並んでいるカードすべての読み上げ用の名前 (一覧の順)。一覧は見えている行のカードしか作らないので、
 * 本が窓に収まらなくても、スクロールしながら集める
 */
async function cards() {
  return (await app.collectInGrid({ type: "BookCard" })).map((card) => card.label);
}

/** 今、見えている行のカードの読み上げ用の名前 (スクロールしない) */
async function visibleCards() {
  return (await app.findAll({ type: "BookCard" })).map((card) => card.label);
}

/** `read` の値が `expected` になるまで待つ。ならなければ、最後の値を添えて失敗する */
async function waitForValue(read, expected, timeoutMs = 10_000) {
  let last;
  try {
    await app.waitFor(async () => {
      last = await read();
      return JSON.stringify(last) === JSON.stringify(expected);
    }, { timeoutMs });
  } catch {
    assert.deepEqual(last, expected);
  }
}

/**
 * 設定の区分のタブを押して開く (タブは `TabItem`。名前は区分の名前で、表示言語で変わる)。
 * 設定は、開くたびに「一般」から始まる (初回だけ「ライブラリ」)。区分ごとに中身を作るので、
 * 別の区分の部品は、その区分を開くまで要素の一覧に無い
 */
async function selectSettingsTab(name) {
  await app.click({ type: "TabItem", label: name });
}

/** 設定を開いて、区分を開く。「ライブラリ」は、ライブラリの一覧が読み込まれる (「表示中」が出る) のを待つ */
async function openSettingsTab(name) {
  await app.click({ type: "AppButton", label: "設定" });
  await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 1);
  await selectSettingsTab(name);
  if (name === "ライブラリ") {
    await app.waitFor(async () => (await app.texts("SettingsDialog")).includes("表示中"));
  }
}

/** カードが `count` 枚になるまで待つ */
async function waitForCards(count, timeoutMs = 10_000) {
  // 待ちきれなかったときに、最後に見つけたものを添える
  let last;
  try {
    await app.waitFor(async () => {
      last = await cards();
      return last.length === count;
    }, { timeoutMs });
  } catch (error) {
    throw new Error(`${error.message}。カードは ${count} 枚のはずが ${last?.length} 枚: ${JSON.stringify(last)}`);
  }
}

/**
 * 偽の Hayate Reader を共有フォルダに登録する。渡された引数を `launched` に 1 行ずつ足すだけ。
 * 返した関数で登録を外す
 */
function registerFakeReader(launched) {
  const shared = path.join(DATA_HOME, SHARED_DIR);
  const fakeReader = path.join(RUN_DIR, "fake-reader", "hayate-reader");
  mkdirSync(path.dirname(fakeReader), { recursive: true });
  rmSync(launched, { force: true });
  writeFileSync(fakeReader, `#!/bin/sh\necho "$@" >> '${launched}'\n`);
  chmodSync(fakeReader, 0o755);
  mkdirSync(shared, { recursive: true });
  writeFileSync(path.join(shared, "reader-app.json"), js({ version: 1, executable: fakeReader }));
  return () => rmSync(path.join(shared, "reader-app.json"), { force: true });
}

/** フィクスチャのライブラリにある、題名で始まる EPUB の絶対パス */
function findEpub(title) {
  const name = readdirSync(FIXTURE_LIBRARY, { recursive: true }).find((entry) => path.basename(entry).startsWith(title) && entry.endsWith(".epub"));
  return name && path.join(FIXTURE_LIBRARY, name);
}

/** 題名のカードの読み上げ用の名前 */
async function cardLabel(title) {
  return (await cards()).find((label) => label.startsWith(`${title} の詳細`));
}

/** 題名のカードを押して、その本の詳細が開くまで待つ */
async function openDetails(title) {
  await app.click({ type: "BookCard", label: new RegExp(`^${escape(title)} の詳細`) });
  await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 1);
  await app.waitFor(() => detailsTitle().then((shown) => shown === title));
}

/** 開いている詳細の題名 */
async function detailsTitle() {
  return (await app.findAll({ id: "BookDialog::panel" }))[0]?.label;
}

async function closeDetails() {
  await app.press("Escape");
  await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 0);
}

/** 見えている文字のうち、`pattern` に合うもの (`within` は mcp.js の elements と同じ) */
async function textsMatching(pattern, within) {
  return (await app.texts(within)).filter((text) => pattern.test(text));
}

function escape(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

before(async () => {
  await stopApp();
  await startApp({ firstRun: true });
  app = await connectApp();
  // 窓の大きさ・拡大率・最大化を残す。画面の小さい環境で、テストの前提 (部品から見て
  // 1200x820) どおりに窓が開いたかを、CI のログで確かめられるように
  const { rootElementHandle: _, ...properties } = await app.windowProperties();
  console.log(`window: ${JSON.stringify(properties)}`);
}, { timeout: 20 * 60_000 });

// 前のテストが再起動 (stopApp と startApp) の途中で落ちて、アプリが無い・つながっていないとき、
// 後ろの全部のテストが接続の失敗で続けて落ちるのを止める。普段と同じく前のデータを残して起動し直す
// (最初の失敗は、前のテストの失敗として残る)
beforeEach(async () => {
  if (await appAnswers()) return;
  await stopApp();
  await startApp({ keepData: true, timeoutMs: 120_000 });
  app = await connectApp();
}, { timeout: 180_000 });

/** アプリが答えるか。再起動の前につないだままの `app` が古くなっていても、false になる */
async function appAnswers() {
  if (!app) return true; // before が失敗している。起動し直さず、その失敗をそのまま見せる
  let timer;
  try {
    await Promise.race([
      app.windowProperties(),
      new Promise((_, reject) => { timer = setTimeout(() => reject(new Error("答えません")), 5_000); }),
    ]);
    return true;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

// 失敗したテストの画面を残す (.agent-run/screenshots/e2e-failed-*.png)
afterEach(async (t) => {
  if (!app || t.passed !== false) return;
  const dir = path.join(RUN_DIR, "screenshots");
  mkdirSync(dir, { recursive: true });
  const name = t.name.replace(/[^\w]+/g, "-").slice(0, 60);
  writeFileSync(path.join(dir, `e2e-failed-${name}.png`), await app.screenshot().catch(() => Buffer.alloc(0)));
  // 失敗したテストが開いたままにした窓・検索の文字・検索の対象を元に戻す。これをしないと、後ろの
  // 全部のテストが、その状態から始まって連鎖して落ちる
  for (let i = 0; i < 3; i++) await app.press("Escape").catch(() => {});
  await app.pick("検索の対象", "本").catch(() => {});
  await app.fill({ id: "Header::search" }, "").catch(() => {});
  // 絞り込みが残ると、後ろのテストは「絞り込み」のボタンが「絞り込み (1)」になって見つからず、全部が連鎖して
  // 落ちる。上の Esc で絞り込みの欄も閉じているので、開き直して解除する
  const narrowed = { type: "AppButton", label: /^絞り込み \(\d+\)$/ };
  if ((await app.findAll(narrowed).catch(() => [])).length) {
    await app.click(narrowed).catch(() => {});
    await app.click({ type: "AppButton", label: "条件をすべて解除" }).catch(() => {});
    await app.click({ type: "AppButton", label: "絞り込み" }).catch(() => {});
  }
  // 一覧が全部に戻るのを待つ (入力が止まってから引くので、待たずに次のテストが始まると、前の絞り込みを見る)
  await waitForCards(FIXTURE_BOOKS.length, 5_000).catch(() => {});
});

after(async () => {
  await stopApp();
});

describe("first run", () => {
  test("opens the settings, and saving a library path scans it", async () => {
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 1);
    assert.equal((await app.findAll({ type: "AppButton", label: "読書の記録" })).length, 0);
    await app.fill({ label: "ライブラリの場所", role: "TextInput" }, FIXTURE_LIBRARY);
    await app.click({ type: "AppButton", label: "保存してスキャン" });

    // 既定ではシリーズをまとめる
    const volumes = FIXTURE_BOOKS.filter((book) => book.series).length;
    await waitForCards(FIXTURE_BOOKS.length - volumes + 1, 30_000);
    assert.equal((await app.findAll({ type: "SettingsDialog" })).length, 0);
    assert.ok((await cards()).includes(`シリーズ 風の旅人 (${volumes} 冊)`));
    // ここからのテストは、まとめずに 1 冊ずつ並べた一覧から始める
    await app.click({ type: "AppButton", label: "シリーズでまとめる" });
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("shows stats matching the numbers of books and authors", async () => {
    const stats = await app.waitFor(async () => (await textsMatching(/冊 ・ /))[0]);
    assert.equal(stats, `${FIXTURE_BOOKS.length} 冊 ・ ${FIXTURE_AUTHOR_COUNT} 著者 ・ 1 シリーズ`);
  });
});

describe("book list", () => {
  test("shows a placeholder for a book without a cover", async () => {
    const withoutCover = FIXTURE_BOOKS.filter((book) => !book.color).map((book) => book.title);
    const placeholders = (await app.collectInGrid({ id: "Cover::placeholder" })).map((e) => e.label);
    assert.deepEqual(placeholders.sort(), withoutCover.sort());
  });

  test("shows Hayate Reader's positions as finished and as how far it was read", async () => {
    assert.equal(await cardLabel("こころ"), "こころ の詳細 (読了)");
    assert.equal(await cardLabel("吾輩は猫である"), "吾輩は猫である の詳細 (40% まで読みました)");
  });

  test("says when nothing matches the search, and clears it from there", async () => {
    await app.fill({ id: "Header::search" }, "該当しない言葉");
    await app.waitFor(async () => (await app.texts()).includes("「該当しない言葉」に合う本はありません"));
    assert.ok((await app.texts()).includes(`0 件が該当 ・ ライブラリに ${FIXTURE_BOOKS.length} 冊`));
    await app.click({ type: "AppButton", label: "検索を消す" });
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("shows the book being read above the list, and opens it from there without the details", { skip: process.platform === "win32" }, async () => {
    const label = "吾輩は猫である の続きを読む (40% まで読みました)";
    await app.waitFor(async () => (await app.findAll({ type: "ShelfBook", label })).length === 1);
    // 偽の Reader は、渡された引数を記録するだけ
    const launched = path.join(RUN_DIR, "fake-reader", "launched.txt");
    const unregister = registerFakeReader(launched);
    try {
      await app.click({ type: "ShelfBook", label });
      const lines = await app.waitFor(() => {
        const text = existsSync(launched) ? readFileSync(launched, "utf8") : "";
        return text.trim() ? text.trim().split("\n") : false;
      });
      // 詳細を経ずに、その本のファイルで Reader が起動している
      assert.equal(lines.length, 1);
      assert.ok(lines[0].startsWith(FIXTURE_LIBRARY) && lines[0].endsWith(".epub"), lines[0]);
      assert.equal((await app.findAll({ type: "BookDialog" })).length, 0);
      await app.waitFor(async () => (await app.texts()).includes("アプリで開きました"));
      // 知らせは、しばらくすると統計の行に戻る
      await app.waitFor(async () => !(await app.texts()).includes("アプリで開きました"), { timeoutMs: 15_000 });
      assert.ok((await textsMatching(/冊 ・ /))[0]);
    } finally {
      unregister();
    }
  });

  test("opens the details of a book being read from its details button, and from the I key", async () => {
    const label = "吾輩は猫である の続きを読む (40% まで読みました)";
    await app.click({ id: "ShelfBook::details-button", label: "吾輩は猫である の詳細" });
    await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 1);
    await app.waitFor(() => detailsTitle().then((shown) => shown === "吾輩は猫である"));
    await closeDetails();

    // 選んでいる本で I を押しても開く (Enter は続きを読むほうで、ここでは押さない)。押して選ぶと
    // 本が開くので、偽の Reader を登録しておく
    const unregister = registerFakeReader(path.join(RUN_DIR, "fake-reader", "launched-details.txt"));
    try {
      await app.click({ type: "ShelfBook", label });
      await app.press("i");
      await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 1);
      await app.waitFor(() => detailsTitle().then((shown) => shown === "吾輩は猫である"));
      await closeDetails();
    } finally {
      unregister();
    }
  });

  test("filters by search and restores the list when cleared", async () => {
    await app.fill({ id: "Header::search" }, "猫");
    await waitForCards(1);
    assert.match((await cards())[0], /^吾輩は猫である/);

    await app.fill({ id: "Header::search" }, "");
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("groups a series into one card that opens to its volumes and closes with Escape", async () => {
    const volumes = FIXTURE_BOOKS.filter((book) => book.series).length;
    await app.click({ type: "AppButton", label: "シリーズでまとめる" });
    await waitForCards(FIXTURE_BOOKS.length - volumes + 1);
    assert.ok((await cards()).includes(`シリーズ 風の旅人 (${volumes} 冊)`));

    await app.click({ type: "BookCard", label: /^シリーズ 風の旅人/ });
    await waitForCards(volumes);
    assert.equal((await app.findAll({ type: "SeriesBar" })).length, 1);

    await app.press("Escape");
    await waitForCards(FIXTURE_BOOKS.length - volumes + 1);

    await app.click({ type: "AppButton", label: "シリーズでまとめる" });
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("shows a series from its top after the list was scrolled down, and goes back to where it was", async () => {
    // ListView は前の一覧で並べ始めた行を覚えていて、それより行の少ない一覧 (シリーズ) に替えると、
    // 先頭の行が下にずれて上が空いていた。表紙 (大) なら、この本の数でも一覧がスクロールできる
    const volumes = FIXTURE_BOOKS.filter((book) => book.series).length;
    await app.pick("表示", "表紙 (大)");
    await app.click({ type: "AppButton", label: "シリーズでまとめる" });
    // 表紙 (大) では見えている行のカードしか無いので、枚数では待たない
    // 一覧の上の端から、最初のカードまで。一覧とカードは 1 度に取る (別々に取ると、間に動いたとき
    // 食い違う)
    const top = async () => {
      const elements = await app.elements();
      const grid = elements.find((e) => e.types.includes("BookGrid"));
      const first = elements.find((e) => e.types.includes("BookCard"));
      return { label: first.label, offset: first.y - grid.y };
    };
    // 1 行より多く、終わりまでは行かないだけスクロールする (最初の行が上の端より上に出て、
    // シリーズのカードが見える)。まとめ直した一覧が届くと先頭に戻るので、届くまで先頭から
    // スクロールし直す
    // 待ちきれなかったときに、最後に見えていたものを添える
    let last;
    const scrolled = await app
      .waitFor(async () => {
        // 一覧を上の端に戻してから、シリーズのカードまでスクロールする (本の数で、どこまで下かは変わる)
        await app.scroll({ type: "BookGrid" }, -1_000_000);
        await app.find({ type: "BookCard", label: /^シリーズ 風の旅人/ });
        const shown = await top();
        const labels = await visibleCards();
        last = { ...shown, cards: labels };
        return shown.offset < 0 && labels.some((label) => label.startsWith("シリーズ 風の旅人")) && shown;
      })
      .catch((error) => {
        throw new Error(`${error.message}。最後に見えていたもの: ${JSON.stringify(last)}`);
      });

    // カードは表紙が届くたびに作り直されるので、探してから押すまでの間に作り直されると、押した
    // ことが届かない (macOS の CI では毎回、ほかでも時々そうなった)。シリーズが開くまで、探し
    // 直して押し直す
    let opened = { seriesBar: 0, card: false };
    await app
      .waitFor(
        async () => {
          const seriesBar = (await app.findAll({ type: "SeriesBar" })).length;
          const card = (await app.findAll({ type: "BookCard", label: /^シリーズ 風の旅人/ }))[0];
          opened = { seriesBar, card: card !== undefined };
          if (seriesBar === 1) return true;
          if (card) await app.click({ type: "BookCard", label: /^シリーズ 風の旅人/ });
          return false;
        },
        { intervalMs: 1_000 },
      )
      .catch((error) => {
        throw new Error(`${error.message}。シリーズの帯とカード: ${JSON.stringify(opened)}`);
      });
    await waitForCards(volumes);
    const series = await top();
    assert.match(series.label, /^風の旅人 1 の詳細/);
    assert.ok(series.offset >= 0 && series.offset < 16, `シリーズの先頭の行が ${series.offset}px 下にある`);

    await app.press("Escape");
    await waitForValue(top, scrolled);

    await app.pick("表示", "表紙 (中)");
    await app.click({ type: "AppButton", label: "シリーズでまとめる" });
    await waitForCards(FIXTURE_BOOKS.length);
  });
});

describe("reading statistics", () => {
  // 動作確認用のライブラリの読書の記録 (scripts/agent/fixtures.js の `log`。Hayate Reader が reading-log.json に
  // 書く形): こころは 2026-03-14 と 2026-08-01 に、風の旅人 1 は 2026-07-01 に読み終え、銀河鉄道の夜は読んだ時間だけがある
  test("shows the days a book was finished and the time spent on it, as text", async () => {
    await openDetails("こころ");
    const texts = await app.texts("BookDialog");
    assert.ok(texts.includes("読み終えた日"));
    assert.ok(texts.includes("2026-08-01") && texts.includes("2026-03-14"));
    // 5400 + 3600 + 7260 + 1800 秒
    assert.ok(texts.includes("読んだ時間: 5 時間 1 分"));
    await closeDetails();
    // 読み終えていない本は、読んだ時間だけ。記録の無い本には、どちらも出さない
    await openDetails("銀河鉄道の夜");
    const reading = await app.texts("BookDialog");
    assert.ok(reading.includes("読んだ時間: 1 時間 6 分"));
    assert.ok(!reading.includes("読み終えた日"));
    await closeDetails();
    await openDetails("春と修羅");
    const none = await app.texts("BookDialog");
    assert.ok(!none.some((text) => /読んだ時間|読み終えた日/.test(text)));
    await closeDetails();
  });

  test("opens from the header, totals by year and month with the numbers in text, and closes with Escape", async () => {
    await openSettingsTab("情報");
    assert.ok(!(await app.elements("SettingsDialog")).some((element) => element.label === "読書の記録"));
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "読書の記録" })).length === 1);
    await app.click({ type: "AppButton", label: "読書の記録" });
    await app.waitFor(async () => (await textsMatching(/^3 冊を読み終えた/, "StatsDialog")).length === 1);
    let texts = await app.texts("StatsDialog");
    assert.ok(texts.some((text) => /3 冊を読み終えた.*7 時間 2 分 読書/.test(text)));
    assert.ok(texts.includes("185,800 字を読んだ"));
    // 年と月の行は、数を文字でも持つ
    const rows = await app.findAll({ type: "BarRow" });
    const labels = rows.map((row) => row.label);
    assert.ok(labels.includes("2026: 3 冊を読み終えた、7 時間 2 分"));
    assert.ok(labels.includes("3 月: 1 冊を読み終えた、2 時間 30 分"));
    assert.ok(labels.includes("7 月: 1 冊を読み終えた、2 時間 16 分"));
    assert.ok(labels.includes("12 月: 0 冊を読み終えた、0 分"));

    // 月を選ぶと、その月に読み終えた本と日ごとの時間が出る
    await app.click({ type: "BarRow", label: "3 月: 1 冊を読み終えた、2 時間 30 分" });
    await app.waitFor(async () => (await app.texts("StatsDialog")).includes("70,000 字を読んだ"));
    assert.ok((await app.texts("StatsDialog")).includes("2026 年 3 月"));
    assert.equal((await app.findAll({ type: "FinishedRow" })).length, 1);
    assert.ok((await app.findAll({ type: "BarRow" })).some((row) => row.label === "3 月 12 日: 1 時間 30 分"));

    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "StatsDialog" })).length === 0);
    assert.equal((await app.findAll({ type: "SettingsDialog" })).length, 0);
  });

  test("opens the details of a book finished in the month and closes the statistics", async () => {
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "読書の記録" })).length === 1);
    await app.click({ type: "AppButton", label: "読書の記録" });
    await app.waitFor(async () => (await app.findAll({ type: "BarRow" })).length > 0);
    // 最新の月は 9 月 (銀河鉄道の夜。読んだ時間だけで、読み終えてはいない)。7 月を選ぶ
    await app.click({ type: "BarRow", label: "7 月: 1 冊を読み終えた、2 時間 16 分" });
    await app.waitFor(async () => (await app.findAll({ type: "FinishedRow" })).some((row) => row.label.includes("風の旅人 1")));
    await app.click({ type: "FinishedRow", label: "2026-07-01 風の旅人 1" });
    await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 1);
    await app.waitFor(() => detailsTitle().then((shown) => shown === "風の旅人 1"));
    assert.equal((await app.findAll({ type: "StatsDialog" })).length, 0);
    assert.equal((await app.findAll({ type: "SettingsDialog" })).length, 0);
    await closeDetails();
  });

  test("opens from the header and picks a row with the keyboard alone", async () => {
    await app.press("f", process.platform === "darwin" ? { meta: true } : { control: true });
    // 検索欄から、並べ替え・表示・絞り込み・シリーズ・スキャンを経て読書の記録に移る
    for (let step = 0; step < 6; step++) await app.press("Tab");
    await app.press("Enter");
    await app.waitFor(async () => (await app.findAll({ type: "BarRow" })).length > 0);
    // 開いたら最初の年の行にフォーカスがある。Tab で 1 月・2 月・3 月と進み、Enter で選ぶ
    await app.press("Tab");
    await app.press("Tab");
    await app.press("Tab");
    await app.press("Enter");
    // 選んだ月の見出しと文字数は月の行の下に出る。窓に収まらないことがあるので、スクロールして探す
    // (行の高さはフォントで変わる)
    const stats = await app.waitFor(async () => {
      const found = await app.textsInDialog("StatsDialog");
      return found.includes("70,000 字を読んだ") && found;
    });
    assert.ok(stats.includes("2026 年 3 月"));
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "StatsDialog" })).length === 0);
  });
});

describe("book details", () => {
  test("shows the description as text, without what cannot be shown safely", async () => {
    await openDetails("吾輩は猫である");
    const texts = await app.texts("BookDialog");
    assert.ok(texts.includes("名前はまだ無い猫の話。"));
    assert.ok(!texts.some((text) => /<script|<img|onerror|__fixtureXss/.test(text)));
  });

  test("applies a reading mark set by hand to the list and to reading-marks.json", async () => {
    await app.pick("読書状態", "読了");
    await waitForValue(() => cardLabel("吾輩は猫である"), "吾輩は猫である の詳細 (読了)");
    assert.ok(existsSync(path.join(APP_DIR, "reading-marks.json")));
    await closeDetails();
  });

  // 押すと本当に起動するので、ボタンの出し分けまでを確かめる
  test("offers Hayate Reader once the reader has registered itself", { skip: process.platform === "win32" }, async () => {
    const shared = path.join(DATA_HOME, SHARED_DIR);
    const fakeReader = path.join(RUN_DIR, "fake-reader", "hayate-reader");
    mkdirSync(path.dirname(fakeReader), { recursive: true });
    writeFileSync(fakeReader, "#!/bin/sh\nexit 0\n");
    chmodSync(fakeReader, 0o755);
    mkdirSync(shared, { recursive: true });
    writeFileSync(path.join(shared, "reader-app.json"), js({ version: 1, executable: fakeReader }));
    try {
      await openDetails("こころ");
      await app.find({ type: "AppButton", label: "Hayate Reader で開く" });
      await app.find({ type: "AppButton", label: "ほかのアプリで開く" });
    } finally {
      rmSync(path.join(shared, "reader-app.json"), { force: true });
      await closeDetails();
    }
  });
});

describe("showing a book in its folder", () => {
  // 開発版は、実際のファイルマネージャの代わりに偽のもの (scripts/agent/app.js) を起動して、
  // 渡されたパスを記録する
  test("hands the book's file to the file manager, from the button and from the keyboard", { skip: process.platform === "win32" }, async () => {
    await openDetails("吾輩は猫である");
    await app.click({ type: "AppButton", label: "フォルダを開く" });
    const launched = await app.waitFor(() => {
      const text = existsSync(FAKE_FILE_MANAGER_LOG) ? readFileSync(FAKE_FILE_MANAGER_LOG, "utf8").trim() : "";
      return text ? text.split("\n") : false;
    });
    assert.equal(launched.length, 1);
    assert.ok(launched[0].startsWith(FIXTURE_LIBRARY) && launched[0].endsWith(".epub"), launched[0]);
    await app.waitFor(async () => (await app.texts("BookDialog")).includes("フォルダを開きました"));

    // 押したボタンにはフォーカスがある。そのまま Enter でも押せる
    await app.press("Return");
    await app.waitFor(() => readFileSync(FAKE_FILE_MANAGER_LOG, "utf8").trim().split("\n").length === 2);
    await closeDetails();
  });

  test("says so, and starts nothing, when the book's file is not there", { skip: process.platform === "win32" }, async () => {
    const book = FIXTURE_BOOKS.find((entry) => entry.title === "こころ");
    assert.ok(book);
    await openDetails("こころ");
    const before = readFileSync(FAKE_FILE_MANAGER_LOG, "utf8");
    const file = findEpub(book.title);
    assert.ok(file);
    const hidden = `${file}.away`;
    renameSync(file, hidden);
    try {
      await app.click({ type: "AppButton", label: "フォルダを開く" });
      await app.waitFor(async () => (await app.texts("BookDialog")).some((text) => text.startsWith("本のファイルが見つかりません。NAS")));
      assert.equal(readFileSync(FAKE_FILE_MANAGER_LOG, "utf8"), before);
    } finally {
      renameSync(hidden, file);
      await closeDetails();
    }
  });
});

describe("exporting the book list", () => {
  async function exportWith(label) {
    await openSettingsTab("データ");
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label })).length === 1);
    await app.click({ type: "AppButton", label });
  }

  test("writes the list as it is searched to a CSV that Excel reads, with no formula left", async () => {
    const file = path.join(EXPORT_DIR, "hayate-library-books.csv");
    rmSync(file, { force: true });
    await app.fill({ id: "Header::search" }, "猫");
    await waitForCards(1);
    await exportWith("CSV に書き出す");
    await app.waitFor(async () => (await app.texts("SettingsDialog")).includes("1 冊を書き出しました"));
    const bytes = readFileSync(file);
    assert.deepEqual([...bytes.subarray(0, 3)], [0xef, 0xbb, 0xbf], "Excel のための BOM");
    const lines = bytes.subarray(3).toString("utf8").split("\r\n");
    assert.equal(lines[0], "title,authors,series,volume,publisher,tags,format,path,status,favorite,rating,collections,finished");
    assert.match(lines[1], /^吾輩は猫である,夏目漱石,.*,epub,.*,finished,0,,,\d{4}-\d{2}-\d{2}$/);
    assert.equal(lines[2], "");
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
    await app.fill({ id: "Header::search" }, "");
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("writes every book of the list as JSON", async () => {
    const file = path.join(EXPORT_DIR, "hayate-library-books.json");
    rmSync(file, { force: true });
    try {
      await exportWith("JSON に書き出す");
      await app.waitFor(async () => (await app.texts("SettingsDialog")).includes(`${FIXTURE_BOOKS.length} 冊を書き出しました`));
      const json = JSON.parse(readFileSync(file, "utf8"));
      assert.equal(json.version, 1);
      assert.equal(json.books.length, FIXTURE_BOOKS.length);
      const cocoro = json.books.find((book) => book.title === "こころ");
      assert.equal(cocoro.status, "finished");
      assert.deepEqual(cocoro.authors, [{ name: "夏目漱石", role: "aut" }]);
    } finally {
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
    }
  });
});

describe("duplicate books", () => {
  test("lists a copy of the same file, and goes on to the details of one of them", async () => {
    const original = findEpub("吾輩は猫である");
    assert.ok(original);
    const copyDir = path.join(FIXTURE_LIBRARY, "重複の写し");
    mkdirSync(copyDir, { recursive: true });
    const copyPath = path.join("重複の写し", "copy.epub");
    cpSync(original, path.join(FIXTURE_LIBRARY, copyPath));
    try {
      await app.click({ type: "AppButton", label: "スキャン" });
      await waitForCards(FIXTURE_BOOKS.length + 1, 30_000);

      await openSettingsTab("データ");
      await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "重複している本" })).length === 1);
      await app.click({ type: "AppButton", label: "重複している本" });
      await app.waitFor(async () => (await app.findAll({ type: "DuplicatesDialog" })).length === 1);
      const texts = await app.waitFor(async () => {
        const found = await app.texts("DuplicatesDialog");
        return found.includes("同じファイル: 2 冊") && found;
      });
      assert.ok(texts.includes("同じファイル 1 組 ・ 題名と著者が同じ 0 組"), JSON.stringify(texts));
      // 組の 2 冊とも、形式と大きさ、ライブラリからの場所が並ぶ
      const rows = await app.collectInDialog("DuplicatesDialog", { type: "CopyRow" });
      assert.equal(rows.length, 2);
      assert.ok(rows.some((row) => row.label.includes(copyPath) && row.label.includes("EPUB")), JSON.stringify(rows.map((row) => row.label)));

      // Escape で重複の画面だけが閉じ、設定に戻る
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "DuplicatesDialog" })).length === 0);
      assert.equal((await app.findAll({ type: "SettingsDialog" })).length, 1);
      // 設定は下までスクロールしてから押す (ボタンが窓の枠の端で一部切れていると、押す位置が窓の外になり、
      // 後ろの覆いを押して設定が閉じる。行の高さはフォントで変わる)
      await app.scroll({ type: "SettingsDialog" }, 3000);
      await app.click({ type: "AppButton", label: "重複している本" });
      await waitForValue(async () => (await app.collectInDialog("DuplicatesDialog", { type: "CopyRow" })).length, 2);
      await app.click({ type: "CopyRow", label: new RegExp(escape(copyPath)) });
      await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 1);
      await app.waitFor(() => detailsTitle().then((shown) => shown === "吾輩は猫である"));
      assert.equal((await app.findAll({ type: "DuplicatesDialog" })).length, 0);
      assert.equal((await app.findAll({ type: "SettingsDialog" })).length, 0);
      await closeDetails();
    } finally {
      // 検査が途中で失敗しても、手前の窓を閉じてスキャンを押せるようにする
      for (const type of ["BookDialog", "DuplicatesDialog", "SettingsDialog"]) {
        if ((await app.findAll({ type })).length) await app.press("Escape");
      }
      rmSync(copyDir, { recursive: true, force: true });
      await app.click({ type: "AppButton", label: "スキャン" });
      await waitForCards(FIXTURE_BOOKS.length, 30_000);
    }
  });
});

describe("the scan notice", () => {
  /** 動かないはずの部品 (スキャンのボタン・一覧・最初のカード) の位置と大きさ */
  async function layout() {
    const elements = await app.elements();
    const box = (element) => element && [element.x, element.y, element.width, element.height];
    return {
      scan: box(elements.find((e) => e.types.includes("AppButton") && e.label === "スキャン")),
      grid: box(elements.find((e) => e.types.includes("BookGrid"))),
      card: box(elements.find((e) => e.types.includes("BookCard"))),
    };
  }

  test("is laid over the list: nothing moves when it comes, goes by itself, or is closed", async () => {
    const before = await layout();
    assert.ok(before.scan && before.grid && before.card, JSON.stringify(before));

    // 完了の知らせは、5 秒で自分で消える
    await app.click({ type: "AppButton", label: "スキャン" });
    await app.waitFor(async () => (await textsMatching(/^完了: /)).length > 0, { timeoutMs: 30_000 });
    assert.deepEqual(await layout(), before, "知らせが出たとき");
    await app.waitFor(async () => (await textsMatching(/^完了: /)).length === 0, { timeoutMs: 15_000 });
    assert.deepEqual(await layout(), before, "知らせが消えたとき");

    // × で閉じる
    await app.click({ type: "AppButton", label: "スキャン" });
    await app.waitFor(async () => (await textsMatching(/^完了: /)).length > 0, { timeoutMs: 30_000 });
    await app.click({ type: "CloseButton", label: "閉じる" });
    await app.waitFor(async () => (await textsMatching(/^完了: /)).length === 0, { timeoutMs: 5_000 });
    assert.deepEqual(await layout(), before, "× で閉じたとき");
  });
});

describe("more of the details", () => {
  test("shows an Aozora Bunko text as a book, and says what it is", async () => {
    await openDetails("注文の多い料理店");
    assert.ok((await app.texts("BookDialog")).includes("形式: 青空文庫形式のテキスト"));
    await closeDetails();
  });

  test("lists the bookmarks, notes and highlights made in Hayate Reader, as text", async () => {
    await openDetails("吾輩は猫である");
    // しおり・メモ・マーカーは詳細の下の方にあり、窓に収まらないことがある。スクロールして集める
    const texts = await app.textsInDialog("BookDialog");
    assert.ok(texts.includes("しおり・メモ・マーカー (2)"));
    // メモの中の <b> はタグとしては読まず、文字のまま出す
    const note = texts.indexOf("書き出しが有名\n<b>太字ではない</b>");
    const highlight = texts.indexOf("名前はまだ無い。");
    assert.ok(note >= 0 && highlight >= 0);
    // しおりの後に、読む順でマーカーが並ぶ
    assert.ok(note < highlight);
    assert.ok(texts.includes("マーカーのメモ"));
    await closeDetails();
  });

  test("shelves an EPUB and a comic that were only put in a folder, with what they say inside", async () => {
    await openDetails("春と修羅");
    assert.ok((await app.texts("BookDialog")).includes("形式: EPUB"));
    await closeDetails();

    await openDetails("はやて図書室 1");
    assert.ok((await app.texts("BookDialog")).includes("形式: コミック (CBZ)"));
    await closeDetails();
  });

  test("shelves an Aozora Bunko text that was only put in a folder, with its title and author", async () => {
    await openDetails("走れメロス");
    const texts = await app.texts("BookDialog");
    assert.ok(texts.includes("形式: 青空文庫形式のテキスト"));
    assert.ok(texts.includes("太宰治"));
    await closeDetails();
  });

  test("opens the cover at full size over the details", async () => {
    await openDetails("吾輩は猫である");
    await app.click({ label: "表紙を原寸で見る", role: "Button" });
    await app.waitFor(async () => (await app.findAll({ type: "CoverViewer" })).length === 1);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "CoverViewer" })).length === 0);
    assert.equal((await app.findAll({ type: "BookDialog" })).length, 1);
    await closeDetails();
  });

  test("goes on to the next volume of a series", async () => {
    await openDetails("風の旅人 1");
    await app.click({ type: "AppButton", label: "風の旅人 2" });
    await app.waitFor(() => detailsTitle().then((shown) => shown === "風の旅人 2"));
    await closeDetails();
  });

  test("offers to continue a series from the volume after the one finished", async () => {
    await app.click({ type: "AppButton", label: "シリーズでまとめる" });
    await app.click({ type: "BookCard", label: /^シリーズ 風の旅人/ });
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "続きを読む: 風の旅人 2" })).length === 1);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SeriesBar" })).length === 0);
    await app.click({ type: "AppButton", label: "シリーズでまとめる" });
    await waitForCards(FIXTURE_BOOKS.length);
  });
});

describe("searching notes and highlights across books", () => {
  /** 検索の対象を切り替えて、結果の件数を待つ */
  async function resultCount() {
    return (await app.findAll({ type: "ResultItem" })).length;
  }

  /** 検索の対象を「メモ・マーカー」にする (前のテストが落ちて、戻されていても動くように) */
  async function useNotes() {
    const [select] = (await app.findAll({ type: "AppSelect", label: "検索の対象" }));
    if (select?.value !== "メモ・マーカー") await app.pick("検索の対象", "メモ・マーカー");
    await app.waitFor(async () => (await app.findAll({ type: "AppSelect", label: "検索の対象" }))[0]?.value === "メモ・マーカー");
  }

  test("switches the search to notes and highlights, finds the passage and opens the book at it", { skip: process.platform === "win32" }, async () => {
    // Reader が見つかるかは、検索のたびに調べる。先に偽の Reader を登録しておく
    const launched = path.join(RUN_DIR, "fake-reader", "launched-marks.txt");
    const unregister = registerFakeReader(launched);
    await useNotes();
    // 入力する前は案内を出す
    await app.waitFor(async () => (await app.texts()).includes("すべての本のしおり・メモ・マーカーを検索"));
    await app.fill({ id: "Header::search" }, "マーカーのメモ");
    await app.waitFor(async () => (await resultCount()) === 1);
    // 結果の 1 件は、題名・著者・種類・一節・メモを 1 つの名前にして読み上げる
    const [label] = (await app.findAll({ type: "ResultItem" })).map((item) => item.label);
    assert.equal(label, "吾輩は猫である, 夏目漱石, マーカー, 名前はまだ無い。, マーカーのメモ");
    // 本の一覧は絞り込まれていない (検索語は本の検索に使わない)
    assert.equal((await app.findAll({ type: "BookCard" })).length > 1, true);

    // 詳細を経ずに、そのマーカーの位置で Reader を開く
    try {
      const before = await app.find({ type: "AppButton", label: "吾輩は猫である から Hayate Reader で読む" });
      await app.click({ type: "AppButton", label: "吾輩は猫である から Hayate Reader で読む" });
      const after = await app.find({ type: "AppButton", label: "吾輩は猫である から Hayate Reader で読む" }).catch(() => null);
      let lines;
      try {
        lines = await app.waitFor(() => {
          const text = existsSync(launched) ? readFileSync(launched, "utf8") : "";
          return text.trim() ? text.trim().split("\n") : false;
        });
      } catch (error) {
        // 何が起きたかが分かるよう、そのときの知らせの文字を添える
        const shown = (await app.texts()).filter((text) => /開き|開け|見つか|失敗|アプリ/.test(text));
        const box = (e) => e && { x: e.x, y: e.y, width: e.width, height: e.height };
        throw new Error(`${error.message}。画面の知らせ: ${JSON.stringify(shown)}。押す前の位置 ${JSON.stringify(box(before))}、押した後 ${JSON.stringify(box(after))}。アプリの出力: ${readFileSync(path.join(RUN_DIR, "app.log"), "utf8")}`);
      }
      assert.ok(lines[0].includes("--bookmark=hl-fixture-1"), lines[0]);
      assert.equal((await app.findAll({ type: "BookDialog" })).length, 0);
    } finally {
      unregister();
    }

    // 本の詳細へも移れる
    await app.click({ type: "AppButton", label: "吾輩は猫である の詳細" });
    try {
      await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 1);
    } catch (error) {
      console.log(`details did not open; app log:\n${readFileSync(path.join(RUN_DIR, "app.log"), "utf8")}`);
      throw error;
    }
    await app.waitFor(() => detailsTitle().then((shown) => shown === "吾輩は猫である"));
    await closeDetails();
    // 閉じたら、結果にフォーカスが戻る
    assert.equal(await resultCount(), 1);
  });

  test("finds a short word, says when nothing matches, and sees a mark that Hayate Reader writes later", { skip: process.platform === "win32" }, async () => {
    await useNotes();
    await app.fill({ id: "Header::search" }, "猫");
    await app.waitFor(async () => (await resultCount()) >= 1);
    await app.fill({ id: "Header::search" }, "zzzzqqq");
    await app.waitFor(async () => (await app.texts()).includes("「zzzzqqq」に合うしおり・メモ・マーカーはありません"));

    // Reader が、別の本 (こころ) にマーカーを引いた。取り込みは 10 秒ごと
    const epub = findEpub("こころ");
    const real = readFileSync(epub);
    const record = js({
      version: 2,
      path: epub,
      fingerprint: fingerprint(real),
      bookmarks: [],
      highlights: [{ id: "hl-later-1", chapterIndex: 0, start: 0, end: 5, text: "あとから引いた一節", label: "", color: "pink", note: "", page: 1, progress: 0.3, createdAt: "2026-09-02T00:00:00.000Z", updatedAt: "2026-09-02T00:00:00.000Z" }],
      deleted: [],
    });
    const dir = path.join(DATA_HOME, SHARED_DIR, "annotations");
    mkdirSync(dir, { recursive: true });
    writeFileSync(path.join(dir, `${nameHash(epub)}.json.tmp`), record);
    renameSync(path.join(dir, `${nameHash(epub)}.json.tmp`), path.join(dir, `${nameHash(epub)}.json`));
    await app.fill({ id: "Header::search" }, "あとから引いた");
    await app.waitFor(async () => (await resultCount()) === 1, { timeoutMs: 30_000 });
    assert.ok((await app.findAll({ type: "ResultItem" }))[0].label.startsWith("こころ, 夏目漱石, マーカー, あとから引いた一節"));
    rmSync(path.join(dir, `${nameHash(epub)}.json`));
  });

  test("emphasizes the matched words in the passage and in the note, and never reads the text as markup", { skip: process.platform === "win32" }, async () => {
    // 強調の色 (Theme.found-text。明るいテーマと暗いテーマ)。同じ青でも題名のアクセントとは別の色
    const FOUND = [[0x24, 0x5b, 0xb4], [0x7c, 0xba, 0xff]];
    const RED = [[255, 0, 0]];
    /** 結果の 1 行の、書き出し・メモ・種類の行にある強調の色の画素の数 */
    async function counts() {
      const [item] = await app.findAll({ type: "ResultItem" });
      // 要素座標は論理ピクセル、Slint のスナップショットは物理ピクセル。
      const { scaleFactor: scale } = await app.windowProperties();
      const image = decodePng(await app.screenshot());
      const band = (top, height) => ({ x: item.x, y: item.y + top, width: item.width, height });
      // 倍率を下げると同じ文字の画素数も減る。色の差を許容し、面積は論理ピクセルに戻す。
      const count = (top, height, colors = FOUND) =>
        countColor(image, band(top, height), colors, { scale, tolerance: 16 }) / (scale * scale);
      // 行の余白 10・題名 18・間 4 の下に、書き出し 36・メモ 36・種類 28 の順
      return { passage: count(32, 36), note: count(72, 36), footer: count(112, 28), red: count(0, 156, RED) };
    }
    await useNotes();
    await app.fill({ id: "Header::search" }, "マーカーのメモ");
    await app.waitFor(async () => (await resultCount()) === 1);
    let seen;
    await app.waitFor(async () => {
      seen = await counts();
      return seen.note > 20;
    }).catch((error) => assert.fail(`${error.message}: ${JSON.stringify(seen)}`));
    // メモに当たったので、書き出しと種類の行には強調が出ない
    assert.equal(seen.passage, 0, JSON.stringify(seen));
    assert.equal(seen.footer, 0, JSON.stringify(seen));
    await app.fill({ id: "Header::search" }, "名前はまだ");
    await app.waitFor(async () => (await resultCount()) === 1);
    await app.waitFor(async () => {
      seen = await counts();
      return seen.passage > 20;
    });
    assert.equal(seen.note, 0, JSON.stringify(seen));

    // 本の中の文字は、マークアップとして読まない: 赤い font・太字の印・リンクの書き方が、そのまま
    // 文字で出る (赤い画素が出ない)
    const epub = findEpub("こころ");
    const record = js({
      version: 2, path: epub, fingerprint: fingerprint(readFileSync(epub)), bookmarks: [],
      highlights: [{ id: "hl-markup-1", chapterIndex: 0, start: 0, end: 5, text: '<font color="red">赤</font> **強** [リンク](http://x.invalid) 一致する語', label: "", color: "yellow", note: "", page: 1, progress: 0.3, createdAt: "2026-09-03T00:00:00.000Z", updatedAt: "2026-09-03T00:00:00.000Z" }],
      deleted: [],
    });
    const dir = path.join(DATA_HOME, SHARED_DIR, "annotations");
    mkdirSync(dir, { recursive: true });
    writeFileSync(path.join(dir, `${nameHash(epub)}.json.tmp`), record);
    renameSync(path.join(dir, `${nameHash(epub)}.json.tmp`), path.join(dir, `${nameHash(epub)}.json`));
    try {
      await app.fill({ id: "Header::search" }, "一致する語");
      await app.waitFor(async () => (await resultCount()) === 1, { timeoutMs: 30_000 });
      try {
        await app.waitFor(async () => {
          seen = await counts();
          // 細いフォントでは、色がそのまま出る画素は 10 ほど (赤が出ないことが本題)
          return seen.passage > 3;
        });
      } catch (error) {
        throw new Error(`${error.message}。画素の数: ${JSON.stringify(seen)}`);
      }
      assert.equal(seen.red, 0, JSON.stringify(seen));
      // 検索語が書式の記号のときも、そのまま文字として探して強調する
      await app.fill({ id: "Header::search" }, "**");
      await app.waitFor(async () => (await resultCount()) === 1);
      await app.waitFor(async () => {
        seen = await counts();
        return seen.passage > 5;
      });
      assert.equal(seen.red, 0, JSON.stringify(seen));
    } finally {
      rmSync(path.join(dir, `${nameHash(epub)}.json`), { force: true });
    }
  });

  test("goes back to searching books with the keyboard, and the list follows the search box", async () => {
    await useNotes();
    await app.fill({ id: "Header::search" }, "こころ");
    await app.press("F", { control: true, shift: true });
    await app.waitFor(async () => (await cards()).length === 1);
    assert.ok((await cards())[0].startsWith("こころ の詳細"));
    await app.fill({ id: "Header::search" }, "");
    await waitForCards(FIXTURE_BOOKS.length);
  });
});

describe("views and keys", () => {
  test("shows the books as a list, one to a row, and back as covers", async () => {
    await app.pick("表示", "リスト");
    await app.waitFor(async () => {
      const lefts = (await app.findAll({ type: "BookCard" })).map((card) => card.x);
      return lefts.length > 1 && new Set(lefts).size === 1;
    });
    // リストでは、題名と著者の下に形式や読み具合の 1 行を出す
    assert.ok((await app.texts()).includes("テキスト"));
    await app.pick("表示", "表紙 (中)");
    await app.waitFor(async () => new Set((await app.findAll({ type: "BookCard" })).map((card) => card.x)).size > 1);
  });

  test("moves to the search box with / and down into the books with the arrow keys", async () => {
    // 一覧を選んでから / で検索欄へ。打った文字で絞り込まれれば、検索欄にいる
    await app.click({ type: "BookCard" });
    await app.press("Escape");
    await app.press("/");
    await app.press("猫");
    await waitForCards(1);
    await app.press("Backspace");
    await waitForCards(FIXTURE_BOOKS.length);

    const selected = async () => (await app.findAll({ type: "BookCard" })).findIndex((card) => card.selected);
    await app.press("ArrowDown");
    await app.waitFor(async () => (await selected()) === 0);
    await app.press("ArrowRight");
    await app.waitFor(async () => (await selected()) === 1);
    // 最初の行で ↑ を押すと検索欄へ戻る
    await app.press("ArrowUp");
    await app.press("心");
    await waitForCards(0);
    await app.press("Backspace");
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("names a library, and keeps the name after the settings close", async () => {
    await openSettingsTab("ライブラリ");
    await app.fill({ label: "ライブラリの名前", role: "TextInput" }, "小説の棚");
    await app.press("Return");
    const settingsFile = path.join(DATA_HOME, "com.hayatedayon.hayatelibrary", "settings.json");
    await app.waitFor(() => JSON.parse(readFileSync(settingsFile, "utf8")).libraries[0].name === "小説の棚");
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
  });

  test("shows the licenses over the settings, and Escape closes them before the settings", async () => {
    await openSettingsTab("情報");
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "ライセンス" })).length === 1);
    await app.click({ type: "AppButton", label: "ライセンス" });
    await app.waitFor(async () => (await app.findAll({ type: "LicensesDialog" })).length === 1);
    const license = (pattern) => app.waitFor(async () => {
      const text = (await textsMatching(pattern, "LicensesDialog"))[0];
      if (!text) await app.scroll({ type: "LicensesDialog" }, 160);
      return text;
    });
    await license(/^MIT License/);
    await license(/^Hayate Library - Third-party software notices/);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "LicensesDialog" })).length === 0);
    assert.equal((await app.findAll({ type: "SettingsDialog" })).length, 1);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
  });
});

describe("controls", () => {
  test("keeps the cards when their covers arrive", async () => {
    // 表紙が届くたびに行のカードを作り直すと、押そうとしたカードが消え、マウスを乗せた強調も消える
    await app.pick("表示", "表紙 (小)");
    await app.pick("表示", "表紙 (中)");
    await waitForValue(async () => (await app.find({ type: "AppSelect", label: "表示" })).value, "表紙 (中)");
    const { cards, covers } = await app.waitFor(async () => {
      const cards = await app.findAll({ type: "BookCard" });
      const covers = cards.flatMap((card) => {
        const book = FIXTURE_BOOKS.find(({ title, color }) => color && card.label.startsWith(`${title} の詳細`));
        return book ? [{ card, color: book.color }] : [];
      });
      return covers.length ? { cards, covers } : false;
    });
    const { scaleFactor: scale } = await app.windowProperties();
    // 既知の色の表紙が画面に描かれてから、先に取得したカードを引けるか確かめる。
    await app.waitFor(async () => {
      const image = decodePng(await app.screenshot());
      return covers.some(({ card, color }) => countColor(image, {
        x: card.x + 8, y: card.y + 8, width: card.width - 16, height: card.height / 2 - 8,
      }, [color], { scale, tolerance: 12 }) >= 64 * scale * scale);
    });
    for (const card of cards) {
      await app.toolJson("get_element_properties", { elementHandle: card.handle });
    }
  });

  test("does not change a select with the mouse wheel", async () => {
    // 選んだ後に、そのままポインタを乗せてホイールを回しても変わらない (後ろの一覧がスクロールする)
    await app.pick("表示", "リスト");
    const select = await app.find({ type: "AppSelect", label: "表示" });
    for (let i = 0; i < 3; i++) {
      await app.tool("dispatch_pointer_scroll", {
        windowHandle: app.window,
        position: { x: select.x + select.width / 2, y: select.y + select.height / 2 },
        deltaX: 0,
        deltaY: -120,
      });
    }
    assert.equal((await app.find({ type: "AppSelect", label: "表示" })).value, "リスト");
    await app.pick("表示", "表紙 (中)");
  });

  test("closes only the open list of a select with Escape, and shows each book's own reading status", async () => {
    await openDetails("吾輩は猫である");
    assert.equal((await app.find({ type: "AppSelect", label: "読書状態" })).value, "読了");
    await app.click({ type: "AppSelect", label: "読書状態" });
    await app.waitFor(async () => (await app.findAll({ type: "SelectItem" })).length > 0);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SelectItem" })).length === 0);
    assert.equal((await app.findAll({ type: "BookDialog" })).length, 1);
    await closeDetails();

    // 別の本を開いたら、その本の状態を出す (前の本の選択が残らない)
    await openDetails("春と修羅");
    assert.equal((await app.find({ type: "AppSelect", label: "読書状態" })).value, "自動 (Hayate Reader の記録)");
    await closeDetails();
  });

  test("clears the search box with Escape", async () => {
    await app.fill({ id: "Header::search" }, "猫");
    await waitForCards(1);
    await app.press("Escape");
    await waitForCards(FIXTURE_BOOKS.length);
    assert.equal((await app.find({ id: "Header::search" })).value, "");
  });
});

describe("reading history", () => {
  test("keeps a finished book finished after Hayate Reader forgets it", async () => {
    assert.ok(existsSync(path.join(APP_DIR, "reading-history.json")));

    // Hayate Reader の記録から、こころを消す
    const stateFile = path.join(DATA_HOME, SHARED_DIR, "reading-state.json");
    const state = JSON.parse(readFileSync(stateFile, "utf8"));
    for (const [key, book] of Object.entries(state.books)) {
      if (book.title === "こころ") delete state.books[key];
    }
    writeFileSync(stateFile, JSON.stringify(state, null, 2));

    // 読み込み直すたびにファイルを読み直す
    await app.fill({ id: "Header::search" }, "こころ");
    await waitForCards(1);
    assert.equal((await cards())[0], "こころ の詳細 (読了)");
    await app.fill({ id: "Header::search" }, "");
    await waitForCards(FIXTURE_BOOKS.length);
  });
});

describe("moved books", () => {
  test("keeps the position and the marks of a book whose folder was renamed", async () => {
    // 本を管理するソフトは、題名を直すと本のフォルダの名前を変える
    const author = path.join(FIXTURE_LIBRARY, "夏目漱石");
    renameSync(path.join(author, "吾輩は猫である (1)"), path.join(author, "吾輩は猫である 新版 (1)"));
    await app.click({ type: "AppButton", label: "スキャン" });
    await app.waitFor(async () => (await textsMatching(/^完了: /)).length > 0, { timeoutMs: 30_000 });

    // 記録はまだ古い場所を指していて、指紋が本を見つける。上で手で読了にしたので、読了のまま
    await app.waitFor(async () => (await cardLabel("吾輩は猫である")) === "吾輩は猫である の詳細 (読了)", {
      timeoutMs: 15_000,
    });
    const marks = JSON.parse(readFileSync(path.join(APP_DIR, "reading-marks.json"), "utf8"));
    assert.ok(Object.keys(marks.books).some((key) => key.includes("吾輩は猫である 新版 (1)")));
    await openDetails("吾輩は猫である");
    await app.waitFor(async () => (await app.collectInDialog("BookDialog", { type: "MarkItem" })).length === 2);
    await closeDetails();
  });
});

describe("sync between computers", () => {
  test("shows how far a book was read, and what was marked in it, on another computer", async (t) => {
    // 別の端末の Hayate Reader で、銀河鉄道の夜 (この端末では読んでいない) を読んで、しおりを挟んだ
    const epub = path.join(FIXTURE_LIBRARY, "宮沢賢治", "銀河鉄道の夜 (3)", "銀河鉄道の夜 - 宮沢賢治.epub");
    const fp = fingerprint(readFileSync(epub));
    const folder = path.join(RUN_DIR, "sync-e2e");
    rmSync(folder, { recursive: true, force: true });
    const devices = path.join(folder, "hayate-sync", "devices");
    const books = path.join(devices, "00000000000000ab", "reader", "books");
    mkdirSync(books, { recursive: true });
    const at = "2026-09-20T00:00:00.000Z";
    writeFileSync(
      path.join(books, `${nameHash(fp)}.json`),
      js({
        version: 1,
        fingerprint: fp,
        title: "銀河鉄道の夜",
        state: { path: "", chapterIndex: 1, pageInChapter: 0, progress: 0.6, finished: false, lastReadAt: at },
        annotations: {
          path: "",
          fingerprint: fp,
          updatedAt: at,
          bookmarks: [
            { id: "bm-elsewhere", chapterIndex: 1, label: "二", excerpt: "別の端末で挟んだ", note: "別の端末のメモ", progress: 0.5, createdAt: at, updatedAt: at },
          ],
          highlights: [],
          deleted: [],
        },
      }),
    );
    const settings = path.join(DATA_HOME, SHARED_DIR, "sync.json");
    // 途中で落ちても、検索の文字と同期の設定を残さない (後ろのテストに響かせない)
    t.after(async () => {
      rmSync(settings, { force: true });
      await app.press("Escape").catch(() => {});
      await app.fill({ id: "Header::search" }, "").catch(() => {});
    });
    writeFileSync(settings, js({ version: 1, folder, deviceId: "00000000000000cd" }));

    await app.fill({ id: "Header::search" }, "銀河鉄道");
    await waitForCards(1);
    // 取り込みは問い合わせとは別に、しばらくごと (INGEST_INTERVAL) に行い、カードを差し替える
    await app.waitFor(async () => (await cards())[0]?.includes("60%"), { timeoutMs: 25_000 });
    // カードの差し替えが続いている間に押した 1 回は、擬似のポインタでは届かないことがある。
    // 開くまで押し直す (押し直したときは、ログに残す)
    for (let attempt = 0; ; attempt++) {
      await app.click({ type: "BookCard", label: /^銀河鉄道の夜 の詳細/ });
      try {
        await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 1, { timeoutMs: attempt === 0 ? 3_000 : 10_000 });
        break;
      } catch (error) {
        if (attempt >= 2) throw error;
        console.log(`sync test: the click on the card did not open the details (attempt ${attempt + 1}), clicking again`);
      }
    }
    await app.waitFor(() => detailsTitle().then((shown) => shown === "銀河鉄道の夜"));
    await app.waitFor(async () => (await app.findAll({ type: "MarkItem" })).length === 1);
    assert.ok((await app.texts("BookDialog")).includes("別の端末のメモ"));
    await closeDetails();
    await app.fill({ id: "Header::search" }, "");
    await waitForCards(FIXTURE_BOOKS.length);

    // この端末自身の記録は、自分のフォルダに指紋で置き、パスは持たない
    const own = readFileSync(path.join(devices, "00000000000000cd", "library", "marks.json"), "utf8");
    assert.notDeepEqual(JSON.parse(own).finished, {});
    assert.ok(!own.includes(FIXTURE_LIBRARY));
  });
});

/** カードの題名 (読み上げ用の名前の「 の詳細 …」より前) */
async function cardTitles() {
  return (await cards()).map((label) => label.replace(/ の詳細.*$/, ""));
}

/** 題名から、その本の著者 */
function authorOf(title) {
  return FIXTURE_BOOKS.find((book) => book.title === title).author;
}

/**
 * 選択欄で項目を選び、欄の表示がその項目になるまで確かめる。選んだ直後は保存の間、欄が押せず、
 * 一覧を押した操作が届かないことがある。届かなかったときは、選び直す
 */
async function pickUntilShown(selectLabel, item) {
  const shown = async () => (await app.findAll({ type: "AppSelect", label: selectLabel }))[0]?.value;
  await app.waitFor(async () => {
    if ((await shown()) === item) return true;
    await app.pick(selectLabel, item);
    await new Promise((resolve) => setTimeout(resolve, 500));
    return (await shown()) === item;
  }, { timeoutMs: 20_000 });
}

describe("sorting and filtering", () => {
  test("sorts by title both ways, and by author", async () => {
    // 既定はタイトル A→Z
    assert.equal((await app.find({ type: "AppSelect", label: "並べ替え" })).value, "タイトル A→Z");
    const ascending = await cardTitles();
    assert.equal(ascending.length, FIXTURE_BOOKS.length);

    await app.pick("並べ替え", "タイトル Z→A");
    await waitForValue(cardTitles, [...ascending].reverse());

    // 著者で並べると、同じ著者の本が続く
    await app.pick("並べ替え", "著者 A→Z");
    await app.waitFor(async () => {
      const authors = (await cardTitles()).map(authorOf);
      const runs = authors.filter((author, i) => author !== authors[i - 1]);
      return authors.length === FIXTURE_BOOKS.length && new Set(runs).size === runs.length;
    });

    await app.pick("並べ替え", "タイトル A→Z");
    await waitForValue(cardTitles, ascending);
  });

  test("filters by reading status and author, counts them on the button, and clears them", async () => {
    const finished = ["こころ", "吾輩は猫である", "風の旅人 1"];
    await app.click({ type: "AppButton", label: "絞り込み" });
    await app.click({ label: "読了", role: "Button" });
    await waitForValue(async () => (await cardTitles()).sort(), [...finished].sort());
    await app.find({ type: "AppButton", label: "絞り込み (1)" });

    // 条件は重なる (夏目漱石の読了の本)
    // 著者の選択肢には冊数が付く
    await app.pick("著者", "夏目漱石 (2)");
    await waitForValue(async () => (await cardTitles()).sort(), ["こころ", "吾輩は猫である"].sort());
    await app.find({ type: "AppButton", label: "絞り込み (2)" });

    // 合う本が無ければそう言い、一覧の案内から解除できる
    await app.click({ label: "未読", role: "Button" });
    await app.waitFor(async () => (await app.texts()).includes("この絞り込みに合う本はありません"));
    const clear = await app.findAll({ type: "AppButton", label: "条件をすべて解除" });
    assert.ok(clear.length >= 1);
    await app.click({ type: "AppButton", label: "条件をすべて解除" });
    await waitForCards(FIXTURE_BOOKS.length);
    await app.find({ type: "AppButton", label: "絞り込み" });
    await app.click({ type: "AppButton", label: "絞り込み" });
  });

  test("reloads a status-filtered list when a book's reading mark is changed by hand", async () => {
    await app.click({ type: "AppButton", label: "絞り込み" });
    await app.click({ label: "未読", role: "Button" });
    await app.waitFor(async () => (await cardTitles()).includes("春と修羅"));
    await openDetails("春と修羅");
    try {
      await pickUntilShown("読書状態", "読了");
      await app.waitFor(async () => !(await cardTitles()).includes("春と修羅"));
      await pickUntilShown("読書状態", "自動 (Hayate Reader の記録)");
      await app.waitFor(async () => (await cardTitles()).includes("春と修羅"));
    } finally {
      await closeDetails().catch(() => {});
      await app.click({ type: "AppButton", label: "条件をすべて解除" }).catch(() => {});
      await waitForCards(FIXTURE_BOOKS.length).catch(() => {});
      await app.click({ type: "AppButton", label: "絞り込み" }).catch(() => {});
    }
  });

  test("filters by a tag", async () => {
    const tagged = FIXTURE_BOOKS.filter((book) => book.tags.includes("童話")).map((book) => book.title);
    await app.click({ type: "AppButton", label: "絞り込み" });
    await app.click({ label: `童話 (${tagged.length})`, role: "Button" });
    await waitForValue(async () => (await cardTitles()).sort(), [...tagged].sort());
    await app.click({ type: "AppButton", label: "条件をすべて解除" });
    await waitForCards(FIXTURE_BOOKS.length);
    await app.click({ type: "AppButton", label: "絞り込み" });
  });
});

describe("favorites, ratings and collections", () => {
  const collection = "読書会";
  const renamed = "読書会の本";
  const organizationFile = path.join(APP_DIR, "book-organization.json");
  const filters = { type: "AppButton", label: "絞り込み" };
  const favorites = { type: "AppButton", label: "お気に入り" };
  const addFavorite = { type: "AppButton", label: "お気に入りに追加" };
  const removeFavorite = { type: "AppButton", label: "お気に入りから外す" };

  async function reveal(dialog, selector) {
    await app.waitFor(async () => {
      if ((await app.findAll(selector)).length) return true;
      await app.scroll({ type: dialog }, 180);
      return false;
    });
  }

  // 詳細を先に表示する間や選択先が決まる前にも、押せない部品は見えている。
  async function waitForEnabled(selector) {
    await app.waitFor(async () => (await app.findAll(selector)).some((item) => item.enabled));
  }

  async function waitForControlValue(selector, value) {
    await waitForValue(async () => (await app.findAll(selector))[0]?.value, value);
  }

  async function pickAndWait(label, value) {
    await app.pick(label, value);
    await waitForControlValue({ type: "AppSelect", label }, value);
  }

  function savedOrganization() {
    return JSON.parse(readFileSync(organizationFile, "utf8"));
  }

  test("sets favorites and ratings, creates collections and adds the current series", async () => {
    await openDetails("吾輩は猫である");
    await reveal("BookDialog", addFavorite);
    await waitForEnabled(addFavorite);
    await app.click(addFavorite);
    await waitForEnabled(removeFavorite);
    await pickAndWait("評価", "★★★★");
    const field = { label: "新しい本棚の名前", role: "TextInput" };
    await reveal("BookDialog", field);
    await app.fill(field, collection);
    await waitForControlValue(field, collection);
    await app.press("Enter");
    await app.waitFor(async () => (await app.texts("BookDialog")).includes(collection));
    await closeDetails();

    await openDetails("風の旅人 1");
    await reveal("BookDialog", { type: "AppSelect", label: "本棚を選ぶ" });
    await pickAndWait("本棚を選ぶ", collection);
    const series = { type: "AppButton", label: "シリーズ全巻を入れる" };
    await reveal("BookDialog", series);
    await waitForEnabled(series);
    await app.click(series);
    await app.waitFor(() => {
      const saved = savedOrganization();
      const id = Object.keys(saved.collections).find((id) => saved.collections[id].value === collection);
      return id !== undefined && Object.values(saved.books).filter((book) => book.memberships?.[id]?.value === true).length
          === FIXTURE_BOOKS.filter((book) => book.series).length + 1;
    });

    // 保存の直後に、終了時の処理を通さずプロセスを止める。
    await stopApp();
    await startApp({ keepData: true });
    app = await connectApp();
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("restores the settings, combines filters and removes the saved values", async () => {
    await app.click(filters);
    await waitForEnabled(favorites);
    await app.click(favorites);
    await waitForEnabled({ type: "AppButton", label: "絞り込み (1)" });
    await pickAndWait("評価の下限", "星4以上");
    await pickAndWait("本棚で絞り込む", collection);
    await app.click({ label: "読了", role: "Button" });
    const tag = { label: "古典 (1)", role: "Button" };
    await app.waitFor(async () => (await app.findAll(tag)).length === 1);
    await app.click(tag);
    await waitForEnabled({ type: "AppButton", label: "絞り込み (5)" });
    await waitForValue(cardTitles, ["吾輩は猫である"]);
    await app.click({ type: "AppButton", label: "条件をすべて解除" });
    await waitForEnabled(filters);
    await waitForCards(FIXTURE_BOOKS.length);
    await app.click(filters);
    await app.waitFor(async () => (await app.findAll(favorites)).length === 0);

    await openDetails("吾輩は猫である");
    await reveal("BookDialog", removeFavorite);
    await waitForEnabled(removeFavorite);
    await app.click(removeFavorite);
    await waitForEnabled(addFavorite);
    await pickAndWait("評価", "評価なし");
    await reveal("BookDialog", { type: "AppSelect", label: "本棚を選ぶ" });
    await pickAndWait("本棚を選ぶ", collection);
    const removeBook = { type: "AppButton", label: "本を外す" };
    const addBook = { type: "AppButton", label: "本を入れる" };
    await waitForEnabled(removeBook);
    await app.click(removeBook);
    await waitForEnabled(addBook);
    await app.click(addBook);
    await waitForEnabled(removeBook);
    await app.click(removeBook);
    await waitForEnabled(addBook);
    await closeDetails();

    await openSettingsTab("データ");
    const manage = { type: "AppSelect", label: "管理する本棚" };
    await reveal("SettingsDialog", manage);
    await pickAndWait(manage.label, collection);
    const name = { label: "本棚の名前", role: "TextInput" };
    await reveal("SettingsDialog", name);
    await waitForControlValue(name, collection);
    await app.fill(name, renamed);
    await waitForControlValue(name, renamed);
    await app.press("Enter");
    const id = await app.waitFor(() => {
      const { collections } = savedOrganization();
      return Object.keys(collections).find((id) => collections[id].value === renamed);
    });
    await reveal("SettingsDialog", manage);
    await waitForControlValue(manage, "");
    await pickAndWait(manage.label, renamed);
    const remove = { type: "AppButton", label: "本棚を削除" };
    await reveal("SettingsDialog", remove);
    await waitForEnabled(remove);
    await app.click(remove);
    const cancel = { type: "AppButton", label: "キャンセル" };
    await reveal("SettingsDialog", cancel);
    await app.click(cancel);
    await app.waitFor(async () => (await app.findAll(cancel)).length === 0);
    await reveal("SettingsDialog", remove);
    await waitForEnabled(remove);
    await app.click(remove);
    const confirm = { type: "AppButton", label: "削除する" };
    await reveal("SettingsDialog", confirm);
    await app.click(confirm);
    await app.waitFor(() => savedOrganization().collections[id]?.value === null);
    await app.waitFor(async () => (await app.findAll(manage)).length === 0);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
    await waitForCards(FIXTURE_BOOKS.length);
  });
});

describe("unshelved, duplicates filters and batch operations", () => {
  const collection = "一括テスト";
  const organizationFile = path.join(APP_DIR, "book-organization.json");
  const filters = { type: "AppButton", label: "絞り込み" };

  async function reveal(dialog, selector) {
    await app.waitFor(async () => {
      if ((await app.findAll(selector)).length) return true;
      await app.scroll({ type: dialog }, 180);
      return false;
    });
  }

  async function waitForEnabled(selector) {
    await app.waitFor(async () => (await app.findAll(selector)).some((item) => item.enabled));
  }

  async function waitForControlValue(selector, value) {
    await waitForValue(async () => (await app.findAll(selector))[0]?.value, value);
  }

  function savedOrganization() {
    return JSON.parse(readFileSync(organizationFile, "utf8"));
  }

  function collectionMembersCount(name) {
    const saved = savedOrganization();
    const id = Object.keys(saved.collections).find((id) => saved.collections[id].value === name);
    if (!id) return 0;
    return Object.values(saved.books).filter((book) => book.memberships?.[id]?.value === true).length;
  }

  test("filters unshelved books, runs batch collection and reading status edits, and batch-edits a series", async () => {
    // 1 冊だけ本棚に入れ、未整理絞り込みがその 1 冊を除外することを確かめる
    await openDetails("吾輩は猫である");
    const field = { label: "新しい本棚の名前", role: "TextInput" };
    await reveal("BookDialog", field);
    await app.fill(field, collection);
    await waitForControlValue(field, collection);
    await app.press("Enter");
    await app.waitFor(async () => (await app.texts("BookDialog")).includes(collection));
    await closeDetails();

    try {
      await app.click(filters);
      const unshelved = { type: "AppButton", label: "未整理" };
      await waitForEnabled(unshelved);
      await app.click(unshelved);
      await waitForCards(FIXTURE_BOOKS.length - 1);
      assert.ok(!(await cardTitles()).includes("吾輩は猫である"));
      await app.click({ type: "AppButton", label: "条件をすべて解除" });
      await waitForCards(FIXTURE_BOOKS.length);
      await app.click(filters);

      // 複数選択モードで「すべて選択」「選択解除」と 2 冊選択からの一括操作を確かめる
      await app.click({ type: "AppButton", label: "選択" });
      await app.waitFor(async () => (await app.findAll({ type: "SelectionBar" })).length === 1);
      await app.click({ type: "AppButton", label: "すべて選択" });
      await app.waitFor(async () => (await app.texts("SelectionBar")).includes(`${FIXTURE_BOOKS.length} 件を選択中`));
      await app.click({ type: "AppButton", label: "選択解除" });
      await app.waitFor(async () => (await app.texts("SelectionBar")).includes("0 件を選択中"));
      await app.click({ type: "BookCard", label: /^The Quiet Harbor の詳細/ });
      await app.click({ type: "BookCard", label: /^はやて図書室 1 の詳細/ });
      await app.waitFor(async () => (await app.texts("SelectionBar")).includes("2 件を選択中"));

      await app.click({ type: "AppButton", label: "本棚に追加" });
      await app.waitFor(() => collectionMembersCount(collection) === 3);

      await app.pick("読書状態", "読了");
      await app.click({ type: "AppButton", label: "状態を変更" });
      await app.waitFor(async () => (await cardLabel("The Quiet Harbor"))?.includes("(読了)") && (await cardLabel("はやて図書室 1"))?.includes("(読了)"));

      await app.pick("読書状態", "自動");
      await app.click({ type: "AppButton", label: "状態を変更" });
      await app.waitFor(async () => !(await cardLabel("The Quiet Harbor"))?.includes("(読了)") && !(await cardLabel("はやて図書室 1"))?.includes("(読了)"));

      await app.click({ type: "AppButton", label: "本棚から外す" });
      await app.waitFor(() => collectionMembersCount(collection) === 1);

      // Escape で複数選択モードを終了する
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "SelectionBar" })).length === 0);

      // 絞り込み中 (読了 = 1 巻のみ表示) でも、「全巻を一括操作」はシリーズ全 3 巻を選び、
      // 「すべて選択」は絞り込みに合う 1 巻だけを選ぶことを確かめる
      const seriesCount = FIXTURE_BOOKS.filter((book) => book.series?.name === "風の旅人").length;
      await app.click({ type: "AppButton", label: "シリーズでまとめる" });
      await app.click(filters);
      await app.click({ label: "読了", role: "Button" });
      await app.click({ type: "AppButton", label: "絞り込み (1)" });
      await app.waitFor(async () => (await app.findAll({ type: "BookCard", label: /^シリーズ 風の旅人/ })).length === 1);
      await app.click({ type: "BookCard", label: /^シリーズ 風の旅人/ });
      await app.waitFor(async () => (await app.findAll({ type: "SeriesBar" })).length === 1);
      await app.click({ type: "AppButton", label: "全巻を一括操作" });
      await app.waitFor(async () => (await app.texts("SelectionBar")).includes(`${seriesCount} 件を選択中`));
      await app.click({ type: "AppButton", label: "本棚に追加" });
      await app.waitFor(() => collectionMembersCount(collection) === 1 + seriesCount);
      await app.click({ type: "AppButton", label: "本棚から外す" });
      await app.waitFor(() => collectionMembersCount(collection) === 1);
      await app.click({ type: "AppButton", label: "すべて選択" });
      await app.waitFor(async () => (await app.texts("SelectionBar")).includes("1 件を選択中"));

      // 1 回目の Escape は選択モードだけ閉じ、2 回目の Escape でシリーズを閉じる
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "SelectionBar" })).length === 0);
      assert.equal((await app.findAll({ type: "SeriesBar" })).length, 1);
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "SeriesBar" })).length === 0);
      await app.click({ type: "AppButton", label: "絞り込み (1)" });
      await app.click({ type: "AppButton", label: "条件をすべて解除" });
      await app.click(filters);

      // シリーズ表示で「風の旅人 2」を検索 (1 冊表示) して「すべて選択」した後に検索を消すと
      // 選択が解除されて全巻への誤更新を防げること、また検索を保ったまま読了にしても
      // 一致しない 3 巻は読了にならないことを確かめる
      await app.fill({ id: "Header::search" }, "風の旅人 2");
      await app.waitFor(async () => (await cards()).length === 1 && (await cards())[0] === "シリーズ 風の旅人 (1 冊)");
      await app.click({ type: "AppButton", label: "選択" });
      await app.waitFor(async () => (await app.findAll({ type: "SelectionBar" })).length === 1);
      await app.click({ type: "AppButton", label: "すべて選択" });
      await app.waitFor(async () => (await app.texts("SelectionBar")).includes("1 件を選択中"));
      await app.fill({ id: "Header::search" }, "");
      await app.waitFor(async () => (await app.findAll({ type: "BookCard", label: /^シリーズ 風の旅人 \(3 冊\)/ })).length === 1);
      await app.waitFor(async () => (await app.texts("SelectionBar")).includes("0 件を選択中"));
      assert.equal((await app.find({ type: "AppButton", label: "状態を変更" })).enabled, false);

      await app.fill({ id: "Header::search" }, "風の旅人 2");
      await app.waitFor(async () => (await cards()).length === 1 && (await cards())[0] === "シリーズ 風の旅人 (1 冊)");
      await app.click({ type: "AppButton", label: "すべて選択" });
      await app.waitFor(async () => (await app.texts("SelectionBar")).includes("1 件を選択中"));
      await app.pick("読書状態", "読了");
      await app.click({ type: "AppButton", label: "状態を変更" });
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "SelectionBar" })).length === 0);
      await app.fill({ id: "Header::search" }, "");
      await app.waitFor(async () => (await app.findAll({ type: "BookCard", label: /^シリーズ 風の旅人 \(3 冊\)/ })).length === 1);
      await app.click({ type: "BookCard", label: /^シリーズ 風の旅人 \(3 冊\)/ });
      await app.waitFor(async () => (await app.findAll({ type: "SeriesBar" })).length === 1);
      await app.waitFor(async () => (await cardLabel("風の旅人 2"))?.includes("(読了)"));
      assert.ok(!(await cardLabel("風の旅人 3"))?.includes("(読了)"));
      // 2 巻を自動へ戻して後片付けする
      await app.click({ type: "AppButton", label: "選択" });
      await app.click({ type: "BookCard", label: /^風の旅人 2 の詳細/ });
      await app.pick("読書状態", "自動");
      await app.click({ type: "AppButton", label: "状態を変更" });
      await app.waitFor(async () => !(await cardLabel("風の旅人 2"))?.includes("(読了)"));
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "SelectionBar" })).length === 0);
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "SeriesBar" })).length === 0);

      await app.click({ type: "AppButton", label: "シリーズでまとめる" });
      await waitForCards(FIXTURE_BOOKS.length);
    } finally {
      // テストで作った本棚を削除して元の状態へ戻す
      for (const type of ["SelectionBar", "SeriesBar", "BookDialog"]) {
        if ((await app.findAll({ type })).length) await app.press("Escape").catch(() => {});
      }
      if ((await app.findAll({ type: "BookCard", label: /^シリーズ / })).length > 0) {
        await app.click({ type: "AppButton", label: "シリーズでまとめる" }).catch(() => {});
      }
      await openSettingsTab("データ");
      const manage = { type: "AppSelect", label: "管理する本棚" };
      const hasCollection = Object.values(savedOrganization().collections).some((entry) => entry.value === collection);
      if (hasCollection) {
        await reveal("SettingsDialog", manage);
        await app.pick(manage.label, collection);
        const remove = { type: "AppButton", label: "本棚を削除" };
        await reveal("SettingsDialog", remove);
        await waitForEnabled(remove);
        await app.click(remove);
        const confirm = { type: "AppButton", label: "削除する" };
        await reveal("SettingsDialog", confirm);
        await app.click(confirm);
        await app.waitFor(async () => (await app.findAll(manage)).length === 0);
      }
      await app.press("Escape");
      await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
      await waitForCards(FIXTURE_BOOKS.length);
    }
  });

  test("filters duplicate candidates directly in the list", async () => {
    const original = findEpub("吾輩は猫である");
    assert.ok(original);
    const copyDir = path.join(FIXTURE_LIBRARY, "重複絞り込みの写し");
    mkdirSync(copyDir, { recursive: true });
    cpSync(original, path.join(copyDir, "copy.epub"));
    try {
      await app.click({ type: "AppButton", label: "スキャン" });
      await waitForCards(FIXTURE_BOOKS.length + 1, 30_000);

      await app.click(filters);
      const duplicates = { type: "AppButton", label: "重複候補" };
      await waitForEnabled(duplicates);
      await app.click(duplicates);
      await waitForCards(2);
      assert.deepEqual(await cardTitles(), ["吾輩は猫である", "吾輩は猫である"]);

      await app.click({ type: "AppButton", label: "条件をすべて解除" });
      await waitForCards(FIXTURE_BOOKS.length + 1);
      await app.click(filters);
    } finally {
      rmSync(copyDir, { recursive: true, force: true });
      await app.click({ type: "AppButton", label: "スキャン" });
      await waitForCards(FIXTURE_BOOKS.length, 30_000);
    }
  });
});

describe("more than one library", () => {
  const second = path.join(RUN_DIR, "fixtures", "second-library");
  const secondBooks = ["こころ", "吾輩は猫である"];

  /**
   * 設定を開いて、いちばん下 (ライブラリの一覧の終わりと、場所の欄) までスクロールする。
   * 要素の一覧に出るのは見えている部品だけなので、今のライブラリの「表示中」も、スクロール
   * してから待つ
   */
  async function openSettings() {
    await app.click({ type: "AppButton", label: "設定" });
    await selectSettingsTab("ライブラリ");
    await app.waitFor(async () => (await app.findAll({ label: "ライブラリの名前", role: "TextInput" })).length > 0);
    await app.scroll({ type: "SettingsDialog" }, 2000);
    await app.waitFor(async () => {
      // 場所の欄より下に「先に出す形式」の項があるので、いちばん下では場所の欄が見えない。
      // 見えるまで少しずつ戻す
      const found =
        (await app.findAll({ label: "ライブラリの場所", role: "TextInput" })).length === 1 &&
        (await app.texts("SettingsDialog")).includes("表示中");
      if (!found) await app.scroll({ type: "SettingsDialog" }, -120);
      return found;
    });
  }

  async function closeSettings() {
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
  }

  test("says so when the folder given for a library is not there", async () => {
    await openSettings();
    await app.fill({ label: "ライブラリの場所", role: "TextInput" }, path.join(RUN_DIR, "no-such-folder"));
    await app.click({ type: "AppButton", label: "ライブラリを追加" });
    await app.waitFor(async () => (await app.texts("SettingsDialog")).includes("フォルダが見つかりません"));
    const settings = JSON.parse(readFileSync(path.join(APP_DIR, "settings.json"), "utf8"));
    assert.equal(settings.libraries.length, 1);
    await closeSettings();
  });

  test("adds a second library, scans it, and switches between the two from the header", async () => {
    rmSync(second, { recursive: true, force: true });
    mkdirSync(second, { recursive: true });
    cpSync(path.join(FIXTURE_LIBRARY, "夏目漱石"), path.join(second, "夏目漱石"), { recursive: true });

    await openSettings();
    await app.fill({ label: "ライブラリの場所", role: "TextInput" }, second);
    await app.click({ type: "AppButton", label: "ライブラリを追加" });
    // 足したライブラリに切り替えて走査する
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0, { timeoutMs: 15_000 });
    await waitForValue(async () => (await cardTitles()).sort(), [...secondBooks].sort(), 30_000);
    // 読書状態は本ごとの記録なので、同じ本を置いたライブラリでも同じ
    assert.equal(await cardLabel("こころ"), "こころ の詳細 (読了)");

    // 2 つ目を足すと、ヘッダーで切り替えられる (名前を付けたものはその名前で出る)
    assert.equal((await app.find({ type: "AppSelect", label: "ライブラリ" })).value, "second-library");
    await app.pick("ライブラリ", "小説の棚");
    await waitForCards(FIXTURE_BOOKS.length);
    await app.pick("ライブラリ", "second-library");
    await waitForValue(async () => (await cardTitles()).sort(), [...secondBooks].sort());

    // 設定からも切り替えられる。押したボタンは消えるが、Esc で設定を閉じられる
    await openSettings();
    // openSettings は下までスクロールしてある。切り替えのボタンは一覧の先頭の行にあり、上へ隠れている
    await app.scroll({ type: "SettingsDialog" }, -10_000);
    await app.click({ type: "AppButton", label: "このライブラリに切り替える" });
    // 設定の窓が前にあるうちは、後ろの一覧をスクロールできない。閉じてから数える
    await closeSettings();
    await waitForCards(FIXTURE_BOOKS.length);
    await app.pick("ライブラリ", "second-library");
    await waitForValue(async () => (await cardTitles()).sort(), [...secondBooks].sort());
  });

  test("removes a library from the list and goes back to the one left, leaving its books alone", async () => {
    await openSettings();
    // 表示中の second-library は 2 行目。その行の「登録から外す」
    await app.click({ type: "AppButton", label: "登録から外す" }, 1);
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "登録から外す" })).length === 1);
    // 押したボタンは行ごと消えるが、Esc で設定を閉じられる
    await closeSettings();
    await waitForCards(FIXTURE_BOOKS.length);
    assert.equal((await app.findAll({ type: "AppSelect", label: "ライブラリ" })).length, 0);
    const settings = JSON.parse(readFileSync(path.join(APP_DIR, "settings.json"), "utf8"));
    assert.deepEqual(settings.libraries.map((library) => library.name), ["小説の棚"]);
    assert.ok(existsSync(path.join(second, "夏目漱石")));
    assert.ok(!existsSync(path.join(APP_DIR, "library-lib-2.db")));
  });

  test("shelves zip books (an Aozora Bunko text and a comic with a cover) but not a zip that is no book", async () => {
    const zips = path.join(RUN_DIR, "fixtures", "zip-library");
    rmSync(zips, { recursive: true, force: true });
    createZipLibrary(zips);

    await openSettings();
    await app.fill({ label: "ライブラリの場所", role: "TextInput" }, zips);
    await app.click({ type: "AppButton", label: "ライブラリを追加" });
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0, { timeoutMs: 15_000 });
    // 7 つの zip のうち、本は 3 冊。テキストだけの zip などは並べず、エラーにも数えない
    await waitForValue(async () => (await cardTitles()).sort(), ["zip のコミック", "蜘蛛の糸", "説明が 2 つのコミック"].sort(), 30_000);
    await app.waitFor(async () => (await app.texts()).some((text) => /7 件を確認 \(追加・更新 3 \/ 削除 0 \/ エラー 0\)/.test(text)));
    // 表紙の代わりの表示が出るのは、表紙の無い青空文庫のテキストだけ
    const placeholders = (await app.collectInGrid({ id: "Cover::placeholder" })).map((e) => e.label);
    assert.deepEqual(placeholders, ["蜘蛛の糸"]);

    await openDetails("蜘蛛の糸");
    let texts = await app.texts("BookDialog");
    assert.ok(texts.includes("形式: 青空文庫形式のテキスト"));
    assert.ok(texts.includes("芥川龍之介"));
    await closeDetails();
    await openDetails("zip のコミック");
    texts = await app.texts("BookDialog");
    assert.ok(texts.includes("形式: コミック (CBZ)"));
    assert.ok(texts.includes("疾風三郎"));
    await closeDetails();

    await openDetails("説明が 2 つのコミック");
    texts = await app.texts("BookDialog");
    assert.ok(texts.includes("形式: コミック (CBZ)"));
    await closeDetails();
    assert.ok(!(await cardTitles()).includes("凡例のない作品"));

    // 次のテストのために、登録から外して元のライブラリに戻る
    await openSettings();
    await app.click({ type: "AppButton", label: "登録から外す" }, 1);
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "登録から外す" })).length === 1);
    await closeSettings();
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("shelves a MOBI, KFX, PDF, CBT and kepub that were only put in a folder, without reading them", async () => {
    const unread = path.join(RUN_DIR, "fixtures", "unread-library");
    rmSync(unread, { recursive: true, force: true });
    createUnreadLibrary(unread);

    await openSettings();
    await app.fill({ label: "ライブラリの場所", role: "TextInput" }, unread);
    await app.click({ type: "AppButton", label: "ライブラリを追加" });
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0, { timeoutMs: 15_000 });
    // 6 つのファイルのうち、先頭の印が合う 5 冊が並ぶ。題名はファイルの名前。印の無い script.pdf は並べず、
    // 読めなかった本としてエラーに数える
    const titles = ["置いただけの CBT", "置いただけの KFX", "置いただけの MOBI", "置いただけの PDF", "置いただけの kepub"];
    await waitForValue(async () => (await cardTitles()).sort(), titles.sort(), 30_000);
    await app.waitFor(async () => (await app.texts()).some((text) => /6 件を確認 \(追加・更新 5 \/ 削除 0 \/ エラー 1\)/.test(text)));
    // どの本も表紙が無く、代わりの表紙になる
    const placeholders = (await app.collectInGrid({ id: "Cover::placeholder" })).map((e) => e.label).sort();
    assert.deepEqual(placeholders, titles);

    for (const [title, format] of [
      ["置いただけの MOBI", "形式: MOBI"],
      ["置いただけの KFX", "形式: KFX"],
      ["置いただけの PDF", "形式: PDF"],
      ["置いただけの CBT", "形式: CBT"],
      ["置いただけの kepub", "形式: EPUB"],
    ]) {
      await openDetails(title);
      const texts = await app.texts("BookDialog");
      assert.ok(texts.includes(format), `${title}: ${JSON.stringify(texts)}`);
      // DRM の見分け方は決まっていないので、どの本にも印は付かない
      assert.ok(!texts.some((text) => /DRM/.test(text)), title);
      await closeDetails();
    }

    // 次のテストのために、登録から外して元のライブラリに戻る
    await openSettings();
    await app.click({ type: "AppButton", label: "登録から外す" }, 1);
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "登録から外す" })).length === 1);
    await closeSettings();
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("lists a book in the format that comes first in the settings, and the other formats in the details", async () => {
    const formats = path.join(RUN_DIR, "fixtures", "formats-library");
    rmSync(formats, { recursive: true, force: true });
    createFormatsLibrary(formats);
    const settingsFile = path.join(APP_DIR, "settings.json");

    await openSettings();
    await app.fill({ label: "ライブラリの場所", role: "TextInput" }, formats);
    await app.click({ type: "AppButton", label: "ライブラリを追加" });
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0, { timeoutMs: 15_000 });
    await waitForValue(async () => await cardTitles(), ["二つの形式"], 30_000);

    // 既定の順は EPUB が先。EPUB が一覧に出て、詳細には、ほかの形式が優先の順に並ぶ
    // (MOBI 系は .mobi → .azw → .prc の順、そのあとに PDF)
    const others = (value) => value.filter((text) => /^(EPUB|MOBI|PDF)\s+book\./.test(text)).map((text) => text.replace(/\s+/g, " "));
    // 詳細も、見えている部分しか要素に出ない。ほかの形式が見えるところまで、上から少しずつ下げる
    async function detailTexts() {
      let found = [];
      await app.scroll({ type: "BookDialog" }, -10_000);
      try {
        await app.waitFor(async () => {
          found = await app.texts("BookDialog");
          if (found.includes("ほかの形式") && others(found).length === 3) return true;
          await app.scroll({ type: "BookDialog" }, 100);
          return false;
        });
      } catch (error) {
        throw new Error(`ほかの形式が見えません: ${JSON.stringify(found)}`, { cause: error });
      }
      return found;
    }
    await openDetails("二つの形式");
    assert.ok((await app.texts("BookDialog")).includes("形式: EPUB"));
    let texts = await detailTexts();
    assert.ok(texts.includes("ほかの形式"));
    assert.deepEqual(others(texts), ["MOBI book.mobi", "MOBI book.azw", "PDF book.pdf"]);
    await closeDetails();

    // 設定の一覧は、見えている部分しか要素に出ない。ボタンが一覧の枠に全部入るところまでスクロールして
    // 押す。要素は枠から少しはみ出しただけでも出るが、その真ん中を押すと、枠の外 (窓の後ろの暗い覆い)
    // を押して設定が閉じる。ライブラリの場所が長いと、行が折り返して下がり、はみ出して出る
    async function pressInSettings(label) {
      await app.scroll({ type: "SettingsDialog" }, -10_000);
      await app.waitFor(async () => {
        const view = (await app.elements("SettingsDialog")).find((e) => e.types.includes("ScrollView"));
        const [button] = await app.findAll({ type: "AppButton", label });
        if (view && button && button.y >= view.y && button.y + button.height <= view.y + view.height) return true;
        await app.scroll({ type: "SettingsDialog" }, 150);
        return false;
      });
      await app.click({ type: "AppButton", label });
    }
    async function openFormatSettings() {
      await app.click({ type: "AppButton", label: "設定" });
      await selectSettingsTab("ライブラリ");
      await app.waitFor(async () => (await app.texts("SettingsDialog")).includes("表示中"));
    }
    async function savedSettings() {
      return JSON.parse(readFileSync(settingsFile, "utf8"));
    }

    // MOBI を、EPUB より先にする (4 つ上へ)。設定を閉じたときに、一覧の代表が替わる。ほかの形式は、
    // 項目の順 (MOBI 系が先) のままに並ぶ
    await openFormatSettings();
    // 1 つ動かしたあとは、焦点が動かした項目のボタンにある。続きはキーボードの Enter だけで動かせる
    await pressInSettings("MOBI を上へ");
    await app.waitFor(async () => (await savedSettings()).formatOrder?.indexOf("mobi") === 3);
    for (let i = 2; i >= 0; i -= 1) {
      await app.press("Enter");
      await app.waitFor(async () => (await savedSettings()).formatOrder?.indexOf("mobi") === i);
    }
    assert.equal((await savedSettings()).version, 1);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
    await openDetails("二つの形式");
    await app.waitFor(async () => (await app.texts("BookDialog")).includes("形式: MOBI"));
    texts = await detailTexts();
    assert.deepEqual(others(texts), ["MOBI book.azw", "EPUB book.epub", "PDF book.pdf"]);
    await closeDetails();

    // MOBI の中の拡張子の順も変えられる。.azw を .mobi より先にする
    await openFormatSettings();
    await pressInSettings("MOBI の拡張子の順");
    await pressInSettings(".azw を上へ");
    await app.waitFor(async () => (await savedSettings()).extensionOrder?.mobi?.[0] === "azw");
    // 拡張子の行も、焦点は動かした行にある (先頭に着いたので、使えるのは下へのボタン)。Enter で戻る
    await app.press("Enter");
    await app.waitFor(async () => (await savedSettings()).extensionOrder === undefined);
    await app.click({ type: "AppButton", label: ".azw を上へ" });
    await app.waitFor(async () => (await savedSettings()).extensionOrder?.mobi?.[0] === "azw");
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
    await openDetails("二つの形式");
    await app.waitFor(async () => (await app.texts("BookDialog")).some((text) => /^MOBI\s+book\.mobi$/.test(text)));
    texts = await detailTexts();
    assert.deepEqual(others(texts), ["MOBI book.mobi", "EPUB book.epub", "PDF book.pdf"]);
    await closeDetails();

    // 元に戻す。既定の順に戻せば、設定ファイルから優先の欄も消える。ほかの設定 (ライブラリ) は残る
    await openFormatSettings();
    await pressInSettings("MOBI の拡張子の順");
    await pressInSettings(".mobi を上へ");
    for (let i = 0; i < 4; i += 1) await pressInSettings("MOBI を下へ");
    await app.waitFor(async () => {
      const saved = await savedSettings();
      return saved.formatOrder === undefined && saved.extensionOrder === undefined;
    });
    assert.ok((await savedSettings()).libraries.length >= 2);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
    await openDetails("二つの形式");
    await app.waitFor(async () => (await app.texts("BookDialog")).includes("形式: EPUB"));
    await closeDetails();

    // 次のテストのために、登録から外して元のライブラリに戻る
    await openSettings();
    await app.click({ type: "AppButton", label: "登録から外す" }, 1);
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "登録から外す" })).length === 1);
    await closeSettings();
    await waitForCards(FIXTURE_BOOKS.length);
  });

  test("shows the role of a translator, an illustrator and an editor in the list and the details, in the language of the screen", async () => {
    const creators = path.join(RUN_DIR, "fixtures", "creators-library");
    rmSync(creators, { recursive: true, force: true });
    createCreatorsLibrary(creators);

    await openSettings();
    await app.fill({ label: "ライブラリの場所", role: "TextInput" }, creators);
    await app.click({ type: "AppButton", label: "ライブラリを追加" });
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0, { timeoutMs: 15_000 });
    await waitForValue(async () => (await cardTitles()).sort(), ["夢十夜", "役割なし", "貧しき人々"].sort(), 30_000);

    // 一覧の著者の欄 (EPUB の中の OPF は opf:role と refines、本のフォルダの metadata.opf は opf:role)
    await app.waitFor(async () => (await app.texts()).includes("フョードル・ドストエフスキー, 神西清（訳）, Jane Roe（絵）"));
    const shown = await app.texts();
    assert.ok(shown.includes("夏目漱石, Max Poe（編）"));
    // 著者 (aut) と、役割の無い人には、何も添えない
    assert.ok(shown.includes("山田花子, 山田太郎"));

    // 詳細も同じ
    await openDetails("貧しき人々");
    assert.ok((await app.texts("BookDialog")).includes("フョードル・ドストエフスキー, 神西清（訳）, Jane Roe（絵）"));
    await closeDetails();

    // 検索は名前で探す。役割の言葉では探さない
    await app.fill({ id: "Header::search" }, "神西清");
    await waitForCards(1);
    assert.match((await cards())[0], /^貧しき人々/);
    await app.fill({ id: "Header::search" }, "Max Poe");
    await waitForCards(1);
    assert.match((await cards())[0], /^夢十夜/);
    await app.fill({ id: "Header::search" }, "translator");
    await app.waitFor(async () => (await app.texts()).includes("「translator」に合う本はありません"));
    await app.click({ type: "AppButton", label: "検索を消す" });
    await waitForCards(3);

    // 表示言語を替えると、役割の言葉も替わる
    await openSettings();
    await selectSettingsTab("一般");
    await app.pick("表示言語", "English");
    // 上の選択肢の名前が替わったかで言語が替わったことを待つ
    await app.waitFor(async () => (await app.findAll({ type: "AppSelect", label: "Language" })).length === 1);
    await closeSettings();
    await app.waitFor(async () => (await app.texts()).includes("フョードル・ドストエフスキー, 神西清 (translator), Jane Roe (illustrator)"));
    assert.ok((await app.texts()).includes("夏目漱石, Max Poe (editor)"));
    // カードの名前も英語になる ("Details for …")
    await app.click({ type: "BookCard", label: /^Details for 貧しき人々/ });
    await app.waitFor(async () => (await app.findAll({ type: "BookDialog" })).length === 1);
    assert.ok((await app.texts("BookDialog")).includes("フョードル・ドストエフスキー, 神西清 (translator), Jane Roe (illustrator)"));
    await closeDetails();
    await app.click({ type: "AppButton", label: "Settings" });
    await app.pick("Language", "日本語");
    await app.waitFor(async () => (await app.findAll({ type: "AppSelect", label: "表示言語" })).length === 1);
    await closeSettings();

    // 次のテストのために、登録から外して元のライブラリに戻る
    await openSettings();
    await app.click({ type: "AppButton", label: "登録から外す" }, 1);
    await app.waitFor(async () => (await app.findAll({ type: "AppButton", label: "登録から外す" })).length === 1);
    await closeSettings();
    await waitForCards(FIXTURE_BOOKS.length);
  });
});

describe("language and theme", () => {
  test("switches the language at once, and back", async () => {
    await openSettingsTab("一般");
    await app.pick("表示言語", "English");
    // タブの名前も替わる。「表示中」の行は「ライブラリ」の区分にある
    await selectSettingsTab("Library");
    await app.waitFor(async () => (await app.textsInDialog("SettingsDialog")).includes("Showing"));
    await app.find({ type: "AppButton", label: "Scan" });
    const stats = await app.waitFor(async () => (await textsMatching(/ books? · /))[0]);
    assert.equal(stats, `${FIXTURE_BOOKS.length} books · ${FIXTURE_AUTHOR_COUNT} authors · 1 series`);

    await selectSettingsTab("General");
    await app.pick("Language", "日本語");
    await selectSettingsTab("ライブラリ");
    await app.waitFor(async () => (await app.textsInDialog("SettingsDialog")).includes("表示中"));
    await app.find({ type: "AppButton", label: "スキャン" });
    const preferences = JSON.parse(readFileSync(path.join(APP_DIR, "preferences.json"), "utf8"));
    assert.equal(preferences.language, "ja");
  });

  test("keeps the theme chosen in the settings", async () => {
    await selectSettingsTab("一般");
    await app.pick("テーマ", "ダーク");
    const file = path.join(APP_DIR, "preferences.json");
    await app.waitFor(() => JSON.parse(readFileSync(file, "utf8")).theme === "dark");
    await app.pick("テーマ", "システムの設定に従う");
    await app.waitFor(() => JSON.parse(readFileSync(file, "utf8")).theme === "auto");
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
  });
});

describe("settings sections", () => {
  /** 区分ごとに、その区分にだけある部品 (区分を開くまで要素の一覧に無い) */
  const SECTIONS = [
    ["一般", { type: "AppSelect", label: "表示言語" }],
    ["ライブラリ", { label: "ライブラリの場所", role: "TextInput" }],
    ["同期", { type: "AppButton", label: "同期フォルダを選ぶ" }],
    ["データ", { type: "AppButton", label: "CSV に書き出す" }],
    ["情報", { type: "AppButton", label: "ライセンス" }],
  ];

  /** 選んでいるタブの名前 (読み上げに伝わる `accessible-item-selected`) */
  async function selectedTabs() {
    return (await app.findAll({ type: "TabItem" })).filter((tab) => tab.selected).map((tab) => tab.label);
  }

  async function waitForTab(name) {
    await waitForValue(selectedTabs, [name]);
    const item = SECTIONS.find(([label]) => label === name)[1];
    await app.waitFor(async () => (await app.findAll(item)).length === 1);
  }

  test("opens on the first section and moves between the sections with the arrow keys alone", async () => {
    await app.click({ type: "AppButton", label: "設定" });
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 1);
    // 開いたときのフォーカスはタブ列。タブは 5 つで、選んでいるのは「一般」
    assert.deepEqual((await app.findAll({ type: "TabItem" })).map((tab) => tab.label), SECTIONS.map(([name]) => name));
    await waitForTab("一般");
    for (const [name] of SECTIONS.slice(1)) {
      await app.press("ArrowRight");
      await waitForTab(name);
    }
    // 端では動かない
    await app.press("ArrowRight");
    await waitForTab("情報");
    await app.press("Home");
    await waitForTab("一般");
    await app.press("ArrowLeft");
    await waitForTab("一般");
    await app.press("End");
    await waitForTab("情報");
    await app.press("ArrowLeft");
    await waitForTab("データ");
    // 区分を替えても、ほかの区分の部品は残らない
    assert.equal((await app.findAll(SECTIONS[4][1])).length, 0);
  });

  test("reaches the buttons of a section with Tab, and returns to the tabs when a window on top closes", async () => {
    // 前のテストから、設定は「データ」を開いたまま。Tab で書き出し 2 つの先の重複の候補に届く
    await app.press("Tab");
    await app.press("Tab");
    await app.press("Tab");
    await app.press("Enter");
    await app.waitFor(async () => (await app.findAll({ type: "DuplicatesDialog" })).length === 1);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "DuplicatesDialog" })).length === 0);
    // フォーカスはタブ列に戻っているので、そのまま ← → で替えられる
    await app.press("ArrowRight");
    await waitForTab("情報");
    await app.press("Tab");
    await app.press("Tab");
    await app.press("Enter");
    await app.waitFor(async () => (await app.findAll({ type: "LicensesDialog" })).length === 1);
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "LicensesDialog" })).length === 0);
    assert.equal((await app.findAll({ type: "SettingsDialog" })).length, 1);
    await app.press("ArrowLeft");
    await waitForTab("データ");
  });

  test("starts on the first section again each time the settings open", async () => {
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
    await app.click({ type: "AppButton", label: "設定" });
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 1);
    await waitForTab("一般");
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);
  });

  test("shows the build version in About and copies the report line", async () => {
    const manifest = readFileSync(new URL("../Cargo.toml", import.meta.url), "utf8");
    const label = `Hayate Library ${manifest.match(/^version = "([^"]+)"$/m)[1]}`;
    await openSettingsTab("情報");
    await app.waitFor(async () => (await app.texts("SettingsDialog")).includes(label));
    const copy = { type: "AppButton", label: "報告用にコピー" };
    await app.waitFor(async () => (await app.find(copy)).enabled);
    await app.click(copy);
    await app.waitFor(async () => (await app.texts("SettingsDialog")).includes("コピーしました"));
    await app.press("Escape");
    await app.waitFor(async () => (await app.findAll({ type: "SettingsDialog" })).length === 0);

    // OS のクリップボードから、別の入力欄に貼り付ける。
    const search = { label: "検索", role: "TextInput" };
    await app.click(search);
    // Slint の control は macOS では Command に当たる。
    const modifier = { control: true };
    try {
      await app.press("v", modifier);
      const clipboard = (await app.find(search)).value;
      const [name, os, arch] = clipboard.split(" / ");
      const expectedArch = process.env.HAYATE_TARGET?.startsWith("i686-")
        ? "x86"
        : ({ x64: "x86_64", ia32: "x86", arm64: "aarch64" }[process.arch] ?? process.arch);
      const osPatterns = { win32: /^Windows(?: [\d.]+)?$/, darwin: /^macOS(?: [\d.]+)?$/, linux: /^Linux(?: \([^\r\n]+\))?$/ };
      assert.equal(clipboard.split(" / ").length, 3);
      assert.equal(name, label);
      assert.match(os, osPatterns[process.platform]);
      assert.equal(arch, expectedArch);
    } finally {
      await app.press("a", modifier);
      await app.press("Backspace");
    }
  });
});

describe("overall", () => {
  test("takes a screenshot", async () => {
    const png = await app.screenshot();
    assert.equal(png.subarray(1, 4).toString("ascii"), "PNG");
    mkdirSync(path.join(RUN_DIR, "screenshots"), { recursive: true });
    writeFileSync(path.join(RUN_DIR, "screenshots", "e2e-library.png"), png);
  });

  test("did not panic", () => {
    const log = readFileSync(path.join(RUN_DIR, "app.log"), "utf8");
    assert.ok(!log.includes("panicked"), log);
  });
});

describe("window size", () => {
  // 開き直すと、閉じたときの大きさで開く。画面の preferred の大きさ (app-window.slint の
  // 1200x820) とは違う大きさで確かめる。同じ大きさでは、前回の大きさを使わなくても通ってしまう
  // (Slint が preferred の大きさで置き換えて、前回の大きさで開かなかったのに気付けなかった)
  test("opens at the size it was closed at", async () => {
    await stopApp();
    writeFileSync(
      path.join(APP_DIR, "window-state.json"),
      JSON.stringify({ width: 1000, height: 700, maximized: false }),
      { mode: 0o600 },
    );
    await startApp({ keepData: true });
    app = await connectApp();
    // 物理ピクセル。Slint の拡大率 (CI の macOS は SLINT_SCALE_FACTOR=0.75) を掛けた大きさになる
    const { size, scaleFactor, isMaximized } = await app.windowProperties();
    const shown = JSON.stringify({ size, scaleFactor, isMaximized });
    assert.ok(!isMaximized, shown);
    assert.ok(Math.abs(size.width - 1000 * scaleFactor) <= 2, shown);
    assert.ok(Math.abs(size.height - 700 * scaleFactor) <= 2, shown);
  });
});

describe("starting in the list view", () => {
  // 一覧の見せ方は、ウィンドウを出した後で画面に映す。そのとき 1 行の枚数 (リストは 1 枚) を
  // 数え直さないと、Rust は前の見せ方の枚数で行を作り、リストなのに数冊おきにしか並ばなかった
  test("lists every book, one to a row, after the app was closed in the list view", async () => {
    await stopApp();
    await startApp({ fixture: true });
    await stopApp();
    writeFileSync(path.join(APP_DIR, "preferences.json"), JSON.stringify({ language: "ja", view: "list", sort: "title:asc", groupSeries: false }), { mode: 0o600 });
    await startApp({ keepData: true });
    app = await connectApp();
    await waitForCards(FIXTURE_BOOKS.length);
    const cardsInView = await app.findAll({ type: "BookCard" });
    assert.ok(cardsInView.length > 0);
    assert.equal(new Set(cardsInView.map((card) => card.x)).size, 1, "リストは、どの行も 1 枚で、左がそろう");
    assert.equal(new Set(cardsInView.map((card) => card.y)).size, cardsInView.length);
  });
});
