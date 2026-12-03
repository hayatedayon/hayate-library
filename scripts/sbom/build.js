#!/usr/bin/env node
// リリースの各プラットフォームの SBOM (部品表。CycloneDX 1.6 の JSON) を作る。
//
//   npm run sbom                                  すべてのプラットフォームを sbom/ に作る
//   npm run sbom -- --platform linux-x64          1 つだけ (release.yml の build ジョブはこれ)
//   npm run sbom -- --out /出力先                  出力先を変える (既定は sbom/。Git には入れない)
//
// Hayate Reader と同じ作り (Reader は Rust・npm・フォントを cyclonedx-cli の merge で 1 つにまとめる)。
// ここは Rust とフォントなので、cargo-cyclonedx の出力と同梱のフォントを merge で 1 つにまとめる:
//   Rust: cargo-cyclonedx (Cargo.toml、そのプラットフォームの target)。cargo に依存の
//      解決を聞くので、配る実行ファイルに入る依存 (通常の依存。ビルドスクリプトの依存と
//      dev-dependencies は入れない) だけが、そのプラットフォームの分だけ入り、ライセンスがつく
//   同梱のフォント (scripts/sbom/fonts.js): Cargo に載らない。版と SHA-256 は scripts/fonts/dokusho-ud.json。
//      npm の依存は無い (アイコンは自作)
// 主の部品はアプリ (名前・版・ライセンス)。cargo-cyclonedx の「ルートの部品」は 1 つのアプリに置き換える。
//
// 作ったものは、cyclonedx validate にかけ、独立に求めた依存の集合と突き合わせ、開発用の依存・
// ほかの OS だけの依存が入っていないことを確かめる。THIRD_PARTY_LICENSES.txt との食い違いは
// 知らせるだけ (止めない)。名前は <アプリ>-<版>-<platform>.cdx.json (release.yml の matrix の name)。
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { requireTool, ROOT, toolEnv } from "../tools/tools.js";
import { bundledFontComponents } from "./fonts.js";

const PACKAGE = JSON.parse(readFileSync(path.join(ROOT, "package.json"), "utf8"));
const APP_NAME = PACKAGE.name;
const VERSION = PACKAGE.version;
const MANIFEST = "Cargo.toml";
const SPEC_VERSION = "1.6";

/** release.yml の build ジョブの matrix と揃える (下で突き合わせる) */
const PLATFORMS = [
  { name: "linux-x64", target: "x86_64-unknown-linux-gnu", os: "linux" },
  { name: "windows-x64", target: "x86_64-pc-windows-msvc", os: "windows" },
  { name: "windows-x86", target: "i686-pc-windows-msvc", os: "windows" },
  { name: "macos-arm64", target: "aarch64-apple-darwin", os: "macos" },
  { name: "macos-x64", target: "x86_64-apple-darwin", os: "macos" },
];

/** ほかの OS だけのクレート。その OS の SBOM に入っていたら、解決が間違っている */
const OS_ONLY_CRATES = {
  windows: /^(windows([-_].*)?|winapi.*|webview2-com.*|winreg|embed-resource)$/,
  linux: /^(wayland-.*|x11.*|smithay-.*|xkeysym|xkbcommon-dl|zbus.*|gtk.*|gdk.*)$/,
  macos: /^(objc2.*|cocoa.*|core-foundation.*|core-graphics.*|dispatch2?)$/,
};

function parseArguments(argv) {
  const options = { out: path.join(ROOT, "sbom"), platforms: [] };
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--out") options.out = path.resolve(argv[++i] ?? "");
    else if (argv[i] === "--platform") options.platforms.push(argv[++i]);
    else fail(`知らない引数です: ${argv[i]}`);
  }
  if (options.platforms.length === 0) options.platforms = PLATFORMS.map((platform) => platform.name);
  return options;
}

function fail(message) {
  console.error(message);
  process.exit(1);
}

function exec(command, args, options = {}) {
  const result = spawnSync(command, args, {
    encoding: "utf8",
    env: toolEnv(),
    cwd: ROOT,
    maxBuffer: 1 << 30,
    ...options,
  });
  if (result.error || result.status !== 0) {
    fail(`${command} ${args.join(" ")} が失敗しました:\n${result.error?.message ?? ""}${result.stderr ?? ""}${result.stdout ?? ""}`);
  }
  return result.stdout;
}

const readJson = (file) => JSON.parse(readFileSync(file, "utf8"));

