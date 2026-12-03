#!/usr/bin/env bash
# ==================================================
# Linux の AppImage に入る、アプリ以外のものを書き出す (release.yml から使う)
# ==================================================
#
# cargo-packager (linuxdeploy) は、実行ファイルがリンクする共有ライブラリのうち、どの
# ディストリビューションにもあるもの (glibc・fontconfig・FreeType など) を除いたものを、
# リリースをビルドする Ubuntu のイメージからコピーする。それらのライセンスは、表示を
# (LGPL・GPL のものはソースコードも) 一緒に渡すことを求める。
#
#   scripts/licenses/appimage.sh <app.AppImage> <BUNDLED_LIBRARIES.txt> <sources.tar>
#
# - BUNDLED_LIBRARIES.txt: ファイルの元の Ubuntu のパッケージと、それぞれの
#   copyright ファイル (Debian の、著作権者とライセンスの記録)、そこから参照される
#   ライセンスの条文。最後に AppImage のランタイムと AppRun。リリースでは
#   AppImage の中と、その隣に置く
# - sources.tar: ライブラリのビルド元の Ubuntu のソースパッケージ。AppImage と
#   同じ場所でソースコードを渡すため。アーカイブから (`apt-get source`)、
#   アーカイブにもう無い版は Launchpad から取る
#
# AppImage をビルドした Ubuntu のランナーで動かす。ファイルを入れたパッケージを
# dpkg に聞き、apt-get source には deb-src の行が要る。
set -euo pipefail

