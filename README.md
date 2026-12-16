<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
    <img src="docs/logo.svg" height="88" alt="Hayate Library">
  </picture>
</h1>

Hayate Library は手元の電子書籍を本棚に並べて探せるアプリです。
calibre などで管理しているライブラリのフォルダも、EPUB やコミックを置いたフォルダも登録できます。
Windows・macOS・Linux に対応した軽量なアプリです。

[![CI](https://github.com/hayatedayon/hayate-library/actions/workflows/ci.yml/badge.svg)](https://github.com/hayatedayon/hayate-library/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/hayatedayon/hayate-library?sort=semver&display_name=tag)](https://github.com/hayatedayon/hayate-library/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/hayatedayon/hayate-library/total)](https://github.com/hayatedayon/hayate-library/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
<br>
![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-555)
[![Rust](https://img.shields.io/badge/Rust-1.96%2B-DEA584?logo=rust&logoColor=white)](https://www.rust-lang.org)

<a href="https://slint.dev"><img src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png" alt="Made with Slint" height="48"></a>

**日本語** | [English](README.en.md)

[インストール](#-インストール) · [使い方](#-使い方) · [特長](#-特長) · [利用ガイド](docs/usage.md) · [紹介ページ](https://hayatedayon.github.io/hayate-library/) · [開発](#%EF%B8%8F-開発)

## 📦 インストール

[リリースページ](https://github.com/hayatedayon/hayate-library/releases/latest)から、お使いの OS に合うファイルをダウンロードしてください。

0.1.1 以降の配布ファイル名には、アプリ名、バージョン、OS、CPU の順に情報が並びます。Windows のインストーラには `-setup`、ポータブル版には `-portable` が付きます。Mac は Apple シリコン向けが `macos-arm64`、Intel 向けが `macos-x64` です。ポータブル版は Windows なら `-portable.zip`、Linux なら `-portable.tar.gz` を選びます。

| OS | ファイル | 必要環境 |
| --- | --- | --- |
| Windows（x64） | `.msi` または `.exe`（NSIS インストーラ） | Windows 10 以降 |
| Windows（32 ビット） | 名前に `x86` が付いた `.msi` または `.exe` | Windows 10（32 ビット版） |
| macOS（Apple Silicon / Intel） | `.dmg` | macOS 10.15 以降 |
| Linux（x64） | `.deb` / `.rpm` / `.AppImage` | glibc 2.35 以降（Ubuntu 22.04 相当）、X11 または Wayland |
| Windows / Linux（インストール不要） | `…-portable.zip` / `…-portable.tar.gz` | 上と同じ |

> [!NOTE]
> 配布物にコード署名がないため、macOS と Windows では初回起動時に確認画面が表示されます。
>
> - macOS では「システム設定」の「プライバシーとセキュリティ」（macOS 12 以前では「システム環境設定」の「セキュリティとプライバシー」）を開き、「このまま開く」を選んでください。
> - Windows では確認画面の「詳細情報」を開き、「実行」を選んでください。

<details>
<summary>動作確認の状況</summary>

- Linux と Windows（64 ビット・32 ビット）で動作を確認しました。
- macOS 版は GitHub Actions でビルドとテストを行っていますが、実機での動作は未確認です。
- macOS で試した方は、[Issues](https://github.com/hayatedayon/hayate-library/issues/new/choose) から動作結果をお知らせください。

</details>

<details>
<summary>配布形式ごとの補足</summary>

各 OS 向けのインストーラだけで使え、Node.js やブラウザ、WebView などを別に入れる必要はありません。
画面の描画には [Slint](https://slint.dev) を使い、OpenGL が使えない環境ではソフトウェア描画を使えます（Linux での指定方法は [トラブルシューティング](docs/usage.md#トラブルシューティング) を参照）。

- USB メモリなどから使う場合は、実行ファイルが一つ入った Portable 版を選んでください。
  Portable 版は、インストールやレジストリへの書き込みなしで、展開した実行ファイルをそのまま起動できます。
  設定とキャッシュは、通常版と同じユーザーのデータフォルダに保存します。
- Linux の `.deb` と `.rpm` を選ぶと、パッケージマネージャーが fontconfig などの必要なライブラリも一緒に入れます。
  `.AppImage` は、デスクトップ環境に入っている fontconfig、FreeType、X11 または Wayland のライブラリを使います。
- Linux でフォルダを選ぶダイアログには、GNOME や KDE などに初めから入っている xdg-desktop-portal を使います。
  ダイアログが使えないときは、入力欄にフォルダのパスを入れてライブラリの場所を指定できます。
- EPUB を OS の既定のアプリで開くには、`.epub` を EPUB リーダーに関連付けてください。
  日本語の縦書きで読むなら、姉妹アプリの [Hayate Reader](https://github.com/hayatedayon/hayate-reader) がおすすめです。

</details>

## 🚀 使い方

1. 初回起動時に表示されるライブラリの設定画面で、**フォルダを選択** から管理ソフトのライブラリや EPUB・コミックを置いたフォルダを選び、**保存してスキャン** を押します。
2. 表紙の一覧で本を選び、ZIP 以外の本は **アプリで開く** を押すと OS の既定のアプリで開けます（[本を開くときの確認](docs/usage.md#本を開くときの確認)を参照）。
   - Hayate Reader が見つかった場合は、ボタンが **Hayate Reader で開く** に変わります。
   - ZIP 以外の本は、隣の **ほかのアプリで開く** を押すと OS の既定のアプリでも開けます。

設定の「情報」タブでバージョンを確認し、「報告用にコピー」で報告に必要な情報をコピーできます。

### [利用ガイド](docs/usage.md)

<details>
<summary>利用ガイドの目次</summary>

- [ライブラリの構成](docs/usage.md#️-ライブラリの構成)
- [読書の進み具合と記録](docs/usage.md#読書の進み具合と記録)
- [端末間の同期](docs/usage.md#端末間の同期)
- [データの保存場所](docs/usage.md#データの保存場所)
- [セキュリティ](docs/usage.md#-セキュリティ)
- [⚠️ 既知の制限](docs/usage.md#️-既知の制限)
- [トラブルシューティング](docs/usage.md#トラブルシューティング)
- [配布ファイルの検証](docs/usage.md#配布ファイルの検証)

</details>

## ✨ 特長

<img src="docs/screenshot-library.png" alt="ライブラリ画面" width="860">

<details>
<summary>書籍の詳細・しおりとマーカー・リスト表示</summary>

![書籍の詳細](docs/screenshot-detail.png)

![Hayate Reader で付けたしおり・メモ・マーカーの一覧](docs/screenshot-marks.png)

![リスト表示](docs/screenshot-list.png)

</details>

<sub>画面にはパブリックドメインの作品を並べ、表紙と書誌は見本として作りました。</sub>

### 📚 calibre のライブラリも、本を置いただけのフォルダも

`metadata.opf`（タイトル・著者・シリーズ・タグ・出版社・説明）と表紙画像を直接解析します。calibre などの電子書籍管理ソフトのライブラリも、そのソフトを入れずにフォルダを選ぶだけで開けます。

管理ソフトを使っていなくても、EPUB やコミック（`.cbz`）を置いたフォルダなら、本のファイルの中から書誌と表紙を読んで並べます。小説と漫画のように、複数のライブラリを登録して切り替えられます。

青空文庫のテキスト（`.txt`）も、そのままフォルダに置けば表題と著者を読んで並べます。青空文庫が配っている `.zip` や、画像を入れたコミックの `.zip` も、中身を見て本として並べます。

### 🔎 日本語でも使える部分一致検索

2 文字以下でも探せます。3 文字以上の検索には SQLite FTS5 の trigram トークナイザを使います。タグ・著者・出版社・読書状態での絞り込みと組み合わせられます。

### 🗂️ シリーズごとにまとめて表示

漫画のようなシリーズを 1 冊分の表紙にまとめ、開くと巻数順に並べます。書誌にシリーズが無い本も「はやて探偵団 10 (はやてコミックス)」のようなタイトルから推測します。シリーズを開くと「続きを読む」で次に読む巻が、本の詳細には次の巻が出ます。

### ⚡ 冊数が多くても軽快

スキャンは差分だけを行い、変更の無い本は読み込みも解析もしません。表紙は表示するカードの大きさに合わせて縮めます。

<details>
<summary>表紙の保存と表示の仕組み</summary>

一度表示した表紙はしばらく使い回すので、前の棚に戻ったときに元の画像を読み直す手間が減ります。縮小した表紙をディスクに残す設定なら、次の起動時にも使えます。ライブラリに足した本の表紙は、スキャンのあと裏で先に縮めておきます。

何万冊を下までスクロールしても、描くのは画面の近くの本だけです。今見ている本の表紙から先に出し、使い終えたメモリは解放します。

</details>

### 📖 お使いのリーダーで開く

[Hayate Reader](https://github.com/hayatedayon/hayate-reader) が入っていればそのアプリで、なければファイルの種類に関連付けた OS の既定のアプリで本を開きます。`.zip` に入った本を開くには Hayate Reader が必要です。

Hayate Reader で読んだ本は、どこまで読んだかが表紙に表示され、詳細のボタンが「続きを読む」に変わります。Reader で付けたしおり・メモ・マーカーも詳細に並び、その位置から開けます。本のフォルダの名前が変わっても（管理ソフトで題名を直したときなど）、読書の記録は本に付いていきます。

読書の記録では、同じ本の読了を日ごとに 1 回まで数えます。

### 🔒 ローカルで完結、多層の防御

ネットワーク通信は行わず、HTTP サーバーも動かしません。細工された本のデータへの対策を重ねています（[セキュリティ](docs/usage.md#-セキュリティ)）。

同期に使うフォルダを選ぶと、アプリはそこに記録を書き、利用中の同期サービスがほかの端末にコピーします。Hayate 専用の同期サーバーはありません。

### 本棚に並べられる形式

<details>
<summary>形式ごとの条件を表示</summary>

| 形式 | 本棚に並べるもの |
| --- | --- |
| EPUB (`.epub`) / コミック (`.cbz`) | 本を置いただけでも書誌と表紙を読みます |
| 青空文庫形式のテキスト (`.txt`) | 先頭の凡例、または先頭・末尾の「底本：」があるもの |
| 青空文庫の `.zip` | 可視の `.txt` が 1 つで青空文庫形式のもの |
| MOBI・KFX・PDF・CBT (`.mobi`・`.azw3`・`.kfx`・`.pdf`・`.cbt` など) | 本を置いただけなら、先頭の印が合うものを並べます。書誌と表紙は読みません |
| コミックの `.zip` | `.txt` 無しで画像 1 枚以上、または全 `.txt` が非青空文庫形式で画像 10 枚以上 |
| 青空文庫形式ではない単独のテキストの `.zip`（画像 9 枚以下） | 並べません。Hayate Reader では開けます |

</details>

## 🛠️ 開発

ソースからのビルド、開発手順、アプリの構成、CI の検査項目、紹介ページ（`site/`）の作り方は [CONTRIBUTING.md](CONTRIBUTING.md) にまとめています。

## 🤝 コントリビューション

不具合の報告や機能の要望は、[Issues](https://github.com/hayatedayon/hayate-library/issues/new/choose) のテンプレートからお寄せください。
macOS での動作結果や、読み込めなかったライブラリの情報も歓迎します。

コード変更のプルリクエストは、コラボレーターからのみ受け付けています。
詳しくは [CONTRIBUTING.md](CONTRIBUTING.md) をご覧ください。

## 🧩 Hayate シリーズ

| | アプリ | できること |
| :---: | --- | --- |
| <img src="https://raw.githubusercontent.com/hayatedayon/hayate-reader/main/src-tauri/icons/128x128.png" width="40" alt=""> | **[Hayate Reader](https://github.com/hayatedayon/hayate-reader)** | 縦書き対応の EPUB・コミックリーダー。本を読む |
| <img src="icons/128x128.png" width="40" alt=""> | **Hayate Library**（このリポジトリ） | 電子書籍のライブラリや本のフォルダの本棚。本を探して、お使いのリーダーで開く |

## 📄 ライセンス

ソースコードは [MIT ライセンス](LICENSE)で提供しています（© hayatedayon）。

アプリの名称・ロゴ・アイコンは、MIT ライセンスの対象外です。
機能や見た目を変えた版を配布するとき、公式の名称やアイコンを使う許可がない場合は、名称・アイコン・アプリの識別子を変えてください。
詳しい条件は、インストーラと Portable 版にも同梱している [TRADEMARKS.md](TRADEMARKS.md) にあります。

画面の描画には [Slint](https://slint.dev) を [Slint Royalty-free License 2.0](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md) のもとで使っています。
その条件に従って、アプリの **設定** → **ライセンス** と、このページの「Made with Slint」で Slint を使っていることを示しています。

<details>
<summary>同梱ソフトウェアとライセンス</summary>

主な依存ライブラリの [rusqlite](https://github.com/rusqlite/rusqlite)、[quick-xml](https://github.com/tafia/quick-xml)、[rayon](https://github.com/rayon-rs/rayon)、[serde](https://github.com/serde-rs/serde) は、MIT または Apache-2.0 のもとで配布されています。
データベースに使う SQLite はパブリックドメインです。
実行ファイルには標準フォントとして [読書 UDゴシック](https://github.com/hayatedayon/dokusho-ud-fonts)（[SIL Open Font License 1.1](https://openfontlicense.org/)）を同梱しています。
ハングルや簡体字など、同梱フォントにない文字はシステムのフォントで表示します。

同梱ソフトウェアの著作権表示とライセンス条文は、[THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) またはアプリの「ライセンス」画面で確認できます。
このファイルはインストーラと Portable 版に同梱しています。
配布形式ごとのファイルの場所は次のとおりです。

- Windows：アプリのインストール先
- macOS：`Hayate Library.app/Contents/Resources`
- Linux（deb）：`/usr/lib/hayate-library`
- Linux（rpm）：`/usr/share/doc/hayate-library`
- Portable 版：実行ファイルと同じフォルダ

Linux の AppImage には libpng などのシステムライブラリが含まれ、ライセンスは AppImage 内とリリースの `BUNDLED_LIBRARIES.txt` に、ソースコードはリリースの `*_linux-x64-appimage-sources.tar` にあります。

</details>

Hayate Library は calibre から独立したプロジェクトで、calibre の開発者による提供や推奨は受けていません。
このページに記載した OS やソフトウェアの名称は、それぞれの権利者の商標または登録商標です。