/** release.yml の matrix (target と name) が PLATFORMS と同じか */
function checkReleaseMatrix() {
  const text = readFileSync(path.join(ROOT, ".github/workflows/release.yml"), "utf8");
  const found = [...text.matchAll(/target: (\S+)\r?\n\s+name: (\S+)/g)].map((m) => `${m[2]} ${m[1]}`).sort();
  const mine = PLATFORMS.map((platform) => `${platform.name} ${platform.target}`).sort();
  if (found.join("\n") !== mine.join("\n")) {
    fail(`scripts/sbom/build.js の PLATFORMS が release.yml の matrix と違います:\n  release.yml: ${found.join(", ")}\n  PLATFORMS:   ${mine.join(", ")}`);
  }
}

/** Rust: cargo-cyclonedx。出力はマニフェストの隣に書かれるので、名前を決めて、読んだら消す */
function rustSbom(work, platform, cargoCyclonedx) {
  const stem = `.sbom-${process.pid}-${platform.target}`;
  const produced = path.join(ROOT, path.dirname(MANIFEST), `${stem}.json`);
  if (existsSync(produced)) fail(`${produced} がすでにあります。消してから動かしてください`);
  try {
    exec(cargoCyclonedx, [
      "cyclonedx", "--manifest-path", MANIFEST, "--format", "json", "--spec-version", SPEC_VERSION,
      "--target", platform.target, "--no-build-deps", "--override-filename", stem,
    ]);
    const output = path.join(work, `rust-${platform.name}.json`);
    cpSync(produced, output);
    return output;
  } finally {
    rmSync(produced, { force: true });
  }
}

/** 同梱のフォントだけの SBOM (merge の入力にする) */
function fontsSbom(work) {
  const output = path.join(work, "fonts.json");
  writeFileSync(
    output,
    JSON.stringify({
      bomFormat: "CycloneDX",
      specVersion: SPEC_VERSION,
      version: 1,
      metadata: { component: { type: "application", name: "bundled-fonts", version: VERSION, "bom-ref": "bundled-fonts" } },
      components: bundledFontComponents(),
      dependencies: [],
    }),
  );
  return output;
}

/** 主の部品 (アプリ)。名前・版・ライセンスは package.json から */
function appComponent(platform) {
  const repository = PACKAGE.repository.url.replace(/^git\+/, "").replace(/\.git$/, "");
  return {
    type: "application",
    "bom-ref": `pkg:github/${repository.replace("https://github.com/", "")}@${VERSION}`,
    name: APP_NAME,
    version: VERSION,
    description: PACKAGE.description,
    licenses: [{ license: { id: PACKAGE.license } }],
    purl: `pkg:github/${repository.replace("https://github.com/", "")}@${VERSION}`,
    externalReferences: [
      { type: "website", url: repository },
      { type: "vcs", url: repository },
    ],
    properties: [
      { name: "hayate:platform", value: platform.name },
      { name: "hayate:rust-target", value: platform.target },
    ],
  };
}

/** merge の結果を整える: ルートの部品を主のアプリに置き換え、手元のパスを消す */
function normalize(bom, platform, built, roots, fontRefs = []) {
  const app = appComponent(platform);
  // ビルドしないクレートと、ルートの部品を外す
  const keep = (component) =>
    !roots.has(component["bom-ref"]) && (!component.purl?.startsWith("pkg:cargo/") || built.has(`${component.name} ${component.version}`));
  bom.components = bom.components.filter(keep);
  const present = new Set(bom.components.map((component) => component["bom-ref"]));
  const dependsOn = new Set(fontRefs);
  const dependencies = [];
  for (const dependency of bom.dependencies ?? []) {
    const targets = (dependency.dependsOn ?? []).filter((ref) => present.has(ref));
    if (roots.has(dependency.ref)) for (const ref of targets) dependsOn.add(ref);
    else if (present.has(dependency.ref)) dependencies.push({ ...dependency, dependsOn: targets });
  }
  dependencies.unshift({ ref: app["bom-ref"], dependsOn: [...dependsOn].sort() });
  bom.dependencies = dependencies;
  bom.metadata.component = app;
  if (process.env.SOURCE_DATE_EPOCH) {
    bom.metadata.timestamp = new Date(Number(process.env.SOURCE_DATE_EPOCH) * 1000).toISOString();
  }
  return bom;
}

