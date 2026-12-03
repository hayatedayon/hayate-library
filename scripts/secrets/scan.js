#!/usr/bin/env node
// 秘密情報 (API キー・トークン・パスワードなど) が、Git の履歴や、まだコミットしていない
// 変更に入っていないかを、betterleaks で調べる。設定は .betterleaks.toml。
//
//   npm run secrets                  全履歴 (すべてのブランチ・タグ・stash) と、コミット前の変更を調べる
//   npm run secrets -- --optional    道具が無ければ案内を出して飛ばす (`npm run check` が使う)
//
// 見つかったら失敗する。出力は値を隠す (--redact) ので、報告や CI のログに秘密情報の値は
// 出ない。見つかったときは、消したり履歴を書き換えたりする前に、場所と種類を確かめ、
// 本物なら失効させる。許可するときの書き方は .betterleaks.toml。
// 道具の入手と照合は scripts/tools/ (CONTRIBUTING.md の「秘密情報の検査」)。
import { requireTool, ROOT, run } from "../tools/tools.js";

const optional = process.argv.includes("--optional");
const betterleaks = requireTool("betterleaks", { optional });
if (!betterleaks) process.exit(0);

const common = ["--no-banner", "--no-color", "--redact", "--config", ".betterleaks.toml"];

// 履歴。--all で、ブランチ・タグ・リモート追跡のブランチ・stash をすべて数える (CI の
// checkout は fetch-depth: 0 でそろえる)
console.log("== 履歴 (git log --all) ==");
let status = run(betterleaks, ["git", ...common, "--log-opts=--all", ROOT]);

// コミット前の変更。--pre-commit はステージしていない差、--staged はステージした差
// (まだ追跡していない新しいファイルは、`git add` してから)
console.log("== コミット前の変更 ==");
for (const mode of ["--pre-commit", "--staged"]) {
  status = run(betterleaks, ["git", ...common, mode, ROOT]) || status;
}

if (status === 0) console.log("秘密情報は見つかりませんでした。");
process.exit(status);
