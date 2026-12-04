#!/usr/bin/env node
// GitHub Actions のワークフローを検査する。
//
//   npm run lint:workflows                  actionlint (文法・式・shellcheck) と zizmor (セキュリティ)
//   npm run lint:workflows -- --optional    道具が無ければ案内を出して飛ばす (`npm run check` が使う)
//
// zizmor は、Action の固定したコミットが本当にその Action のリポジトリのものか、版のコメントが
// 合っているか、既知の脆弱性のある Action かを GitHub に問い合わせて調べる検査 (impostor-commit・
// ref-version-mismatch・known-vulnerable-actions・stale-action-refs) を持つ。環境変数 GH_TOKEN か
// GITHUB_TOKEN があれば問い合わせ、無ければこれらを飛ばして (--offline) 知らせる。手元で全部
// 調べるなら `GH_TOKEN=$(gh auth token) npm run lint:workflows`。CI は GITHUB_TOKEN を渡す。
// 直さない検出の理由は .github/zizmor.yml。道具の入手と照合は scripts/tools/ (CONTRIBUTING.md の
// 「ワークフローの検査」)。
import { requireTool, ROOT, run } from "../tools/tools.js";

const optional = process.argv.includes("--optional");
const actionlint = requireTool("actionlint", { optional });
const shellcheck = requireTool("shellcheck", { optional });
const zizmor = requireTool("zizmor", { optional });

let status = 0;
if (actionlint && shellcheck) {
  console.log("== actionlint ==");
  // 設定は .github/actionlint.yaml (あれば)。shellcheck は、版を確かめたものを明示して渡す
  status = run(actionlint, ["-color=false", "-shellcheck", shellcheck], { cwd: ROOT });
  if (status === 0) console.log("actionlint: 指摘はありません。");
}

if (zizmor) {
  console.log("== zizmor ==");
  const online = Boolean(process.env.GH_TOKEN || process.env.GITHUB_TOKEN);
  if (!online) {
    console.log("GH_TOKEN が無いので、GitHub への問い合わせが要る検査 (impostor-commit・ref-version-mismatch・known-vulnerable-actions・stale-action-refs) は飛ばします (--offline)。");
  }
  const result = run(zizmor, ["--no-progress", ...(online ? [] : ["--offline"]), "."], { cwd: ROOT });
  if (result === 0) console.log("zizmor: 指摘はありません。");
  status = status || result;
}
process.exit(status);
