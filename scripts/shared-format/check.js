// shared-format/ (2 つのアプリで共有するファイルの見本) が、もう片方のリポジトリのものと
// 同じかを確かめる。もう片方は隣のフォルダ (../hayate-reader) か、環境変数 HAYATE_OTHER_REPO の
// 場所で探し、無ければ確かめずに終わる (CI にはもう片方のリポジトリが無い)。
//
// 見本の意味と、どちらのアプリのどのテストが使うかは shared-format/README.md。

import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
const other = resolve(process.env.HAYATE_OTHER_REPO || join(root, "..", "hayate-reader"));
const mine = join(root, "shared-format");
const theirs = join(other, "shared-format");

if (!existsSync(theirs)) {
  console.log(`shared-format: ${theirs} が無いので、見本の照合は飛ばします`);
  process.exit(0);
}

// 下位のフォルダ (vectors/) の中も、dir からの相対パスで並べる
const names = (dir, prefix = "") =>
  readdirSync(join(dir, prefix), { withFileTypes: true })
    .flatMap((entry) =>
      entry.isDirectory() ? names(dir, join(prefix, entry.name)) : [join(prefix, entry.name)],
    )
    .sort();
const problems = [];
for (const name of new Set([...names(mine), ...names(theirs)])) {
  const a = join(mine, name);
  const b = join(theirs, name);
  if (!existsSync(a) || !existsSync(b)) {
    problems.push(`${name}: 片方のリポジトリにしかありません`);
  } else if (!readFileSync(a).equals(readFileSync(b))) {
    problems.push(`${name}: 中身が違います`);
  }
}

if (problems.length > 0) {
  console.error(`shared-format/ が ${theirs} と食い違っています:`);
  for (const problem of problems) console.error(`  ${problem}`);
  console.error("形を変えたなら、両方のリポジトリの見本と、もう片方のアプリの読み書きを直してください。");
  process.exit(1);
}
console.log(`shared-format: ${theirs} と同じです`);