if [ $# -ne 3 ]; then
  echo "usage: $0 <app.AppImage> <BUNDLED_LIBRARIES.txt> <sources.tar>" >&2
  exit 2
fi

root=$(realpath "$(dirname "$0")/../..")
vendored="$root/scripts/licenses/vendored"
app_name=$(sed -n 's/^product-name = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n1)
crate_name=$(sed -n 's/^name = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n1)
appimage=$(realpath "$1")
notice=$(realpath -m "$2")
sources=$(realpath -m "$3")

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# ファイルの先頭のランタイムが、FUSE なしで展開する
(cd "$work" && "$appimage" --appimage-extract >/dev/null)
appdir="$work/squashfs-root"
# ランタイムは、版をビルド元のコミットへのリンクで示す
runtime_version=$("$appimage" --appimage-version 2>&1 | sed -n 's/^AppImage runtime version: //p')

# ファイルを入れたパッケージ (1 行に "package:arch")。linuxdeploy が見つけた
# ライブラリは usr/lib の直下に置かれる。そのためライブラリは、システムの
# ライブラリのディレクトリでも名前で探す
owners() {
  local rel=$1 name
  name=$(basename "$rel")
  local paths=("/$rel")
  if [ "$2" = elf ]; then
    local dir
    for dir in /usr/lib/x86_64-linux-gnu /lib/x86_64-linux-gnu /usr/lib /lib; do
      [ -e "$dir/$name" ] || continue
      paths+=("$dir/$name" "$(realpath "$dir/$name")")
    done
  fi
  local path candidate out
  for path in "${paths[@]}"; do
    # /usr が統合されているので、dpkg はどちらのパスで覚えていることもある
    for candidate in "$path" "${path#/usr}" "/usr${path#/usr}"; do
      if out=$(dpkg -S "$candidate" 2>/dev/null); then
        package_names <<<"$out"
        return 0
      fi
    done
  done
  # ライブラリのディレクトリの下にあったものは、AppImage の中では別のディレクトリに
  # 移ることがある。どこかのライブラリのディレクトリにある同じ名前のファイルで探す
  if { [ "$2" = elf ] || [[ $rel == usr/lib/* ]]; } &&
    out=$(dpkg -S "*/$name" 2>/dev/null | grep -E ': /(usr/)?lib/'); then
    package_names <<<"$out"
    return 0
  fi
  return 1
}

# dpkg -S の "pkg1:amd64, pkg2:amd64: /path" の行から、1 行に 1 つのパッケージ
package_names() {
  grep -v '^diversion by ' | sed -n 's/^\(.*\): \/.*$/\1/p' | tr -s ', ' '\n' | sed '/^$/d'
}

is_elf() {
  [ "$(head -c 4 "$1" | od -An -tx1 | tr -d ' \n')" = 7f454c46 ]
}

declare -A packages=()
unowned_elf=()
unowned_other=()
while IFS= read -r -d '' file; do
  rel=${file#"$appdir"/}
  case "$rel" in
    # アプリ自身 (実行ファイル・リソース・デスクトップエントリ・アイコン)
    "usr/bin/$crate_name" | "usr/lib/$crate_name/"* | usr/share/applications/* | usr/share/icons/*) continue ;;
    # linuxdeploy が一部のライブラリと一緒にコピーする copyright ファイル
    usr/share/doc/*) continue ;;
  esac
  kind=other
  if is_elf "$file"; then kind=elf; fi
  if found=$(owners "$rel" "$kind"); then
    while IFS= read -r pkg; do packages[$pkg]=1; done <<<"$found"
  elif [ "$kind" = elf ]; then
    unowned_elf+=("$rel")
  else
    unowned_other+=("$rel")
  fi
done < <(find "$appdir/usr" -type f -print0)

if [ ${#unowned_other[@]} -gt 0 ]; then
  printf 'Not from a package (generated): %s\n' "${unowned_other[@]}"
fi
if [ ${#unowned_elf[@]} -gt 0 ]; then
  printf 'No package installed %s\n' "${unowned_elf[@]}" >&2
  echo "Find where these come from and add their licenses before releasing the AppImage." >&2
  exit 1
fi

mapfile -t names < <(printf '%s\n' "${!packages[@]}" | sort)
echo "The AppImage carries files from ${#names[@]} packages"

# パッケージ・版・ソースパッケージ・ソースの版 (タブ区切り)
dpkg-query -W -f='${binary:Package}\t${Version}\t${source:Package}\t${source:Version}\n' "${names[@]}" |
  sort >"$work/packages.tsv"
cut -f3,4 "$work/packages.tsv" | sort -u >"$work/sources.tsv"

# Launchpad からソースパッケージのファイルを取る。Launchpad には Ubuntu が
# 出したすべての版が残っている。アーカイブには最新の版しか無く、ランナーの
# イメージには古い版が入っていることがある
launchpad_source() {
  local api=https://api.launchpad.net/1.0 link urls url file
  link=$(curl -fsSL --retry 3 -G "$api/ubuntu/+archive/primary" \
    --data-urlencode ws.op=getPublishedSources --data-urlencode source_name="$1" \
    --data-urlencode version="$2" --data-urlencode exact_match=true |
    jq -r '.entries[0].self_link // empty') || return 1
  [ -n "$link" ] || return 1
  urls=$(curl -fsSL --retry 3 "$link?ws.op=sourceFileUrls" | jq -r '.[]') || return 1
  [ -n "$urls" ] || return 1
  for url in $urls; do
    # ファイル名はパーセントエンコードされている ("+" が %2B)
    file=$(basename "$url")
    curl -fsSL --retry 3 -o "$(printf '%b' "${file//%/\\x}")" "$url" || return 1
  done
}

# ソースパッケージを、アーカイブか、無ければ Launchpad から取る
mkdir "$work/sources"
while IFS=$'\t' read -r src version; do
  (cd "$work/sources" && apt-get source --download-only "$src=$version" >/dev/null 2>&1) && continue
  if ! (cd "$work/sources" && launchpad_source "$src" "$version"); then
    echo "Could not download the source package $src $version" >&2
    exit 1
  fi
done <"$work/sources.tsv"
tar -cf "$sources" -C "$work/sources" .

rule() { printf '%80s\n' '' | tr ' ' "$1"; }

{
  echo "$app_name - Libraries bundled in the Linux AppImage"
  echo "$app_name - Linux の AppImage に同梱しているライブラリ"
  echo
  echo "So that it runs without them installed, the AppImage carries the libraries"
  echo "listed here, unmodified, from Ubuntu $(. /etc/os-release && echo "$VERSION_ID ($VERSION_CODENAME)")."
  echo "Each is distributed under its own license, recorded below in the copyright"
  echo "file of the Ubuntu package it came from. The notices of the app itself and"
  echo "of the code compiled into it are in THIRD_PARTY_LICENSES.txt."
  echo
  echo "The source code of these libraries, as the Ubuntu source packages they were"
  echo "built from, is attached to the same release as the AppImage:"
  echo "$(basename "$sources"). It can also be downloaded from Ubuntu"
  echo "(https://launchpad.net/ubuntu/+source/<package>/<version>). The libraries"
  echo "are ordinary shared libraries: to use modified versions, extract the"
  echo "AppImage with --appimage-extract and replace the files in"
  echo "squashfs-root/usr/lib."
  echo
  echo "AppImage は、ライブラリを入れていない環境でも動くように、以下のライブラリを"
  echo "Ubuntu のパッケージから変更せずに同梱しています。各ライブラリはそれぞれの"
  echo "ライセンスで配布されており、その内容は元のパッケージの copyright ファイルとして"
  echo "以下に記します。アプリ自身とアプリに組み込んだコードの表示は"
  echo "THIRD_PARTY_LICENSES.txt にあります。"
  echo
  echo "これらのライブラリのソースコード（ビルド元の Ubuntu のソースパッケージ）は、"
  echo "AppImage と同じリリースに $(basename "$sources") として添付しています。"
  echo "Ubuntu からも入手できます（https://launchpad.net/ubuntu/+source/<パッケージ>/<版>）。"
  echo "ライブラリは通常の共有ライブラリです。変更したものを使うには、AppImage を"
  echo "--appimage-extract で展開し、squashfs-root/usr/lib のファイルを置き換えてください。"
  echo
  echo "Generated by scripts/licenses/appimage.sh."
  echo
  rule =
  echo "1. Source packages"
  rule =
  echo
  while IFS=$'\t' read -r src version; do
    echo "  $src $version  https://launchpad.net/ubuntu/+source/$src/$version"
  done <"$work/sources.tsv"
  echo
  rule =
  echo "2. Copyright files of the binary packages"
  rule =
  echo
  # 同じソースからできたパッケージは、同じ copyright ファイルを持つことが多い
  declare -A groups=() texts=()
  while IFS=$'\t' read -r pkg version _ _; do
    copyright="/usr/share/doc/${pkg%%:*}/copyright"
    if [ ! -f "$copyright" ]; then
      echo "No copyright file for $pkg ($copyright)" >&2
      exit 1
    fi
    key=$(sha256sum <"$copyright" | cut -d' ' -f1)
    groups[$key]+="  ${pkg%%:*} $version"$'\n'
    texts[$key]=$copyright
  done <"$work/packages.tsv"
  for key in "${!groups[@]}"; do printf '%s\t%s\n' "$(head -n1 <<<"${groups[$key]}")" "$key"; done |
    sort | cut -f2 | while read -r key; do
      rule -
      echo "Applies to:"
      printf '%s' "${groups[$key]}"
      rule -
      echo
      cat "${texts[$key]}"
      echo
    done
  rule =
  echo "3. License texts the copyright files refer to"
  rule =
  echo
  cut -f1 "$work/packages.tsv" | while read -r pkg; do cat "/usr/share/doc/${pkg%%:*}/copyright"; done |
    grep -o '/usr/share/common-licenses/[A-Za-z0-9._+-]*' | sed 's/\.*$//' |
    # GPL と LGPL は最新の版へのリンクで、その版も並ぶ
    while read -r license; do if [ -f "$license" ]; then realpath "$license"; fi; done | sort -u |
    while read -r license; do
      rule -
      echo "$license"
      rule -
      echo
      cat "$license"
      echo
    done
  rule =
  echo "4. The AppImage runtime and AppRun"
  rule =
  echo
  echo "The program at the start of the .AppImage file, which mounts or extracts it,"
  echo "is the AppImage runtime. The source code of the version in this AppImage:"
  echo "  ${runtime_version:-https://github.com/AppImage/type2-runtime}"
  echo "It is statically linked with the libraries named below; libfuse's source code:"
  echo "  https://github.com/libfuse/libfuse"
  echo "AppRun, which starts the app, comes from AppImageKit"
  echo "(https://github.com/AppImage/AppImageKit)."
  echo
  cat "$vendored/appimage-runtime.txt"
  echo
  echo
  echo "AppImageKit (AppRun)"
  echo "--------------------"
  echo
  cat "$vendored/appimagekit-MIT.txt"
} >"$notice"

echo "Wrote $notice and $sources"
