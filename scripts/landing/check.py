#!/usr/bin/env python3
"""紹介ページ (site/) のシリーズの欄が、shared/ の写しのとおりかを確かめる。標準ライブラリだけで動き、CI が動かす。

    python3 scripts/landing/check.py

1. shared/ の写しが、SOURCE の記録どおりで、手で変えられていないこと (sync.py verify)
2. 一覧そのものの検査。文字の色のコントラスト比は、ページ自身の CSS (site/assets/style.css) の地の色で測る
3. site/ の行き来・カード・CSS・印が、今の一覧から組んだものと同じであること
"""
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / "shared"))

import series  # noqa: E402
import sync  # noqa: E402

SITE = HERE.parent.parent / "site"
CSS = SITE / "assets" / "style.css"
KEYS = ("card", "bg", "band")


def surfaces(css: str) -> dict:
    """ページの CSS の、明・暗それぞれの地の色 (--card・--bg・--band)。明るい画面は :root、暗い画面は :root[data-theme=dark] の最後の定義"""
    def last(selector: str) -> dict:
        blocks = [m for m in re.findall(re.escape(selector) + r"\{([^}]*)\}", css) if "--card:" in m]
        if not blocks:
            raise SystemExit(f"{CSS}: {selector} に地の色の定義が無い")
        return {k: re.search(rf"--{k}:(#[0-9a-fA-F]{{6}})", blocks[-1]).group(1) for k in KEYS}
    return {"light": last(":root"), "dark": last(":root[data-theme=dark]")}


def main() -> int:
    problems = []
    if sync.verify(HERE / "shared") != 0:
        problems.append("shared/ の写しが SOURCE の記録と違う")
    problems += series.problems_in_data(surfaces(CSS.read_text(encoding="utf-8")))
    problems += series.problems_in_site(SITE, "library", "assets/", css_files=(CSS,))
    for p in problems:
        print(f"NG {p}")
    print(f"{'NG' if problems else 'OK'}: シリーズの欄の検査、問題 {len(problems)} 件")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
