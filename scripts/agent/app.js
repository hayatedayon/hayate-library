#!/usr/bin/env node
// ==================================================
// 開発版のアプリを起動して、外から操作する (エージェント向けの動作確認)
// ==================================================
//
// 使い方は AGENTS.md の「動作確認」を参照。`node scripts/agent/app.js help` でも出る。
//
// - 開発版を `--features dev-tools` で作り、SLINT_MCP_PORT を渡して起動する。アプリの中で
//   Slint の MCP サーバーが動き、mcp.js がそれにつないで、画面の要素の一覧・クリック・
//   キー入力・スクリーンショットを中継する。画面も Rust 側も本物なので、単体テストでは
//   分からない配線の誤りが見える
// - データは .agent-run/ の下に分ける。アプリには開発版だけが読む HAYATE_DEV_DATA_DIR
//   (lib.rs の local_data_dir) を渡す。利用者の設定・キャッシュ・読書位置には触らない。
//   単一インスタンスの確認もデータフォルダごとなので、利用者が開いている Hayate Library とは
//   別に起動できる
// - Hyprland では、ウィンドウを見えない special workspace に移す。利用者の作業中に
//   フォーカスを奪わないため。見たいときは `show` で呼び出せる。ほかの環境では見える所に出る
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { chmodSync, closeSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import net from "node:net";
import path from "node:path";
import { parseArgs } from "node:util";

import { createLibraryFixture, writeReadingState } from "./fixtures.js";
import { Session } from "./mcp.js";

export const ROOT = path.resolve(import.meta.dirname, "..", "..");
/**
 * 動作確認のデータの置き場所。既定は .agent-run/。`HAYATE_AGENT_RUN_DIR` で別の場所にできる
 * (起動のたびにデータとフォルダのライブラリを消すので、ほかの作業のデータを残したいとき)
 */
export const RUN_DIR = process.env.HAYATE_AGENT_RUN_DIR
  ? path.resolve(process.env.HAYATE_AGENT_RUN_DIR)
  : path.join(ROOT, ".agent-run");
export const DATA_HOME = path.join(RUN_DIR, "data");
export const FIXTURE_LIBRARY = path.join(RUN_DIR, "fixtures", "library");
/**
 * 偽のファイルマネージャ (詳細の「フォルダを開く」)。開発版は、実際のファイルマネージャを
 * 起動せず、これに開く本のパスを渡す。渡されたパスを `FAKE_FILE_MANAGER_LOG` に 1 行ずつ足すだけ。
 * 起動のたびに作り直す (Windows の開発版は使わない)
 */
export const FAKE_FILE_MANAGER_LOG = path.join(RUN_DIR, "fake-file-manager", "launched.txt");
/** 書誌の書き出しの保存先 (開発版は、保存のダイアログを出さずここに書く。src/ui/export.rs) */
export const EXPORT_DIR = path.join(RUN_DIR, "exports");
const FAKE_FILE_MANAGER = path.join(RUN_DIR, "fake-file-manager", "file-manager");
const STATE_FILE = path.join(RUN_DIR, "state.json");
const LOG_FILE = path.join(RUN_DIR, "app.log");
const SCREENSHOT_DIR = path.join(RUN_DIR, "screenshots");

/** データフォルダの名前 (lib.rs の IDENTIFIER) */
const APP_ID = "com.hayatedayon.hayatelibrary";
const HIDDEN_WORKSPACE = "hayate-agent";
/** 初回はビルドに数分かかる */
const DEFAULT_START_TIMEOUT_MS = 15 * 60_000;
const IS_WINDOWS = process.platform === "win32";
/**
 * ビルドするターゲット (i686-pc-windows-msvc など)。空なら、動いている OS の既定。CI が
 * 64 ビットの Windows で 32 ビットの版も確かめるため
 */
const TARGET = process.env.HAYATE_TARGET ?? "";
const PROCESS_NAME = "hayate-library";
const EXECUTABLE = path.join(ROOT, "target", TARGET, "debug", IS_WINDOWS ? "hayate-library.exe" : "hayate-library");

// --------------------------------------------------
// 起動と停止
// --------------------------------------------------

/**
 * アプリをビルドして起動し、ウィンドウが開くまで待つ
 * @param {{
 *   fixture?: boolean,   // 動作確認用のライブラリを作り、登録済みの状態で起動する
 *   firstRun?: boolean,  // ライブラリは作るが登録せず、初回起動の状態で起動する
 *   keepData?: boolean,  // 前回のデータ (設定・キャッシュ) を消さずに使う
 *   show?: boolean,      // ウィンドウを隠さない
 *   windowSize?: { width: number, height: number },  // ウィンドウの大きさ (論理ピクセル)
 *   env?: Record<string, string>,  // アプリに足す環境変数
 *   timeoutMs?: number,
 *   onProgress?: (line: string) => void,
 * }} [options]
 */
export async function startApp(options = {}) {
  const { fixture = false, firstRun = false, keepData = false, show = false } = options;
  const windowSize = options.windowSize ?? { width: 1200, height: 820 };
  const running = readState();
  if (running && isAlive(running.pid)) {
    throw new Error(`既に起動しています (pid ${running.pid})。止めるには: node scripts/agent/app.js stop`);
  }
  const others = await waitForOtherInstancesToGo();
  if (others.length > 0) {
    // 止めてよいのは、データフォルダで絞れる Linux だけ。Windows と macOS は名前だけで見ていて、
    // 利用者が自分の Hayate Library (別のデータフォルダ) を開いているだけのこともあるので、
    // 残った pid を標準エラーに残して起動を続ける (本当にぶつかるなら、アプリの単一インスタンスの検査で分かる)
    if (process.platform === "linux") {
      throw new Error(
        `${PROCESS_NAME} が既に動いています (pid ${others.join(", ")})。単一インスタンスなので、先に閉じてください`,
      );
    }
    console.error(`other-instances-remaining ${JSON.stringify({ remaining: others })}`);
  }
  mkdirSync(RUN_DIR, { recursive: true });
  build(options);

  if (!keepData) rmSync(DATA_HOME, { recursive: true, force: true });
  mkdirSync(DATA_HOME, { recursive: true });
  if (fixture || firstRun) {
    rmSync(FIXTURE_LIBRARY, { recursive: true, force: true });
    const books = createLibraryFixture(FIXTURE_LIBRARY);
    writeReadingState(DATA_HOME, books);
    if (!firstRun) writeLibrarySettings(FIXTURE_LIBRARY);
  }
  if (!keepData) {
    writeWindowState(windowSize);
    writePreferences();
  }

  if (!IS_WINDOWS) {
    mkdirSync(path.dirname(FAKE_FILE_MANAGER), { recursive: true });
    rmSync(FAKE_FILE_MANAGER_LOG, { force: true });
    writeFileSync(FAKE_FILE_MANAGER, `#!/bin/sh\necho "$@" >> '${FAKE_FILE_MANAGER_LOG}'\n`);
    chmodSync(FAKE_FILE_MANAGER, 0o755);
  }

  mkdirSync(EXPORT_DIR, { recursive: true });

  const port = await freePort();
  const log = openSync(LOG_FILE, "w");
  const child = spawn(EXECUTABLE, [], {
    cwd: ROOT,
    // Linux では自分のプロセスグループを持たせ、止めるときにまとめて止める
    detached: !IS_WINDOWS,
    windowsHide: true,
    stdio: ["ignore", log, log],
    env: {
      ...process.env,
      // 開発版のアプリだけが読む (lib.rs の local_data_dir)
      HAYATE_DEV_DATA_DIR: DATA_HOME,
      SLINT_MCP_PORT: String(port),
      // デスクトップの文字の大きさには合わせない (src/ui/text_scale.rs)。どの環境でも同じ
      // 大きさで動かし、スクリーンショットもにじませない
      HAYATE_TEXT_SCALE: "1",
      // 本物のファイルマネージャを起動しない (src/opener.rs の reveal_in_file_manager)
      ...(IS_WINDOWS ? {} : { HAYATE_REVEAL_COMMAND: FAKE_FILE_MANAGER }),
      HAYATE_EXPORT_DIR: EXPORT_DIR,
      ...options.env,
    },
  });
  child.unref();
  closeSync(log);
  writeState({ pid: child.pid, port, startedAt: new Date().toISOString(), fixture: fixture || firstRun });

  await waitUntilReady(child.pid, port, {
    show,
    windowSize,
    timeoutMs: options.timeoutMs ?? DEFAULT_START_TIMEOUT_MS,
  });
  return readState();
}

/**
 * 前のアプリが消えるのを、最大 `timeoutMs` 待つ。残っているものの pid を返す (空なら無い)。
 * `stopApp` は終了コードで生死を見るので、終わったと判定した後も、プロセスの一覧に少し残ることがある。
 * そのまま起動すると、単一インスタンスの検査 (src/ui/single_instance.rs) で新しい方が落ちる。
 * 待った分は標準エラーに残す。待つ上限は `stopApp` が終了を待つ時間と同じ 5 秒
 */
async function waitForOtherInstancesToGo(timeoutMs = 5_000) {
  const started = Date.now();
  let others = otherInstances();
  const first = others;
  while (others.length > 0 && Date.now() - started < timeoutMs) {
    await sleep(100);
    others = otherInstances();
  }
  if (first.length > 0) {
    console.error(
      `other-instances-wait ${JSON.stringify({ first, remaining: others, waitedMs: Date.now() - started })}`,
    );
  }
  return others;
}

/**
 * このスクリプトが起動していない、アプリと同じ名前のプロセス。ここへ来るのは、このスクリプトの
 * アプリが動いていないとき (`startApp` が先に断る) なので、見つかったものはすべて別のもの。
 * Linux では、終わって回収待ちのもの (ゾンビ) と、別のデータフォルダで動いているもの (利用者が開いている
 * Hayate Library。単一インスタンスはデータフォルダごとなので、ぶつからない) は数えない。
 * Windows と macOS は名前だけで見るので、別のデータフォルダのものも含む。そのため `startApp` は、
 * 待っても残ったときに止まるのを Linux だけにしている
 */
function otherInstances() {
  return processIdsByName().filter((pid) => {
    if (process.platform !== "linux") return true;
    const state = processState(pid);
    if (state === null || state === "Z" || state === "X") return false;
    const env = processEnvironment(pid);
    return env === null || env.includes(`HAYATE_DEV_DATA_DIR=${DATA_HOME}`);
  });
}

function processIdsByName() {
  if (IS_WINDOWS) {
    let out;
    try {
      out = execFileSync("tasklist", ["/FI", `IMAGENAME eq ${PROCESS_NAME}.exe`, "/FO", "CSV", "/NH"], {
        encoding: "utf8",
      });
    } catch {
      return [];
    }
    // 合うものが無いと、システムの言語で書かれたお知らせを 1 行だけ出す
    return [...out.matchAll(/^"[^"]*","(\d+)"/gm)].map((m) => Number(m[1]));
  }
  try {
    return execFileSync("pgrep", ["-x", PROCESS_NAME], { encoding: "utf8" }).split("\n").filter(Boolean).map(Number);
  } catch {
    return []; // pgrep は何も見つからないと 1 で終わる
  }
}

/** /proc/<pid>/stat の状態の 1 文字。読めなければ (もう無ければ) null */
function processState(pid) {
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
    // 2 つ目のフィールド (コマンド名) は空白やかっこを含むことがあるので、最後の ")" から数える
    return stat.slice(stat.lastIndexOf(")") + 2)[0];
  } catch {
    return null;
  }
}

/** /proc/<pid>/environ の「名前=値」の並び。読めなければ null */
function processEnvironment(pid) {
  try {
    return readFileSync(`/proc/${pid}/environ`, "latin1").split("\0");
  } catch {
    return null;
  }
}

/** 開発版を dev-tools (MCP) 付きでビルドする */
function build({ onProgress }) {
  onProgress?.("cargo build --features dev-tools");
  const args = ["build", "--features", "dev-tools", ...(TARGET ? ["--target", TARGET] : [])];
  const result = spawnSync("cargo", args, {
    cwd: ROOT,
    stdio: ["ignore", "pipe", "pipe"],
    encoding: "utf8",
    env: { ...process.env, CARGO_TERM_COLOR: "never" },
  });
  if (result.status !== 0) {
    throw new Error(`ビルドできませんでした:\n${(result.stderr || "").split("\n").slice(-40).join("\n")}`);
  }
}

/** 起動したアプリを止める。止めるものが無ければ false */
export async function stopApp() {
  const state = readState();
  if (!state) return false;
  if (IS_WINDOWS) {
    try {
      execFileSync("taskkill", ["/PID", String(state.pid), "/T", "/F"], { stdio: "ignore" });
    } catch {
      // もう終わっている
    }
  } else {
    signalGroup(state.pid, "SIGTERM");
  }
  const deadline = Date.now() + 5_000;
  while (isAlive(state.pid) && Date.now() < deadline) await sleep(100);
  if (!IS_WINDOWS && isGroupAlive(state.pid)) signalGroup(state.pid, "SIGKILL");
  rmSync(STATE_FILE, { force: true });
  return true;
}

/** 起動中のアプリにつなぐ */
export async function connectApp() {
  const state = readState();
  if (!state || !isAlive(state.pid)) {
    throw new Error("アプリが起動していません。起動するには: node scripts/agent/app.js start --fixture");
  }
  return new Session(state.port).connect();
}

async function waitUntilReady(pid, port, { show, windowSize, timeoutMs }) {
  const deadline = Date.now() + timeoutMs;
  let placed = false;
  for (;;) {
    if (!isAlive(pid)) {
      rmSync(STATE_FILE, { force: true });
      throw new Error(`アプリが終了しました。ログ (${path.relative(ROOT, LOG_FILE)}) の末尾:\n${tail(LOG_FILE, 30)}`);
    }
    if (!placed) placed = placeWindow(pid, { hide: !show, size: windowSize });
    if (placed) {
      const session = await new Session(port).connect().catch(() => null);
      if (session) return;
    }
    if (Date.now() > deadline) {
      throw new Error(`${timeoutMs / 1000} 秒以内に起動しませんでした。ログの末尾:\n${tail(LOG_FILE, 30)}`);
    }
    await sleep(100);
  }
}

// --------------------------------------------------
// ウィンドウ (Hyprland)
// --------------------------------------------------

/**
 * Hyprland なら、アプリのウィンドウを見えない special workspace に移し、浮かせて決めた大きさに
 * する (タイル表示では、ウィンドウの大きさは画面で決まる)。ウィンドウがまだ出ていなければ false、
 * 済んだかする必要が無ければ true。
 *
 * 見えないウィンドウには描画の合図が届かず、描き直しが止まる。先に render_unfocused を
 * 付けて描画を続けさせ、それができたときだけ隠す
 */
function placeWindow(pid, { hide, size }) {
  if (!process.env.HYPRLAND_INSTANCE_SIGNATURE) return true;
  let clients;
  try {
    clients = JSON.parse(execFileSync("hyprctl", ["clients", "-j"], { encoding: "utf8" }));
  } catch {
    return true;
  }
  const client = clients.find((c) => c.pid === pid);
  if (!client) return false;
  const window = `pid:${client.pid}`;
  // Lua 設定の Hyprland (0.55 以降) と、それより前の書き方の両方を試す
  const floated =
    hyprDispatch(`hl.dsp.window.float({ action = "enable", window = "${window}" })`) ||
    hyprDispatch(`setfloating ${window}`);
  const resized =
    floated &&
    (hyprDispatch(`hl.dsp.window.resize({ x = ${size.width}, y = ${size.height}, window = "${window}" })`) ||
      hyprDispatch(`resizewindowpixel exact ${size.width} ${size.height},${window}`));
  if (!resized) console.warn("ウィンドウの大きさを変えられませんでした。そのまま続けます");
  if (!hide) return true;
  const workspace = `special:${HIDDEN_WORKSPACE}`;
  const keepsRendering =
    hyprDispatch(`hl.dsp.window.set_prop({ window = "${window}", prop = "render_unfocused", value = "1" })`) ||
    hyprDispatch(`setprop ${window} render_unfocused 1`);
  if (!keepsRendering) {
    console.warn("隠すと描画が止まるため、ウィンドウは隠さずに続けます");
    return true;
  }
  const moved =
    hyprDispatch(`hl.dsp.window.move({ workspace = "${workspace}", follow = false, window = "${window}" })`) ||
    hyprDispatch(`movetoworkspacesilent ${workspace},${window}`);
  if (!moved) console.warn("ウィンドウを隠せませんでした。そのまま続けます");
  return true;
}

/** 隠したウィンドウを出す・もう一度隠す (Hyprland のみ) */
export function toggleWindow() {
  if (!process.env.HYPRLAND_INSTANCE_SIGNATURE) return false;
  return (
    hyprDispatch(`hl.dsp.workspace.toggle_special("${HIDDEN_WORKSPACE}")`) ||
    hyprDispatch(`togglespecialworkspace ${HIDDEN_WORKSPACE}`)
  );
}

function hyprDispatch(argument) {
  try {
    return execFileSync("hyprctl", ["dispatch", argument], { encoding: "utf8" }).trim() === "ok";
  } catch {
    return false;
  }
}

/** X11 で、ウィンドウに WM_DELETE_WINDOW を送る (タイトルバーの閉じるボタンが送るもの)。 */
const X11_CLOSE = `
import ctypes, struct, sys
title = sys.argv[1].encode()
x = ctypes.CDLL("libX11.so.6")
c_ulong, c_void_p, c_int, c_uint = ctypes.c_ulong, ctypes.c_void_p, ctypes.c_int, ctypes.c_uint
x.XOpenDisplay.restype = c_void_p
x.XOpenDisplay.argtypes = [ctypes.c_char_p]
x.XDefaultRootWindow.restype = c_ulong
x.XDefaultRootWindow.argtypes = [c_void_p]
x.XInternAtom.restype = c_ulong
x.XInternAtom.argtypes = [c_void_p, ctypes.c_char_p, c_int]
x.XFetchName.argtypes = [c_void_p, c_ulong, ctypes.POINTER(ctypes.c_char_p)]
x.XQueryTree.argtypes = [c_void_p, c_ulong, ctypes.POINTER(c_ulong), ctypes.POINTER(c_ulong),
                         ctypes.POINTER(ctypes.POINTER(c_ulong)), ctypes.POINTER(c_uint)]
x.XSendEvent.argtypes = [c_void_p, c_ulong, c_int, ctypes.c_long, c_void_p]
d = x.XOpenDisplay(None)
if not d:
    sys.exit(2)
delete = x.XInternAtom(d, b"WM_DELETE_WINDOW", 0)
protocols = x.XInternAtom(d, b"WM_PROTOCOLS", 0)
sent = 0
def walk(w):
    global sent
    name = ctypes.c_char_p()
    if x.XFetchName(d, w, ctypes.byref(name)) and name.value and title in name.value:
        ev = ctypes.create_string_buffer(192)
        struct.pack_into("=i", ev, 0, 33)  # ClientMessage
        struct.pack_into("=QQi", ev, 32, w, protocols, 32)
        struct.pack_into("=qq", ev, 56, delete, 0)
        x.XSendEvent(d, w, 0, 0, ev)
        sent += 1
    root, parent, kids, n = c_ulong(), c_ulong(), ctypes.POINTER(c_ulong)(), c_uint()
    if x.XQueryTree(d, w, ctypes.byref(root), ctypes.byref(parent), ctypes.byref(kids), ctypes.byref(n)):
        for i in range(n.value):
            walk(kids[i])
walk(x.XDefaultRootWindow(d))
x.XFlush.argtypes = [c_void_p]
x.XSync.argtypes = [c_void_p, c_int]
x.XSync(d, 0)
sys.exit(0 if sent else 1)
`;

/**
 * ウィンドウを、タイトルバーの閉じるボタンと同じように閉じる。`stopApp` はプロセスを止めるだけで
 * 閉じる要求を経ないので、閉じるときに働く処理 (窓の大きさの保存など) は、これで閉じて
 * 確かめる。要求を送れたら true。X11 (Xvfb を含む) では python3 から libX11 に WM_DELETE_WINDOW を
 * 送る。Windows は CloseMainWindow、Hyprland は closewindow (この 2 つは動かして確かめていない)。
 */
export function closeWindow() {
  try {
    if (IS_WINDOWS) {
      const script = "(Get-Process -Name hayate-library | ForEach-Object { $_.CloseMainWindow() }) -contains $true";
      return execFileSync("powershell", ["-NoProfile", "-Command", script], { encoding: "utf8" }).trim() === "True";
    }
    if (process.env.HYPRLAND_INSTANCE_SIGNATURE) {
      const pid = readState()?.pid;
      const clients = JSON.parse(execFileSync("hyprctl", ["clients", "-j"], { encoding: "utf8" }));
      const client = clients.find((c) => c.pid === pid);
      // Hyprland のウィンドウでなければ (仮想ディスプレイの上で動かしているなら) X11 で閉じる
      if (client) return hyprDispatch(`hl.dsp.window.close({ window = "pid:${client.pid}" })`) || hyprDispatch(`closewindow pid:${client.pid}`);
    }
    execFileSync("python3", ["-c", X11_CLOSE, "Hayate Library"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

/** アプリが終わるまで待つ。終わったら true */
export async function waitUntilExited(timeoutMs = 10_000) {
  const state = readState();
  if (!state) return true;
  const deadline = Date.now() + timeoutMs;
  while (isAlive(state.pid) && Date.now() < deadline) await sleep(20);
  return !isAlive(state.pid);
}

// --------------------------------------------------
// 小道具
// --------------------------------------------------

function readState() {
  try {
    return JSON.parse(readFileSync(STATE_FILE, "utf8"));
  } catch {
    return null;
  }
}

function writeState(state) {
  mkdirSync(RUN_DIR, { recursive: true });
  writeFileSync(STATE_FILE, JSON.stringify(state, null, 2));
}

/** 最初のライブラリ (lib-1) として登録済みの設定を書く。形式は src/settings/mod.rs */
function writeLibrarySettings(libraryPath) {
  const dir = path.join(DATA_HOME, APP_ID);
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const settings = {
    libraries: [{ id: "lib-1", path: libraryPath }],
    currentLibraryId: "lib-1",
  };
  writeFileSync(path.join(dir, "settings.json"), JSON.stringify(settings, null, 2));
}

/**
 * 次の起動で開くウィンドウの大きさを書く。形式は src/ui/window_state.rs。
 * 大きさを決められるデスクトップではこれが効き、Hyprland では placeWindow が合わせる
 */
function writeWindowState({ width, height }) {
  const dir = path.join(DATA_HOME, APP_ID);
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  writeFileSync(path.join(dir, "window-state.json"), JSON.stringify({ width, height, maximized: false }));
}

/**
 * 表示言語を日本語に決めておく。既定の「システムの設定に従う」のままだと、英語の環境 (CI の
 * ランナーなど) では画面が英語になり、部品を日本語の名前で探す e2e と操作の例が合わない。
 * Windows のシステムの言語は環境変数 (LANG) では変えられないので、設定のファイルで決める
 */
function writePreferences() {
  const dir = path.join(DATA_HOME, APP_ID);
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  writeFileSync(path.join(dir, "preferences.json"), JSON.stringify({
      language: process.env.HAYATE_SHOT_LANG === "en" ? "en" : "ja",
      // HAYATE_SHOT_THEME=dark で暗いテーマにする (紹介ページの暗い画面を撮る)。無ければ既定 (auto)
      ...(process.env.HAYATE_SHOT_THEME === "dark" || process.env.HAYATE_SHOT_THEME === "light" ? { theme: process.env.HAYATE_SHOT_THEME } : {}),
    }));
}

function isAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function isGroupAlive(pgid) {
  try {
    process.kill(-pgid, 0);
    return true;
  } catch {
    return false;
  }
}

function signalGroup(pgid, signal) {
  try {
    process.kill(-pgid, signal);
  } catch {
    // もう終わっている
  }
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

// eslint-disable-next-line no-control-regex -- 端末の色の指定を消すため
const ANSI_ESCAPE = /\u001b\[[\d;?]*[A-Za-z]/g;

/** ログの末尾 */
function tail(file, lines) {
  let text;
  try {
    text = readFileSync(file, "utf8");
  } catch {
    return "(ログがありません)";
  }
  return text
    .replace(ANSI_ESCAPE, "")
    .split(/\r|\n/)
    .map((line) => line.trimEnd())
    .filter(Boolean)
    .slice(-lines)
    .join("\n");
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

// --------------------------------------------------
// コマンドライン
// --------------------------------------------------

const HELP = `使い方: node scripts/agent/app.js <コマンド> [引数]

起動と停止
  start [--fixture | --first-run] [--keep-data] [--show]
                         ビルドして起動し、ウィンドウが開くまで待つ
                         --fixture   動作確認用のライブラリ (11 冊) を登録済みの状態で起動
                         --first-run 同じライブラリを作るが登録せず、初回起動の画面から始める
                         --keep-data 前回の設定・キャッシュを消さない
                         --show      ウィンドウを隠さない (Hyprland 以外では常に見える)
  restart [--show]       止めてから、データを残したまま起動し直す (ui/ や Rust を変えた後)
  stop                   止める (プロセスを止めるだけ。閉じる要求は経ない)
  close                  ウィンドウを閉じるボタンと同じように閉じる (終了時の保存を確かめる)。X11 だけ
  status                 起動しているか、MCP のポートとデータの場所
  show                   隠したウィンドウを出す / もう一度隠す (Hyprland)

画面の確認と操作 (起動中のアプリに対して)
  outline                押せる部品と、その読み上げ用の名前・位置を一覧にする
  texts                  見えている文字を、並んでいる順にすべて出す
  click <名前> [--type <種類>] [--nth <n>]
                         読み上げ用の名前 (ボタンの文字・カードの「〇〇 の詳細」など) で探して押す。
                         --type で部品の種類 (AppButton・BookCard・Chip など) を絞る
  fill <名前> <文字>     入力欄 (読み上げ用の名前か、検索欄なら "search") の文字を置き換える
  pick <選択欄> <項目>   選択欄を開いて項目を選ぶ (選択欄は読み上げ用の名前。例: pick 表示 リスト)
  press <キー> [--ctrl] [--shift] [--alt] [--meta]
                         キーを押す (Escape・Enter・ArrowDown・Backspace・Home・End・/ など)
  screenshot [ファイル]  PNG で撮る (既定は .agent-run/screenshots/)。出力したパスを表示する
  logs [--lines <行数>]  アプリの出力 (eprintln! など) の末尾

MCP のサーバーには、ほかの MCP クライアントからもつなげる (status の port、パスは /mcp)。
`;

async function main(argv) {
  const [command, ...rest] = argv;
  const { values, positionals } = parseArgs({
    args: rest,
    allowPositionals: true,
    options: {
      fixture: { type: "boolean" },
      "first-run": { type: "boolean" },
      "keep-data": { type: "boolean" },
      show: { type: "boolean" },
      shift: { type: "boolean" },
      ctrl: { type: "boolean" },
      alt: { type: "boolean" },
      meta: { type: "boolean" },
      type: { type: "string" },
      nth: { type: "string" },
      lines: { type: "string" },
    },
  });

  switch (command) {
    case "start":
    case "restart": {
      if (command === "restart") await stopApp();
      const state = await startApp({
        fixture: values.fixture,
        firstRun: values["first-run"],
        keepData: command === "restart" || values["keep-data"],
        show: values.show,
        onProgress: (line) => console.error(`…${line}`),
      });
      console.log(`起動しました (pid ${state.pid}、MCP http://127.0.0.1:${state.port}/mcp)`);
      if (values.fixture || values["first-run"]) console.log(`ライブラリ: ${FIXTURE_LIBRARY}`);
      return;
    }
    case "close":
      console.log(closeWindow() ? "閉じる要求を送りました" : "ウィンドウを閉じられませんでした");
      return;
    case "stop":
      console.log((await stopApp()) ? "止めました" : "起動していません");
      return;
    case "status": {
      const state = readState();
      if (!state || !isAlive(state.pid)) {
        console.log("起動していません");
        return;
      }
      console.log(
        JSON.stringify(
          { ...state, dataHome: DATA_HOME, log: LOG_FILE, fixtureLibrary: state.fixture ? FIXTURE_LIBRARY : null },
          null,
          2,
        ),
      );
      return;
    }
    case "show":
      if (!toggleWindow()) console.log("Hyprland 以外では、ウィンドウは最初から見えています");
      return;
    case "logs":
      console.log(tail(LOG_FILE, Number(values.lines ?? 50)));
      return;
    case undefined:
    case "help":
    case "--help":
      console.log(HELP);
      return;
  }

  const session = await connectApp();
  switch (command) {
    case "outline":
      console.log(await session.outline());
      break;
    case "texts":
      console.log((await session.texts()).join("\n"));
      break;
    case "click": {
      const query = { label: required(positionals[0], "名前"), ...(values.type ? { type: values.type } : {}) };
      const element = await session.click(query, Number(values.nth ?? 0));
      console.log(`押しました: ${element.types[0]} "${element.label}"`);
      break;
    }
    case "fill": {
      const name = required(positionals[0], "名前");
      const query = name === "search" ? { id: "Header::search" } : { label: name };
      await session.fill(query, positionals[1] ?? "");
      console.log("入れました");
      break;
    }
    case "pick":
      await session.pick(required(positionals[0], "選択欄"), required(positionals[1], "項目"));
      console.log("選びました");
      break;
    case "press":
      await session.press(required(positionals[0], "キー"), {
        control: values.ctrl,
        shift: values.shift,
        alt: values.alt,
        meta: values.meta,
      });
      console.log("押しました");
      break;
    case "screenshot": {
      const file = path.resolve(
        positionals[0] ?? path.join(SCREENSHOT_DIR, `${new Date().toISOString().replace(/[:.]/g, "-")}.png`),
      );
      mkdirSync(path.dirname(file), { recursive: true });
      writeFileSync(file, await session.screenshot());
      console.log(file);
      break;
    }
    default:
      throw new Error(`知らないコマンドです: ${command}\n\n${HELP}`);
  }
}

function required(value, name) {
  if (value === undefined) throw new Error(`${name}を渡してください`);
  return value;
}

if (import.meta.main ?? path.resolve(process.argv[1] ?? "") === import.meta.filename) {
  main(process.argv.slice(2)).catch((err) => {
    console.error(err.message);
    process.exitCode = 1;
  });
}

