// Linux で登録済みの 2 万冊の一覧を 40 往復し、常駐メモリを測る。
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { cards, libraryApp, log, measurementArgs } from "./library-app.mjs";

const args = measurementArgs("measure-library-rss.mjs");
const { launch, stop, register } = libraryApp(args);
const mem = (pid) => {
  const input = readFileSync("/proc/" + pid + "/status", "utf8");
  return Object.fromEntries([...input.matchAll(/^(VmRSS|VmHWM|RssAnon|RssFile|RssShmem):\s+(\d+)/gm)].map((m) => [m[1], +m[2]]));
};
try {
  await register();
  const { s, pid } = await launch();
  await delay(3000);
  const position = await s.find({ type: "BookGrid" });
  const header = await s.find({ type: "AppButton", label: "Scan" });
  const scroll = (dy) => s.tool("dispatch_pointer_scroll", {
    windowHandle: s.window,
    position: { x: header.x + header.width / 2, y: header.y + header.height / 2 },
    deltaX: 0, deltaY: -dy,
  });
  const edges = async () => (await cards(s)).filter((c) => c.y >= position.y && c.y < position.y + position.height).map((c) => c.label);
  const hasBook = async (title) => (await edges()).some((label) => label === "Details for " + title);
  const top = "Book01550";
  const bottom = "Series30 Vol50";
  if (!(await hasBook(top))) throw new Error("Top not visible at startup");
  log("before-initial-fill", mem(pid));
  for (let step = 1; step <= 500; step++) {
    await scroll(1e8);
    await delay(45);
    if (step % 25 === 0) log("initial-fill", { step, cards: (await edges()).slice(-1), ...mem(pid) });
    if (await hasBook(bottom)) {
      log("first-bottom", { step, bottom, ...mem(pid) });
      break;
    }
    if (step === 500) throw new Error("Last title not reached: " + JSON.stringify(await edges()));
  }
  await delay(1500);
  const samples = [];
  const traverse = async (dy, goal) => {
    for (let step = 1; step <= 300; step++) {
      await scroll(dy);
      await delay(15);
      if (step % 6 === 0 && await hasBook(goal)) return step;
    }
    throw new Error("Did not reach endpoint: " + goal + " from " + JSON.stringify(await edges()));
  };
  await traverse(-20_000, top);
  const poll = setInterval(() => samples.push(mem(pid)), 30);
  try {
    for (let round = 1; round <= 40; round++) {
      const down = await traverse(20_000, bottom);
      const up = await traverse(-20_000, top);
      log("roundtrip", { round, down, up, ...mem(pid) });
    }
  } finally {
    clearInterval(poll);
    writeFileSync(join(args.root, "rss-samples.json"), JSON.stringify(samples), { flag: "wx" });
  }
  const values = samples.map(({ VmRSS }) => VmRSS);
  log("rss-range", { minKiB: Math.min(...values), maxKiB: Math.max(...values) });
} finally {
  await stop();
}
