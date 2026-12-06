// Linux で 2 万冊の登録後に起動と調べ直しの時間を測る。
import { setTimeout as delay } from "node:timers/promises";
import { libraryApp, log, measurementArgs, toast, until } from "./library-app.mjs";

const args = measurementArgs("measure-library.mjs", true);
const { launch, stop, register } = libraryApp(args);
const startup = [];
const rescan = [];
try {
  await register();
  let s;
  for (let i = 0; i <= args.repetitions; i++) {
    const attempt = await launch();
    s = attempt.s;
    if (i > 0) startup.push(attempt.ms);
    log("startup", { i, ms: attempt.ms });
    await delay(1500);
    if (i < args.repetitions) await stop();
  }
  for (let i = 0; i <= args.repetitions; i++) {
    const button = await s.find({ type: "AppButton", label: "Scan" });
    const start = performance.now();
    await s.tool("click_element", { elementHandle: button.handle, action: "SingleClick", button: "Left" });
    const checked = await until(() => toast(s), 20_000, 2);
    const ms = performance.now() - start;
    if (!checked.startsWith("Done: checked 20000 (added or updated 0 / removed 0 / errors 0)")) throw new Error(checked);
    if (i > 0) rescan.push(ms);
    log("rescan", { i, ms, checked });
    await until(async () => !(await toast(s)), 10_000, 75);
  }
  for (const [kind, samples] of Object.entries({ startup, rescan })) {
    samples.sort((a, b) => a - b);
    log(`${kind}-median`, { ms: samples[Math.floor(samples.length / 2)] });
  }
} finally {
  await stop();
}
