// ==================================================
// 起動中のアプリの画面を調べて操作する (Slint の MCP サーバーとの通信)
// ==================================================
//
// 開発版を `--features dev-tools` で作り、SLINT_MCP_PORT を渡して起動すると、アプリの中で
// MCP (Model Context Protocol) のサーバーが動く (Cargo.toml の dev-tools)。ここは HTTP で
// その道具 (要素の一覧・クリック・キー入力・スクリーンショット) を呼ぶ。
//
// 要素は、読み上げ用の名前 (accessible-label) と種類 (BookCard・AppButton・AppSelect …) で探す。
// Text の読み上げ用の名前は、表示している文字そのもの。

/** 要素の一覧で一度に取る数の上限 (MCP の上限) */
const MAX_ELEMENTS = 1000;
/** 重なる窓の種類 (手前のものから)。スクロールで隠れた要素を探す窓 */
const DIALOGS = ["BookDialog", "DuplicatesDialog", "StatsDialog", "SettingsDialog"];

export class Session {
  /** @param {number} port */
  constructor(port) {
    this.url = `http://127.0.0.1:${port}/mcp`;
    this.nextId = 1;
    this.window = null;
  }

  async rpc(method, params = {}) {
    const response = await fetch(this.url, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json, text/event-stream" },
      body: JSON.stringify({ jsonrpc: "2.0", id: this.nextId++, method, params }),
    });
    let text = await response.text();
    // Streamable HTTP の答えは、SSE の data: 行で返ることもある
    if (/^(event|data):/m.test(text)) {
      text = text
        .split("\n")
        .filter((line) => line.startsWith("data:"))
        .map((line) => line.slice(5))
        .join("\n");
    }
    const body = text.trim() ? JSON.parse(text) : null;
    if (body?.error) throw new Error(`MCP ${method}: ${body.error.message ?? JSON.stringify(body.error)}`);
    return body?.result;
  }

  /** 道具を呼ぶ。答えの文字の部分は JSON として読む */
  async tool(name, args = {}) {
    const result = await this.rpc("tools/call", { name, arguments: args });
    if (result?.isError) {
      throw new Error(`${name}: ${result.content?.map((c) => c.text).join(" ")}`);
    }
    return result?.content ?? [];
  }

  async toolJson(name, args) {
    const text = (await this.tool(name, args)).find((c) => c.type === "text")?.text;
    return text ? JSON.parse(text) : {};
  }

  /** つなぐ。ウィンドウが開くまで待つ */
  async connect() {
    await this.rpc("initialize", {
      protocolVersion: "2025-03-26",
      capabilities: {},
      clientInfo: { name: "hayate-library-agent", version: "1" },
    });
    const { windowHandles = [] } = await this.toolJson("list_windows");
    if (windowHandles.length === 0) throw new Error("ウィンドウがまだありません");
    this.window = windowHandles[0];
    return this;
  }

  async windowProperties() {
    return this.toolJson("get_window_properties", { windowHandle: this.window });
  }

  /**
   * 見えている要素の一覧 (`within` を渡すと、その種類の部品 (BookDialog など) の中だけ)。1 つずつ { handle, types, ids, label, role, value, selected, enabled, x, y, width, height }
   * @returns {Promise<Element[]>}
   */
  async elements(within) {
    const { rootElementHandle } = await this.windowProperties();
    let root = rootElementHandle;
    if (within) {
      // 一覧は MAX_ELEMENTS で打ち切られる。後ろにある窓の中を見るときは、その部品から取る
      const { elementHandles = [] } = await this.toolJson("query_element_descendants", {
        elementHandle: rootElementHandle,
        queryStack: [{ matchDescendants: true }, { matchElementTypeName: within }],
        findAll: false,
      });
      if (elementHandles.length === 0) return [];
      root = elementHandles[0];
    }
    const { elements = [] } = await this.toolJson("get_element_tree", {
      elementHandle: root,
      maxElements: MAX_ELEMENTS,
    });
    return elements.map((e) => ({
      handle: e.handle,
      types: e.typeNamesAndIds.map((t) => t.typeName).filter(Boolean),
      ids: e.typeNamesAndIds.map((t) => t.id).filter(Boolean),
      label: e.accessibleLabel ?? "",
      role: e.accessibleRole ?? "",
      value: e.accessibleValue ?? "",
      selected: e.accessibleItemSelected === true,
      enabled: e.accessibleEnabled === true,
      x: e.absolutePosition?.x ?? 0,
      y: e.absolutePosition?.y ?? 0,
      width: e.size?.width ?? 0,
      height: e.size?.height ?? 0,
    }));
  }

  /**
   * 条件に合う要素 (一覧の順)。`query` は { label, type, id, role }。label は文字列 (一致) か
   * 正規表現、type は種類の名前 (BookCard など)、id は "AppButton::txt" のような ID
   * @typedef {{ label?: string | RegExp, type?: string, id?: string, role?: string }} Query
   * @param {Query} query
   */
  async findAll(query) {
    return (await this.elements()).filter((e) => matches(e, query));
  }

  /** 条件に合う n 番目の要素 (無ければ投げる) */
  async find(query, n = 0) {
    const found = await this.findAll(query);
    if (found[n]) return found[n];
    const revealed = (await this.#revealInDialog(query, n)) ?? (await this.#revealInGrid(query, n));
    if (revealed) return revealed;
    throw new Error(`要素が見つかりません: ${describe(query)} (${found.length} 個)`);
  }

  /**
   * 開いている窓 (手前のもの) の中で、スクロールして隠れた要素を探す。要素の一覧には見えている要素
   * しか載らず、窓の中身が窓に収まらないと、下の方の欄が隠れる (画面の小さい環境や、フォントの行の
   * 高さが高いとき)。窓が開いていなければ null
   */
  async #revealInDialog(query, n) {
    const dialog = await this.#frontDialog();
    if (!dialog) return null;
    await this.scroll({ type: dialog }, -10_000);
    let previous;
    for (let step = 0; step < 30; step++) {
      const elements = await this.elements();
      const found = elements.filter((e) => matches(e, query));
      if (found[n]) return found[n];
      // 下の端まで来て、見えるものが変わらなくなったら諦める
      const seen = elements.map((e) => `${e.label}@${e.y}`).join("|");
      if (seen === previous) return null;
      previous = seen;
      await this.scroll({ type: dialog }, 200);
    }
    return null;
  }

  /** 重なっている窓のうち、いちばん手前に開いているものの種類 (無ければ null) */
  async #frontDialog() {
    for (const type of DIALOGS) {
      if ((await this.findAll({ type })).length > 0) return type;
    }
    return null;
  }

  /**
   * 窓 (SettingsDialog・BookDialog・StatsDialog・DuplicatesDialog) の中を上から下へスクロールしながら、
   * 見えた要素を `visit` に渡す。終わったら窓を上に戻す。窓が開いていなければ、見えているものだけ
   */
  async #scanDialog(dialog, visit) {
    if ((await this.findAll({ type: dialog })).length === 0) {
      visit(await this.elements());
      return;
    }
    await this.scroll({ type: dialog }, -10_000);
    let previous;
    for (let step = 0; step < 60; step++) {
      const elements = await this.elements(dialog);
      visit(elements);
      const seen = elements.map((e) => `${e.label}@${Math.round(e.y)}`).join("|");
      if (seen === previous) break;
      previous = seen;
      await this.scroll({ type: dialog }, 200);
    }
    await this.scroll({ type: dialog }, -10_000);
  }

  /**
   * 窓の中の文字を、スクロールしながらすべて集める (見えた順。同じ文字は 1 つ)。`texts` は見えている
   * 文字だけなので、窓に収まらない分も確かめるときに使う
   */
  async textsInDialog(dialog) {
    const collected = new Set();
    await this.#scanDialog(dialog, (elements) => {
      for (const e of elements) if (e.types.includes("Text") && e.label) collected.add(e.label);
    });
    return [...collected];
  }

  /**
   * 窓の中で条件に合う要素を、スクロールしながらすべて集める (見えた順)。同じ要素は 1 つ。窓の中の
   * 要素は作り直されず、ハンドルが変わらないので、それで見分ける (しおり・メモ・マーカーの行
   * (MarkItem) のように、読み上げ用の名前が無いものもある)
   */
  async collectInDialog(dialog, query) {
    const collected = new Map();
    await this.#scanDialog(dialog, (elements) => {
      for (const e of elements) {
        const key = JSON.stringify(e.handle);
        if (matches(e, query) && !collected.has(key)) collected.set(key, e);
      }
    });
    return [...collected.values()];
  }

  /**
   * 一覧 (BookGrid) の中で、スクロールして隠れたカードを探す。一覧は見えている行のカードしか
   * 作らないので、本が窓に収まらないと、下の方のカードは要素の一覧に載らない。探すのがカード
   * (BookCard) でなければ null。見つかったら、その位置で止めて、一覧の真ん中に寄せる
   * (端で切れたカードは押せない)
   */
  async #revealInGrid(query, n) {
    if (query.type !== "BookCard") return null;
    let found = null;
    let grid = null;
    await this.#scanGrid((elements) => {
      found = elements.filter((e) => matches(e, query))[n] ?? null;
      grid = elements.find((e) => e.types.includes("BookGrid")) ?? null;
      return found !== null;
    });
    if (!found || !grid) return found;
    await this.#scrollGrid(found.y + found.height / 2 - (grid.y + grid.height / 2));
    return (await this.findAll(query))[n] ?? found;
  }

  /**
   * 一覧を上から下へスクロールしながら、条件に合う要素を集める (一覧の順、`label` が同じものは 1 つ)。
   * 一覧は見えている行のカードしか作らないので、`findAll` では窓に収まる分しか取れない。
   * 終わったら一覧を上に戻す。一覧が無ければ、見えているものだけ
   */
  async collectInGrid(query) {
    const collected = new Map();
    await this.#scanGrid((elements) => {
      for (const e of elements) if (matches(e, query) && !collected.has(e.label)) collected.set(e.label, e);
      return false;
    });
    await this.#scrollGrid(-1_000_000);
    return [...collected.values()];
  }

  /** 一覧を上から下へ、見えている行ごとに `visit` に渡す。`visit` が true を返したらそこで止める */
  async #scanGrid(visit) {
    let elements = await this.elements();
    const grid = elements.find((e) => e.types.includes("BookGrid"));
    if (!grid) return visit(elements);
    // 上の端から。一覧が上にあれば何も動かない
    await this.#scrollGrid(-1_000_000);
    elements = await this.elements();
    let previous;
    for (let step = 0; step < 500; step++) {
      if (visit(elements)) return true;
      const cards = elements.filter((e) => e.types.includes("BookCard"));
      const view = cards.map((e) => `${e.label}@${Math.round(e.y)}`).join("|");
      // 下の端まで来て、見えるものが変わらなくなったら終わり
      if (view === previous) return false;
      previous = view;
      await this.#scrollGrid(Math.max(100, grid.height * 0.6));
      elements = await this.elements();
    }
    return false;
  }

  async #scrollGrid(dy) {
    await this.scroll({ type: "BookGrid" }, dy);
    // 行は次の描き直しで作られる
    await new Promise((resolve) => setTimeout(resolve, 60));
  }

  /**
   * 要素を押す。一覧のカードは表紙が届くたびに作り直されるので、探してから押すまでの間に
   * 作り直されていたら、探し直して押す
   */
  async click(query, n = 0) {
    for (let attempt = 0; ; attempt++) {
      const element = await this.#settled(query, n, await this.find(query, n));
      try {
        await this.tool("click_element", { elementHandle: element.handle, action: "SingleClick", button: "Left" });
        return element;
      } catch (err) {
        if (attempt >= 3 || !/destroyed/.test(String(err))) throw err;
      }
    }
  }

  /**
   * 作られた直後の要素は、まだ配置されていない (位置や大きさが次の描画で変わる) ことがあり、
   * そのときに押すと、押した位置に何も無く、押下が届かない (結果の行のボタンや、取り込みで
   * 差し替えたカードで、まれに起きた)。位置と大きさが続けて 2 回同じになってから押す
   */
  async #settled(query, n, element) {
    let last = element;
    for (let i = 0; i < 25; i++) {
      await new Promise((resolve) => setTimeout(resolve, 40));
      const next = await this.find(query, n);
      if (next.width > 0 && next.height > 0 && next.x === last.x && next.y === last.y && next.width === last.width && next.height === last.height) {
        return next;
      }
      last = next;
    }
    return last;
  }

  /**
   * キーを押す。名前 (Escape・Enter・ArrowDown・Backspace・Home・End・Tab …) か 1 文字。
   * `modifiers` は { control, shift, alt, meta }
   */
  async press(key, modifiers = {}) {
    const text = KEYS[key] ?? key;
    const held = Object.entries(modifiers)
      .filter(([, on]) => on)
      .map(([name]) => MODIFIER_KEYS[name]);
    for (const modifier of held) {
      await this.tool("dispatch_key_event", { windowHandle: this.window, text: modifier, eventType: "Press" });
    }
    await this.tool("dispatch_key_event", { windowHandle: this.window, text, eventType: "PressAndRelease" });
    for (const modifier of held.reverse()) {
      await this.tool("dispatch_key_event", { windowHandle: this.window, text: modifier, eventType: "Release" });
    }
  }

  /** 要素の真ん中でホイールを回して、`dy` だけ下へスクロールする (負なら上へ) */
  async scroll(query, dy) {
    const element = await this.find(query);
    await this.tool("dispatch_pointer_scroll", {
      windowHandle: this.window,
      position: { x: element.x + element.width / 2, y: element.y + element.height / 2 },
      deltaX: 0,
      deltaY: -dy,
    });
  }

  /** 入力欄の文字を置き換える (入力欄を押してから、全部選んで打ち直す) */
  async fill(query, text) {
    await this.click(query);
    await this.press("a", { control: true });
    await this.press("Backspace");
    for (const char of text) await this.press(char);
  }

  /** 選択欄 (AppSelect、widgets.slint) を開いて、項目を選ぶ。選択欄は読み上げ用の名前で探す */
  async pick(selectLabel, itemLabel) {
    // 詳細の読書状態は、読み込みが済むまで押せない。一覧が開くまで押し直す
    const item = await this.waitFor(async () => {
      const found = (await this.findAll({ type: "SelectItem", label: itemLabel }))[0];
      if (!found) await this.click({ type: "AppSelect", label: selectLabel });
      return found;
    }, { intervalMs: 200 });
    await this.tool("click_element", { elementHandle: item.handle, action: "SingleClick", button: "Left" });
  }

  /** PNG で撮る */
  async screenshot() {
    const content = await this.tool("take_screenshot", { windowHandle: this.window, imageMimeType: "image/png" });
    const image = content.find((c) => c.type === "image");
    if (!image) throw new Error("スクリーンショットを撮れませんでした");
    return Buffer.from(image.data, "base64");
  }

  /** `check` が真 (null・undefined・false 以外) を返すまで待ち、その値を返す */
  async waitFor(check, { timeoutMs = 10_000, intervalMs = 100 } = {}) {
    const deadline = Date.now() + timeoutMs;
    let last;
    for (;;) {
      try {
        const value = await check();
        if (value !== null && value !== undefined && value !== false) return value;
        last = value;
      } catch (err) {
        last = err;
      }
      if (Date.now() > deadline) {
        throw new Error(`${timeoutMs / 1000} 秒待っても条件が満たされませんでした (${last instanceof Error ? last.message : last})`);
      }
      await new Promise((resolve) => setTimeout(resolve, intervalMs));
    }
  }

  /** 見えている文字 (Text) をすべて、並んでいる順に (`within` は elements と同じ) */
  async texts(within) {
    return (await this.elements(within))
      .filter((e) => e.types.includes("Text"))
      .map((e) => e.label)
      .filter(Boolean);
  }

  /** 押せる要素と見出しの一覧 (人が読むためのもの) */
  async outline() {
    const lines = [];
    for (const e of await this.elements()) {
      const kind = e.types.find((t) => /^[A-Z]/.test(t) && !BASIC_TYPES.has(t)) ?? "";
      const interesting = kind || e.role === "Button" || e.role === "TextInput";
      if (!interesting || !e.label) continue;
      lines.push(`${kind || e.role}\t"${e.label}"\t(${Math.round(e.x)}, ${Math.round(e.y)} ${Math.round(e.width)}x${Math.round(e.height)})`);
    }
    return lines.join("\n");
  }
}

