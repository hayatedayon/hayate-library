#!/usr/bin/env node
// 依存を、手元で 1 回のコマンドで更新する。月に 1 度の更新の道具で、Dependabot の
// プルリクエストを取り込めない月や、まだ公開していなくて Dependabot が今の依存を見られない間に使う。
//
//   npm run deps:update                 cargo update → THIRD_PARTY_LICENSES.txt → npm run check
//   npm run deps:update -- --no-check   最後の `npm run check` を飛ばす (先に確かめたいとき)
//
// やること:
// 1. `cargo update` (Cargo.lock のみ。Cargo.toml の範囲の中で最新にする。npm の依存は無い)
// 2. `npm run licenses` (THIRD_PARTY_LICENSES.txt の作り直し)
// 3. `npm run check`
// 4. 参考の表示 (失敗しても止まらず、確かめられなかったものは確かめられなかったと書く)
//    - 範囲の外にある新しい版 (`cargo update --dry-run` の `available`)。Slint は Cargo.toml で
//      `=` に固定してあり (winit を直接触るため)、Dependabot に任せていないので、ここで必ず見る
//    - `cargo deny check` (脆弱性・ライセンス・取得元)
//
// メジャー更新と Slint の更新は自動では行わない。進め方は CONTRIBUTING.md (依存の更新)。
// 新しい依存は使わず、Node の標準と、すでにある cargo・cargo-deny だけで動く。
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const IS_WINDOWS = process.platform === "win32";

/** コマンドを動かし、出力はそのまま見せる。`capture` なら出力を返す。失敗しても投げず、状態を返す */
function run(command, args, { capture = false } = {}) {
  const result = spawnSync(command, args, {
    cwd: ROOT,
    encoding: "utf8",
    stdio: capture ? ["ignore", "pipe", "pipe"] : "inherit",
    // Windows の npm は npm.cmd で、shell を通さないと起動できない
    shell: IS_WINDOWS,
  });
  return {
    ok: result.status === 0,
    missing: result.error?.code === "ENOENT",
    out: `${result.stdout ?? ""}${result.stderr ?? ""}`,
  };
}

function step(title) {
  console.log(`\n==> ${title}`);
}

/** 必ず通らなければならない段。失敗したら、そこで終わる */
function must(title, command, args) {
  step(title);
  if (!run(command, args).ok) {
    console.error(`\n失敗: ${title}。ここで止めます (変更は残っています。\`git status\` と \`git diff\` で確かめてください)。`);
    process.exit(1);
  }
}

/** `cargo update --dry-run --verbose` の出力から、範囲の外にある新しい版を取り出す */
export function parseAvailable(output, direct = new Set()) {
  return output
    .split("\n")
    .map((line) => /^\s*Unchanged (\S+) v(\S+) \(available: (.+)\)/.exec(line))
    .filter(Boolean)
    .map(([, name, version, available]) => ({ name, version, available, direct: direct.has(name) }));
}

/** Cargo.toml が直接頼るクレートの名前 */
function directCrates() {
  const result = run("cargo", ["metadata", "--no-deps", "--format-version", "1"], { capture: true });
  if (!result.ok) return new Set();
  const metadata = JSON.parse(result.out.slice(result.out.indexOf("{")));
  return new Set(metadata.packages.flatMap((pkg) => pkg.dependencies.map((dep) => dep.name)));
}

function reportOutdated() {
  step("範囲の外にある新しい版 (自動では上げません)");
  console.log("(* は Cargo.toml が直接頼るもの。`requires Rust` は rust-version を上げると入る)");
  const cargo = run("cargo", ["update", "--dry-run", "--verbose"], { capture: true });
  if (!cargo.ok) {
    console.log("確かめられませんでした:", cargo.out.trim().split("\n").at(-1));
    return;
  }
  const items = parseAvailable(cargo.out, directCrates());
  console.log(
    items.length === 0
      ? "なし"
      : items.map((item) => `${item.direct ? "*" : " "} ${item.name} ${item.version} (available: ${item.available})`).join("\n"),
  );
  const slint = items.filter((item) => item.name === "slint" || item.name === "slint-build");
  if (slint.length > 0) {
    console.log(
      "\nSlint に新しい版があります。Cargo.toml で `=` に固定してあり、Dependabot にも任せていません (.github/dependabot.yml の ignore)。",
    );
    console.log("上げる前に CHANGELOG の移行の手引きを読み、winit を触る箇所 (src/ui/window_state.rs・src/ui/mod.rs) と画面を確かめます。");
  } else {
    console.log("\nSlint に新しい版の表示はありません (`=` の固定でも、新しい版があれば上に出ます)。");
  }
  console.log("(プレリリースは出ない。`cargo search <クレート>` や `cargo info <クレート>` で見る)");
}

function reportSecurity() {
  step("脆弱性とライセンス");
  const deny = run("cargo", ["deny", "check"], { capture: true });
  if (deny.missing || /no such command|not found/i.test(deny.out)) {
    console.log("-- cargo deny: 入っていないので確かめられませんでした (`cargo install cargo-deny --locked`)");
    return null;
  }
  console.log(`-- cargo deny check: ${deny.ok ? "通りました" : `失敗\n${deny.out.trim()}`}`);
  return deny.ok;
}

function main() {
  const skipCheck = process.argv.includes("--no-check");

  must("cargo update (Cargo.lock)", "cargo", ["update"]);
  must("THIRD_PARTY_LICENSES.txt を作り直す", "npm", ["run", "licenses"]);
  if (skipCheck) {
    step("npm run check は飛ばしました (--no-check)");
  } else {
    must("npm run check", "npm", ["run", "check"]);
  }

  step("変えたファイル");
  run("git", ["diff", "--stat", "--", "Cargo.toml", "Cargo.lock", "THIRD_PARTY_LICENSES.txt"]);

  reportOutdated();
  const denyOk = reportSecurity();

  console.log("\n完了。差分を見て、1 つのコミットにしてください (CONTRIBUTING.md の「依存の更新」)。");
  console.log("上に出たメジャー更新と Slint の更新は、1 つずつ別のコミットで進めます。");
  if (denyOk === false) process.exitCode = 1;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
