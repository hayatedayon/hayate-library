#!/usr/bin/env python3
"""GitHub Pages に置く紹介のページ (site/) を作る。Hayate Reader と Hayate Library で同じファイルを使う。

アプリごとの違いは同じ場所の content.py に書く (名前・文言・スクリーンショット・節)。このファイルは
ページの骨組み、CSS、フォントのサブセットと画像の書き出しをする。

    python3 scripts/landing/build.py [--fonts フォルダ]

- 日本語が site/index.html、英語が site/en/index.html。外部の読み込みは無く、リンクはすべて相対 (サブパスで動く)
- 文字は読書 UD (DokushoUD*.woff2)。ページに出る字だけのサブセットにして site/assets/fonts/ に置く
- スクリーンショットは docs/ の PNG を WebP にして site/assets/img/ に置く (ImageMagick の `magick` が要る)
- fontTools と brotli が要る (リポジトリの依存ではない。dokusho-ud-fonts の .venv などで動かす)。
  生成物 (site/) はコミットするので、CI や配信のときには動かさない
"""

import argparse
import html
import re
import shutil
import subprocess
import sys
from html.parser import HTMLParser
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

ROOT = Path(__file__).resolve().parent.parent.parent
SITE = ROOT / "site"
ASSETS = SITE / "assets"

# ----------------------------------------------------------------------------------------------
# 部品。content.py が使う

def ph(text: str) -> str:
    """文節の区切り "|" を、折り返さない <span class="ph"> の境にする (日本語の短い文が語の途中で切れないように)。
    <span> の間に空白は入れないので、コピーや読み上げに記号も空白も出ない。"|" が無い文 (英語など) はそのまま"""
    if "|" not in text:
        return text
    return "".join(f'<span class="ph">{x}</span>' for x in text.split("|") if x)


def ph_html(text: str) -> str:
    """タグの間の文字だけに ph() をかける (<span> で句を分けた見出し用)"""
    return re.sub(r"(?<=>)([^<>]+)(?=<)", lambda m: ph(m.group(1)), text)


def kbd(text: str) -> str:
    return f"<kbd>{html.escape(text)}</kbd>"


def feature_list(items: list[tuple[str, str]]) -> str:
    """見出しを左、説明を右に置く行の並び。箱で囲まず、行の上に細い線を引く"""
    rows = "".join(f'<div class="row"><h3>{h}</h3><p>{p}</p></div>' for h, p in items)
    return f'<div class="rows">{rows}</div>'


def figure(img: dict, caption: str = "", cls: str = "", lazy: bool = True, *, narrow: dict | None = None) -> str:
    """画像 1 枚 (幅と高さを書いてレイアウトのずれを防ぐ)。img は prepare_images が返す辞書に alt を足したもの"""
    loading = ' loading="lazy" decoding="async"' if lazy else ' fetchpriority="high"'
    cap = f"<figcaption>{caption}</figcaption>" if caption else ""
    tag = (f'<img src="{{base}}assets/img/{img["file"]}" width="{img["w"]}" height="{img["h"]}" '
           f'alt="{html.escape(img["alt"])}"{loading}>')
    def source(variant: dict, media: str, dark: bool = False) -> str:
        condition = f"{media} and (prefers-color-scheme: dark)" if dark else media
        theme = f' data-dark-media="{media}"' if dark else ""
        return (f'<source media="{condition}"{theme} srcset="{{base}}assets/img/{variant["file"]}" '
                f'width="{variant["w"]}" height="{variant["h"]}">')

    # 幅の条件を残し、明暗の条件だけをページのテーマ切り替えで変える。
    sources = []
    if narrow:
        media = "(max-width: 40rem)"
        if narrow.get("dark"):
            sources.append(source(narrow["dark"], media, dark=True))
        sources.append(source(narrow, media))
    if img.get("dark"):
        sources.append(source(img["dark"], "all", dark=True))
    if sources:
        tag = f'<picture class="themed">{"".join(sources)}{tag}</picture>'
    return f'<figure class="shot {cls}">{tag}{cap}</figure>'


def table(head: list[str], rows: list[list[str]]) -> str:
    th = "".join(f'<th scope="col">{c}</th>' for c in head)
    def cells(r):
        return "".join(f'<td data-label="{html.escape(head[i])}">{c}</td>' if i else f"<td>{c}</td>" for i, c in enumerate(r))
    body = "".join("<tr>" + cells(r) + "</tr>" for r in rows)
    return f'<div class="tbl"><table><thead><tr>{th}</tr></thead><tbody>{body}</tbody></table></div>'


def section(heading: str, body: str, intro: str = "", ident: str = "") -> str:
    i = f' id="{ident}"' if ident else ""
    lead = f'<p class="intro">{intro}</p>' if intro else ""
    return f"<section{i}><h2>{heading}</h2>{lead}{body}</section>"


def link_list(items: list[tuple[str, str, str]]) -> str:
    """(URL, 名前, 一言) の一覧"""
    li = "".join(f'<li><a href="{u}">{ph(n)}<small>{ph(d)}</small></a></li>' for u, n, d in items)
    return f'<ul class="links">{li}</ul>'


# ----------------------------------------------------------------------------------------------
# アイコン (ベクター)。印だけの SVG は docs/logo.svg (印と文字のロゴ) の最初の <g> から取り出す。
# icons/<製品>.svg にその結果を置き (読書 UD のリポジトリはこのリポジトリの docs/ を見られないので、そこにも同じものを置く)、
# build.py は docs/logo.svg から取り出し直して照合する。食い違えばロゴが変わったということなので、止めて
# `--update-icons` で書き直させる (手でコピーしない)

ICON_DIR = Path(__file__).resolve().parent / "icons"
# 印の <g> は、前のロゴ (印が上、文字が下) では translate(..) scale(0.125)、今のロゴ (印が左、文字が右) では scale(0.117188)。
# どちらも中は 1024 四方の座標。文字の <g> は scale が 0.5 や 0.62 なので当たらない
LOGO_MARK = re.compile(r'<g transform="(?:translate\([-\d. ]+\) )?scale\(0\.1\d*\)">')
SIBLING = {"reader": "hayate-reader", "library": "hayate-library"}


def extract_mark(logo: str) -> str:
    """ロゴの SVG の最初の印の <g transform="scale(0.117188)"> (前のロゴは translate(..) scale(0.125) も。中は 1024 四方の座標) の中身だけを、
    viewBox="0 0 1024 1024" の SVG にする。文字のロゴは含めない。<g> の入れ子 (Library の mask) も数える"""
    m = LOGO_MARK.search(logo)
    if not m:
        raise SystemExit("docs/logo.svg に印の <g transform=\"scale(0.117188)\"> (前のロゴは translate(…) scale(0.125)) が見つかりません")
    depth, pos = 1, m.end()
    while depth:
        nxt = re.compile(r"<g[\s>]|</g>").search(logo, pos)
        if not nxt:
            raise SystemExit("docs/logo.svg の <g> が閉じていません")
        depth += 1 if nxt.group().startswith("<g") else -1
        pos = nxt.end()
    inner = logo[m.end():nxt.start()]
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">{inner}</svg>\n'


