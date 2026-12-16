#!/usr/bin/env python3
"""series.json・series.py・marks/・sync.py の写しを、紹介ページを作るリポジトリに置き、元が変わったかを調べる。

  python3 landing/sync.py put <写しを置くフォルダ>            # 元（このリポジトリ）から写しと SOURCE を作る
  python3 sync.py verify <写しのフォルダ>                       # 写しが SOURCE の記録どおりで、手で変えられていないか
  python3 landing/sync.py stale <写しのフォルダ>                # 写しが、いまの元と同じか（古ければ何が違うか）

put は元のリポジトリで動かし、verify は写しの中の sync.py でも動く（標準ライブラリだけ）。
SOURCE には、元のリポジトリの URL と、写しの元になった main のコミットと、ファイルごとの SHA-256 を書く。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO_URL = "https://github.com/hayatedayon/hayate-shared"
SOURCE_NAME = "SOURCE"
REQUIRED = ("series.json", "series.py", "sync.py")  # SOURCE に必ず載るファイル（印は series.json の mark から求める）
COMMIT_RE = re.compile(r"[0-9a-f]{40}")


def copy_files() -> list[str]:
    marks = sorted(f"marks/{p.name}" for p in (HERE / "marks").glob("*.svg"))
    return ["series.json", "series.py", "sync.py"] + marks


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def git(*args: str) -> str:
    return subprocess.run(["git", "-C", str(HERE), *args], check=True, capture_output=True, text=True).stdout.strip()


def git_show(commit: str, rel: str) -> bytes:
    """commit の中の landing/<rel> の中身。作業ツリーではなく、コミットの中身から写すために使う"""
    prefix = git("rev-parse", "--show-prefix")
    return subprocess.run(["git", "-C", str(HERE), "show", f"{commit}:{prefix}{rel}"], check=True, capture_output=True).stdout


def render_source(commit: str, folder: Path) -> str:
    lines = [f"repository: {REPO_URL}", f"commit: {commit}", "path: landing", "files:"]
    lines += [f"{sha256(folder / f)}  {f}" for f in copy_files()]
    return "\n".join(lines) + "\n"


def parse_source(text: str) -> tuple[dict[str, str], dict[str, str]]:
    head: dict[str, str] = {}
    files: dict[str, str] = {}
    in_files = False
    for line in text.splitlines():
        if line == "files:":
            in_files = True
        elif in_files and line.strip():
            digest, _, name = line.partition("  ")
            files[name] = digest
        elif ": " in line:
            k, _, v = line.partition(": ")
            head[k] = v
    return head, files


def put(target: Path, allow_unmerged: bool) -> int:
    status = git("status", "--porcelain", "--", ".")
    if status:
        print("元の landing/ に、コミットしていない変更がある。コミットしてから写す:\n" + status)
        return 1
    commit = git("rev-parse", "HEAD")
    if not allow_unmerged:
        merged = subprocess.run(["git", "-C", str(HERE), "merge-base", "--is-ancestor", commit, "origin/main"])
        if merged.returncode != 0:
            print(f"{commit} は origin/main に入っていない。写しは main のコミットから作る（試すだけなら --allow-unmerged）")
            return 1
    target.mkdir(parents=True, exist_ok=True)
    for f in copy_files():
        dest = target / f
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(git_show(commit, f))  # 作業ツリーでなく、SOURCE に書くコミットの中身から写す
    for old in (target / "marks").glob("*.svg"):
        if f"marks/{old.name}" not in copy_files():
            print(f"元に無い印が写しにある（消さずに知らせる）: {old}")
    (target / SOURCE_NAME).write_text(render_source(commit, target), encoding="utf-8")
    print(f"{len(copy_files())} ファイルと {SOURCE_NAME} を {target} に置いた（{commit[:12]}）")
    return 0


def source_problems(head: dict[str, str], files: dict[str, str], folder: Path) -> list[str]:
    """SOURCE そのものの検査。載っているべきファイルが載っていること、commit と repository の形"""
    out = []
    if head.get("repository") != REPO_URL:
        out.append(f"repository が {REPO_URL} ではない（{head.get('repository')!r}）")
    if COMMIT_RE.fullmatch(head.get("commit", "")) is None:
        out.append(f"commit が 40 桁の 16 進数ではない（{head.get('commit')!r}）")
    if head.get("path") != "landing":
        out.append(f"path が landing ではない（{head.get('path')!r}）")
    needed = list(REQUIRED)
    try:
        data = json.loads((folder / "series.json").read_text(encoding="utf-8"))
        needed += [i["mark"] for i in data["items"]]
    except (OSError, ValueError, KeyError, TypeError):
        out.append("series.json が読めず、必要な印を求められない")
    for name in needed:
        if name not in files:
            out.append(f"{name}: SOURCE に載っていない（載せるのが必須）")
    return out


def verify(folder: Path) -> int:
    src = folder / SOURCE_NAME
    if not src.exists():
        print(f"{src} が無い")
        return 1
    head, files = parse_source(src.read_text(encoding="utf-8"))
    problems = source_problems(head, files, folder)
    for name, want in files.items():
        p = folder / name
        if not p.exists():
            problems.append(f"{name}: 写しに無い")
        elif sha256(p) != want:
            problems.append(f"{name}: SOURCE の記録と違う（手で変えた？）")
    here = {f"marks/{p.name}" for p in (folder / "marks").glob("*.svg")} if (folder / "marks").is_dir() else set()
    for name in sorted(here - set(files)):
        problems.append(f"{name}: SOURCE に載っていない")
    for p in problems:
        print(f"NG {p}")
    print(f"{'NG' if problems else 'OK'}: {head.get('commit', '?')[:12]} の写し、問題 {len(problems)} 件")
    return 1 if problems else 0


def stale(folder: Path) -> int:
    if not (folder / SOURCE_NAME).exists():
        print(f"NG {folder / SOURCE_NAME} が無い")
        return 1
    head, files = parse_source((folder / SOURCE_NAME).read_text(encoding="utf-8"))
    now = {f: sha256(HERE / f) for f in copy_files()}
    problems = [f"{n}: 元と違う" for n in sorted(files.keys() & now.keys()) if files[n] != now[n]]
    problems += [f"{n}: 元にだけある" for n in sorted(now.keys() - files.keys())]
    problems += [f"{n}: 写しにだけある" for n in sorted(files.keys() - now.keys())]
    for p in problems:
        print(f"古い {p}")
    print(f"{'古い' if problems else '最新'}: {head.get('commit', '?')[:12]} の写し、違い {len(problems)} 件")
    return 1 if problems else 0


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("put")
    p.add_argument("target", type=Path)
    p.add_argument("--allow-unmerged", action="store_true", help="main に入っていないコミットからも写す（試すとき）")
    for name in ("verify", "stale"):
        sub.add_parser(name).add_argument("folder", type=Path)
    a = ap.parse_args(argv)
    if a.cmd == "put":
        return put(a.target, a.allow_unmerged)
    return verify(a.folder) if a.cmd == "verify" else stale(a.folder)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
