# Hayate Library の速度・RSS 測定

Linux で Node.js 26 を使います。
測定用のリリースビルドは、リポジトリのルートで `cargo build --release --locked --features dev-tools` を実行して作ります。

```sh
xvfb-run -a -s "-screen 0 1440x900x24" \
  node scripts/measure/measure-library.mjs target/release/hayate-library /path/to/library /path/to/work
xvfb-run -a -s "-screen 0 1440x900x24" \
  node scripts/measure/measure-library-rss.mjs target/release/hayate-library /path/to/library /path/to/work
```

起動と調べ直しの時間は、準備の 1 回を除く 5 回の中央値を表示します。
通し確認だけなら、`measure-library.mjs` の末尾に `--smoke` を付けると、準備と測定を 1 回ずつ行います。
RSS の測定では、2 万冊の一覧を末尾まで読み込んだあと、一覧の先頭と末尾を 40 往復する間の最小値と最大値を KiB で表示します。
アプリの設定とログは、指定した作業フォルダに実行ごとのフォルダを作って保存します。

## 測定した環境の記録

`SLINT_BACKEND` など描画方式や測定結果を変える環境変数は設定せず、既定の設定で測ります。
比較測定では、描画方式の指定を変えると起動時間に 3〜4 倍ほどの差が出ました。
測定記録には、OS、CPU、メモリ、対象のコミット、ビルドの条件（コマンドと機能）、実際に使った描画方式を残します。
描画方式を環境変数で指定していない場合も、指定がなかったことを記録します。

## 測定用の本棚

架空の書誌と短い本文を入れた EPUB を 2 万冊用意し、半分には外付けの JPEG、3 割には EPUB 内の PNG を表紙として付けます。
`measure-library-rss.mjs` が一覧の両端を確認できるように、先頭と末尾のカードは `Book01550` と `Series30 Vol50` にします。
