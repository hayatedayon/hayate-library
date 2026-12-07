// 起動・調べ直しと RSS の測定で、同じ本棚と隔離した設定を使う。
import { spawn } from "node:child_process";
import { once } from "node:events";
import { accessSync, closeSync, constants, mkdirSync, mkdtempSync, openSync, statSync, writeFileSync } from "node:fs";
import net from "node:net";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { Session } from "../agent/mcp.js";

export function measurementArgs(name, timings = false) {
  const [binary, books, workDir, mode, ...extra] = process.argv.slice(2);
  if (process.platform !== "linux" || !workDir || (mode && (!timings || mode !== "--smoke")) || extra.length) {
    console.error(`Usage (Linux): node ${name} <binary> <library-dir> <work-dir>${timings ? " [--smoke]" : ""}`);
    process.exit(2);
  }
  const bin = resolve(binary);
  const library = resolve(books);
  accessSync(bin, constants.X_OK);
  if (!statSync(library).isDirectory()) throw new Error(`Not a library directory: ${library}`);
  mkdirSync(workDir, { recursive: true });
  const root = mkdtempSync(join(resolve(workDir), "library-"));
  console.error(root);
  return { bin, library, root, repetitions: mode === "--smoke" ? 1 : 5 };
}

const newPort = async () => {
  const server = net.createServer().listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  server.close();
  await once(server, "close");
  return port;
};
export const until = async (fn, timeout, pause = 10) => {
  const deadline = performance.now() + timeout;
  while (performance.now() < deadline) {
    const value = await fn();
    if (value) return value;
    await delay(pause);
  }
  throw new Error("Timeout: " + fn);
};
export const log = (kind, values) => console.log(JSON.stringify({ kind, ...values }));
export const cards = (session) => session.findAll({ type: "BookCard" });
export const toast = async (session) => (await session.texts()).find((text) => text.startsWith("Done: checked"));

export function libraryApp({ bin, library, root }) {
  const env = { ...process.env, HAYATE_TEXT_SCALE: "1" };
  for (const [key, name] of Object.entries({
    XDG_DATA_HOME: "data",
    XDG_CONFIG_HOME: "config",
    XDG_CACHE_HOME: "cache",
    XDG_STATE_HOME: "state",
    XDG_RUNTIME_DIR: "runtime",
    HAYATE_AGENT_RUN_DIR: "agent",
    HAYATE_DEV_DATA_DIR: "dev",
  })) {
    env[key] = join(root, name);
    mkdirSync(env[key], { mode: 0o700 });
  }
  const data = join(env.XDG_DATA_HOME, "com.hayatedayon.hayatelibrary");
  mkdirSync(data, { mode: 0o700 });
  const save = (name, content) =>
    writeFileSync(join(data, name + ".json"), JSON.stringify(content), { flag: "wx" });
  save("settings", { libraries: [{ id: "lib-1", path: library }], currentLibraryId: "lib-1" });
  save("preferences", { language: "en", groupSeries: false });
  save("window-state", { width: 1200, height: 820, maximized: false });

  let child;
  let exited;
  async function launch() {
    const port = await newPort();
    const fd = openSync(join(root, "app.log"), "a");
    const start = performance.now();
    try {
      child = spawn(bin, [], { env: { ...env, SLINT_MCP_PORT: String(port) }, stdio: ["ignore", fd, fd] });
      exited = once(child, "exit");
      const session = await until(() => {
        if (child.exitCode !== null || child.signalCode !== null) {
          throw new Error(`Library exited: ${child.exitCode ?? child.signalCode}`);
        }
        return new Session(port).connect().catch(() => false);
      }, 30_000, 20);
      await until(async () => (await cards(session)).length > 0, 60_000);
      return { s: session, ms: performance.now() - start, pid: child.pid };
    } finally {
      closeSync(fd);
    }
  }
  async function stop() {
    if (!child) return;
    child.kill("SIGTERM");
    await exited.catch(() => {});
    child = null;
    await delay(300);
  }
  async function register() {
    const { s } = await launch();
    const registered = await until(() => toast(s), 180_000, 50);
    if (!registered.startsWith("Done: checked 20000 (added or updated 20000 / removed 0 / errors 0)")) {
      throw new Error(registered);
    }
    log("registered", { registered });
    await delay(3000);
    await stop();
  }
  return { launch, stop, register };
}