def sync_marks(own: str, update: bool) -> None:
    """icons/<製品>.svg を docs/logo.svg から取り出したものと照合する (update なら書き直す)。もう一方の製品の
    リポジトリが隣にあれば、そちらの docs/logo.svg とも照合する (無ければ飛ばす)"""
    problems = []
    for key, repo in SIBLING.items():
        logo = ROOT / "docs" / "logo.svg" if key == own else ROOT.parent / repo / "docs" / "logo.svg"
        if not logo.exists():
            print(f"照合を飛ばす: {logo} が無い")
            continue
        want = extract_mark(logo.read_text(encoding="utf-8"))
        have_path = ICON_DIR / f"{key}.svg"
        have = have_path.read_text(encoding="utf-8") if have_path.exists() else ""
        if have != want:
            if update:
                have_path.write_text(want, encoding="utf-8")
                print(f"書き直した: {have_path.relative_to(ROOT)}")
            else:
                problems.append(f"{have_path.relative_to(ROOT)} が {logo} の印と食い違う")
    if problems:
        raise SystemExit("\n".join(problems) + "\nロゴを変えたなら `python3 scripts/landing/build.py --update-icons` で書き直す")


# ----------------------------------------------------------------------------------------------
# 「製品の画面で語る」骨組み (content.py の APP に "layout": "showcase" を書いたアプリだけが使う。
# 書かなければ上の骨組みのまま (Hayate Library の今のページ)。部品は両方のアプリで同じファイルに置く)

def series_mark(item: dict, base: str) -> str:
    """シリーズの並びに添える小さな印: 製品のアイコン (画像)、読書 UD は文字の印"""
    if item.get("icon"):
        return f'<img class="sicon" src="{base}assets/{item["icon"]}" width="22" height="22" alt="">'
    return '<span class="sglyph" aria-hidden="true">読</span>'


def series_nav(items: list[dict], current: str, lang: str, label: str, base: str = "") -> str:
    """シリーズの行き来 (ページの上)。items は {"key", "name", "url": {"ja", "en"}, "icon"}。今のページに aria-current"""
    li = "".join(
        f'<li><a href="{i["url"][lang]}"' + (' aria-current="page"' if i["key"] == current else "") + f">{series_mark(i, base)}{i['name'][lang] if isinstance(i['name'], dict) else i['name']}</a></li>"
        for i in items)
    return f'<nav class="series" aria-label="{html.escape(label)}"><ul>{li}</ul></nav>'


# 3 ページ共通のシリーズの節 (ページの最後)。文言はここで決める
SERIES_LINES = {
    "reader": {"ja": "縦書き対応の EPUB・コミック|リーダー。|本を読む", "en": "An EPUB and comic reader for vertical Japanese. For reading"},
    "library": {"ja": "本棚。|本を探して、|お使いのリーダーで|開く", "en": "A shelf for your books. Find a book and open it in your reader"},
    "fonts": {"ja": "本を読むための|フォント。|Reader と Library が|同梱しています", "en": "Fonts for reading books, bundled with Reader and Library"},
}


def series_section(items: list[dict], current: str, lang: str, base: str = "") -> str:
    """シリーズの 3 製品を同じ形の 3 つの枠で。今のページは「このページ」と示す"""
    here = {"ja": "このページ", "en": "This page"}[lang]
    cells = "".join(
        f'<li><a class="sx" href="{i["url"][lang]}"' + (' aria-current="page"' if i["key"] == current else "") + f">{series_mark(i, base)}"
        f'<span class="sx-t"><strong>{i["name"][lang] if isinstance(i["name"], dict) else i["name"]}</strong>'
        f'<small>{here if i["key"] == current else ph(SERIES_LINES[i["key"]][lang])}</small></span></a></li>'
        for i in items)
    return f'<ul class="sxs">{cells}</ul>'


def more(summary: str, body: str, cls: str = "") -> str:
    """JavaScript 無しで開閉する <details>。summary が読み上げの名前になる"""
    return f'<details class="more {cls}"><summary>{summary}</summary><div class="more-body">{body}</div></details>'


def story(heading: str, line: str, img: str, detail: str = "", rev: bool = False) -> str:
    """1 節 1 つの話: 大きな題 (2 行ほど) と短い説明、大きな画面。rev で左右を入れ替える"""
    return (f'<article class="story{" rev" if rev else ""}"><div class="story-t"><h3>{ph(heading)}</h3><p>{ph(line)}</p>{detail}</div>'
            f'<div class="story-i">{img}</div></article>')


def keys_table(rows: list[tuple[list[str], str]]) -> str:
    """キーの絵 (<kbd>) と操作の名前の表。キーは "+" を含めば Ctrl+F のように " + " でつなぐ"""
    def keys(ks):
        return " ".join(("+".join(kbd(x) for x in k.split("+")) if "+" in k and len(k) > 1 else kbd(k)) for k in ks)
    body = "".join(f'<tr><th scope="row"><span class="kk">{keys(ks)}</span></th><td>{label}</td></tr>' for ks, label in rows)
    return f'<div class="tbl"><table class="keys"><tbody>{body}</tbody></table></div>'


def speed_section(heading: str, stats: list[tuple[str, str, str, str]], note: str) -> str:
    tiles = "".join(
        f'<div class="stat"><h3>{ph(label)}</h3>'
        f'<strong>{html.escape(value)}<span class="u">{html.escape(unit)}</span></strong>'
        f'<p>{ph(description)}</p></div>'
        for label, value, unit, description in stats
    )
    return band(heading, f'<div class="stats">{tiles}</div><p class="note">{html.escape(note)}</p>',
                "speed", alt=True, sub="Measured speed")


def band(heading: str, body: str, ident: str = "", alt: bool = False, intro: str = "", sub: str = "") -> str:
    """背景の濃淡で区切る節。内側は .wrap。heading が空なら見出しを出さない。見出しの連番 (01…) は CSS の counter、
    右の英字の副題 (sub) は日本語のページだけに出す (CSS)"""
    i = f' id="{ident}"' if ident else ""
    sb = f' data-sub="{html.escape(sub)}"' if sub else ""
    # h2 は flex (連番・副題と並べる) なので、文節の <span> がばらばらの項目にならないよう 1 つの <span> に包む
    h = f"<h2{sb}><span>{ph(heading)}</span></h2>" if heading else ""
    lead = f'<p class="intro">{intro}</p>' if intro else ""
    return f'<section class="band{" alt" if alt else ""}"{i}><div class="wrap">{h}{lead}{body}</div></section>'



# ----------------------------------------------------------------------------------------------
# CSS (フォントの紹介ページと同じ色・文字組・余白の考え方)

