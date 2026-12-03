#!/usr/bin/env bash
# apt-get source のため、Ubuntu のアーカイブと Launchpad の PPA に deb-src を足す
# (scripts/licenses/appimage.sh がソースパッケージを取る)。
#
#   sudo scripts/licenses/deb-src.sh                        # /etc/apt に足す
#   APT_ETC=/etc/apt scripts/licenses/deb-src.sh /tmp/out   # 足すものを /tmp/out に書くだけ
#
# apt のソースには 1 行の形式 (sources.list・*.list) と deb822 の形式 (*.sources) があり、
# 新しい Ubuntu は deb822 を使う。GitHub のランナーのイメージは 1 行の形式で、アーカイブを
# ミラーの一覧 (`deb mirror+file:/etc/apt/apt-mirrors.txt …`) で指す。行にホスト名が出ないので、
# 一覧のファイルを読んで、Ubuntu のアーカイブの一覧かを確かめる。
#
# ほかのリポジトリ (Microsoft など) はソースパッケージを配っていないので足さない (apt-get
# update が落ちる)。Ubuntu Pro の ESM (esm.ubuntu.com) も、認証が要るので足さない。
#
# 足すものが 1 つも無ければ、見たソースを出して失敗する。後で apt-get source が版ごとに
# 落ちるより、ここで分かるほうがよい。
set -euo pipefail

etc="${APT_ETC:-/etc/apt}"
out="${1:-$etc/sources.list.d}"
export ARCHIVES='ubuntu\.com/|launchpadcontent\.net/|ppa\.launchpad\.net/'
export EXCLUDED='esm\.ubuntu\.com/'

# ソースの URI が、deb-src を足すアーカイブか。正規表現は環境で渡す (awk -v はバックスラッシュを
# 解釈してしまう)
is_archive='
  function is_archive(uri,   file, line, found) {
    if (uri ~ ENVIRON["EXCLUDED"]) return 0
    if (uri ~ /^mirror\+file:/) {
      file = substr(uri, length("mirror+file:") + 1)
      found = 0
      while ((getline line < file) > 0)
        if (line ~ ENVIRON["ARCHIVES"] && line !~ ENVIRON["EXCLUDED"]) found = 1
      close(file)
      return found
    }
    # ほかのミラーの方式 (mirror+http: など) は一覧を読めないので足さない
    if (uri ~ /^mirror/) return 0
    return uri ~ ENVIRON["ARCHIVES"]
  }'

# 1 行の形式。"deb [options] uri suite components" を deb-src にする
lines=$(
  for file in "$etc/sources.list" "$etc"/sources.list.d/*.list; do
    [ -e "$file" ] || continue
    awk "$is_archive"'
      /^deb[ \t]/ {
        i = 2
        if ($i ~ /^\[/) { while (i <= NF && $i !~ /\]$/) i++; i++ }
        if (is_archive($i)) { sub(/^deb/, "deb-src"); print }
      }
    ' "$file"
  done
)

# deb822 の形式。段落 (空行で区切る) ごとに、アーカイブを指していて切られていないものの
# Types を deb-src にする
stanzas=$(
  for file in "$etc"/sources.list.d/*.sources; do
    [ -e "$file" ] || continue
    awk "$is_archive"'
      BEGIN { RS = ""; ORS = "\n\n" }
      {
        n = split($0, fields, "\n")
        binary = 0; archive = 0; enabled = 1; text = ""
        for (i = 1; i <= n; i++) {
          if (fields[i] ~ /^Types:/) {
            if ((" " substr(fields[i], 7) " ") ~ /[ \t]deb[ \t]/) binary = 1
            fields[i] = "Types: deb-src"
          } else if (fields[i] ~ /^URIs:/) {
            m = split(substr(fields[i], 6), uris, /[ \t]+/)
            for (j = 1; j <= m; j++) if (uris[j] != "" && is_archive(uris[j])) archive = 1
          } else if (fields[i] ~ /^Enabled:[ \t]*no/) {
            enabled = 0
          }
          text = text (i > 1 ? "\n" : "") fields[i]
        }
        if (binary && archive && enabled) print text
      }
    ' "$file"
  done
)

if [ -z "$lines" ] && [ -z "$stanzas" ]; then
  echo "error: no Ubuntu archive or Launchpad PPA found in $etc to add deb-src for" >&2
  echo "Sources seen:" >&2
  for file in "$etc/sources.list" "$etc"/sources.list.d/*.list "$etc"/sources.list.d/*.sources; do
    [ -e "$file" ] || continue
    echo "== $file" >&2
    grep -vE '^[[:space:]]*(#|$)' "$file" >&2 || true
  done
  exit 1
fi

mkdir -p "$out"
if [ -n "$lines" ]; then
  printf '%s\n' "$lines" > "$out/deb-src.list"
  echo "== $out/deb-src.list"
  cat "$out/deb-src.list"
fi
if [ -n "$stanzas" ]; then
  printf '%s\n' "$stanzas" > "$out/deb-src.sources"
  echo "== $out/deb-src.sources"
  cat "$out/deb-src.sources"
fi
