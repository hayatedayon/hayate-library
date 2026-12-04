// アプリに同梱するフォント (ui/fonts/DokushoUD/) を、SBOM の部品 (CycloneDX の component) にする。
// Cargo に載らないので、cargo-cyclonedx では出ない。Hayate Reader の scripts/sbom/fonts.js と同じ形。
//
// - 読書 UDゴシック: 版と SHA-256 は scripts/fonts/dokusho-ud.json (`npm run fonts:check` が見るもの)。
//   ここでも、ファイルの SHA-256 がそれと同じか確かめる
// - SIL Open Font License 1.1。著作権表示は同じフォルダの OFL.txt の冒頭 (空行まで)
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import path from "node:path";
import { ROOT } from "../tools/tools.js";

const sha256 = (data) => createHash("sha256").update(data).digest("hex");
const rel = (file) => path.relative(ROOT, file).split(path.sep).join("/");

/** OFL.txt の冒頭の著作権表示 (最初の空行まで) */
function copyrightNotice(dir) {
  const text = readFileSync(path.join(dir, "OFL.txt"), "utf8").replace(/\r\n/g, "\n");
  return text.split("\n\n")[0].trim().split("\n").join(" / ");
}

/** 読書 UD のタグ vX.Y.Z をフォントの版 X.YYZ にする (v1.0.9 は 1.009、v1.1.0 は 1.010。読書 UD の AGENTS.md の規則) */
export function fontVersionOf(tag) {
  const match = /^v(\d+)\.(\d{1,2})\.(\d)$/.exec(tag);
  if (!match) throw new Error(`読書 UD のタグ ${tag} から版を求められません (vX.Y.Z の形ではない)`);
  return `${Number(match[1])}.${match[2].padStart(2, "0")}${match[3]}`;
}

/** 同梱のフォントの部品 */
export function bundledFontComponents() {
  const dir = path.join(ROOT, "ui/fonts/DokushoUD");
  const manifest = JSON.parse(readFileSync(path.join(ROOT, "scripts/fonts/dokusho-ud.json"), "utf8"));
  const notice = copyrightNotice(dir);
  const components = [];
  for (const [name, expected] of Object.entries(manifest.files)) {
    if (!name.endsWith(".ttf")) continue;
    const file = path.join(dir, name);
    const data = readFileSync(file);
    if (sha256(data) !== expected) {
      throw new Error(`${rel(file)} の SHA-256 が dokusho-ud.json と違います (npm run fonts:check)`);
    }
    components.push({
      type: "file",
      "bom-ref": `bundled-font:${rel(file)}`,
      name,
      version: fontVersionOf(manifest.tag),
      description: "読書 UD (Dokusho UD) Gothic font bundled with the app",
      scope: "required",
      hashes: [{ alg: "SHA-256", content: sha256(data) }],
      licenses: [{ license: { id: "OFL-1.1" } }],
      copyright: notice,
      externalReferences: [
        { type: "website", url: `https://github.com/${manifest.repository.replace(/^.*github\.com\//, "")}` },
        { type: "distribution", url: manifest.release },
      ],
      properties: [{ name: "hayate:bundled-path", value: rel(file) }],
    });
  }
  if (components.length === 0) throw new Error("dokusho-ud.json にフォントがありません");
  return components;
}