CSS = """
:root{--bg:#f3f6f5;--ink:#17201f;--muted:#44595b;--rule:#c5d0cf;--accent:#1d5675;--btn-bg:#1d5675;--btn-ink:#f4faff;--code:#e3ebea;
--body:"Dokusho UD Mincho",serif;--head:"Dokusho UD Gothic",sans-serif;color-scheme:light}
@media (prefers-color-scheme:dark){:root:not([data-theme=light]){--bg:#10181a;--ink:#e3ebea;--muted:#a5b8b9;--rule:#2b3b3d;--accent:#8cc4e0;
--btn-bg:#8cc4e0;--btn-ink:#0b171c;--code:#1a272a;color-scheme:dark}}
:root[data-theme=dark]{--bg:#10181a;--ink:#e3ebea;--muted:#a5b8b9;--rule:#2b3b3d;--accent:#8cc4e0;--btn-bg:#8cc4e0;--btn-ink:#0b171c;--code:#1a272a;color-scheme:dark}
*{box-sizing:border-box}
html{-webkit-text-size-adjust:100%;text-size-adjust:100%}
body{margin:0;background:var(--bg);color:var(--ink);font-family:var(--body);font-size:1rem;line-height:1.95;overflow-wrap:anywhere;line-break:strict}
a{color:var(--accent);text-underline-offset:.25em;text-decoration-thickness:1px}
a:focus-visible,button:focus-visible{outline:3px solid var(--accent);outline-offset:3px}
kbd,code{font-family:ui-monospace,"SFMono-Regular",Menlo,Consolas,monospace;font-size:.84em;background:var(--code);padding:.05em .4em}
kbd{white-space:nowrap}
h1,h2,h3,.btn,.ui,th{font-family:var(--head)}
h1,h2,h3{text-wrap:balance}
.wrap{max-width:70rem;margin:0 auto;padding-inline:max(16px,env(safe-area-inset-left,0px)) max(16px,env(safe-area-inset-right,0px))}
.skip{position:absolute;left:-999px;top:0;background:var(--bg);padding:.5rem 1rem;z-index:3}
.skip:focus{left:0}
.top{display:flex;justify-content:space-between;align-items:baseline;flex-wrap:wrap;gap:.25rem 2rem;padding-top:1.25rem}
.mark{font-family:var(--head);font-weight:700;font-size:.95rem;letter-spacing:.04em;color:var(--ink);text-decoration:none}
.bar{display:flex;flex-wrap:wrap;gap:.25rem 1.75rem;font-size:.85rem;line-height:1.4;font-family:var(--head)}
.grp{display:flex;gap:.25rem}
.grp a,.grp button{font:inherit;color:var(--muted);background:none;border:0;border-bottom:2px solid transparent;padding:.55rem .6rem;min-height:2.5rem;cursor:pointer;text-decoration:none;display:inline-flex;align-items:center}
.grp [aria-pressed=true],.grp [aria-current=true]{color:var(--ink);border-bottom-color:var(--accent)}
.theme{display:none}
.js .theme{display:flex}
.hero{padding:4.5rem 0 3.5rem}
h1{margin:0 0 1.5rem;font-size:clamp(2.3rem,5.5vw,3.9rem);line-height:1.25;font-weight:700;letter-spacing:.01em}
.lead{font-family:var(--head);font-weight:700;font-size:clamp(1.15rem,2.1vw,1.5rem);line-height:1.7;margin:0 0 1.25rem;max-width:40em}
.lead span{display:inline-block}
.sub{color:var(--muted);margin:0 0 2.25rem;font-size:.95rem;max-width:38em}
.actions{display:flex;flex-wrap:wrap;gap:1rem 2rem;align-items:center}
.btn{display:inline-flex;flex-direction:column;background:var(--btn-bg);color:var(--btn-ink);text-decoration:none;padding:.9rem 1.6rem;font-weight:700;font-size:1.1rem;line-height:1.5}
.btn small{font-weight:400;font-size:.78rem}
.btn:hover{filter:brightness(1.1)}
.shot{margin:0}
.shot picture{display:block}
.shot img{display:block;width:100%;height:auto;border:1px solid var(--rule)}
.shot figcaption{color:var(--muted);font-size:.85rem;line-height:1.8;margin-top:.9rem;max-width:44em}
.hero-shot{margin-top:3.5rem}
section{padding:0 0 6rem}
h2{font-size:clamp(1.4rem,2.6vw,1.9rem);font-weight:700;margin:0 0 1rem;line-height:1.5}
.intro{color:var(--muted);margin:0 0 3rem;max-width:38em;font-size:.95rem}
.rows{border-bottom:1px solid var(--rule)}
.row{display:grid;grid-template-columns:minmax(0,5fr) minmax(0,7fr);gap:.5rem 4rem;padding:2rem 0;border-top:1px solid var(--rule)}
h3{font-size:1.15rem;margin:0;line-height:1.6;font-weight:700}
.row p{margin:0;font-size:.95rem;max-width:38em}
.row p+p{margin-top:.75rem}
.pair{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:2.5rem 2rem;margin-top:3rem}
.pair.three{grid-template-columns:repeat(3,minmax(0,1fr))}
.split{display:grid;grid-template-columns:minmax(0,5fr) minmax(0,7fr);gap:2rem 4rem;align-items:start}
.split p{margin:0 0 1rem;font-size:.95rem;max-width:38em}
.split p:last-child{margin-bottom:0}
.prose p{margin:0 0 1rem;font-size:.95rem;max-width:38em}
.prose p:last-child{margin-bottom:0}
.tate{display:block;writing-mode:vertical-rl;font-feature-settings:"vert" 1;font-size:1.7rem;line-height:2;height:8.5em;width:5em;margin:0}
.tate p{margin:0;max-width:none;font-size:inherit}
.frame{width:fit-content;border:1px solid var(--rule);padding:1.25rem 1rem}
.tbl{overflow-x:auto;max-width:100%}
table{border-collapse:collapse;width:100%;font-size:.92rem;line-height:1.7}
th,td{text-align:left;vertical-align:top;padding:.8rem 1.25rem .8rem 0;border-top:1px solid var(--rule)}
th{font-weight:700;font-size:.85rem;color:var(--muted)}
tbody tr:last-child td{border-bottom:1px solid var(--rule)}
.note{color:var(--muted);font-size:.88rem;margin:1.25rem 0 0;max-width:44em}
.links{list-style:none;margin:0;padding:0;display:grid;grid-template-columns:repeat(auto-fill,minmax(15rem,1fr));gap:1.25rem 3rem}
.links a{display:block;color:var(--ink);text-decoration:none;line-height:1.8;font-family:var(--head);font-weight:700}
.links a:hover{color:var(--accent);text-decoration:underline}
.links small{display:block;color:var(--muted);font-size:.78rem;line-height:1.7;font-weight:400;font-family:var(--body)}
footer{padding:0 0 4rem;color:var(--muted);font-size:.85rem;line-height:1.9;max-width:44em}
footer p{margin:0 0 .4rem}
@media (max-width:52rem){
.hero{padding:2.5rem 0 2.5rem}
.hero-shot{margin-top:2.5rem}
.row,.split{grid-template-columns:minmax(0,1fr)}
.row{padding:1.5rem 0}
.pair,.pair.three{grid-template-columns:minmax(0,1fr)}
section{padding-bottom:4rem}
}
@media (max-width:40rem){
thead{position:absolute;left:-9999px}
table,tbody,tr,td{display:block}
tr{padding:.8rem 0;border-top:1px solid var(--rule)}
tbody tr:last-child{border-bottom:1px solid var(--rule)}
td{border:0!important;padding:.1rem 0}
tbody tr:last-child td{border-bottom:0}
td:first-child{font-weight:400}
td[data-label]::before{content:attr(data-label) "  ";font-family:var(--head);font-size:.78rem;color:var(--muted)}
}
"""

