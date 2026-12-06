# Hayate Library の速度・RSS 測定

Linux で Node.js 26 を使い、リポジトリのルートで `cargo build --release --locked --features dev-tools` を実行して測定用のリリースビルドを作ります。

```sh
xvfb-run -a -s "-screen 0 1440x900x24" \
  node scripts/measure/measure-library.mjs target/release/hayate-library /path/to/library /path/to/work
xvfb-run -a -s "-screen 0 1440x900x24" \
  node scripts/measure/measure-library-rss.mjs target/release/hayate-library /path/to/library /path/to/work
```

起動と調べ直しは準備の 1 回を除く 5 回の中央値を出し、通し確認では `measure-library.mjs` の末尾に `--smoke` を付けると準備回と測定 1 回で終わります。
RSS は 2 万冊の一覧を末尾まで読み込んでから先頭と末尾を 40 往復する間に測り、最小値と最大値を KiB で出します。
アプリの設定とログは、指定した作業フォルダの下に実行ごとに作るフォルダへ保存します。

## 測定用の本棚

以前の測定で使った `library/` と生成スクリプト `make-library-fixture.mjs` は、引き継ぎ資料の `work/landing-redesign/measure/` にあります。
このスクリプトは架空の書誌と短い本文を入れた EPUB を 2 万冊生成し、そのうち半分に外付けの JPEG、3 割に EPUB 内の PNG を表紙として用意します。
`measure-library-rss.mjs` は一覧の両端を `Book01550` と `Series30 Vol50` で確かめるので、生成時は本の名前もそろえます。