/** 部品として一覧に出さない、組み込みの要素 */
const BASIC_TYPES = new Set([
  "Rectangle",
  "Text",
  "TouchArea",
  "FocusScope",
  "Image",
  "HorizontalLayout",
  "VerticalLayout",
  "GridLayout",
  "FlexboxLayout",
  "Flickable",
  "Window",
  "Empty",
  "Path",
  "Clip",
]);

/** キーの名前と、Slint がキーに使う文字 (i-slint-common の key_codes) */
const KEYS = {
  Escape: "\u001b",
  Enter: "\n",
  Return: "\n",
  Tab: "\t",
  Backspace: "\u0008",
  Delete: "\u007f",
  ArrowUp: "",
  ArrowDown: "",
  ArrowLeft: "",
  ArrowRight: "",
  Home: "",
  End: "",
  PageUp: "",
  PageDown: "",
};

const MODIFIER_KEYS = {
  shift: "\u0010",
  control: "\u0011",
  alt: "\u0012",
  meta: "\u0017",
};

function matchText(text, expected) {
  return expected instanceof RegExp ? expected.test(text) : text === expected;
}

function matches(element, { label, type, id, role }) {
  return (
    (label === undefined || matchText(element.label, label)) &&
    (type === undefined || element.types.includes(type)) &&
    (id === undefined || element.ids.includes(id)) &&
    (role === undefined || element.role === role)
  );
}

function describe(query) {
  return Object.entries(query)
    .map(([key, value]) => `${key}=${value}`)
    .join(" ");
}