CSS_SHOWCASE = """
/* 「シリーズの顔」: 地は和紙、文字は墨。差し色 (--accent) だけがアプリごと。節に連番と太い罫、項目に細い罫 */
:root{--bg:#f6f1e7;--ink:#1c1a17;--muted:#5a5348;--rule:#cfc6b2;--strong:#1c1a17;--code:#ebe4d3;--band:#ece5d6;--card:#fbf8f1;--kbd-edge:#b3aa96;--shadow:0 1px 2px rgba(28,26,23,.08),0 14px 32px -20px rgba(28,26,23,.4)}
@media (prefers-color-scheme:dark){:root:not([data-theme=light]){--bg:#181613;--ink:#ece6d8;--muted:#b3ab9b;--rule:#3c382f;--strong:#ece6d8;--code:#24211c;--band:#211f1a;--card:#26231e;--kbd-edge:#5c5648;--shadow:0 1px 2px rgba(0,0,0,.5),0 14px 32px -20px rgba(0,0,0,.8)}}
:root[data-theme=dark]{--bg:#181613;--ink:#ece6d8;--muted:#b3ab9b;--rule:#3c382f;--strong:#ece6d8;--code:#24211c;--band:#211f1a;--card:#26231e;--kbd-edge:#5c5648;--shadow:0 1px 2px rgba(0,0,0,.5),0 14px 32px -20px rgba(0,0,0,.8)}
.sc main{counter-reset:sec}
.band .wrap>h2{counter-increment:sec;border-top:3px solid var(--strong);padding-top:.9rem;margin-bottom:1.75rem;display:flex;flex-wrap:wrap;align-items:baseline;gap:.15rem 1.1rem}
.band .wrap>h2::before{content:counter(sec,decimal-leading-zero);font-family:var(--head);font-size:.95rem;font-weight:400;color:var(--muted);letter-spacing:.08em}
html[lang=ja] .band .wrap>h2[data-sub]::after{content:attr(data-sub);margin-left:auto;font-family:var(--head);font-size:.72rem;font-weight:400;letter-spacing:.14em;text-transform:uppercase;color:var(--muted)}
.eyebrow{display:flex;align-items:center;gap:1.1rem;margin:0 0 1.5rem;font-family:var(--head);font-weight:700;font-size:clamp(1.3rem,2.4vw,1.8rem);letter-spacing:.02em}
.eyebrow img{width:clamp(72px,9vw,112px);height:auto}
.hero-band .hero-shot img{border:0;border-radius:3px;box-shadow:0 2px 6px rgba(28,26,23,.12),0 40px 80px -30px rgba(28,26,23,.55)}
.hero-band .hero-shot{margin-top:3.5rem}
.say{list-style:none;margin:0;padding:0;display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:1.5rem 2rem}
.say li{text-wrap:balance;border-top:2px solid var(--strong);padding-top:.9rem;font-family:var(--head);font-weight:400;font-size:clamp(1.05rem,1.7vw,1.3rem);line-height:1.6}
.say .more{font-family:var(--body);font-size:1rem;font-weight:400;margin-top:.25rem}
.fmt{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:2rem 4rem}
.fmt h3{font-size:1.15rem;margin:0 0 .75rem}
.fmt ul{margin:0;padding:0 0 0 1.2rem}
.fmt li{margin:0 0 .5rem;line-height:1.85;max-width:38em}
.story{display:grid;grid-template-columns:minmax(0,5fr) minmax(0,7fr);gap:2rem 4rem;align-items:center;padding:3rem 0;border-top:1px solid var(--rule)}
.story.rev{grid-template-columns:minmax(0,7fr) minmax(0,5fr)}
.story.rev .story-t{order:2}
#say{padding:3rem 0 1rem}
.story h3{font-size:clamp(1.7rem,3.2vw,2.6rem);line-height:1.3;margin:0 0 1rem}
.story p{margin:0;font-size:1.1rem;line-height:1.9;max-width:28em}
.story-i .shot img{border-radius:3px;box-shadow:var(--shadow);border:1px solid var(--rule)}
@media (max-width:52rem){.say{grid-template-columns:repeat(2,minmax(0,1fr))}.fmt,.story,.story.rev{grid-template-columns:minmax(0,1fr)}.story.rev .story-t{order:0}}
@media (max-width:30rem){.say{grid-template-columns:minmax(0,1fr)}}
.sicon{width:22px;height:22px;margin-right:.5rem;flex:none}
.sglyph{width:22px;height:22px;margin-right:.5rem;border-radius:5px;flex:none;display:inline-grid;place-items:center;background:var(--ink);color:var(--bg);font-family:var(--head);font-weight:400;font-size:.8rem;line-height:1}
.sxs{list-style:none;margin:0;padding:0;display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:1.25rem}
.sx{display:flex;align-items:center;gap:1rem;border:1px solid var(--rule);background:var(--card);padding:1.1rem 1.25rem;text-decoration:none;color:var(--ink);min-height:5rem}
.sx:hover{border-color:var(--accent)}
.sx[aria-current]{border-color:var(--strong)}
.sx .sicon,.sx .sglyph{width:40px;height:40px;margin:0;font-size:1.3rem}
.sx .sglyph{border-radius:9px}
.sx-t{display:flex;flex-direction:column;min-width:0}
.sx-t strong{font-family:var(--head);font-size:1.05rem}
.sx-t small{color:var(--muted);font-size:.82rem;line-height:1.6}
@media (max-width:52rem){.sxs{grid-template-columns:minmax(0,1fr)}}
.sc .skip{z-index:5}
.sc .topbar{display:flex;justify-content:space-between;align-items:center;flex-wrap:wrap;gap:.25rem 2rem;padding-top:.75rem;padding-bottom:.25rem}
.langhint{background:var(--band);border-bottom:1px solid var(--rule);font-family:var(--head);font-size:.92rem;line-height:1.6}
.langhint[hidden]{display:none}
.langhint .wrap{display:flex;align-items:center;justify-content:space-between;gap:.5rem 1rem}
.langhint p{margin:0;padding:.55rem 0}
.langhint a{font-weight:700;white-space:nowrap}
.langhint button{font:inherit;font-size:1.25rem;line-height:1;color:var(--muted);background:none;border:0;cursor:pointer;min-width:2.75rem;min-height:2.75rem;flex:none}
.langhint button:hover{color:var(--ink)}
.series ul{list-style:none;margin:0;padding:0;display:flex;flex-wrap:wrap;gap:0 .25rem}
.series a{display:inline-flex;align-items:center;min-height:2.75rem;padding:.4rem .8rem;color:var(--muted);text-decoration:none;font-family:var(--head);font-size:.92rem;line-height:1.4;border-bottom:3px solid transparent}
.series a:hover{color:var(--ink)}
.series a[aria-current]{color:var(--ink);font-weight:700;border-bottom-color:var(--accent)}
.sc .top{padding:0}
.band{padding:4.5rem 0}
.band.alt{background:var(--band)}
.band h2{margin-bottom:1.5rem}
.band .intro,.band .sub,.band .note{font-size:1rem}
.hero-band{padding:3rem 0 4.5rem;background:var(--bg)!important}
.hero-band .eyebrow{--wordmark-name:#141a2e;color:var(--wordmark-name)}
.hero-band .wordmark-accent{color:var(--wordmark-accent)}
@media (prefers-color-scheme:dark){:root:not([data-theme=light]) .hero-band .eyebrow{--wordmark-name:#fff}}
:root[data-theme=dark] .hero-band .eyebrow{--wordmark-name:#fff}
.sc h1{font-size:clamp(2.2rem,5.6vw,4rem);margin:0 0 1rem;line-height:1.18;max-width:18em}
.sc h1 span{display:inline-block}
.points{list-style:none;margin:1.5rem 0 2rem;padding:0;display:flex;flex-wrap:wrap;gap:.5rem 2rem}
.points li{position:relative;padding-left:1.15rem;font-family:var(--head);font-size:1rem;line-height:1.6}
.points li::before{content:"";position:absolute;left:0;top:.68em;width:.55rem;height:.55rem;background:var(--accent)}
.sc .actions{gap:.75rem 1.75rem}
.btn[hidden]{display:none}
.dl-note{color:var(--muted);font-size:.9rem;line-height:1.7;margin:.9rem 0 0}
.hero-shot{margin-top:3rem}
.hero-shot img{border-radius:4px;border:1px solid var(--rule);box-shadow:var(--shadow)}
.nw{white-space:nowrap}
.ph{display:inline-block}
.more{margin-top:.5rem}
.more summary{cursor:pointer;color:var(--accent);font-family:var(--head);font-size:.95rem;line-height:1.5;min-height:2.75rem;padding:.6rem 0;display:flex;align-items:center;gap:.6rem;list-style:none}
.more summary::-webkit-details-marker{display:none}
.more summary::before{content:"";flex:none;width:.5rem;height:.5rem;border-right:2px solid currentColor;border-bottom:2px solid currentColor;transform:rotate(-45deg);transition:transform .15s}
.more[open]>summary::before{transform:rotate(45deg)}
.more summary:focus-visible{outline:3px solid var(--accent);outline-offset:2px}
.more-body{padding:.25rem 0 .75rem;border-top:1px solid var(--rule)}
.more-body p{margin:.75rem 0 0;font-size:1rem;max-width:40em}
.more-body p:first-child{margin-top:.75rem}
.more-body .note{margin-top:.75rem}
.keybox .intro{margin-bottom:.75rem}
.keybox{display:grid;grid-template-columns:minmax(0,5fr) minmax(0,7fr);gap:1.5rem 4rem;align-items:start}
.sc kbd{background:var(--card);border:1px solid var(--kbd-edge);border-bottom-width:2px;border-radius:5px;padding:.1em .5em;font-size:.88em;line-height:1.5}
.sc table.keys{width:100%;font-size:1rem}
.keys th{font-weight:400;font-size:inherit;color:var(--ink);width:min(22rem,55%);padding-right:1.5rem;font-family:var(--body)}
.kk{display:inline-flex;flex-wrap:wrap;gap:.35rem .3rem;align-items:center}
.keys td,.keys th{padding-top:.7rem;padding-bottom:.7rem;vertical-align:middle}
.keys tbody tr:last-child th{border-bottom:1px solid var(--rule)}
.sc .note{max-width:40em}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,17rem),1fr));gap:2rem 1.75rem;margin:0}
.stat{border-top:3px solid var(--accent);padding-top:1rem;min-width:0}
.stat h3{font-size:1.05rem;margin:0}
.stat strong{display:block;margin-top:.25rem;font-family:var(--head);font-size:clamp(1.9rem,3.3vw,2.8rem);line-height:1.15;color:var(--accent);letter-spacing:-.01em}
.stat .u{font-size:.42em;margin-left:.2em;letter-spacing:0}
.stat p{margin:.6rem 0 0;font-size:1rem;line-height:1.8}
.os-table tr[data-match]{background:color-mix(in srgb,var(--accent) 10%,transparent)}
.dl-head{display:flex;flex-wrap:wrap;align-items:center;gap:1rem 2rem;margin-bottom:2.5rem}
.band h3.sub-h{font-size:1.15rem;margin:2.5rem 0 1rem}
.sc .split p,.sc .prose p{font-size:1rem}
.sc .frame.sample{width:100%;padding:1.5rem 1.25rem;background:var(--card);display:flex;justify-content:center}
.sc .sample .tate{font-size:clamp(1.9rem,4.2vw,2.9rem);height:10.5em;width:auto;line-height:2.1}
.sc .sample .tate p{margin:0;font-size:inherit}
.sc .split.lib{align-items:center;grid-template-columns:minmax(0,6fr) minmax(0,6fr)}
.sc .split.lib .shot img{border-radius:4px;box-shadow:var(--shadow)}
.sc footer{padding:0;max-width:none}
.sc .foot{padding-top:2.5rem;padding-bottom:3.5rem}
.sc .foot p{max-width:44em}
@media (max-width:52rem){
.band{padding:3rem 0}
.hero-band{padding:2rem 0 3rem}
.keybox,.sc .split.lib{grid-template-columns:minmax(0,1fr)}
.hero-shot{margin-top:2rem}
}
@media (max-width:40rem){
.hero-band{padding-top:1.25rem}
.hero-band .eyebrow{margin-bottom:.85rem;gap:.75rem}
.hero-band .eyebrow img{width:48px}
.sc .hero-band h1{margin-bottom:.75rem}
.sc .hero-band .sub{margin-bottom:1rem}
.sc .hero-band .actions{gap:.25rem 1rem}
.sc .hero-band .btn{padding:.6rem 1rem}
.hero-band .dl-note{margin-top:.35rem}
.hero-band .hero-shot{margin-top:1.25rem}
.points{flex-direction:column;gap:.35rem}
.sc table.keys{display:table}.sc .keys tbody{display:table-row-group}.sc .keys tr{display:table-row;padding:0}.sc .keys td{display:table-cell;padding:.7rem 0}.sc .keys th{display:table-cell;padding:.7rem 1rem .7rem 0}
.sc .keys tbody tr{border-top:1px solid var(--rule)}
.series a{padding:.4rem .6rem;font-size:.88rem}
.sc .btn{width:100%}
.sc .dl-head a:not(.btn),.sc .actions a:not(.btn){display:inline-flex;align-items:center;min-height:2.75rem}
}
@media (max-width:40rem){
.grp a,.grp button,.langhint a{display:inline-flex;align-items:center;justify-content:center;min-width:2.75rem;min-height:2.75rem}
.langhint p{padding:.25rem 0}
}
@media (prefers-reduced-motion:reduce){.more summary::before{transition:none}}
"""

