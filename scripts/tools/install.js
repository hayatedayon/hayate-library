#!/usr/bin/env node
// 検査と SBOM の道具を、公式のリリースから入れる。
//
//   node scripts/tools/install.js betterleaks actionlint zizmor shellcheck cyclonedx cargo-cyclonedx
//   node scripts/tools/install.js --dir /置き場所 zizmor     (既定は .tools/bin/)
//
// 取ってくるのは、tools.json の資産 (GitHub の公式のリリース) だけで、SHA-256 が合わなければ
// 置かずに失敗する。cargo-cyclonedx も公式のリリースの実行ファイルを使う。第三者の GitHub Action は使わない。
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { DEFAULT_TOOLS_DIR, MANIFEST } from "./tools.js";

const args = process.argv.slice(2);
let dir = process.env.HAYATE_TOOLS_DIR || DEFAULT_TOOLS_DIR;
const names = [];
for (let i = 0; i < args.length; i++) {
  if (args[i] === "--dir") dir = path.resolve(args[++i] ?? "");
  else names.push(args[i]);
}
if (names.length === 0) {
  console.error("使い方: node scripts/tools/install.js [--dir 置き場所] <道具>...");
  console.error(`道具: ${Object.keys(MANIFEST).filter((name) => !name.startsWith("_")).join(", ")}`);
  process.exit(2);
}

const key = `${process.platform}-${process.arch}`;
// Windows 標準の tar.exe は ZIP を展開できる。Git for Windows の tar は
// ドライブ名を含むアーカイブのパスをリモートホストとして扱うことがある。
const tar = process.platform === "win32"
  ? path.join(process.env.SystemRoot || "C:\\Windows", "System32", "tar.exe")
  : "tar";
mkdirSync(dir, { recursive: true });

for (const name of names) {
  const tool = MANIFEST[name];
  if (!tool || name.startsWith("_")) {
    console.error(`${name}: tools.json に無い道具です`);
    process.exit(2);
  }
  const asset = tool.assets[key];
  if (!asset) {
    console.error(`${name}: ${key} の実行ファイルは tools.json に無い。https://github.com/${tool.repo}/releases/tag/${tool.tag} から手で取る`);
    process.exit(2);
  }
  const url = `https://github.com/${tool.repo}/releases/download/${tool.tag}/${asset.name}`;
  console.log(`${name} ${tool.version}: ${url}`);
  const response = await fetch(url);
  if (!response.ok) {
    console.error(`${name}: 取得に失敗しました (HTTP ${response.status})`);
    process.exit(2);
  }
  const body = Buffer.from(await response.arrayBuffer());
  const actual = createHash("sha256").update(body).digest("hex");
  if (actual !== asset.sha256) {
    console.error(`${name}: SHA-256 が合いません。置きません。\n  期待: ${asset.sha256}\n  実際: ${actual}`);
    process.exit(1);
  }
  const exe = process.platform === "win32" ? ".exe" : "";
  const target = path.join(dir, (name === "cyclonedx" ? "cyclonedx" : name) + exe);
  if (asset.member) {
    const work = mkdtempSync(path.join(tmpdir(), "hayate-tool-"));
    try {
      writeFileSync(path.join(work, asset.name), body);
      const extracted = spawnSync(tar, ["-xf", asset.name], { cwd: work, stdio: "inherit" });
      if (extracted.error) throw extracted.error;
      if (extracted.status !== 0) process.exit(extracted.status ?? 2);
      copyFileSync(path.join(work, asset.member), target);
    } finally {
      rmSync(work, { recursive: true, force: true });
    }
  } else {
    writeFileSync(target, body);
  }
  chmodSync(target, 0o755);
  console.log(`  SHA-256 が合いました。${target} に置きました`);
}
