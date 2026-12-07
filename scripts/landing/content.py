"""Hayate Library の紹介ページの中身 (build.py が骨組みを作る)。文言は README.md・README.en.md から取る"""

from build import ph, ph_html, band, series_section, story, figure, link_list, more, table, speed_section

# 読書 UD の woff2 は Hayate Reader が同梱している (このリポジトリのフォントは、画面用のゴシックの TTF だけ)。
# 隣に Reader のリポジトリが無いときは `--fonts フォルダ` で指定する
FONT_DIRS = ["../hayate-reader/public/fonts/DokushoUD"]
REPOSITORY = "https://github.com/hayatedayon/hayate-library"
READER = "https://hayatedayon.github.io/hayate-reader/"
FONTS = "https://hayatedayon.github.io/dokusho-ud-fonts/"
SLINT = "https://slint.dev"

APP = {
    "name": "Hayate Library",
    "pages": "https://hayatedayon.github.io/hayate-library/",
    "repository": REPOSITORY,
    "releases": f"{REPOSITORY}/releases/latest",
    "icon": "icons/32x32.png",
    # 「製品の画面で語る」骨組み (build.py)。差し色は本棚の布の緑 (文字とのコントラスト比は明暗とも 4.5:1 以上)
    "layout": "showcase",
    "key": "library",
    "wordmark_accent": "#ff5b3a",
    "accent": {"light": {"accent": "#bd3017", "btn_bg": "#bd3017", "btn_ink": "#ffffff"},  # アイコンの暗い面の朱赤 #d8391c を少し濃く。和紙の地・帯・カードの上で 4.65:1 以上、白い文字は 5.8:1
               "dark": {"accent": "#ff7a5e", "btn_bg": "#ff7a5e", "btn_ink": "#1a0a06"}},  # アイコンの明るい面 #ff5b3a を少し明るく。墨の地・帯・カードの上で 6.1:1 以上
    "series": [
        {"key": "reader", "icon": "series-reader.svg", "name": "Hayate Reader", "url": {"ja": READER, "en": READER + "en/"}},
        {"key": "library", "icon": "series-library.svg", "name": "Hayate Library", "url": {"ja": "https://hayatedayon.github.io/hayate-library/", "en": "https://hayatedayon.github.io/hayate-library/en/"}},
        {"key": "fonts", "name": {"ja": "読書 UD", "en": "Dokusho UD"}, "url": {"ja": FONTS, "en": FONTS + "en/"}},
    ],
    "image_sources": {
        # 明暗で替わる 1 組 (明るいテーマと暗いテーマ。同じライブラリ・同じ操作で、scripts/agent/screenshots.js を
        # HAYATE_SHOT_THEME=light|dark で動かして撮る)
        "library": {"light": "docs/screenshot-library-light.png", "dark": "docs/screenshot-library-dark.png"},
        "marks": {"light": "docs/screenshot-marks-light.png", "dark": "docs/screenshot-marks-dark.png"},
    },
    # 英語版が使う英語の画面 (docs/en/。scripts/agent/screenshots.js を HAYATE_SHOT_LANG=en で動かして撮る)
    "en_images": ["library", "library-mobile", "marks", "search", "series", "listview", "detailview"],
    # スクリーンショットから切り出す画像 (box は x, y, 幅, 高さ。元の画素のまま) と、ページの OGP 画像 (1200x630)
    "crops": {
        "library-mobile": {"src": "docs/screenshot-library-light.png", "dark": "docs/screenshot-library-dark.png", "box": (0, 235, 1200, 280), "name": "crop-library-mobile.webp"},
        "search": {"src": "docs/screenshot-library-light.png", "dark": "docs/screenshot-library-dark.png", "box": (0, 0, 780, 520), "name": "crop-search.webp"},
        "series": {"src": "docs/screenshot-library-light.png", "dark": "docs/screenshot-library-dark.png", "box": (200, 215, 900, 600), "name": "crop-series.webp"},
        "listview": {"src": "docs/screenshot-list-light.png", "dark": "docs/screenshot-list-dark.png", "box": (0, 70, 900, 600), "name": "crop-list.webp"},
        "detailview": {"src": "docs/screenshot-detail-light.png", "dark": "docs/screenshot-detail-dark.png", "box": (0, 10, 1200, 800), "name": "crop-detail.webp"},
    },
    "og": {"src": "docs/screenshot-library.png", "box": (0, 100, 1200, 630), "name": "og.jpg",
           "alt": {"ja": "Hayate Library の本棚。読みかけの本と、表紙の一覧が並ぶ", "en": "The Hayate Library bookshelf with books in progress and a grid of covers"}},
    "extra_css": """
@media (max-width:40rem){
.hero-band .wrap{display:flex;flex-direction:column}
.hero-band .hero-shot{order:1;margin-top:0;margin-bottom:1rem}
.hero-band .actions,.hero-band .dl-note{order:2}
}
""",
    "alt": {
        "library-mobile": {"ja": "Hayate Library の本棚に並ぶ本の表紙", "en": "Book covers on the Hayate Library shelf"},
        "library": {"ja": "Hayate Library の画面。上に読みかけの本、下に表紙の一覧が並び、シリーズは重なった表紙にまとまっている",
                    "en": "Hayate Library showing books in progress at the top and a grid of covers below, with series stacked into single covers"},
        "detail": {"ja": "本の詳細の画面。書誌、読書状態、説明文と、本を開くボタンが並ぶ",
                   "en": "The details of a book: bibliographic information, reading status, description and the button that opens it"},
        "marks": {"ja": "Hayate Reader で付けたしおり・メモ・マーカーの一覧を並べた、本の詳細の画面",
                  "en": "The details of a book listing the bookmarks, notes and markers made in Hayate Reader"},
        "search": {"ja": "検索欄と並べ替え・絞り込みのある、本棚の上の部分", "en": "The top of the bookshelf, with the search box, sorting and filters"},
        "series": {"ja": "シリーズが 1 冊分の表紙にまとまった本棚（『三四郎』は 3 冊、『Alice』は 2 冊）", "en": "A bookshelf where series are stacked into single covers (Sanshiro has 3 volumes, Alice has 2)"},
        "listview": {"ja": "リスト表示の本棚。読みかけの本の進み具合と、1 冊ずつの行が並ぶ", "en": "The list view, with the progress of books in progress and one row per book"},
        "detailview": {"ja": "本の詳細。書誌、読書状態と、「Hayate Reader で続きを読む」のボタン", "en": "The details of a book: bibliographic data, reading status and the button that continues it in Hayate Reader"},
    },
    "text": {
        "ja": {
            "name": "Hayate Library",
            "series_label": "Hayate シリーズ",
            "headline": "<span>電子書籍の|ライブラリを、</span><span>速く探せる|本棚に。</span>",
            "kind": "電子書籍を探すためのデスクトップアプリ",
            "points": ["calibre の|ライブラリを|そのまま開ける", "日本語の|部分一致検索に|対応", "2 万冊でも、|一覧が|すぐに出る", "ネットワーク通信を|しない"],
            "dl_os": {"win": ("Windows 用をダウンロード", "Windows 10 以降"), "mac": ("macOS 用をダウンロード", "macOS 10.15 以降"),
                      "linux": ("Linux 用をダウンロード", "glibc 2.35 以降、X11 または Wayland")},
            "other_os": "ほかの OS",
            "sign": "署名のないインストーラの開き方と、ファイルの確かめ方",
            "stats_h": "測った|速さ",
            "stats": [("起動", "136", " ms", "2 万冊の蔵書で、|アプリを起動してから|一覧が出るまで"),
                      ("変わっていない本を|調べ直す", "199", " ms", "「スキャン」を押してから、変更のない 2 万冊の確認が終わるまで"),
                      ("メモリ", "241〜274", " MB", "2 万冊を読み込んだあと、一覧を端から端まで 40 往復する間、メモリ使用量（RSS）はこの範囲で推移しました。")],
            "stats_note": "Hayate Library 0.2.0 のリリースビルドを、Linux の仮想マシン（6 スレッド、約 3.0 GHz、メモリ 12 GB）で測りました。時間は、ファイルがキャッシュにある状態で各 5 回測った中央値です。",
            "title": "Hayate Library - 速く探せる電子書籍の本棚",
            "description": "電子書籍のライブラリを、速く探せる本棚に。calibre のライブラリも、本を置いただけのフォルダも読み込めます。Windows・macOS・Linux 対応。",
            "tagline": "<span>電子書籍の|ライブラリを、</span><span>速く探せる|本棚に。</span>",
            "sub": "calibre などのライブラリや、本を置いただけのフォルダを読み込み、検索できる表紙一覧を表示します。EPUB・コミック（CBZ）・青空文庫のテキストに対応。ネットワーク通信はしません。",
            "hero": "library",
            "download": "ダウンロード",
            "download_note": "最新のリリースが GitHub で開きます",
            "github": "GitHub のリポジトリ",
            "skip": "本文へ",
            "footer": (
                '<p>ソースコードのライセンスは <a href="' + REPOSITORY + '/blob/main/LICENSE">MIT</a> です。'
                '「Hayate Library」の名称とロゴ・アイコンは MIT ライセンスの対象ではありません。改変したものを配布するときは、名称とアイコンを変えてください'
                '（<a href="' + REPOSITORY + '/blob/main/TRADEMARKS.md">TRADEMARKS.md</a>）。</p>'
                '<p>画面は <a href="' + SLINT + '">Slint</a> で描いています（Made with Slint）。画面の本はパブリックドメインの作品で、表紙と書誌は見本として作ったものです。</p>'
                '<p>このページの文字は <a href="' + FONTS + '">読書 UD</a> で組んでいます（<a href="assets/fonts/OFL.txt">SIL Open Font License 1.1</a>）。</p>'),
        },
        "en": {
            "name": "Hayate Library",
            "series_label": "The Hayate series",
            "headline": 'Turn your <span class="nw">e-book</span> library into a fast, searchable bookshelf.',
            "kind": "A desktop app for finding your e-books",
            "points": ["Opens calibre libraries as they are", "Substring search that works in Japanese", "The list appears at once, even with 20,000 books", "No network connections"],
            "dl_os": {"win": ("Download for Windows", "Windows 10 or later"), "mac": ("Download for macOS", "macOS 10.15 or later"),
                      "linux": ("Download for Linux", "glibc 2.35 or later, X11 or Wayland")},
            "other_os": "Other operating systems",
            "sign": "Opening an unsigned installer, and verifying the files",
            "stats_h": "Measured speed",
            "stats": [("Launch", "136", " ms", "From launching the app until the list appears, with 20,000 books"),
                      ("Recheck unchanged books", "199", " ms", "From selecting Scan until the check of 20,000 unchanged books finishes"),
                      ("Memory", "241–274", " MB", "Memory use (RSS) stayed in this range while scrolling the fully loaded list of 20,000 books end to end and back 40 times.")],
            "stats_note": "Measured with a release build of Hayate Library 0.2.0 on a Linux virtual machine with 6 CPU threads at about 3.0 GHz and 12 GB of RAM. Times are medians of 5 runs per task with files already cached.",
            "title": "Hayate Library - a fast, searchable bookshelf for your e-books",
            "description": "Turn your e-book library into a fast, searchable bookshelf. Reads calibre libraries and plain folders of books. For Windows, macOS and Linux.",
            "tagline": "<span>Turn your e-book library</span> <span>into a fast, searchable bookshelf.</span>",
            "sub": "Reads a calibre library or a plain folder of books, and shows a searchable grid of covers. Supports EPUB, comics (CBZ) and Aozora Bunko text. The app makes no network connections.",
            "hero": "library",
            "download": "Download",
            "download_note": "Opens the latest release on GitHub",
            "github": "Repository on GitHub",
            "skip": "Skip to content",
            "footer": (
                '<p>The source code is under the <a href="' + REPOSITORY + '/blob/main/LICENSE">MIT license</a>. '
                'The name "Hayate Library" and its logo and icon are not covered by it. If you distribute a modified version, change the name and the icon '
                '(<a href="' + REPOSITORY + '/blob/main/TRADEMARKS.md">TRADEMARKS.md</a>).</p>'
                '<p>The interface is drawn with <a href="' + SLINT + '">Slint</a> (Made with Slint). The books on screen are public domain works; the covers and bibliographic data were made as samples.</p>'
                '<p>This page is set in <a href="' + FONTS + 'en/">Dokusho UD</a> (<a href="../assets/fonts/OFL.txt">SIL Open Font License 1.1</a>).</p>'),
        },
    },
}


