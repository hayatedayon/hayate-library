// 検査と SBOM の道具 (betterleaks・actionlint・zizmor・shellcheck・cyclonedx-cli・cargo-cyclonedx) を
// 探す・版を確かめる・無いときに入手のしかたを案内する。道具の版と SHA-256 は tools.json。
// CI は同じ版を scripts/tools/install.js で入れる (手元と CI で版がずれないように)。
//
// 道具は npm の依存にしない (このリポジトリの依存を増やさない)。探す場所は、環境変数
// HAYATE_TOOLS_DIR、このリポジトリの .tools/bin/ (install.js の既定。Git には入れない)、PATH の順。
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
export const MANIFEST = JSON.parse(readFileSync(path.join(ROOT, "scripts/tools/tools.json"), "utf8"));

const EXE = process.platform === "win32" ? ".exe" : "";

/** install.js の既定の置き場所 */
export const DEFAULT_TOOLS_DIR = path.join(ROOT, ".tools", "bin");

/** 実行ファイルの名前。cyclonedx-cli は cyclonedx、cargo-cyclonedx は cargo のサブコマンド */
const BINARY = { cyclonedx: "cyclonedx", "cargo-cyclonedx": "cargo-cyclonedx" };

/** `<binary> --version` の出力に含まれるべき版 (cargo-cyclonedx は `cargo-cyclonedx cyclonedx --version`) */
function versionArgs(name) {
  return name === "cargo-cyclonedx" ? ["cyclonedx", "--version"] : ["--version"];
}

/** 道具の実行ファイルのパス。見つからなければ null (版は確かめない) */
export function findTool(name) {
  const binary = (BINARY[name] ?? name) + EXE;
  const dirs = [process.env.HAYATE_TOOLS_DIR, DEFAULT_TOOLS_DIR].filter(Boolean);
  for (const dir of dirs) {
    const candidate = path.join(dir, binary);
    if (existsSync(candidate)) return candidate;
  }
  // PATH は spawn に探させる。--version が動けば見つかったことにする
  const probe = spawnSync(binary, versionArgs(name), { encoding: "utf8", env: toolEnv() });
  return probe.error ? null : binary;
}

/** 道具を動かすときの環境。cyclonedx-cli (.NET) は、ICU が無い Linux でも動くよう不変のカルチャにする */
export function toolEnv() {
  return { ...process.env, DOTNET_SYSTEM_GLOBALIZATION_INVARIANT: "1" };
}

/** 見つけた道具が、tools.json の版か。違う版は黙って使わず、知らせて止める */
export function installedVersion(name, executable) {
  const run = spawnSync(executable, versionArgs(name), { encoding: "utf8", env: toolEnv() });
  return run.error ? "" : `${run.stdout}${run.stderr}`;
}

/** 入手のしかたの案内 (道具が無い・版が違うとき) */
export function guidance(name) {
  const tool = MANIFEST[name];
  const lines = [];
  const key = `${process.platform}-${process.arch}`;
  const asset = tool.assets[key];
  lines.push("  node scripts/tools/install.js " + name);
  lines.push("    (公式のリリースの実行ファイルを取り、SHA-256 を照合してから .tools/bin/ に置く)");
  if (asset) {
    lines.push(
      "  手で入れるなら:",
      `    https://github.com/${tool.repo}/releases/download/${tool.tag}/${asset.name}`,
      `    SHA-256: ${asset.sha256}`,
      "    照合してから、実行ファイルを PATH の通る場所か HAYATE_TOOLS_DIR に置く",
    );
  } else {
    lines.push(`  このプラットフォーム (${key}) の実行ファイルは tools.json に無い。https://github.com/${tool.repo}/releases/tag/${tool.tag} から取る`);
  }
  return lines.join("\n");
}

/**
 * 道具を用意して、実行ファイルのパスを返す。無い・版が違うときは、案内を出して止まる。
 * optional なら、案内を出して null を返す (呼ぶ側が飛ばす。`npm run check` が、道具の無い環境で
 * 落ちないように)。
 */
export function requireTool(name, { optional = false } = {}) {
  const tool = MANIFEST[name];
  const executable = findTool(name);
  let problem = "";
  if (!executable) {
    problem = `${name} ${tool.version} が見つかりません。`;
  } else if (!installedVersion(name, executable).includes(tool.version)) {
    problem = `${name} の版が ${tool.version} ではありません (${executable})。`;
  }
  if (!problem) return executable;
  const message = `${problem} 次のどちらかで用意してください:\n${guidance(name)}`;
  if (optional) {
    console.log(`${name}: 飛ばします。${message}`);
    return null;
  }
  console.error(message);
  process.exit(2);
}

/** 道具を動かす。出力はそのまま流し、終了コードを返す */
export function run(executable, args, options = {}) {
  const result = spawnSync(executable, args, { stdio: "inherit", env: toolEnv(), cwd: ROOT, ...options });
  if (result.error) {
    console.error(`${executable} を動かせませんでした: ${result.error.message}`);
    return 2;
  }
  return result.status ?? 2;
}
