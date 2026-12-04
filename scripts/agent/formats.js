// ==================================================
// テスト用のファイルを依存なしで書き出す (ZIP・PNG・EPUB)
// ==================================================
//
// 動作確認用のライブラリ (fixtures.js) を作るためのもの。npm の依存を増やさない
// よう、必要な分だけを Node の標準機能で書いている。
//
// - ZIP は無圧縮 (stored) だけ。EPUB は mimetype を無圧縮で先頭に置く決まりが
//   あるので、全部を無圧縮にしておけば形式の条件を満たせる
// - PNG は 24 ビットの RGB だけ
import { crc32, deflateSync } from "node:zlib";

// 日時は固定にする。毎回同じ中身になり、差分スキャンの確認で余計な違いが出ない
const DOS_DATE = ((2026 - 1980) << 9) | (1 << 5) | 1;
const DOS_TIME = 0;
// ファイル名を UTF-8 として扱う印 (日本語のファイル名のため)
const UTF8_FLAG = 0x0800;

/**
 * ZIP を作る。entries は [{ name, data }] で、data は文字列か Buffer
 * @param {{ name: string, data: string | Buffer }[]} entries
 */
export function zip(entries) {
  const locals = [];
  const centrals = [];
  let offset = 0;
  for (const entry of entries) {
    const name = Buffer.from(entry.name, "utf8");
    const data = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data, "utf8");
    const crc = crc32(data);

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(UTF8_FLAG, 6);
    local.writeUInt16LE(0, 8); // 無圧縮
    local.writeUInt16LE(DOS_TIME, 10);
    local.writeUInt16LE(DOS_DATE, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    locals.push(local, name, data);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(UTF8_FLAG, 8);
    central.writeUInt16LE(0, 10);
    central.writeUInt16LE(DOS_TIME, 12);
    central.writeUInt16LE(DOS_DATE, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(data.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt32LE(offset, 42);
    centrals.push(central, name);

    offset += local.length + name.length + data.length;
  }

  const directory = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, directory, end]);
}

/**
 * 単色に帯を 1 本入れた PNG を作る。表紙の見分けが付けばよいので、それ以上は描かない
 * @param {number} width
 * @param {number} height
 * @param {[number, number, number]} color 背景の RGB
 */
export function png(width, height, color) {
  const stride = width * 3 + 1;
  const raw = Buffer.alloc(stride * height);
  const bandTop = Math.floor(height * 0.6);
  const bandBottom = Math.floor(height * 0.75);
  for (let y = 0; y < height; y++) {
    const inBand = y >= bandTop && y < bandBottom;
    for (let x = 0; x < width; x++) {
      const at = y * stride + 1 + x * 3;
      raw[at] = inBand ? 255 : color[0];
      raw[at + 1] = inBand ? 255 : color[1];
      raw[at + 2] = inBand ? 255 : color[2];
    }
  }

  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8; // ビット深度
  header[9] = 2; // RGB
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    pngChunk("IHDR", header),
    pngChunk("IDAT", deflateSync(raw)),
    pngChunk("IEND", Buffer.alloc(0)),
  ]);
}

function pngChunk(type, data) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body));
  return Buffer.concat([length, body, crc]);
}

/** XML の本文と属性値に入れる文字をエスケープする */
export function escapeXml(text) {
  return String(text)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

/** dc:creator の行 (`creators` があれば複数、無ければ `author` の 1 つ) */
function creators(book) {
  if (!book.creators) return `<dc:creator>${escapeXml(book.author)}</dc:creator>`;
  return book.creators
    .map((c, i) => {
      const id = c.id ?? `creator${i + 1}`;
      const attrs = `${c.refinedRole ? ` id="${id}"` : ""}${c.role ? ` opf:role="${c.role}"` : ""}`;
      const refine = c.refinedRole
        ? `\n    <meta refines="#${id}" property="role" scheme="marc:relators">${escapeXml(c.refinedRole)}</meta>`
        : "";
      return `<dc:creator${attrs}>${escapeXml(c.name)}</dc:creator>${refine}`;
    })
    .join("\n    ");
}

/**
 * 最小限の EPUB 3 を作る。章は本文の XHTML (body の中身) を渡す
 * @param {{
 *   identifier: string,
 *   title: string,
 *   author: string,
 *   creators?: { name: string, id?: string, role?: string, refinedRole?: string }[],  // 渡すと author の代わりに複数の dc:creator にする (role: opf:role、refinedRole: EPUB 3 の refines)
 *   language: string,
 *   chapters: { title: string, body: string }[],
 *   cover?: Buffer,
 * }} book
 */
export function epub(book) {
  const manifest = book.chapters.map(
    (_, i) => `<item id="ch${i + 1}" href="ch${i + 1}.xhtml" media-type="application/xhtml+xml"/>`,
  );
  if (book.cover) {
    manifest.push('<item id="cover" href="cover.png" media-type="image/png" properties="cover-image"/>');
  }
  const spine = book.chapters.map((_, i) => `<itemref idref="ch${i + 1}"/>`);
  const toc = book.chapters.map(
    (chapter, i) => `<li><a href="ch${i + 1}.xhtml">${escapeXml(chapter.title)}</a></li>`,
  );

  const entries = [
    { name: "mimetype", data: "application/epub+zip" },
    {
      name: "META-INF/container.xml",
      data: `<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>`,
    },
    {
      name: "OEBPS/content.opf",
      data: `<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bookid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"${book.creators ? ' xmlns:opf="http://www.idpf.org/2007/opf"' : ""}>
    <dc:identifier id="bookid">${escapeXml(book.identifier)}</dc:identifier>
    <dc:title>${escapeXml(book.title)}</dc:title>
    ${creators(book)}
    <dc:language>${escapeXml(book.language)}</dc:language>
    <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    ${manifest.join("\n    ")}
  </manifest>
  <spine>
    ${spine.join("\n    ")}
  </spine>
</package>`,
    },
    {
      name: "OEBPS/nav.xhtml",
      data: `<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>目次</title></head>
<body><nav epub:type="toc"><ol>${toc.join("")}</ol></nav></body>
</html>`,
    },
    ...book.chapters.map((chapter, i) => ({
      name: `OEBPS/ch${i + 1}.xhtml`,
      data: `<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>${escapeXml(chapter.title)}</title></head>
<body>${chapter.body}</body>
</html>`,
    })),
  ];
  if (book.cover) entries.push({ name: "OEBPS/cover.png", data: book.cover });
  return zip(entries);
}