SCRIPT_OS = """(function(){var n=navigator,ua=n.userAgent||'',p=(n.userAgentData&&n.userAgentData.platform)||n.platform||'',os=null;
if(/Android|iPhone|iPad|iPod|CrOS/i.test(ua)||(/Mac/i.test(p)&&n.maxTouchPoints>1)){os=null}
else if(/Win/i.test(p)||/Windows/i.test(ua)){os='win'}
else if(/Mac/i.test(p)||/Mac OS X/i.test(ua)){os='mac'}
else if(/Linux|X11/i.test(p+' '+ua)){os='linux'}
if(!os)return;
var hit=document.querySelectorAll('.dl-os[data-os="'+os+'"]');if(!hit.length)return;
document.querySelectorAll('.dl-default').forEach(function(e){e.hidden=true});
hit.forEach(function(e){e.hidden=false});
document.querySelectorAll('tr[data-os]').forEach(function(r){if((' '+r.dataset.os+' ').indexOf(' '+os+' ')>=0)r.setAttribute('data-match','')})})();"""


SCRIPT_HEAD = """(function(){var d=document.documentElement;d.classList.add('js');try{var t=localStorage.getItem('hayate-theme');
if(t==='light'||t==='dark')d.dataset.theme=t}catch(e){}})();"""