/**
 * そのプラットフォーム向けに実際にビルドする通常の依存 ("名前 版" の集まり)。cargo tree の出力。
 * ビルドスクリプトの依存・dev-dependencies・ほかの OS だけの依存は入らない。cargo-cyclonedx (と
 * cargo metadata) は、ほかのターゲットのための宣言で有効になった任意の依存まで並べることがある
 * (Slint の winit のバックエンドが iOS 向けにだけ入れる Skia など) ので、SBOM の部品は、
 * この集合に入るものだけにする (THIRD_PARTY_LICENSES.txt の作り方 scripts/licenses/generate.js と同じ)
 */
function builtPackages(platform) {
  const tree = exec("cargo", [
    "tree", "--locked", "--edges", "normal", "--target", platform.target,
    "--prefix", "none", "--format", "{p}", "--manifest-path", MANIFEST,
  ]);
  const built = new Set();
  for (const line of tree.split("\n")) {
    const match = /^(\S+) v(\S+)/.exec(line);
    if (match) built.add(`${match[1]} ${match[2]}`);
  }
  return built;
}

const COMPONENT_KEY = (component) => `${component.name}@${component.version}`;

/** 作った SBOM の中身を確かめる。問題の一覧を返す */
function verify(bom, platform, built) {
  const problems = [];
  const notes = [];
  const crates = bom.components.filter((component) => component.purl?.startsWith("pkg:cargo/"));
  const fonts = bom.components.filter((component) => component["bom-ref"].startsWith("bundled-font:"));
  if (crates.length + fonts.length !== bom.components.length) problems.push("Rust のクレートでもフォントでもない部品があります");
  if (fonts.length === 0) problems.push("同梱のフォントが SBOM にありません");

  // 依存の集合が、cargo tree で求めた (cargo-cyclonedx とは別の道の) ものと同じか
  const expected = [...built].filter((key) => !key.startsWith(`${APP_NAME} `)).map((key) => key.replace(" ", "@")).sort();
  const actual = crates.map(COMPONENT_KEY).sort();
  // cargo tree は、プロシージャルマクロ (ビルドする機械の上で動く) の依存も、そのターゲットの依存として
  // 並べる。cargo-cyclonedx はそれを入れない (ターゲットの実行ファイルには入らない) ので、cargo tree にだけ
  // あるものは、問題にせず知らせるだけにする (中身は、`cargo tree -i <名前>` でプロシージャルマクロ
  // 経由だけなことを確かめられる)
  notes.push(...expected.filter((key) => !actual.includes(key)));
  for (const key of actual.filter((key) => !expected.includes(key))) problems.push(`SBOM にあって cargo tree に無い (開発用・ビルド用・ほかの OS の依存か): ${key}`);

  // ほかの OS だけのクレート
  for (const [os, pattern] of Object.entries(OS_ONLY_CRATES)) {
    if (os === platform.os) continue;
    for (const crate of crates) if (pattern.test(crate.name)) problems.push(`${platform.name} の SBOM に ${os} 用のクレートがあります: ${crate.name}`);
  }

  // 開発用: Cargo.toml の [dev-dependencies] の名前
  const cargoToml = readFileSync(path.join(ROOT, MANIFEST), "utf8");
  const devSection = cargoToml.match(/\[dev-dependencies\]\n((?:[^[\n].*\n|\n)*)/)?.[1] ?? "";
  const normalSection = cargoToml.match(/\[dependencies\]\n((?:[^[\n].*\n|\n)*)/)?.[1] ?? "";
  for (const line of devSection.split("\n")) {
    const name = line.match(/^([A-Za-z0-9_-]+)\s*=/)?.[1];
    if (name && !new RegExp(`^${name}\\s*=`, "m").test(normalSection) && crates.some((crate) => crate.name === name)) {
      problems.push(`Rust の SBOM に dev-dependencies の ${name} があります (ほかの依存の依存でもないなら間違い)`);
    }
  }

  // ライセンスの無い部品
  for (const component of bom.components) {
    if (!component.licenses || component.licenses.length === 0) problems.push(`ライセンスが無い部品: ${component.name}@${component.version}`);
  }
  // 手元のパスが残っていない
  const text = JSON.stringify(bom);
  if (text.includes(ROOT) || /path\+file:/.test(text)) problems.push("手元のパス (path+file: か、このリポジトリの絶対パス) が残っています");
  return { problems, notes, counts: { crates: crates.length, fonts: fonts.length, total: bom.components.length } };
}

/** THIRD_PARTY_LICENSES.txt の Rust の節に載っている名前 (「  名前 (ライセンス)  URL」の行) と、「その他」の名前 */
function listedNames() {
  const text = readFileSync(path.join(ROOT, "THIRD_PARTY_LICENSES.txt"), "utf8").replace(/\r\n/g, "\n");
  const sections = text.split(/^={80}\n(?=\d\. )/m).slice(1);
  const names = new Set();
  const others = [];
  for (const section of sections) {
    if (section.startsWith("1.")) {
      for (const match of section.matchAll(/^ {2}(\S+) \(.*\) {2}https?:\/\/\S+$/gm)) names.add(match[1]);
    } else {
      for (const match of section.matchAll(/^-{80}\n(.+)\n {2}https?:\/\/\S+\n-{80}$/gm)) others.push(match[1]);
    }
  }
  return { crates: names, other: others };
}

function main() {
  const options = parseArguments(process.argv.slice(2));
  checkReleaseMatrix();
  const platforms = options.platforms.map((name) => PLATFORMS.find((platform) => platform.name === name) ?? fail(`知らないプラットフォームです: ${name}`));
  const cargoCyclonedx = requireTool("cargo-cyclonedx");
  const cyclonedx = requireTool("cyclonedx");

  mkdirSync(options.out, { recursive: true });
  const work = mkdtempSync(path.join(tmpdir(), "hayate-sbom-"));
  const failures = [];
  const seenCrates = new Set();
  try {
    for (const platform of platforms) {
      const rustFile = rustSbom(work, platform, cargoCyclonedx);
      const rustRoot = readJson(rustFile).metadata.component["bom-ref"];
      const fontsFile = fontsSbom(work);
      const fontsRoot = readJson(fontsFile).metadata.component["bom-ref"];
      const fontRefs = readJson(fontsFile).components.map((component) => component["bom-ref"]);
      const merged = path.join(work, `merged-${platform.name}.json`);
      exec(cyclonedx, [
        "merge", "--input-files", rustFile, fontsFile, "--output-file", merged,
        "--output-version", "v1_6", "--name", APP_NAME, "--version", VERSION,
      ]);
      const built = builtPackages(platform);
      const bom = normalize(readJson(merged), platform, built, new Set([rustRoot, fontsRoot]), fontRefs);
      const output = path.join(options.out, `${APP_NAME}-${VERSION}-${platform.name}.cdx.json`);
      writeFileSync(output, `${JSON.stringify(bom, null, 2)}\n`);

      exec(cyclonedx, ["validate", "--input-file", output, "--input-format", "json", "--input-version", "v1_6", "--fail-on-errors"]);
      const { problems, notes, counts } = verify(bom, platform, built);
      console.log(`${path.relative(ROOT, output)}: 部品 ${counts.total} (Rust ${counts.crates}・フォント ${counts.fonts})、validate 通過`);
      if (notes.length > 0) console.log(`  cargo tree にだけある (プロシージャルマクロ経由のビルド用の依存): ${notes.join(", ")}`);
      for (const problem of problems) {
        console.error(`  問題: ${problem}`);
        failures.push(`${platform.name}: ${problem}`);
      }
      for (const component of bom.components) if (component.purl?.startsWith("pkg:cargo/")) seenCrates.add(component.name);
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  // THIRD_PARTY_LICENSES.txt との食い違い (全プラットフォームを作ったときだけ意味がある)
  if (platforms.length === PLATFORMS.length) {
    const listed = listedNames();
    const onlySbom = [...seenCrates].filter((name) => !listed.crates.has(name)).sort();
    const onlyNotice = [...listed.crates].filter((name) => !seenCrates.has(name)).sort();
    console.log(`THIRD_PARTY_LICENSES.txt との食い違い (Rust): SBOM だけ ${onlySbom.length} 件${onlySbom.length ? ` [${onlySbom.join(", ")}]` : ""}、THIRD_PARTY_LICENSES.txt だけ ${onlyNotice.length} 件${onlyNotice.length ? ` [${onlyNotice.join(", ")}]` : ""}`);
    console.log(`THIRD_PARTY_LICENSES.txt の「その他」(${listed.other.length} 件、SBOM には無い): ${listed.other.join(" / ") || "なし"}`);
  }
  if (failures.length > 0) fail(`SBOM に問題があります (${failures.length} 件)`);
}

main();