def features(lang: str) -> list[tuple[str, str]]:
    if lang == "ja":
        return [
            ("calibre のライブラリも、|本を置いただけの|フォルダも",
             "<code>metadata.opf</code>（タイトル・著者・シリーズ・タグ・出版社・説明）と表紙画像を直接解析します。calibre などのライブラリも、そのソフトを入れずにフォルダを選ぶだけで開けます。"
             "管理ソフトを使っていなくても、EPUB やコミック（<code>.cbz</code>）を置いたフォルダなら、本のファイルの中から書誌と表紙を読んで並べます。"
             "小説と漫画のように、複数のライブラリを登録して切り替えられます。青空文庫のテキストや、画像を入れたコミックの <code>.zip</code> も、中身を見て本として並べます。"),
            ("日本語でも|使える|部分一致検索",
             "たとえば、書名の途中にある「猫で」と入力するだけで『吾輩は猫である』が見つかります。2 文字以下でも探せます（3 文字以上の検索には SQLite FTS5 の trigram トークナイザを使用）。"),
            ("シリーズごとに|まとめて表示",
             "漫画のようなシリーズを 1 冊分の表紙にまとめ、開くと巻数順に並べます。書誌にシリーズが無い本も、タイトルから推測します。"
             "シリーズを開くと「続きを読む」で次に読む巻が、本の詳細には次の巻が出ます。"),
            ("冊数が多くても|軽快",
             "スキャンは差分だけを行い、変更の無い本は読み込みも解析もしません。表紙はカードの大きさちょうどに縮めてから画面に渡すので、原寸の表紙が何百枚並んでもスクロールが詰まらず、表紙もにじみません。"
             "一度表示した表紙はしばらく使い回すので、前の棚に戻ったときに元の画像を読み直す手間が減ります。縮小した表紙をディスクに残す設定なら、次の起動時にも使えます。何万冊を下までスクロールしても、描くのは画面の近くの本だけです。"),
            ("お使いの|リーダーで|開く",
             "Hayate Reader で読んだ本は、どこまで読んだかが表紙に表示され、詳細のボタンが「続きを読む」に変わります。Reader で付けたしおり・メモ・マーカーも詳細に並び、その位置から開けます。"),
            ("ローカルで完結",
             "アプリはネットワーク通信を行わず、読書の記録を送信しません。同期に使うフォルダを選ぶと、アプリはそこに記録を書き、利用中の同期サービスがほかの端末にコピーします。Hayate 専用の同期サーバーはありません。細工された本のデータへの対策を重ねています。"),
        ]
    return [
        ("calibre libraries and plain folders alike",
         "It parses <code>metadata.opf</code> (title, authors, series, tags, publisher, description) and the cover image directly, so a calibre library opens just by choosing its folder, without calibre installed. "
         "Without any manager, a folder of EPUB or comic (<code>.cbz</code>) files is read for bibliographic data and covers from inside the files. "
         "Register several libraries, such as novels and comics, and switch between them. Aozora Bunko text and <code>.zip</code> files of comic images are recognized by their contents and shelved as books."),
        ("Substring search that works in Japanese",
         "For example, typing “Wonderland” finds “Alice’s Adventures in Wonderland”. Shorter queries work too (queries of three or more characters use the SQLite FTS5 trigram tokenizer)."),
        ("Grouped by series",
         "A series such as a comic is gathered into one cover and sorted by volume when opened. Books with no series in their data are guessed from the title. "
         "Open a series and \"Continue reading\" shows the next volume to read; the details of a book show the next volume."),
        ("Light even with many books",
         "Scans only look at what changed, so unchanged books are neither read nor parsed again. Covers are shrunk to exactly the size of the card before reaching the screen, so scrolling stays smooth with hundreds of full-size covers and covers do not blur. "
         "The app keeps recently displayed covers in memory, so it can often reuse them when you return to a shelf without reading the original images again. If you enable saving cover thumbnails to disk, the app can reuse them the next time you open it. Scroll through tens of thousands of books and only the books near the screen are drawn."),
        ("Opens in your reader",
         "For books read in Hayate Reader, the cover shows how far you got and the button in the details becomes \"Continue reading\". The bookmarks, notes and markers made in Reader are listed there too and open the book at their position."),
        ("Entirely local",
         "The app makes no network connections and does not send reading records. When you choose a sync folder, the app writes its records there and your file sync service copies them to your other devices. Hayate has no sync server of its own. It has layered defenses against crafted book data."),
    ]