# 言語の案内 (lang_hint)。ブラウザの第一の言語が ja かどうかで、このページ (html の lang) と違うときだけ出す
SCRIPT_LANG_HINT = """(function(){var h=document.querySelector('.langhint');if(!h)return;var K='hayate-lang-hint';
try{if(localStorage.getItem(K)==='off')return}catch(e){}
var n=navigator,first=((n.languages&&n.languages[0])||n.language||'').toLowerCase(),ja=first.indexOf('ja')===0;
if(!first||ja===(document.documentElement.lang==='ja'))return;
function off(){h.hidden=true;try{localStorage.setItem(K,'off')}catch(e){}}
h.hidden=false;h.querySelector('button').addEventListener('click',off);
document.querySelectorAll('.grp a[lang]').forEach(function(a){a.addEventListener('click',function(){try{localStorage.setItem(K,'off')}catch(e){}})})})();"""

# 2 つめの関数: 言語を切り替えたとき、開いていた「くわしく見る」と読んでいた節を、切り替えた先のページで戻す
# (sessionStorage に 1 度だけ置く。日英のページは同じ並びで作るので、番号で対応する。数が違えば戻さない)
SCRIPT_BODY = """(function(){var d=document.documentElement;
function cur(){return d.dataset.theme||(matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light')}
function sync(){document.querySelectorAll('.theme button').forEach(function(b){b.setAttribute('aria-pressed',String(b.dataset.value===cur()))});
document.querySelectorAll('picture.themed source[data-dark-media]').forEach(function(s){s.media=cur()==='dark'?s.dataset.darkMedia:'not all'})}
matchMedia('(prefers-color-scheme: dark)').addEventListener('change',sync);
document.querySelectorAll('.theme button').forEach(function(b){b.addEventListener('click',function(){d.dataset.theme=b.dataset.value;
try{localStorage.setItem('hayate-theme',b.dataset.value)}catch(e){}sync()})});
sync()})();
(function(){var K='hayate-lang-switch',ds=document.querySelectorAll('details.more'),ss=document.querySelectorAll('main>section');
try{var o=JSON.parse(sessionStorage.getItem(K)||'null');sessionStorage.removeItem(K);
if(o&&o.n===ds.length){o.open.forEach(function(i){ds[i].open=true});if(ss[o.s])ss[o.s].scrollIntoView()}}catch(e){}
document.querySelectorAll('.grp a[lang]').forEach(function(a){a.addEventListener('click',function(){var open=[],s=0;
ds.forEach(function(x,i){if(x.open)open.push(i)});ss.forEach(function(x,i){if(x.getBoundingClientRect().bottom<=0)s=i+1});
try{sessionStorage.setItem(K,JSON.stringify({n:ds.length,open:open,s:s}))}catch(e){}})})})();"""

# ----------------------------------------------------------------------------------------------
# ページ

def head_html(app: dict, lang: str, t: dict, og_image: str, og_extra: str = "") -> str:
    """<head> の中身。両方の骨組みで同じ (og_extra は og:image の幅・高さ・代替文の行)"""
    base = "" if lang == "ja" else "../"
    ja_url, en_url = app["pages"], app["pages"] + "en/"
    esc = html.escape
    # SVG の favicon (印だけ)。SVG を読めないブラウザは、下の PNG を使う
    svg_icon = f'<link rel="icon" type="image/svg+xml" href="{base}assets/series-{app["key"]}.svg">\n' if app.get("key") else ""
    return (f'<!doctype html>\n<html lang="{lang}">\n<head>\n<meta charset="utf-8">\n'
            f'<meta name="viewport" content="width=device-width, initial-scale=1">\n'
            f'<title>{esc(t["title"])}</title>\n<meta name="description" content="{esc(t["description"])}">\n'
            f'<meta name="color-scheme" content="light dark">\n'
            f'<link rel="icon" type="image/png" sizes="32x32" href="{base}assets/icon.png">\n{svg_icon}'
            f'<link rel="alternate" hreflang="ja" href="{ja_url}">\n<link rel="alternate" hreflang="en" href="{en_url}">\n'
            f'<meta property="og:type" content="website">\n<meta property="og:site_name" content="{esc(app["name"])}">\n'
            f'<meta property="og:title" content="{esc(t["title"])}">\n<meta property="og:description" content="{esc(t["description"])}">\n'
            f'<meta property="og:url" content="{ja_url if lang == "ja" else en_url}">\n'
            f'<meta property="og:locale" content="{"ja_JP" if lang == "ja" else "en_US"}">\n'
            f'<meta property="og:image" content="{og_image}">\n{og_extra}<meta name="twitter:card" content="summary_large_image">\n'
            f'<link rel="preload" href="{base}assets/fonts/gothic-bold.woff2" as="font" type="font/woff2" crossorigin>\n'
            f'<link rel="stylesheet" href="{base}assets/style.css">\n'
            f'<script>{SCRIPT_HEAD}</script>\n</head>\n')


def bar_html(lang: str) -> str:
    """言語と明暗の切り替え (どちらの骨組みでも同じ)"""
    labels = {"ja": ("表示", "明", "暗", "言語"), "en": ("Theme", "Light", "Dark", "Language")}[lang]
    return (f'<div class="bar"><div class="grp" role="group" aria-label="{labels[3]}">'
           f'<a href="{"./" if lang == "ja" else "../"}" lang="ja"{" aria-current=\"true\"" if lang == "ja" else ""}>日本語</a>'
           f'<a href="{"en/" if lang == "ja" else "./"}" lang="en"{" aria-current=\"true\"" if lang == "en" else ""}>English</a></div>'
           f'<div class="grp theme" role="group" aria-label="{labels[0]}">'
           f'<button type="button" data-value="light" aria-pressed="false">{labels[1]}</button>'
           f'<button type="button" data-value="dark" aria-pressed="false">{labels[2]}</button></div></div>')


def lang_hint(lang: str) -> str:
    """もう 1 つの言語のページがあることの案内。ブラウザの第一の言語がこのページの言語と違うときだけ、SCRIPT_LANG_HINT が出す
    (自動では移らない。閉じるか言語を選んだら、その後は出さない)。文言は案内する先の言語で書く"""
    if lang == "ja":
        return ('<div class="langhint" lang="en" hidden><div class="wrap"><p>This page is also available in English. '
                '<a href="en/">Read in English</a></p><button type="button" aria-label="Close">×</button></div></div>')
    return ('<div class="langhint" lang="ja" hidden><div class="wrap"><p><span class="ph">このページは</span><span class="ph">日本語でも</span><span class="ph">読めます。</span>'
            '<a href="../">日本語で読む</a></p><button type="button" aria-label="閉じる">×</button></div></div>')


