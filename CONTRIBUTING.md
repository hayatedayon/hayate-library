# コントリビューションガイド / Contributing

Hayate Library に関心を持っていただき、ありがとうございます。**不具合の報告と機能の要望を歓迎します。** 日本語・英語のどちらでも構いません。

コードの変更（Pull Request）は、コラボレーターからのみ受け付けています。コラボレーター以外からの Pull Request は、内容にかかわらずクローズします。直し方の案や翻訳の申し出は、Issue に書いてください。

Thank you for your interest in Hayate Library! **Bug reports and feature requests are welcome.** Japanese or English is fine.

Code changes (pull requests) are accepted from collaborators only; pull requests from anyone else are closed regardless of their content. If you have an idea for a fix or would like to offer a translation, please describe it in an issue.

「開発環境」から先の節は、コラボレーター向けの手順です（ソースからビルドするときにも使えます）。 / The sections from Development setup on are for collaborators, and for building from source.

- [バグ報告・機能要望 / Bugs and feature requests](#バグ報告機能要望--bugs-and-feature-requests)
- [開発環境 / Development setup](#開発環境--development-setup)
- [チェック / Checks](#チェック--checks)
- [アーキテクチャ / Architecture](#アーキテクチャ--architecture)
- [CI](#ci)
- [依存の更新 / Updating dependencies](#依存の更新--updating-dependencies)
- [翻訳 / Translations](#翻訳--translations)
- [Pull Request](#pull-request)
- [リリース / Releases](#リリース--releases)
- [ライセンス / License](#ライセンス--license)

## バグ報告・機能要望 / Bugs and feature requests

[Issues](https://github.com/hayatedayon/hayate-library/issues/new/choose) のテンプレートから作成してください。OS のバージョンと、問題が起きるまでの手順を添えてください。

Use the templates under [Issues](https://github.com/hayatedayon/hayate-library/issues/new/choose), and include your OS version and the steps that led to the problem.

脆弱性は公開 Issue ではなく、[SECURITY.md](SECURITY.md) の手順で報告してください。
Report vulnerabilities as described in [SECURITY.md](SECURITY.md), not as public issues.

## 開発環境 / Development setup

| ツール / Tool | バージョン / Version |
| --- | --- |
| Rust | 1.96 以上 / or later |
| Node.js | 26 以上 / or later（`.node-version` も 26。道具と通しのテストだけ / tools and end-to-end tests only） |
| Linux の依存パッケージ / Linux packages | fontconfig の開発用パッケージ（Debian / Ubuntu は `libfontconfig1-dev`、Fedora は `fontconfig-devel`） / the fontconfig development package (`libfontconfig1-dev` on Debian and Ubuntu, `fontconfig-devel` on Fedora) |

```sh
# Debian / Ubuntu
sudo apt-get install -y libfontconfig1-dev build-essential

git clone https://github.com/hayatedayon/hayate-library.git
cd hayate-library
cargo run        # npm run dev でも同じ / same as npm run dev
```

画面は [Slint](https://slint.dev) で書いています（`ui/*.slint`）。Rust（`src/ui/`）が値を入れて操作を受けます。`.slint` はビルドのときに Rust に変換されるので、`cargo run` だけで動きます。npm の依存はありません。Node.js は、ライセンスの表の作成・起動したアプリを外から操作する道具・通しのテストに使います。

The UI is written in [Slint](https://slint.dev) (`ui/*.slint`), and Rust (`src/ui/`) feeds it values and handles its actions. The `.slint` files are compiled into Rust by the build, so `cargo run` is all you need. There are no npm dependencies; Node.js runs the license generator, the tools that drive the running app, and the end-to-end tests.

## チェック / Checks

CI と同じチェックは、次のコマンドでまとめて実行できます。
Run the same checks as CI with:

```sh
npm run check
```

| コマンド / Command | 内容 / What it does |
| --- | --- |
| `npm run lint` | `cargo fmt --check` と `cargo clippy -D warnings` |
| `npm test` | Rust のテスト（パスの検証、シンボリックリンク、危険な `metadata.opf`、説明文の HTML、訳の漏れなど） / Rust tests, including the security tests and missing translations |
| `npm run shared-format:check` | Hayate Reader と共有するファイルの見本（`shared-format/`）が、隣にある Hayate Reader のリポジトリのものと同じかを確かめる（無ければ飛ばす） / Checks that the shared file samples in `shared-format/` match the ones in a sibling checkout of Hayate Reader (skipped when there is none) |
| `npm run secrets` | [betterleaks](https://github.com/betterleaks/betterleaks) で、全履歴（すべてのブランチ・タグ）とコミット前の変更に秘密情報が無いかを調べる。道具が無ければ入手のしかたを案内して止まる（`check` には `--optional` で入れてあり、無ければ飛ばす） / Scans the whole history (every branch and tag) and the uncommitted changes for secrets with betterleaks. Without the tool it explains how to get it and stops (`check` runs it with `--optional` and skips it when the tool is missing) |
| `npm run lint:workflows` | [actionlint](https://github.com/rhysd/actionlint)（shellcheck つき）と [zizmor](https://github.com/zizmorcore/zizmor) でワークフローを検査する（`GH_TOKEN` があれば、固定したコミットが本物かなども GitHub に問い合わせる） / Lints the workflows with actionlint (with shellcheck) and zizmor (with `GH_TOKEN`, zizmor also asks GitHub whether pinned commits are genuine) |
| `npm run sbom` | リリースと同じ SBOM（部品表）をプラットフォームごとに `sbom/` に作り、validate と中身の確認までする / Builds the release SBOMs for every platform into `sbom/`, validates them and checks their contents |
| `npm run test:e2e` | 開発版を起動して画面を通しで操作するテスト（デスクトップが必要。CI では Linux の仮想ディスプレイ（Xvfb）・Windows（64 bit と 32 bit）・macOS で動かす） / End-to-end tests that launch the dev build and drive it (needs a desktop; CI runs them on Linux under Xvfb, on Windows (64-bit and 32-bit) and on macOS) |
| `npm run build` | お使いの OS 向けのインストーラを `target/packages/` に作成（[cargo-packager](https://github.com/crabnebula-dev/cargo-packager) が要る。rpm は [cargo-generate-rpm](https://github.com/cat-in-136/cargo-generate-rpm) の `cargo generate-rpm`） / Build installers for your OS into `target/packages/` (needs cargo-packager; the rpm is made with `cargo generate-rpm` from cargo-generate-rpm) |

依存ライブラリのライセンスと脆弱性は [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) で確認しています。
Dependency licenses and advisories are checked with cargo-deny:

```sh
cargo deny check
```

インストーラには、依存ライブラリの著作権表示とライセンス条文をまとめた `THIRD_PARTY_LICENSES.txt` を同梱しています。依存を足す・外す・更新したら作り直してコミットしてください（CI の **Third-party licenses** が、依存と合っているかを確かめます）。ライセンスのファイルを含まずに公開されているクレートがあると失敗するので、そのときはリポジトリから条文を `scripts/licenses/vendored/` に取ってきて、`scripts/licenses/generate.js` に書き足します。

The installers ship `THIRD_PARTY_LICENSES.txt`, the copyright notices and license texts of the dependencies. After adding, removing or updating a dependency, regenerate it and commit the result (the **Third-party licenses** CI job checks that it matches). If a crate was published without its license file, the script fails; copy the text from the crate's repository into `scripts/licenses/vendored/` and list it in `scripts/licenses/generate.js`.

画面の標準フォントの読書 UDゴシック（[dokusho-ud-fonts](https://github.com/hayatedayon/dokusho-ud-fonts)、SIL OFL 1.1）は、`ui/fonts/DokushoUD/` の TTF を実行ファイルに埋め込んでいます。版とファイルの SHA-256 は `scripts/fonts/dokusho-ud.json` にあり、`npm run fonts:check` が照合します。版を上げるときは `node scripts/fonts/dokusho-ud.js <タグ>`（ネットに接続します。リリースが変えられないことと SHA-256 を確かめて取ります）を実行し、`npm run licenses` で `THIRD_PARTY_LICENSES.txt` を作り直します。ほかの手順は [AGENTS.md](AGENTS.md) の「同梱のフォント」にあります。

The default interface font, Dokusho UD Gothic ([dokusho-ud-fonts](https://github.com/hayatedayon/dokusho-ud-fonts), SIL OFL 1.1), is embedded in the executable from the TTFs in `ui/fonts/DokushoUD/`. Its version and the files' SHA-256 are in `scripts/fonts/dokusho-ud.json`, and `npm run fonts:check` verifies them. To move to a new release, run `node scripts/fonts/dokusho-ud.js <tag>` (it connects to the network; it checks that the release is immutable and the SHA-256 values before taking the files), then rebuild `THIRD_PARTY_LICENSES.txt` with `npm run licenses`. The remaining steps are under "同梱のフォント" in [AGENTS.md](AGENTS.md).

```sh
npm run licenses
```

### 初回起動の動作を確認する / Testing the first run

`settings.json` が無いと初回起動として扱われます。Linux では、データの保存場所を一時ディレクトリに向けると、普段の設定やキャッシュに触れずに確認できます。

The app treats a launch as a first run when `settings.json` does not exist. On Linux, point the data directory at a temporary directory:

```sh
XDG_DATA_HOME="$(mktemp -d)" cargo run
```

アプリは同じデータフォルダでは二重起動しないため、同じ場所を使って起動している場合は先に終了してください。
The app allows a single instance per data folder, so quit any copy using the same folder first.

### 起動したアプリを外から操作する / Driving the running app

`scripts/agent/app.js` は、開発版を `--features dev-tools` でビルドして起動し、アプリの中で動く [Slint の MCP サーバー](https://slint.dev) を通して、画面の要素の一覧・クリック・キー入力・スクリーンショットを外から行う道具です。主にコーディングエージェントが動作確認に使いますが、手で使うこともできます（MCP クライアントからも直接つなげます）。データは `.agent-run/` に分かれるので、普段の設定には触れません。使い方は [AGENTS.md](AGENTS.md#動作確認アプリを動かして確かめる) と `node scripts/agent/app.js help` を参照してください。

`scripts/agent/app.js` builds the dev build with `--features dev-tools`, starts it, and uses Slint's MCP server running inside the app to list elements, click, type and take screenshots from outside. It is mainly for coding agents but works by hand too (MCP clients can also connect directly). Its data lives in `.agent-run/`, away from your own settings. See [AGENTS.md](AGENTS.md#動作確認アプリを動かして確かめる) and `node scripts/agent/app.js help`.

```sh
node scripts/agent/app.js start --fixture   # 動作確認用のライブラリで起動 / start with a sample library
node scripts/agent/app.js outline           # 押せる部品の一覧 / list what can be pressed
node scripts/agent/app.js screenshot
node scripts/agent/app.js stop
```

README のスクリーンショット（`docs/*.png`）は、`npm run screenshots` で撮り直せます。見本のライブラリ（パブリックドメインの作品）を作って開発版で開き、決まった大きさのウィンドウで撮ります。画面を変えたときは撮り直し、差分を見てからコミットしてください。

The README screenshots (`docs/*.png`) are retaken with `npm run screenshots`: it builds a sample library of public-domain works, opens it in the dev build, and captures a fixed-size window. Retake them when the UI changes, and look at the diff before committing.

## アーキテクチャ / Architecture

```mermaid
flowchart LR
  lib["ライブラリ / Library<br/>metadata.opf・表紙・EPUB・CBZ"] --> scanner
  subgraph rust["Rust"]
    scanner["scanner/<br/>差分スキャン・OPF・本の中の書誌<br/>incremental scan, OPF, metadata inside books"] --> db[("SQLite<br/>FTS5 trigram")]
    library["library/ + files.rs<br/>一覧・検索・パスの検証<br/>listing, search, path validation"] --> db
    moved["moved_books.rs<br/>移動した本の記録を結び直す<br/>relinks records of moved books"] --> db
    opener["opener.rs<br/>ZIP・MIME を確認して開く<br/>checks ZIP and MIME, then opens"]
    ctl["ui/<br/>画面の値と操作<br/>screen state and actions"] --> library
    ctl --> opener
  end
  ui["画面 / Interface（ui/*.slint）<br/>Slint"] -- "値と操作 / values and actions" --> ctl
  opener --> reader["既定の EPUB リーダー / default EPUB reader<br/>Hayate Reader など / etc."]
```

```
ui/                  画面（Slint）
├── app-window.slint ウィンドウとキーの振り分け
├── state.slint      Rust とのあいだで受け渡す値と操作
├── header.slint     ヘッダー・絞り込み・統計・シリーズの見出し
├── grid.slint       本の一覧（見えている行だけを作る）
├── card.slint       一覧のカード
├── book-dialog.slint     本の詳細
├── settings-dialog.slint 設定（区分のタブ）とライセンス
├── messages.slint   エラーコードの文言
└── fonts/DokushoUD/ 同梱のフォント（読書 UDゴシック。実行ファイルに埋め込む）
translations/        訳（ja の .po）
src/
├── lib.rs           画面の操作が共有する状態（AppState）と起動
├── queries.rs       一覧・詳細・統計の問い合わせ
├── ingest.rs        読書状態の取り込みと、手で付ける操作
├── scanning.rs      スキャンと、その後の仕上げ
├── app_settings.rs  設定・ライブラリの登録と切り替え・同期のフォルダ
├── opening.rs       本を開く操作
├── ui/              画面の値と操作（一覧・表紙・詳細・設定・スキャン・表示言語・キー操作）
├── scanner/         ライブラリのスキャン（walk.rs が本を探し、opf.rs と archive.rs が書誌を読む）
├── library/         一覧・検索・詳細の取得（query.rs が検索条件、series.rs が次の巻）
├── files.rs         ライブラリ内のファイルの検証
├── covers.rs        表紙の縮小と、そのキャッシュ
├── cover_store.rs   表紙を読んで縮める待ち行列
├── series/          タイトルからのシリーズ推測と、まとまりの決定
├── db.rs            SQLite のスキーマと全文検索インデックス
├── settings/        ライブラリの登録と保存（path.rs が場所の検証）
├── reading_*.rs     Hayate Reader の読書位置・手で付けた状態・読了の控え
├── annotations.rs   Hayate Reader のしおり・メモ・マーカー
├── moved_books.rs   移動した本の記録を、指紋 (fingerprint.rs) で結び直す
└── opener.rs        既定のアプリか Hayate Reader で本を開く
e2e/                 実際のアプリを操作する通しのテスト
scripts/agent/       開発版を起動して外から操作する道具（Slint の MCP を使う）
scripts/deps/        依存を手元で更新する道具（npm run deps:update）
scripts/fonts/       同梱のフォントの版と SHA-256 の照合（npm run fonts:check）
```

```
ui/                  User interface (Slint)
├── app-window.slint The window and keyboard routing
├── state.slint      Values and actions shared with Rust
├── header.slint     Header, filters, stats, series bar
├── grid.slint       The book list (only visible rows are created)
├── card.slint       A card in the list
├── book-dialog.slint     Book details
├── settings-dialog.slint Settings (in section tabs) and licenses
├── messages.slint   Messages for error codes
└── fonts/DokushoUD/ The bundled font (Dokusho UD Gothic, embedded in the executable)
translations/        Translations (Japanese .po)
src/
├── lib.rs           The state shared by the interface's actions (AppState), and startup
├── queries.rs       Queries for lists, details and stats
├── ingest.rs        Ingesting reading state, and setting it by hand
├── scanning.rs      Scanning and what follows it
├── app_settings.rs  Settings, registering and switching libraries, the sync folder
├── opening.rs       Opening a book
├── ui/              Screen state and actions (list, covers, details, settings, scan, language, keys)
├── scanner/         Library scanning (walk.rs finds books; opf.rs and archive.rs read metadata)
├── library/         Listing, search, and details (query.rs builds searches, series.rs finds next volumes)
├── files.rs         Validation of files inside the library
├── covers.rs        Cover scaling and its caches
├── cover_store.rs   The queue that reads and scales covers
├── series/          Series guessing from titles, and grouping
├── db.rs            SQLite schema and full-text index
├── settings/        Registered libraries (path.rs validates locations)
├── reading_*.rs     Hayate Reader's reading positions, statuses set by hand, finished books
├── annotations.rs   Hayate Reader's bookmarks, notes and highlights
├── moved_books.rs   Relinks records of moved books by fingerprint (fingerprint.rs)
└── opener.rs        Opens books in the default app or Hayate Reader
e2e/                 End-to-end tests that drive the real app
scripts/agent/       Tools that start the development build and drive it (through Slint's MCP server)
scripts/deps/        The local dependency update tool (npm run deps:update)
scripts/fonts/       Checks the bundled font's version and SHA-256 (npm run fonts:check)
```

モジュールごとの詳しい役割と、守るべき決まりは [AGENTS.md](AGENTS.md) にあります。
A module-by-module map and the rules the code relies on are in [AGENTS.md](AGENTS.md).

## CI

Pull Request と `main` への push で、GitHub Actions が次のチェックを行います。文書だけを変えた Pull Request では、ビルドとテストを省きます。
Every pull request and every push to `main` runs these checks on GitHub Actions. Pull requests that only touch documentation skip the builds and tests.

| ジョブ / Job | 内容 / What it does |
| --- | --- |
| **Rust** | rustfmt、`clippy -D warnings`、`cargo test` を Windows（64bit・32bit）・macOS・Linux で実行。通ったら同じ環境で、開発版を起動して初回起動からスキャン・一覧・詳細・設定までを通しで操作する End-to-end テストも実行（Linux は仮想ディスプレイ（Xvfb）） / rustfmt, `clippy -D warnings`, and `cargo test` on Windows (64-bit and 32-bit), macOS and Linux. When they pass, end-to-end tests on the same system start the development build and drive it from the first run through scanning, the list, the details and the settings (Linux on a virtual display, Xvfb) |
| **Minimum Rust version** | `rust-version`（1.96）でビルドできることを確認 / Confirms the crate builds with its `rust-version` (1.96) |
| **Dependencies** | [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) で脆弱性・ライセンス・取得元を検査、Pull Request の依存差分をレビュー / cargo-deny checks advisories, licenses and sources; dependency changes in pull requests are reviewed |
| **Third-party licenses** | `THIRD_PARTY_LICENSES.txt` が `Cargo.lock` の依存と合っているか、同梱のフォントが `scripts/fonts/dokusho-ud.json` と同じかを確認 / Checks that `THIRD_PARTY_LICENSES.txt` matches the dependencies in `Cargo.lock`, and that the bundled font matches `scripts/fonts/dokusho-ud.json` |
| **Secret scan** | betterleaks で全履歴とコミット前の変更を検査（push・Pull Request・週 1 回）。文書だけの変更にも動かす / betterleaks over the whole history and the uncommitted changes (push, pull request and weekly); it also runs for documentation-only changes |
| **Pages** | `main` の `site/` の変更で、紹介のページを GitHub Pages に出す。リポジトリが非公開の間は、ジョブを飛ばして何もしない / Publishes the project page (`site/`) to GitHub Pages when it changes on `main`. While the repository is private, the jobs are skipped and nothing happens |
| **Workflow lint** | actionlint と zizmor でワークフローを検査 / actionlint and zizmor over the workflows |
| **Landing page series** | 紹介ページのシリーズの欄が、`scripts/landing/shared/` の写しのとおりかを検査 / checks that the series section of the project page matches the copy in `scripts/landing/shared/` |
| **Dependabot auto-merge** | Dependabot の PR のうち minor と patch だけ（名前が `-review` で終わる確認用のグループを除く）に自動マージを有効にする。マージは `CI success` が通ってから。チェックアウトしないので、更新したパッケージのコードは動かさない / Enables auto-merge only for the minor and patch updates in Dependabot's pull requests (not for the groups whose name ends with `-review`, which are for review); the merge waits for `CI success`. It does not check out the code, so updated packages' code never runs there |
| **Release** | `v*` タグで CI を再実行し、5 ターゲットをビルド。インストーラと Portable 版（Windows / Linux）を、`SHA256SUMS.txt`・署名付きの build provenance・SBOM（とその証明）を添えて公開（[リリース / Releases](#リリース--releases)） / On a `v*` tag, reruns CI and builds five targets, then publishes the installers and portable builds (Windows and Linux) with `SHA256SUMS.txt` and signed build provenance |

Release のビルドと Release が呼び出す CI では、配布物と公開前の検査を守るために依存やビルドのキャッシュを使いません。単独で実行する CI では従来どおりキャッシュを使います。
The Release builds and the CI jobs called by Release disable dependency and build caches to protect the distributed files and the checks before publication. Standalone CI continues to use its caches.

GitHub Actions は commit SHA で固定し、Dependabot が毎週更新を提案します。minor と patch の更新は、CI が通ると自動でマージされます（Cargo・GitHub Actions。メジャー更新と Slint の minor 更新は確認の要るプルリクエストとして届き、自動ではマージされません。[依存の更新](#依存の更新--updating-dependencies)）。
GitHub Actions are pinned to commit SHAs, and Dependabot proposes updates weekly. Minor and patch updates are merged automatically once CI passes (Cargo and GitHub Actions; major updates and Slint minor updates arrive as pull requests for review and are not merged automatically, see [Updating dependencies](#依存の更新--updating-dependencies)).

## 供給網の検査と SBOM / Supply-chain checks and the SBOM

秘密情報の検査・ワークフローの検査・SBOM の道具は npm の依存ではなく、**公式の GitHub のリリースの実行ファイル**です。版と SHA-256 は [`scripts/tools/tools.json`](scripts/tools/tools.json) にあり、CI も手元も同じ版を使います（betterleaks v1.10.0・actionlint v1.7.12・shellcheck v0.11.0・zizmor v1.32.0・cargo-cyclonedx 0.5.10・cyclonedx-cli v0.33.1）。第三者の GitHub Action は使いません。
The secret scanner, the workflow linters and the SBOM tools are not npm dependencies: they are the executables from each tool's official GitHub release. Versions and SHA-256 sums are in [`scripts/tools/tools.json`](scripts/tools/tools.json), and CI and your machine use the same ones (betterleaks v1.10.0, actionlint v1.7.12, shellcheck v0.11.0, zizmor v1.32.0, cargo-cyclonedx 0.5.10, cyclonedx-cli v0.33.1). No third-party GitHub Action is used.

```sh
node scripts/tools/install.js betterleaks actionlint shellcheck zizmor cargo-cyclonedx cyclonedx   # 公式のリリースを取り、SHA-256 を照合して .tools/bin/ に置く / downloads from the official releases, checks the SHA-256 and writes to .tools/bin/
npm run secrets
npm run lint:workflows        # GH_TOKEN=$(gh auth token) npm run lint:workflows で GitHub への問い合わせも / add GH_TOKEN for the checks that ask GitHub
npm run sbom                  # 結果は sbom/ (Git には入れない) / output goes to sbom/ (not committed)
```

道具は `.tools/bin/`・環境変数 `HAYATE_TOOLS_DIR`・`PATH` の順に探します。版が違うものは使わず、入手と照合のしかたを案内して止まります。上げるときは、`tools.json` の版・資産の名前・SHA-256 を一緒に直します（公式の `checksums` か、リリースの資産の digest と照合します）。
The tools are looked up in `.tools/bin/`, `HAYATE_TOOLS_DIR` and `PATH`, in that order. A tool of another version is not used: the script explains how to get and verify the right one and stops. To upgrade, change the version, asset name and SHA-256 in `tools.json` together (check them against the official `checksums` or the release asset digests).

- **秘密情報**: 設定は [`.betterleaks.toml`](.betterleaks.toml)。許可リストには、秘密情報ではないと確かめたものだけを、理由つきで足します。見つけたら、消したり履歴を書き換えたりする前に場所と種類を確かめ、本物なら失効させます（値は報告に書きません）。 / **Secrets**: configured in [`.betterleaks.toml`](.betterleaks.toml). Add to the allowlist only what you have confirmed is not a secret, with the reason. If something is found, identify its place and kind before touching it, and revoke it if it is real (never write the value into a report).
- **ワークフロー**: 直さない検出は [`.github/zizmor.yml`](.github/zizmor.yml) に理由を書いて除外します。GitHub Actions は commit SHA で固定します。 / **Workflows**: findings that are deliberately not fixed are excluded in [`.github/zizmor.yml`](.github/zizmor.yml) with the reason. GitHub Actions are pinned to commit SHAs.
- **SBOM**: Rust のクレートと同梱のフォント（読書 UDゴシック）を、プラットフォームごとに CycloneDX 1.6 の JSON にします（`<アプリ>-<版>-<platform>.cdx.json`）。cargo-cyclonedx で作り、cyclonedx-cli の `merge` で 1 つにまとめ、`validate` にかけ、`cargo tree` で求めた実際にビルドする依存と突き合わせて、開発用の依存・ほかの OS だけの依存が入っていないことを確かめます。`THIRD_PARTY_LICENSES.txt` との食い違いは知らせます。 / **SBOM**: one CycloneDX 1.6 JSON per platform (`<app>-<version>-<platform>.cdx.json`) with the Rust crates and the bundled font (Dokusho UD Gothic). It is built with cargo-cyclonedx, merged with cyclonedx-cli's `merge`, run through `validate`, and compared with the dependencies `cargo tree` says are actually built, so that development-only and other-OS-only dependencies are not in it. Differences from `THIRD_PARTY_LICENSES.txt` are reported.
- **証明**: リリースのワークフローが、プラットフォームごとの SBOM をそのプラットフォームの成果物に結び付けて [`actions/attest`](https://github.com/actions/attest) で証明します（`id-token`・`attestations` の権限は `attest-sbom` ジョブだけ）。確かめ方は [SECURITY.md](SECURITY.md#検証済みのリリース--verifying-releases)。 / **Attestation**: the release workflow attests each platform's SBOM for that platform's files with [`actions/attest`](https://github.com/actions/attest) (only the `attest-sbom` job has `id-token` and `attestations`). See [SECURITY.md](SECURITY.md#検証済みのリリース--verifying-releases) for how to verify.

## 依存の更新 / Updating dependencies

依存は、Dependabot が毎週開くプルリクエストの自動マージと、手元での更新の 2 つの方法で更新します。
Dependencies are updated in one of two ways: the pull requests Dependabot opens every week, which are merged automatically, or a local update.

**Dependabot** は、毎週月曜の 9 時（JST）に、Cargo と GitHub Actions のそれぞれについて、minor と patch の更新を 1 つのプルリクエストにまとめて開きます（npm の依存は無い。公開前の間、非公開のリポジトリでは CI を動かさず、Dependabot も今の依存を見られないので、下の手元の更新を使います）。メジャー更新は種類ごとに `cargo-major-review` などの、Slint の minor と major は `slint-review` の、名前が `-review` で終わるグループの 1 つのプルリクエストにまとめて開き、自動ではマージしません。1 つずつプルリクエストが立つと、そのたびに CI が Windows・macOS を含めてまるごと動くためです。Slint の patch は個別のプルリクエストとして自動でマージします。Slint は `Cargo.toml` で `=` に固定してあり（winit のウィンドウを直接触るため）、Dependabot は `=` の固定を新しい版に書き換えるので、分けなければ Rust の最低版（Slint 1.19 は 1.95）を上げる更新が、自動でマージされるまとめに混ざります。
Every Monday at 09:00 JST Dependabot opens one pull request per ecosystem (Cargo, GitHub Actions) that groups the minor and patch updates (there are no npm dependencies). Major updates go into one pull request per kind of dependency (such as `cargo-major-review`), and Slint minor and major updates into `slint-review`: groups whose name ends with `-review` are not merged automatically, because a pull request per update would run the whole CI, Windows and macOS included, each time. Slint patch updates are opened as individual pull requests and merged automatically. Slint is pinned with `=` in `Cargo.toml` because the app touches the winit window directly; Dependabot rewrites an `=` pin to the new version, so without the separate group a Slint update that raises the minimum Rust version (1.95 for Slint 1.19) would be mixed into the grouped pull request that is merged automatically.

1. **Dependabot のプルリクエストは、自動でマージされる。** minor と patch の更新は、`CI success`（E2E を含む）が通ると、**Dependabot auto-merge** が有効にした自動マージで `main` に入ります。落ちたプルリクエストは自動ではマージされません。CI の **Third-party licenses** が落ちたら、依存の組が変わって `THIRD_PARTY_LICENSES.txt` が古くなっています（Dependabot は作り直さないので、パッケージが増えた・減った・ライセンスが変わった週に起きます）。ジョブの要約に足りないパッケージが出ます。そのブランチで作り直して push すると、CI が通った時点で自動マージが進みます。それ以外の失敗は、人が原因を調べます。 / **Dependabot pull requests are merged automatically.** Once `CI success` (including the E2E tests) passes, the auto-merge enabled by **Dependabot auto-merge** brings the minor and patch updates into `main`. A pull request whose CI fails is not merged automatically. If **Third-party licenses** fails, the set of dependencies changed and `THIRD_PARTY_LICENSES.txt` is stale (Dependabot does not regenerate it; this happens in weeks when packages are added, removed or change license). The job summary lists what is missing. Regenerate it on that branch and push, and the auto-merge proceeds once CI passes. Investigate any other failure by hand:

   ```sh
   gh pr checkout <number>
   npm run licenses
   git add THIRD_PARTY_LICENSES.txt && git commit -m "chore: THIRD_PARTY_LICENSES.txt を作り直す" && git push
   ```

   このチェックは、書き込みの権限を持たない（Dependabot が起こすワークフローのトークンは読み取りだけです）ので、自動では直しません。更新したパッケージのコードが動く場所に、書き込みの権限を渡さないためです。人が push すれば、CI が最初からやり直されます。自動マージを有効にするジョブは書き込みの権限を持ちますが、チェックアウトせず、コミットのメッセージを API で読むだけで、パッケージのコードは動かしません。 / The check has no write access (a workflow started by Dependabot gets a read-only token) and does not fix the file itself, so no write permission is ever handed to a place where freshly updated packages' code runs. Your push reruns CI. The job that enables auto-merge does have write access, but it does not check out the code and only reads the commit messages through the API, so no package code runs in it.

2. **手元で更新する。** CI の枠が無いときや、公開前はこちらを使います。 / **Updating locally**, for when there are no CI minutes and before the repositories are public:

   ```sh
   npm run deps:update              # --no-check で、最後の npm run check を飛ばす / skip the final npm run check
   ```

   `cargo update`（`Cargo.lock`）、`npm run licenses`、`npm run check` の順に動かし、最後に次を表示します（失敗しても止まらず、確かめられなかったものはそう書きます）。 / It runs `cargo update`, `npm run licenses` and `npm run check`, then prints:
   - 範囲の外にある新しい版（`cargo update --dry-run` の `available`）。メジャー更新と、`=` で固定した Slint の新しい版です / newer versions outside the ranges (the `available` lines of `cargo update --dry-run`): the major updates and any newer Slint, which is pinned with `=`
   - `cargo deny check` の結果。入っていなければ「確かめられなかった」と出ます / the result of `cargo deny check`; if it is not installed it says it could not check

   結果は 1 つのコミットにします。 / Commit the result as one commit.

3. **メジャー更新と Slint は 1 つずつ。** Dependabot の `-review` のプルリクエストは、確認のために届くもので、マージしません。変更履歴を読んで、ここで 1 つずつ上げ、上げ終えたらプルリクエストを閉じます。上の一覧から、影響の小さいものから順に、1 つ上げるごとに別のコミットにします。 / **Major updates and Slint, one at a time.** The Dependabot pull requests in a `-review` group are there for review and are not merged: read the changelogs, apply the updates here one at a time, and close the pull request when you are done. Take them from the list above, smallest impact first, one commit each:
   - 移行の手引きと CHANGELOG を読み（このアプリが使う機能に関わる破壊的変更だけでよい）、`Cargo.toml` の範囲を直して `cargo update -p <crate>` で上げます。 / Read the migration guide and changelog (only the breaking changes that touch what the app uses), then edit the range in `Cargo.toml` and run `cargo update -p <crate>`.
   - `npm run licenses`・`npm run check`・`cargo deny check` を通し、画面に関わるものは `npm run test:e2e` と見本のスクリーンショット（[AGENTS.md](AGENTS.md#動作確認アプリを動かして確かめる)）も確かめます。 / Run `npm run licenses`, `npm run check` and `cargo deny check`; for anything that touches the UI also `npm run test:e2e` and the sample screenshots.
   - Slint は `slint` と `slint-build` の版をそろえます。`unstable-winit-030` で winit の API を触る `src/ui/window_state.rs`・`src/ui/mod.rs` が同じに動くか（ウィンドウの位置と大きさの復元、2 つ目の起動で前に出す動き、フォルダを選ぶダイアログ）も確かめます。 / For Slint keep `slint` and `slint-build` on the same version, and check that the winit-facing code in `src/ui/window_state.rs` and `src/ui/mod.rs` still works (window position and size restore, raising the first window on a second launch, the folder dialog).
   - 直せない・直すのが大きすぎるときは、上げずに戻し、理由をコミットのメッセージに書きます。 / If it cannot be fixed cheaply, revert it and write the reason in the commit message.

`rust-version`（Cargo.toml、CI の msrv ジョブ、README、CONTRIBUTING、AGENTS で揃える）は、更新に必要になったときだけ、必要な最小の値に上げます。
Raise `rust-version` (kept in step across `Cargo.toml`, the msrv job, the READMEs, CONTRIBUTING and AGENTS) only when an update needs it, and only to the smallest value that works.

## 翻訳 / Translations

新しい言語を希望する場合は、Issue でお知らせください。以下はコラボレーター向けの手順です。 / To ask for a new language, open an issue. The steps below are for collaborators.

画面の文言は `ui/*.slint` に `@tr("…")` で英語で書き、訳は `translations/<言語>/LC_MESSAGES/hayate-library.po`（gettext の形式）に置きます。訳はビルドのときに実行ファイルに埋め込まれます。Rust 側は文言を持たず、エラーコード（`src/error.rs` の `UserError`）だけを返し、`ui/messages.slint` が文言にします。

UI strings are written in English with `@tr("…")` in `ui/*.slint`, and translations live in `translations/<language>/LC_MESSAGES/hayate-library.po` (gettext format), embedded into the executable at build time. The Rust side returns error codes only (`UserError` in `src/error.rs`), which `ui/messages.slint` turns into text.

1. `translations/ja/` を `translations/<言語コード>/`（例: `fr`）にコピーして、`msgstr` を翻訳します。`Language:` と `Plural-Forms:` の行もその言語に合わせます。 / Copy `translations/ja/` to `translations/<code>/` (for example `fr`) and translate the `msgstr` lines; set the `Language:` and `Plural-Forms:` headers for the language.
2. `src/ui/i18n.rs` の `LANGUAGES` に、言語のコード・その言語自身で書いた名前（例: `Français`）・日付の書き方を 1 つ加えます。設定画面の選択肢と保存する値は、ここから作られます。 / Add one entry to `LANGUAGES` in `src/ui/i18n.rs`: the code, the language's name written in that language (for example `Français`), and how it writes dates. The language menu in Settings and the saved preference are built from this list.
3. 訳の無い文言、`translations/` と `LANGUAGES` の食い違い、文言の無いエラーコードは `npm test` で検出されます。 / `npm test` catches strings without a translation, a mismatch between `translations/` and `LANGUAGES`, and error codes without a message.

数で形が変わる文言は `@tr("{n} book" | "{n} books" % count)` のように書き、`.po` では `msgid_plural` と `msgstr[0]`・`msgstr[1]` … にします。
Strings that change with a number are written as `@tr("{n} book" | "{n} books" % count)`, and translated with `msgid_plural` and `msgstr[0]`, `msgstr[1]` … in the `.po` file.

## Pull Request

Pull Request はコラボレーターからのみ受け付けています。コラボレーター以外からのものは、内容にかかわらずクローズします。新しい機能や大きな変更は、先に Issue で方針を決めてから始めます。 / Pull requests are accepted from collaborators only; others are closed regardless of their content. Settle the approach for new features and larger changes in an issue first.

1. `main` からブランチを作成します。 / Branch off `main`.
2. 変更に合わせてテストを追加・更新します。Rust 側は各モジュールの `#[cfg(test)]`、画面の通しの確認は `e2e/` にあります。 / Add or update tests: Rust modules carry `#[cfg(test)]` blocks, and `e2e/` drives the whole app.
3. `npm run check` が通ることを確認します。 / Make sure `npm run check` passes.
4. 利用者に見える変更は、README（日本語・英語の両方）も更新します。 / Update both READMEs for user-visible changes.
5. コミットメッセージは [Conventional Commits](https://www.conventionalcommits.org/ja/v1.0.0/) の形式（`feat:`・`fix:`・`docs:` など）でお願いします。 / Use [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:` …).

書籍のメタデータは信頼できないデータです。画面では `Text` の文字として出すだけにし、マークアップとして解釈する要素（`StyledText`・`@markdown`）には渡さないでください。説明文の HTML は `src/ui/html_text.rs` で文字に直してから出します。

Book metadata is untrusted. Show it only as plain text in `Text` elements, never through anything that interprets markup (`StyledText`, `@markdown`). Description HTML is turned into text by `src/ui/html_text.rs` first.

CI の `CI success` がすべてのチェックをまとめています。文書（README・CONTRIBUTING・AGENTS・SECURITY・`docs/`）だけを変えた Pull Request では、ビルドとテストを省きます。
The `CI success` check aggregates every job. Pull requests that only touch documentation (README, CONTRIBUTING, AGENTS, SECURITY, `docs/`) skip the builds and tests.

## 紹介のページ / Project page

`site/` は Hayate Library の紹介のページ（日本語が `site/index.html`、英語が `site/en/index.html`）で、静的な HTML・CSS・画像だけです。`scripts/landing/build.py`（アプリごとの文言は `content.py`）が作り、生成した `site/` をコミットします。手で書き換えません。
`site/` is the project page for Hayate Library (Japanese at `site/index.html`, English at `site/en/index.html`), made only of static HTML, CSS and images. `scripts/landing/build.py` (the wording is in `content.py`) generates it, and the generated `site/` is committed. Do not edit it by hand.

```sh
# ImageMagick の magick が要る (リポジトリの依存ではない)
python3 scripts/landing/build.py
```

- 文字は読書 UD で、字体のファイルは `site/` に置かず、dokusho-ud-fonts の GitHub Pages が配る、字ごとに分けた字体のファイル（以下、塊）を指す CSS を読み込みます。 / The page text is Dokusho UD; the font files are not kept in `site/`, and the page loads the CSS, served by the GitHub Pages of dokusho-ud-fonts, that points to font files split by character (hereafter "chunks").
- ページに出る字が増えたときは、dokusho-ud-fonts で塊を作るワークフロー `pages.yml` を動かして作り直すまで、増えた字のために余分な塊が読まれます。 / When the characters on the page increase, extra chunks are loaded for the new characters until `pages.yml`, the workflow in dokusho-ud-fonts that builds the chunks, is run to rebuild them.
- 字体の CSS が読めないときの表示は、代わりの字体です。 / When the font CSS cannot be loaded, the page is shown in a fallback font.
- リンクはすべて相対で、字体の CSS のほかに外から読むものは無いので、`/hayate-…/` のサブパスの下でも動きます。 / Every link is relative and nothing is loaded from outside except the font CSS, so the page works under the `/hayate-…/` subpath.
- スクリーンショットは `docs/` の PNG を WebP にして置きます。画面を変えて `npm run screenshots` で撮り直したら、`build.py` も動かします。 / Screenshots are the PNGs in `docs/`, converted to WebP. After retaking them with `npm run screenshots`, run `build.py` again.
- 確かめるには、`python3 -m http.server --bind 127.0.0.1` を `/hayate-library/` のサブパスに見立てて置き、明・暗と 360px の幅で見ます。 / To check it, serve the folder under a `/hayate-library/` subpath with `python3 -m http.server --bind 127.0.0.1` and look at it in light, dark and at 360px.
- シリーズの欄（ページの上の行き来と、ページの最後のカード）は、hayate-shared リポジトリの `landing/` の写しが組みます。写しは `scripts/landing/shared/` にあり、写した元のコミットを `SOURCE` に書いてあるので、手では直しません。シリーズの一覧や印を変えるときは、hayate-shared の `main` で変えてから、そこで `python3 landing/sync.py put` に置き先として `scripts/landing/shared` を渡して写しと `SOURCE` を置き直し、`build.py` で `site/` を作り直します。`python3 scripts/landing/check.py` は、写しが `SOURCE` の記録どおりであることと、`site/` のシリーズの欄が写しから組んだものと同じであることを確かめ、CI の **Landing page series** も同じ検査を動かします。 / The series section (the row of links at the top of the page and the cards at the bottom) is built from a copy of `landing/` in the hayate-shared repository. The copy is in `scripts/landing/shared/`, and `SOURCE` records the commit it was copied from, so do not edit it by hand. To change the list of products or a mark, change it on `main` in hayate-shared, run `python3 landing/sync.py put` there with `scripts/landing/shared` as the destination to put the copy and `SOURCE` again, and regenerate `site/` with `build.py`. `python3 scripts/landing/check.py` checks that the copy is as `SOURCE` records and that the series section in `site/` is the same as the one built from the copy, and **Landing page series** in CI runs the same check.
- [Pages ワークフロー](.github/workflows/pages.yml) は、`site/` をそのまま包んで GitHub Pages に出します。リポジトリが非公開の間は、どのジョブも飛ばされて何もしません。 / The [Pages workflow](.github/workflows/pages.yml) packages `site/` as is and deploys it. While the repository is private, every job is skipped.
- **公開するとき**: リポジトリを公開した後、Settings → Pages の Source を「GitHub Actions」にし、Actions の Pages を手動で 1 度動かします（以降は `site/` が `main` で変わるたびに動きます）。公開 URL は `https://hayatedayon.github.io/hayate-library/` です。 / **When publishing**: after making the repository public, set Settings → Pages → Source to "GitHub Actions" and run the Pages workflow once by hand (after that it runs whenever `site/` changes on `main`). The public URL is `https://hayatedayon.github.io/hayate-library/`.

## リリース / Releases

Hayate Reader と Hayate Library は、同じ日に同じ版を公開します。
公開前の確認と、メンテナーの確認を取ってマージ・タグ付けする手順は、[リリースの手順](docs/RELEASING.md) を参照してください。
ワークフローが作る本文は仮のもので、公開直後に tsuzuri で書いたリリースノートへ差し替えます。

Hayate Reader and Hayate Library release the same version on the same day. See the [release guide](docs/en/RELEASING.md) for pre-release checks and for getting the maintainer’s confirmation before merging and tagging. The workflow generates a temporary description, which is replaced with the release notes written with tsuzuri immediately after publication.

## ライセンス / License

コラボレーターによる変更は、このプロジェクトと同じ [MIT ライセンス](LICENSE)で提供されるものとします。名称とロゴ・アイコンは MIT ライセンスの対象外です（[TRADEMARKS.md](TRADEMARKS.md)）。

Changes contributed by collaborators are licensed under the project's [MIT License](LICENSE). The names, logos and icons are not covered by it (see [TRADEMARKS.md](TRADEMARKS.md)).