# 特長の見出しの下の 1 行 (日本語は tsuzuri で一文ずつ書いた。記録は作業の外の copy/library-landing.md.tsuzuri。features の 1〜4 の順)。
# 長い説明 (features の段落) は、<details> に今の文のまま入れる
CARD_LINES = {
    "ja": ["タグ・著者・|出版社・|読書状態での|絞り込みと|組み合わせられます。",
           "漫画のシリーズを 1 冊分の表紙に|まとめ、|開くと巻数順に|並べます。", "変更のない本は、|読み込みも|解析も|省きます。",
           "Hayate Reader が入っていればそのアプリで、なければファイルの種類に関連付けた OS の既定のアプリで本を開きます。<code>.zip</code> に入った本を開くには Hayate Reader が必要です。Hayate Reader で読んだ本は、読んだ位置やしおりから開き直せます。"],
    "en": ["Combine it with filters for tags, authors, publishers and reading status.",
           "A comic series is gathered into one cover and sorted by volume when opened.", "Unchanged books are neither read nor parsed again.",
           "Books open in Hayate Reader if it’s installed, or in your system’s default app for that file type. Books in <code>.zip</code> files require Hayate Reader. For books you read in Hayate Reader, you can pick up where you left off or jump to a bookmark."],
}


# 詳細を開いたときに分かる内容。特長の添字は features と同じ。
DETAIL_LABELS = {
    "ja": (
        "書名の一部で探す",
        "次に読む巻の見つけ方",
        "本の読み込みと表紙表示の仕組み",
        "Hayate Reader のしおりやメモから開く",
        "通信と読書の記録の置き場所",
    ),
    "en": (
        "Searching by part of a title",
        "Finding the next volume",
        "How books are scanned and covers displayed",
        "Opening books from Hayate Reader bookmarks and notes",
        "Network activity and where reading records are stored",
    ),
}


