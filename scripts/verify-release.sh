#!/usr/bin/env bash
# 公開したリリースの添付ファイルと GitHub の証明を確かめる。
set -euo pipefail

if (( $# < 1 || $# > 2 )) || [[ ! ${1:-} =~ ^v?[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ ]]; then
  printf 'Usage: %s <version> [<expected-commit>]\n' "$0" >&2
  exit 2
fi

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
app=$(node -p 'require(process.argv[1]).name' "$root/package.json")
repo="hayatedayon/$app"
version=${1#v}
tag=v$version
prefix="$app-$version"
prerelease=false
subject="$prefix-linux-x64.deb"
if [[ "$version" == *-* ]]; then
  prerelease=true
  subject="$prefix-linux-x64.AppImage"
fi
sbom="$prefix-linux-x64.cdx.json"

out=$(mktemp -d)
trap 'printf "Verification files: %s\n" "$out"' EXIT
cd "$out"

# 注釈付きタグでは、タグオブジェクトをたどってコミットを得る。
ref=$(gh api "repos/$repo/git/ref/tags/$tag")
while [[ $(jq -er .object.type <<<"$ref") == tag ]]; do
  sha=$(jq -er .object.sha <<<"$ref")
  ref=$(gh api "repos/$repo/git/tags/$sha")
done
tag_sha=$(jq -er '.object | select(.type == "commit") | .sha' <<<"$ref")
printf '%s -> %s\n' "$tag" "$tag_sha"
if (( $# == 2 )); then
  expected=$(git -C "$root" rev-parse --verify --end-of-options "$2^{commit}")
  if [[ "$tag_sha" != "$expected" ]]; then
    printf 'Unexpected tag commit: expected %s, got %s\n' "$expected" "$tag_sha" >&2
    exit 1
  fi
fi

gh api "repos/$repo/releases/tags/$tag" > release.json
if ! jq -e --argjson prerelease "$prerelease" \
  '.draft == false and .prerelease == $prerelease and .immutable == true' release.json >/dev/null; then
  printf 'Unexpected release status for %s\n' "$tag" >&2
  exit 1
fi
gh release verify "$tag" -R "$repo" --format json > release-attestation.json
gh release download "$tag" -R "$repo" --pattern SHA256SUMS.txt --pattern "$subject" --pattern "$sbom"

python3 - "$prefix" "$prerelease" <<'PY'
import json
from pathlib import Path
import re
import sys

prefix, prerelease = sys.argv[1:]
expected = {"BUNDLED_LIBRARIES.txt", "SHA256SUMS.txt"}
linux = ["-appimage-sources.tar", "-portable.tar.gz", ".AppImage", ".cdx.json"]
windows = ["-portable.zip", ".cdx.json"]
if prerelease == "false":
    linux += [".deb", ".rpm"]
    windows += ["-setup.exe", "-setup.msi"]
expected.update(f"{prefix}-linux-x64{ext}" for ext in linux)
for platform in ("macos-arm64", "macos-x64"):
    expected.update(f"{prefix}-{platform}{ext}" for ext in (".cdx.json", ".dmg"))
for platform in ("windows-x64", "windows-x86"):
    expected.update(f"{prefix}-{platform}{ext}" for ext in windows)

assets = json.loads(Path("release.json").read_text())["assets"]
by_name = {asset["name"]: asset["digest"] for asset in assets}
if by_name.keys() != expected or len(by_name) != len(assets):
    raise SystemExit(f"Unexpected assets: missing {expected - by_name.keys()}, extra {by_name.keys() - expected}")

checksums = {}
for line in Path("SHA256SUMS.txt").read_text().splitlines():
    match = re.fullmatch(r"([0-9a-f]{64}) [ *](.+)", line)
    if not match:
        raise SystemExit(f"Invalid checksum line: {line!r}")
    digest, name = match.groups()
    if name in checksums:
        raise SystemExit(f"Duplicate checksum: {name}")
    checksums[name] = f"sha256:{digest}"
if checksums != {name: digest for name, digest in by_name.items() if name != "SHA256SUMS.txt"}:
    raise SystemExit("SHA256SUMS.txt differs from the GitHub asset digests")
print(f"{len(assets)} release assets, {len(checksums)} GitHub asset digests match SHA256SUMS.txt")
PY

# 全添付は GitHub の digest と照合し、証明に使う 2 ファイルはダウンロード後にも照合する。
sha256sum --check --strict --ignore-missing SHA256SUMS.txt
gh attestation verify "$subject" --repo "$repo" --format json > linux-provenance.json
gh attestation verify "$subject" --repo "$repo" --predicate-type https://cyclonedx.org/bom --format json > linux-sbom-attestation.json
gh attestation verify "$sbom" --repo "$repo" --format json > sbom-provenance.json