def page(app: dict, lang: str, main: str, imgs: dict) -> str:
    t = app["text"][lang]
    base = "" if lang == "ja" else "../"
    ja_url, en_url = app["pages"], app["pages"] + "en/"
    other = ("en/" if lang == "ja" else "../")
    hero_img = imgs[t["hero"]]
    og_image = app["pages"] + "assets/img/" + hero_img["file"]
    esc = html.escape
    bar = bar_html(lang)
    head_img = figure(hero_img, "", "hero-shot", lazy=False)
    hero = (f'<div class="hero"><h1>{t["name"]}</h1><p class="lead">{t["tagline"]}</p><p class="sub">{t["sub"]}</p>'
            f'<div class="actions"><a class="btn" href="{app["releases"]}">{t["download"]}<small>{t["download_note"]}</small></a>'
            f'<a href="{app["repository"]}">{t["github"]}</a></div>{head_img}</div>')
    body = (f'<a class="skip" href="#main">{t["skip"]}</a><div class="wrap">'
            f'<div class="top"><a class="mark" href="{"./" if lang == "ja" else "./"}">{t["name"]}</a>{bar}</div>'
            f'<main id="main">{hero}{main}</main><footer>{t["footer"]}</footer></div>')
    body = body.replace("{base}", base).replace("<code>.", "<wbr><code>.")  # 「。」と「.」の間は禁則で切れないので、折り返せる所を足す
    head = head_html(app, lang, t, og_image)
    return f"{head}<body>{body}<script>{SCRIPT_BODY}</script>\n</body>\n</html>\n"


def accent_css(app: dict) -> str:
    """アプリごとの差し色 (明・暗)。ボタンの地と文字も一緒に決める"""
    a = app["accent"]
    def decl(d):
        return f'--accent:{d["accent"]};--btn-bg:{d["btn_bg"]};--btn-ink:{d["btn_ink"]}'
    return (f':root{{{decl(a["light"])}}}\n@media (prefers-color-scheme:dark){{:root:not([data-theme=light]){{{decl(a["dark"])}}}}}\n'
            f':root[data-theme=dark]{{{decl(a["dark"])}}}\n'
            f'.hero-band{{--wordmark-accent:{app["wordmark_accent"]}}}\n')


def page_showcase(app: dict, lang: str, main: str, imgs: dict) -> str:
    """「製品の画面で語る」骨組み。ページの上にシリーズの行き来、節ごとに背景の濃淡、ページごとの OGP 画像"""
    t = app["text"][lang]
    base = "" if lang == "ja" else "../"
    og = app["og"]
    og_image = app["pages"] + "assets/img/" + og["name"]
    og_extra = (f'<meta property="og:image:width" content="1200">\n<meta property="og:image:height" content="630">\n'
                f'<meta property="og:image:alt" content="{html.escape(og["alt"][lang])}">\n')
    nav = series_nav(app["series"], app["key"], lang, t["series_label"], base)
    body = (f'<a class="skip" href="#main">{t["skip"]}</a>{lang_hint(lang)}'
            f'<div class="wrap topbar">{nav}{bar_html(lang)}</div>'
            f'<main id="main">{main}</main><footer><div class="wrap foot">{t["footer"]}</div></footer>')
    body = body.replace("{base}", base).replace("<code>.", "<wbr><code>.")
    head = head_html(app, lang, t, og_image, og_extra)
    return f'{head}<body class="sc">{body}<script>{SCRIPT_BODY}</script>\n<script>{SCRIPT_OS}</script>\n<script>{SCRIPT_LANG_HINT}</script>\n</body>\n</html>\n'


# ----------------------------------------------------------------------------------------------
# フォントのサブセット

class TextCollector(HTMLParser):
    """body の中の字を、太字のゴシック・標準のゴシック・明朝に分けて集める"""
    VOID = {"meta", "link", "br", "img", "input", "hr"}
    BOLD = {"h1", "h2", "h3", "th", "strong", "b"}
    SKIP = {"script", "style", "title", "kbd", "code"}

    def __init__(self):
        super().__init__()
        self.stack: list[tuple[bool, bool, bool]] = []
        self.text = {"bold": set(), "gothic": set(), "mincho": set()}
        self.in_body = False

    def handle_starttag(self, tag, attrs):
        if tag == "body":
            self.in_body = True
        if tag in self.VOID:
            return
        a = dict(attrs)
        classes = (a.get("class") or "").split()
        p = self.stack[-1] if self.stack else (False, False, False)
        bold = p[0] or tag in self.BOLD or "btn" in classes or "mark" in classes or "lead" in classes or "eyebrow" in classes
        gothic = p[1] or tag == "summary" or "sglyph" in classes or "ui" in classes or "bar" in classes or "links" in classes or "series" in classes
        skip = p[2] or tag in self.SKIP
        self.stack.append((bold, gothic, skip))
        # 画像の代替文は読み上げ専用で、画面には出ない

    def handle_endtag(self, tag):
        if tag in self.VOID or not self.stack:
            return
        self.stack.pop()

    def handle_data(self, data):
        if not self.in_body or not self.stack:
            return
        bold, gothic, skip = self.stack[-1]
        if skip:
            return
        chars = {c for c in data if not c.isspace()}
        self.text["bold" if bold else "gothic" if gothic else "mincho"].update(chars)


def make_subset(source: Path, chars: set[str], out: Path) -> int:
    from fontTools import subset
    from fontTools.ttLib import TTFont

    options = subset.Options()
    options.layout_features = ["*"]  # vert・vrt2・halt・chws などの組版の機能を残す
    options.name_IDs = ["*"]
    options.name_languages = ["*"]
    options.name_legacy = True
    options.notdef_outline = True
    options.glyph_names = False
    options.hinting = True
    options.flavor = "woff2"
    options.drop_tables += ["meta"]
    font = TTFont(source, recalcTimestamp=False)
    missing = sorted(c for c in chars if ord(c) not in font.getBestCmap())
    if missing:
        raise SystemExit(f"{source.name} に無い字があります: {''.join(missing)}")
    subsetter = subset.Subsetter(options)
    subsetter.populate(text="".join(sorted(chars)))
    subsetter.subset(font)
    features = {r.FeatureTag for r in font["GSUB"].table.FeatureList.FeatureRecord}
    if "vert" not in features:
        raise SystemExit(f"{out.name}: サブセットに vert が残っていません")
    out.parent.mkdir(parents=True, exist_ok=True)
    font.flavor = "woff2"
    font.save(out)
    return out.stat().st_size


FACES = [
    # (ファイル名, 家族名, 太さ, 元のフォント, 字の集合)
    ("mincho", "Dokusho UD Mincho", 400, "DokushoUDMincho-Regular.woff2"),
    ("gothic", "Dokusho UD Gothic", 400, "DokushoUDGothic-Regular.woff2"),
    ("gothic-bold", "Dokusho UD Gothic", 700, "DokushoUDGothic-Bold.woff2"),
]


def build_fonts(pages: list[str], fonts_dir: Path) -> list[Path]:
    collected = {"bold": set(), "gothic": set(), "mincho": set()}
    for page_html in pages:
        c = TextCollector()
        c.feed(page_html)
        for k in collected:
            collected[k] |= c.text[k]
    ascii_chars = {chr(x) for x in range(0x21, 0x7F)}
    sets = {"mincho": collected["mincho"] | ascii_chars,
            "gothic": collected["gothic"] | collected["bold"] | ascii_chars,
            "gothic-bold": collected["bold"] | ascii_chars}
    css = []
    outputs = []
    for stem, family, weight, source in FACES:
        out = ASSETS / "fonts" / f"{stem}.woff2"
        size = make_subset(fonts_dir / source, sets[stem], out)
        print(f"{out.relative_to(ROOT)}: {len(sets[stem])} 字, {size:,} bytes")
        outputs.append(out)
        css.append(f'@font-face{{font-family:"{family}";font-weight:{weight};font-style:normal;font-display:swap;'
                   f'src:url("fonts/{stem}.woff2") format("woff2")}}')
    shutil.copyfile(fonts_dir / "OFL.txt", ASSETS / "fonts" / "OFL.txt")
    return css


