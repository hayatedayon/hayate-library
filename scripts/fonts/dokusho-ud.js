// 同梱する読書 UDゴシック (ui/fonts/DokushoUD/) を、リリースと突き合わせる。
//
// フォントは https://github.com/hayatedayon/dokusho-ud-fonts のリリースのもの。リリースは後から
// 変えられない (immutable releases) ので、タグと SHA-256 を scripts/fonts/dokusho-ud.json に残せば、
// 同じファイルをいつでも取り直せる。Slint は woff2 を読めないので、リリースの TTF を使う
// (Hayate Reader は同じリリースの woff2 を使う)。
//
//   node scripts/fonts/dokusho-ud.js           ui/fonts/DokushoUD/ が dokusho-ud.json と同じか確かめる
//   node scripts/fonts/dokusho-ud.js v1.1.1    そのリリースのフォントと OFL.txt を取り、dokusho-ud.json を書く
//
// 取るときは、リリースが変えられないものであることと、ファイルの SHA-256 が GitHub の示すものと
// 同じであることを確かめる。取り直した後は、ui/app-window.slint の `import` が同じ名前を指すこと、
// `npm run licenses` で THIRD_PARTY_LICENSES.txt を作り直すことも忘れない。

import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const REPOSITORY = "hayatedayon/dokusho-ud-fonts";
const DIR = path.join(ROOT, "ui", "fonts", "DokushoUD");
const MANIFEST = path.join(ROOT, "scripts", "fonts", "dokusho-ud.json");
/** 同梱するのはゴシックだけ (画面は読書 UDゴシックを標準にする。明朝は使わない) */
const BUNDLED = /^DokushoUDGothic-(Regular|Bold)\.ttf$/;

const sha256 = (data) => createHash("sha256").update(data).digest("hex");

async function fetchOk(url, options) {
  const response = await fetch(url, options);
  if (!response.ok) throw new Error(`${url}: ${response.status} ${response.statusText}`);
  return response;
}

async function update(tag) {
  const api = `https://api.github.com/repos/${REPOSITORY}/releases/tags/${tag}`;
  const release = await (await fetchOk(api, { headers: { Accept: "application/vnd.github+json" } })).json();
  if (release.immutable !== true) throw new Error(`${tag} is not an immutable release`);
  const fonts = release.assets.filter((asset) => BUNDLED.test(asset.name));
  if (fonts.length !== 2) throw new Error(`${tag} has ${fonts.length} of the 2 fonts to bundle (Regular and Bold)`);

  const files = {};
  // 取り直しで消すのは、この仕組みが置いたファイルだけ (DIR の中のほかのものは触らない)
  mkdirSync(DIR, { recursive: true });
  for (const name of readdirSync(DIR)) {
    if (BUNDLED.test(name) || name === "OFL.txt") rmSync(path.join(DIR, name));
  }
  for (const asset of fonts) {
    const data = Buffer.from(await (await fetchOk(asset.browser_download_url)).arrayBuffer());
    const digest = sha256(data);
    if (asset.digest !== `sha256:${digest}`) {
      throw new Error(`${asset.name}: SHA-256 ${digest}, but the release says ${asset.digest}`);
    }
    writeFileSync(path.join(DIR, asset.name), data);
    files[asset.name] = digest;
  }
  // 使用許諾の全文はフォントの中にもあるが、THIRD_PARTY_LICENSES.txt は OFL.txt から作る
  // (scripts/licenses/generate.js)。リリースのタグの OFL.txt を取る
  const license = Buffer.from(
    await (await fetchOk(`https://raw.githubusercontent.com/${REPOSITORY}/${tag}/OFL.txt`)).arrayBuffer(),
  );
  writeFileSync(path.join(DIR, "OFL.txt"), license);
  files["OFL.txt"] = sha256(license);

  const sorted = Object.fromEntries(Object.entries(files).sort(([a], [b]) => (a < b ? -1 : 1)));
  const manifest = { repository: `https://github.com/${REPOSITORY}`, tag, release: release.html_url, files: sorted };
  writeFileSync(MANIFEST, `${JSON.stringify(manifest, null, 2)}\n`);
  console.log(`DokushoUD ${tag}: ${Object.keys(sorted).join(", ")}`);
}

function check() {
  const manifest = JSON.parse(readFileSync(MANIFEST, "utf8"));
  const problems = [];
  const present = readdirSync(DIR).sort();
  const expected = Object.keys(manifest.files).sort();
  if (JSON.stringify(present) !== JSON.stringify(expected)) {
    problems.push(`ui/fonts/DokushoUD/ has ${present.join(", ")}, but dokusho-ud.json lists ${expected.join(", ")}`);
  }
  for (const [name, digest] of Object.entries(manifest.files)) {
    if (!present.includes(name)) continue;
    const actual = sha256(readFileSync(path.join(DIR, name)));
    if (actual !== digest) problems.push(`${name}: SHA-256 ${actual}, but dokusho-ud.json says ${digest}`);
  }
  if (problems.length > 0) {
    console.error(problems.join("\n"));
    console.error(`To take the fonts of the release again: node scripts/fonts/dokusho-ud.js ${manifest.tag}`);
    process.exit(1);
  }
  console.log(`DokushoUD ${manifest.tag}: the fonts match dokusho-ud.json`);
}

const tag = process.argv[2];
if (tag) {
  await update(tag);
} else {
  check();
}