def download_buttons(lang: str, links: bool = True) -> str:
    """OS に合った主ボタン (JavaScript が見せる。無いとき・判定できないときは「ダウンロード」のまま)"""
    t = APP["text"][lang]
    os_btns = "".join(
        f'<a class="btn dl-os" data-os="{k}" href="{APP["releases"]}" hidden>{name}<small>{req}</small></a>'
        for k, (name, req) in t["dl_os"].items())
    default = f'<a class="btn dl-default" href="{APP["releases"]}">{t["download"]}</a>'
    extra = f'<a href="#other-os">{t["other_os"]}</a>' if links else ""
    return f'<div class="actions">{default}{os_btns}{extra}</div><p class="dl-note">{t["download_note"]}</p>'


def main_showcase(lang: str, imgs: dict) -> str:
    ja = lang == "ja"
    t = APP["text"][lang]
    feats = features(lang)  # 0 calibre・フォルダ 1 検索 2 シリーズ 3 軽快 4 リーダーで開く 5 ローカル
    lines = CARD_LINES[lang]
    detail = DETAIL_LABELS[lang]

    hero_image = {**imgs["library"], "alt": imgs["library-mobile"]["alt"]}
    hero = (f'<section class="band hero-band"><div class="wrap"><p class="eyebrow"><img src="{{base}}assets/series-library.svg" width="112" height="112" alt=""><span>Hayate <span class="wordmark-accent">Library</span></span></p>'
            f'<h1>{ph_html(t["headline"])}</h1><p class="sub kind">{ph(t["kind"])}</p>{download_buttons(lang)}'
            f'{figure(hero_image, "", "hero-shot", lazy=False, narrow=imgs["library-mobile"])}</div></section>')
    # 要点の「ネットワーク通信をしない」に、ローカルで完結する特長の説明を付ける
    say = ('<ul class="say">' + "".join(
        f"<li>{ph(x)}{more(detail[4], '<p>' + feats[5][1] + '</p>') if k == 3 else ''}</li>" for k, x in enumerate(t["points"])) + "</ul>")
    parts = [hero, band("", say, "say"), speed_section(t["stats_h"], t["stats"], t["stats_note"])]
    # 写真のある特長はすべて「1 節 1 つの話」(大きな題・短い説明・大きな画面、左右を入れ替える)
    def feat_story(i: int, img: str, rev: bool) -> str:
        h, body = feats[i]
        return story(h, lines[i - 1], figure(imgs[img], "", "", lazy=True), more(detail[i - 1], f"<p>{body}</p>"), rev)
    rows = feat_story(1, "search", False) + feat_story(2, "series", True) + feat_story(3, "listview", False) + feat_story(4, "detailview", True)
    parts.append(band("特長" if ja else "Features", rows, sub="Features"))

    if ja:
        shelf = table(["置き方", "本棚に並べるもの"], [
            ["<code>metadata.opf</code> 付きの本のフォルダ（calibre などが作るもの）", "<code>.epub</code>、無ければ <code>.cbz</code>、それも無ければ <code>.txt</code>。書誌は OPF から、表紙は <code>cover.jpg</code> などか本のファイルの中から"],
            ["本を置いただけのフォルダの <code>.epub</code>・<code>.cbz</code>", "1 ファイル 1 冊。書誌と表紙は本のファイルの中から（深さ 8 まで）"],
            ["青空文庫形式のテキスト（<code>.txt</code>、またはそれを入れた <code>.zip</code>）", "先頭の見出しの題名と著者で並べる"],
            ["画像を入れた <code>.zip</code>", "コミックとして並べる"],
            ["青空文庫形式ではない単独の <code>.txt</code>", "並べない（本とは限らないため）"],
        ])
        parts.append(band("読み込める|本", f'<div class="prose"><p>{feats[0][1]}</p></div>' + shelf, sub="Books it reads", intro="NAS など、ネットワーク上の共有にあるライブラリも指定できます。"))
        reader = (f'<p>{lines[3]}</p>'
                  '<p>Hayate Reader が入っていれば、ボタンが「Hayate Reader で開く」になります。読んだ本は表紙に進み具合のバーと「読了」の帯が付き、「最近読んだ」で並べ替えられます。'
                  'Reader で付けたしおり・メモ・マーカーは詳細に並び、押すとその位置から開きます。同期に使うフォルダを選ぶと、アプリはそこに記録を書き、利用中の同期サービスがほかの端末にコピーします。</p>'
                  '<p><a href="' + READER + '">Hayate Reader の紹介ページ</a></p>')
        reader_sec = ("Hayate Reader と|使う", reader)
        head, rows = ["OS", "ファイル", "必要環境"], [
            ("win", "Windows（x64）", "<code>.msi</code> または <code>.exe</code>", "Windows 10 以降"),
            ("win", "Windows（32bit）", "名前に <code>x86</code> が付いた <code>.msi</code> または <code>.exe</code>", "Windows 10（32bit 版）"),
            ("mac", "macOS（Apple Silicon）", "<code>.dmg</code>", "macOS 10.15 以降"),
            ("mac", "macOS（Intel）", "<code>.dmg</code>", "macOS 10.15 以降"),
            ("linux", "Linux（x64）", "<code>.deb</code>・<code>.rpm</code>・<code>.AppImage</code>", "glibc 2.35 以降（Ubuntu 22.04 相当）、X11 または Wayland"),
            ("win linux", "Windows・Linux（インストール不要）", "<code>…-portable.zip</code>・<code>…-portable.tar.gz</code>", "上と同じ"),
        ]
        mac_choice = '<p class="note">「この Mac について」で「チップ」が Apple M シリーズなら Apple Silicon 用、「プロセッサ」が Intel なら Intel 用を選びます。</p>'
        plain = '<p class="note">各 OS 向けのインストーラだけで使えます。Node.js やブラウザ、WebView など、ほかのソフトを別に入れる必要はありません。</p>'
        verify = ('<p>ダウンロードしたファイルが壊れていないかは、添付の <code>SHA256SUMS.txt</code> に載っている値と比べて確かめられます。'
                  'GitHub Actions がこのリポジトリからビルドしたファイルかどうかは、<code>gh attestation verify</code> で確かめられます。'
                  '確認の手順は <a href="' + REPOSITORY + '/blob/main/SECURITY.md">SECURITY.md</a> にあります。部品表（SBOM）も添付しています。</p>'
                  '<p>現在のリリースはコード署名を行っていないため、初回起動時に OS の確認画面が表示されます。macOS は「システム設定」の「プライバシーとセキュリティ」で「このまま開く」を、Windows は確認の画面で「詳細情報」から「実行」を選びます。</p>')
        tested = '<p class="note">Linux と Windows（64bit・32bit）は実機で動作を確認しています。macOS 版は CI でビルドとテストを行っていて、実機での動作確認はこれからです。</p>'
        dl_h, series_h = "ダウンロードと|対応 OS", "Hayate シリーズ"
        series_links = link_list([
            (READER, "Hayate Reader", "縦書き対応の EPUB・コミック|リーダー。|本を読む"),
            (APP["pages"], "Hayate Library", "このページ"),
            (FONTS, "読書 UD", "本を読むための|フォント。|画面の標準フォントに|同梱しています"),
            (REPOSITORY, "GitHub", "ソース、リリース、Issue"),
        ])
    else:
        shelf = table(["What you place", "What goes on the shelf"], [
            ["A book folder with <code>metadata.opf</code> (as made by calibre and similar)", "<code>.epub</code>, else <code>.cbz</code>, else <code>.txt</code>. Data comes from the OPF; the cover from <code>cover.jpg</code> or similar, or from inside the book"],
            ["<code>.epub</code> and <code>.cbz</code> files in a plain folder", "One book per file. Data and cover are read from inside the file (up to 8 levels deep)"],
            ["Aozora Bunko text (<code>.txt</code>, or a <code>.zip</code> containing one)", "Shelved by the title and author in its header"],
            ["A <code>.zip</code> of images", "Shelved as a comic"],
            ["A lone <code>.txt</code> that is not in Aozora Bunko format", "Not shelved (it may not be a book)"],
        ])
        parts.append(band("Books it reads", f'<div class="prose"><p>{feats[0][1]}</p></div>' + shelf, sub="Books it reads", intro="A library on a network share such as a NAS can be used too."))
        reader = (f'<p>{lines[3]}</p>'
                  '<p>If Hayate Reader is installed, the button becomes "Open in Hayate Reader". Books you have read get a progress bar and a "Finished" ribbon on the cover, and can be sorted by "Recently read". '
                  'Bookmarks, notes and markers made in Reader are listed in the details and open the book at their position. When you choose a sync folder, the app writes its records there and your file sync service copies them to your other devices.</p>'
                  '<p><a href="' + READER + 'en/">Hayate Reader</a> (the project page)</p>')
        reader_sec = ("Use it with Hayate Reader", reader)
        head, rows = ["OS", "File", "Requirements"], [
            ("win", "Windows (x64)", "<code>.msi</code> or <code>.exe</code>", "Windows 10 or later"),
            ("win", "Windows (32-bit)", "<code>.msi</code> or <code>.exe</code> with <code>x86</code> in the name", "Windows 10 (32-bit)"),
            ("mac", "macOS (Apple Silicon)", "<code>.dmg</code>", "macOS 10.15 or later"),
            ("mac", "macOS (Intel)", "<code>.dmg</code>", "macOS 10.15 or later"),
            ("linux", "Linux (x64)", "<code>.deb</code>, <code>.rpm</code>, <code>.AppImage</code>", "glibc 2.35 or later (Ubuntu 22.04 equivalent), X11 or Wayland"),
            ("win linux", "Windows and Linux (no installation)", "<code>...-portable.zip</code>, <code>...-portable.tar.gz</code>", "Same as above"),
        ]
        mac_choice = '<p class="note">In “About This Mac,” choose the Apple Silicon download if Chip shows an Apple M-series chip, or the Intel download if Processor shows Intel.</p>'
        plain = '<p class="note">The installer for your OS is all you need. There is no Node.js, browser, WebView or other software to install separately.</p>'
        verify = ('<p>Check for a corrupted download by comparing its checksum with the attached <code>SHA256SUMS.txt</code>. '
                  'Use <code>gh attestation verify</code> to check that GitHub Actions built the file from this repository. '
                  'See <a href="' + REPOSITORY + '/blob/main/SECURITY.md">SECURITY.md</a> for both checks. An SBOM (software bill of materials) is attached too.</p>'
                  '<p>The current releases are not code-signed, so your OS shows a confirmation screen on first launch. On macOS, choose "Open Anyway" in System Settings under Privacy and Security. On Windows, choose "More info" and then "Run anyway".</p>')
        tested = '<p class="note">Linux and Windows (64-bit and 32-bit) have been tested on real machines. The macOS build is built and tested in CI, but has not yet been tried on a real Mac.</p>'
        dl_h, series_h = "Download and requirements", "The Hayate series"
        series_links = link_list([
            (READER + "en/", "Hayate Reader", "An EPUB and comic reader for vertical Japanese. For reading"),
            (APP["pages"] + "en/", "Hayate Library", "This page"),
            (FONTS + "en/", "Dokusho UD", "Fonts for reading books, bundled as the interface font"),
            (REPOSITORY, "GitHub", "Source, releases and issues"),
        ])

    # Reader と使う: 本文と、しおり・メモ・マーカーの画面
    marks = figure(imgs["marks"], "", "", lazy=True)

    th = "".join(f'<th scope="col">{c}</th>' for c in head)
    tr = "".join(f'<tr data-os="{o}"><td>{a}</td><td data-label="{head[1]}">{b}</td><td data-label="{head[2]}">{c}</td></tr>' for o, a, b, c in rows)
    os_table = f'<div class="tbl"><table class="os-table"><thead><tr>{th}</tr></thead><tbody>{tr}</tbody></table></div>'
    dl_body = (f'<div class="dl-head">{download_buttons(lang, links=False)}</div>'
               f'<h3 class="sub-h" id="other-os">{t["other_os"]}</h3>{os_table}{mac_choice}{plain}{tested}{more(t["sign"], verify)}')
    parts.append(band(dl_h, dl_body, "download", alt=True, sub="Download"))
    parts.append(band(reader_sec[0], f'<div class="split lib"><div class="prose">{reader_sec[1]}</div>{marks}</div>', sub="With Reader"))  # Reader と使う: ダウンロードの後ろ
    gh = f'<p class="note"><a href="{REPOSITORY}">{t["github"]}</a></p>'
    parts.append(band(series_h, series_section(APP["series"], "library", lang, "" if ja else "../") + gh, alt=True, sub="The series"))
    return "".join(parts)