# ----------------------------------------------------------------------------------------------
# 画像

def prepare_images(sources: dict[str, str], suffix: str = "") -> dict[str, dict]:
    out = {}
    (ASSETS / "img").mkdir(parents=True, exist_ok=True)
    def one(rel: str) -> dict:
        src = ROOT / rel
        name = Path(rel).stem.replace("screenshot-", "") + suffix + ".webp"
        dest = ASSETS / "img" / name
        subprocess.run(["magick", str(src), "-define", "webp:method=6", "-quality", "88", str(dest)], check=True)
        size = subprocess.run(["magick", "identify", "-format", "%w %h", str(src) + "[0]"], check=True, capture_output=True, text=True).stdout.split()
        print(f"{dest.relative_to(ROOT)}: {dest.stat().st_size:,} bytes")
        return {"file": name, "w": int(size[0]), "h": int(size[1]), "bytes": dest.stat().st_size}

    for key, rel in sources.items():
        # {"light": 明るいテーマの画像, "dark": 暗いテーマの画像} と書くと、明暗で替わる 1 組になる
        if isinstance(rel, dict):
            out[key] = {**one(rel["light"]), "dark": one(rel["dark"])}
            assert (out[key]["w"], out[key]["h"]) == (out[key]["dark"]["w"], out[key]["dark"]["h"]), f"{key}: 明暗の大きさが違う"
        else:
            out[key] = one(rel)
    return out


def prepare_crops(app: dict, en: bool = False) -> dict[str, dict]:
    """スクリーンショットから切り出した画像 (WebP) と、ページごとの OGP 画像 (1200x630 の JPEG) を書き出す。
    切り出しは元の画素のまま (拡大も加工もしない)。新しくアプリを撮らない"""
    out = {}
    (ASSETS / "img").mkdir(parents=True, exist_ok=True)
    for key, c in app["crops"].items():
        x, y, w, h = c["box"]
        name = c["name"].replace(".webp", "-en.webp") if en else c["name"]

        def crop(src: str, name: str) -> dict:
            src = src.replace("docs/", "docs/en/", 1) if en else src
            dest = ASSETS / "img" / name
            subprocess.run(["magick", str(ROOT / src), "-crop", f"{w}x{h}+{x}+{y}", "+repage",
                            "-define", "webp:method=6", "-quality", "88", str(dest)], check=True)
            print(f"{dest.relative_to(ROOT)}: {w}x{h}, {dest.stat().st_size:,} bytes")
            return {"file": name, "w": w, "h": h, "bytes": dest.stat().st_size}

        out[key] = crop(c["src"], name)
        # "dark" に暗いテーマの元画像を書くと、同じ切り出しで明暗の 1 組にする (名前は -dark を付ける)
        if c.get("dark"):
            out[key]["dark"] = crop(c["dark"], name.replace(".webp", "-dark.webp"))
    og = app["og"]
    x, y, w, h = og["box"]
    dest = ASSETS / "img" / og["name"]
    subprocess.run(["magick", str(ROOT / og["src"]), "-crop", f"{w}x{h}+{x}+{y}", "+repage", "-resize", "1200x630!",
                    "-strip", "-quality", "88", str(dest)], check=True)
    print(f"{dest.relative_to(ROOT)}: 1200x630, {dest.stat().st_size:,} bytes")
    return out


def main() -> int:
    import content

    parser = argparse.ArgumentParser()
    parser.add_argument("--fonts", type=Path, default=None, help="DokushoUD*.woff2 と OFL.txt のあるフォルダ")
    parser.add_argument("--update-icons", action="store_true", help="icons/*.svg を docs/logo.svg から取り出し直す")
    args = parser.parse_args()
    fonts_dir = args.fonts or next((ROOT / p for p in content.FONT_DIRS if (ROOT / p / "DokushoUDMincho-Regular.woff2").exists()), None)
    if not fonts_dir:
        raise SystemExit("読書 UD の woff2 が見つかりません (--fonts で指定してください)")
    app = content.APP
    ASSETS.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(ROOT / app["icon"], ASSETS / "icon.png")
    sync_marks(app["key"], args.update_icons)
    for icon in ICON_DIR.glob("*.svg"):
        shutil.copyfile(icon, ASSETS / f"series-{icon.name}")
    prepared = prepare_images(app["image_sources"])
    showcase = app.get("layout") == "showcase"
    if showcase:
        prepared = {**prepared, **prepare_crops(app)}
    # 英語の画面の画像 (docs/en/ にあるとき): 英語版はこちらを使う。無い画像は日本語のものを使う
    prepared_en = {}
    if app.get("en_images"):
        prepared_en = prepare_images({k: ({m: x.replace("docs/", "docs/en/", 1) for m, x in v.items()} if isinstance(v, dict) else v.replace("docs/", "docs/en/", 1))
                                        for k, v in app["image_sources"].items() if k in app["en_images"]}, "-en")
        if showcase:
            prepared_en.update({k: v for k, v in prepare_crops(app, en=True).items() if k in app["en_images"]})
    # 今回のビルドで使った画像のほかは、site/assets/img/ から外す (使わなくなった画像を残さない。site/ の中だけ)
    used = set()
    for group in (prepared, prepared_en):
        for v in group.values():
            used.add(v["file"])
            if v.get("dark"):
                used.add(v["dark"]["file"])
    used.add(app["og"]["name"])
    for stale in sorted((ASSETS / "img").iterdir()):
        if stale.is_file() and stale.name not in used:
            stale.unlink()
            print(f"{stale.relative_to(ROOT)}: 使わないので外しました")
    pages = {}
    for lang in ("ja", "en"):
        use = {**prepared, **(prepared_en if lang == "en" else {})}
        imgs = {k: {**v, "alt": app["alt"][k][lang]} for k, v in use.items()}
        if showcase:
            pages[lang] = page_showcase(app, lang, content.main_showcase(lang, imgs), imgs)
        else:
            pages[lang] = page(app, lang, content.main_sections(lang, imgs), imgs)
    face_css = build_fonts(list(pages.values()), fonts_dir)
    css = "\n".join(face_css) + "\n" + CSS.lstrip("\n")
    if showcase:
        css += CSS_SHOWCASE.lstrip("\n") + accent_css(app)
        css += app.get("extra_css", "")  # そのアプリだけの CSS (content.py が持つ)
    (ASSETS / "style.css").write_text(css, encoding="utf-8")
    (SITE / "en").mkdir(parents=True, exist_ok=True)
    (SITE / "index.html").write_text(pages["ja"], encoding="utf-8")
    (SITE / "en" / "index.html").write_text(pages["en"], encoding="utf-8")
    total = 0
    for path in sorted(SITE.rglob("*")):
        if path.is_file():
            total += path.stat().st_size
    print(f"site/ の合計: {total:,} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
