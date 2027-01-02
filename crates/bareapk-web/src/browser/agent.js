// Runs in a world of its own in each frame, where scripts of the page cannot see it. It tells the embedder what the
// protocol has no event for, and answers questions about the document.
(() => {
  // A new window keeps its worlds when its first page is of the same origin, but it gets another document.
  if (globalThis.bareapk?.of === document) return;
  const isMain = window === window.top;
  const tell = (kind, value) => globalThis.bareapkTell && bareapkTell(JSON.stringify([kind, value]));
  const later = (work) => {
    let waits = false;
    return () => {
      if (waits) return;
      waits = true;
      requestAnimationFrame(() => { waits = false; work(); });
    };
  };
  const view = window.visualViewport;

  // --- Scrolling, size and scale ---

  const place = () => {
    const root = document.documentElement;
    if (!root) return null;
    const body = document.body;
    // The element fills the window at least, so its own box tells more about short documents.
    const own = Math.max(root.getBoundingClientRect().height, body ? body.scrollHeight : 0);
    const height = root.scrollHeight > innerHeight ? root.scrollHeight : own;
    return [view.pageLeft, view.pageTop, view.scale, root.scrollWidth, Math.ceil(height), ...zoomRange(root)];
  };
  /** The smallest and the largest scale that the page allows. */
  const zoomRange = (root) => {
    const rules = {};
    for (const meta of document.querySelectorAll("meta[name=viewport]")) {
      for (const rule of meta.content.split(/[,;]/)) {
        const [name, value] = rule.split("=");
        if (value) rules[name.trim().toLowerCase()] = value.trim().toLowerCase();
      }
    }
    if (["no", "0"].includes(rules["user-scalable"])) return [view.scale, view.scale];
    const number = (name, usual) => Math.min(Math.max(parseFloat(rules[name]) || usual, 0.25), 5);
    const fits = (view.width * view.scale) / Math.max(root.scrollWidth, 1);
    const least = Math.max(number("minimum-scale", 0.25), Math.min(fits, 1));
    return [least, Math.max(number("maximum-scale", 5), least)];
  };
  let last = "";
  const report = () => {
    const now = place();
    const text = JSON.stringify(now);
    if (now && text !== last) {
      last = text;
      tell("place", now);
    }
  };
  const placeLater = later(report);
  const watch = () => {
    const sizes = new ResizeObserver(placeLater);
    sizes.observe(document.documentElement);
    if (document.body) sizes.observe(document.body);
    report();
  };
  if (isMain) {
    for (const target of [window, view]) {
      target.addEventListener("scroll", placeLater, { passive: true });
      target.addEventListener("resize", placeLater, { passive: true });
    }
  }

  // --- The first scale ---

  /** True when the document leaves it to the view at which scale it begins. */
  const leavesScale = () => {
    const names = document.querySelector("meta[name=viewport i]")?.content ?? "";
    const width = /(?:^|[,;\s])width\s*=\s*([^,;\s]+)/i.exec(names)?.[1];
    return !/initial-scale\s*=/i.test(names) && (!width || width.toLowerCase() === "device-width");
  };

  // --- Larger and smaller text ---

  let zoomSheet = null;
  let width = null;
  /**
   * Text has another size only on pages for phones, and those can name their width. This keeps a page as wide as its view.
   * The last such element counts.
   */
  const keepWidth = (isOn) => {
    width?.remove();
    width = null;
    if (!isOn || !isMain) return;
    width = document.createElement("meta");
    width.name = "viewport";
    width.content = "width=device-width, initial-scale=1, minimum-scale=1";
    const put = () => { if (width) (document.head ?? document.documentElement)?.append(width); };
    if (document.head) put();
    if (document.readyState !== "loading") return;
    const waiting = new MutationObserver(() => {
      if (document.head) { waiting.disconnect(); put(); }
    });
    waiting.observe(document, { childList: true, subtree: true });
    document.addEventListener("DOMContentLoaded", put, { once: true });
  };

  // --- Title and icons ---

  let title = null;
  const readTitle = () => {
    const now = document.querySelector("title") ? document.title : null;
    if (now !== null && now !== title) {
      title = now;
      tell("title", now);
    }
  };
  const titles = new MutationObserver(readTitle);
  const watchTitle = (part) => {
    titles.observe(part, { subtree: true, childList: true, characterData: true });
    readTitle();
  };
  /** A page shows its title as soon as that is there. Its end can come long after that. */
  const awaitTitle = () => {
    const waiting = new MutationObserver(() => {
      if (document.head) { waiting.disconnect(); watchTitle(document.head); }
    });
    waiting.observe(document, { childList: true, subtree: true });
  };
  const readIcons = () => {
    const icons = [];
    for (const link of document.querySelectorAll("link[rel][href]")) {
      const kinds = link.rel.toLowerCase().split(/\s+/);
      if (kinds.includes("icon")) icons.push(["icon", link.href]);
      if (kinds.includes("apple-touch-icon")) icons.push(["touch", link.href]);
      if (kinds.includes("apple-touch-icon-precomposed")) icons.push(["touch-precomposed", link.href]);
    }
    if (icons.length) tell("icons", icons);
  };

  // --- The field that has the focus ---

  const fieldOf = (element) => {
    if (!element) return null;
    if (element.shadowRoot && element.shadowRoot.activeElement) return fieldOf(element.shadowRoot.activeElement);
    const noText = ["button", "checkbox", "color", "file", "hidden", "image", "radio", "range", "reset", "submit"];
    if (element.localName === "input" && noText.includes(element.type)) return null;
    const isField = element.localName === "input" || element.localName === "textarea";
    if (isField) return element.disabled || element.readOnly ? null : element;
    return element.isContentEditable ? element : null;
  };
  const rangeIn = (element) => {
    const selection = getSelection();
    if (!selection.rangeCount) return [0, 0];
    const range = selection.getRangeAt(0);
    const before = document.createRange();
    before.selectNodeContents(element);
    if (!element.contains(range.startContainer)) return [0, 0];
    before.setEnd(range.startContainer, range.startOffset);
    const start = before.toString().length;
    return [start, start + range.toString().length];
  };
  let composing = null;
  let edited = "null";
  const describeField = () => {
    const field = fieldOf(document.activeElement);
    if (!field) return null;
    const isPlain = field.isContentEditable;
    let range = [0, 0];
    if (isPlain) {
      range = rangeIn(field);
    } else {
      try {
        // Fields for numbers and dates have no selection.
        if (field.selectionStart !== null) range = [field.selectionStart, field.selectionEnd];
        else range = [field.value.length, field.value.length];
      } catch { range = [field.value.length, field.value.length]; }
    }
    return {
      text: isPlain ? field.innerText : field.value,
      range,
      composing,
      kind: field.inputMode || (isPlain ? "text" : field.type),
      lines: isPlain || field.localName === "textarea",
      password: field.type === "password",
      action: field.enterKeyHint || (field.form ? "go" : ""),
    };
  };
  const readField = () => {
    const field = describeField();
    const text = JSON.stringify(field);
    if (text !== edited) {
      edited = text;
      tell("field", field);
    }
  };
  const fieldSoon = () => queueMicrotask(readField);
  for (const kind of ["focusin", "focusout", "input", "change", "keyup"]) {
    addEventListener(kind, () => setTimeout(readField), { capture: true, passive: true });
  }

  // --- Addresses for other programs ---

  // The browser would start a program of the computer, or ask a question that nobody can see, and then the page gets no touch
  // any more. So such an address goes to the embedder, and never to the browser.
  const own = ["http", "https", "file", "data", "blob", "about", "javascript", "filesystem", "chrome-error"];
  const isForeign = (url) => {
    const scheme = /^([a-z][a-z0-9+.-]*):/i.exec(url);
    return !!scheme && !own.includes(scheme[1].toLowerCase());
  };
  const leave = (url, gesture) => tell("leave", [url, gesture, isMain]);
  globalThis.navigation?.addEventListener("navigate", (event) => {
    const url = event.destination.url;
    if (!event.cancelable || !isForeign(url)) return;
    event.preventDefault();
    leave(url, event.userInitiated);
  });
  addEventListener("click", (event) => {
    const link = event.composedPath().find((e) => ["a", "area"].includes(e.localName) && e.href);
    if (event.defaultPrevented || !link || !isForeign(link.href)) return;
    // Documents without an origin have no such event, and links for a new window neither.
    const hasEvent = origin !== "null" && !["_blank", "_new"].includes(link.target);
    if (globalThis.navigation && hasEvent) return;
    event.preventDefault();
    leave(link.href, event.isTrusted);
  });

  // --- Keys ---

  /** The last key, and whether the browser does something with it when the page does not. */
  let lastKey = null;
  let hasUse = false;
  const scrollsFor = (element, key) => {
    const [side, sign] = {
      ArrowDown: ["Top", 1], PageDown: ["Top", 1], End: ["Top", 1], " ": ["Top", 1],
      ArrowUp: ["Top", -1], PageUp: ["Top", -1], Home: ["Top", -1], ArrowRight: ["Left", 1], ArrowLeft: ["Left", -1],
    }[key] || [];
    if (!side) return false;
    const box = scrollParent(element);
    const room = side === "Top" ? box.scrollHeight - box.clientHeight : box.scrollWidth - box.clientWidth;
    const at = box["scroll" + side];
    return sign < 0 ? at > 0 : at < room - 1;
  };
  const editing = ["Backspace", "Delete", "Enter", "Home", "End", "PageUp", "PageDown"];
  const edits = (event) => {
    if (event.ctrlKey || event.metaKey) return "acvxyz".includes(event.key.toLowerCase());
    return event.key.length === 1 || event.key.startsWith("Arrow") || editing.includes(event.key);
  };
  for (const kind of ["keydown", "keyup"]) {
    addEventListener(kind, (event) => {
      // An input method writes. That is no key for the embedder.
      if (event.keyCode === 229) return;
      const target = document.activeElement || document.documentElement;
      const isPressed = ["Enter", " "].includes(event.key) && target.closest("a[href],button,input,select,summary");
      lastKey = event;
      hasUse = kind === "keydown"
        && !!(event.key === "Tab" || (fieldOf(target) && edits(event)) || isPressed || scrollsFor(target, event.key));
    }, { capture: true, passive: true });
  }

  // --- Selected words ---

  let isTaken = false;
  /** The word with which the selection began. */
  let firstWord = null;
  addEventListener("touchstart", (event) => {
    // The page has its turn first.
    setTimeout(() => { isTaken = event.defaultPrevented; });
  }, { capture: true, passive: true });
  const wordAt = (x, y) => {
    const range = document.caretRangeFromPoint(x, y);
    const text = range?.startContainer;
    if (text?.nodeType !== Node.TEXT_NODE) return null;
    const parent = text.parentElement;
    if (!parent || parent.closest("a[href],button") || getComputedStyle(parent).userSelect === "none") return null;
    const words = new Intl.Segmenter(undefined, { granularity: "word" }).segment(text.data);
    const word = words.containing(Math.min(range.startOffset, text.length - 1));
    if (!word?.isWordLike) return null;
    range.setStart(text, word.index);
    range.setEnd(text, word.index + word.segment.length);
    // The caret goes to the nearest text, which can be far away.
    const isHere = [...range.getClientRects()].some(
      (box) => x >= box.left - 8 && x <= box.right + 8 && y >= box.top - 8 && y <= box.bottom + 8);
    return isHere ? range : null;
  };

  let selected = "null";
  const readSelection = () => {
    const selection = getSelection();
    let now = null;
    if (!selection.isCollapsed && !fieldOf(document.activeElement)) {
      const text = selection.toString();
      const box = selection.getRangeAt(0).getBoundingClientRect();
      if (text.trim()) now = { text, bounds: toView(box) };
    }
    const state = JSON.stringify(now);
    if (state !== selected) {
      selected = state;
      tell("selected", now);
    }
  };
  const selectionLater = later(readSelection);
  addEventListener("scroll", () => { if (selected !== "null") selectionLater(); }, { capture: true, passive: true });
  document.addEventListener("selectionchange", () => { fieldSoon(); selectionLater(); }, { capture: true, passive: true });
  addEventListener("compositionstart", () => { composing = describeField()?.range ?? null; }, true);
  addEventListener("compositionupdate", (event) => {
    if (composing) composing = [composing[0], composing[0] + event.data.length];
  }, true);
  addEventListener("compositionend", () => { composing = null; setTimeout(readField); }, true);

  // --- Elements that fill the screen ---

  document.addEventListener("fullscreenchange", () => tell("fullscreen", !!document.fullscreenElement), true);

  // --- Parts of the page for assistive technology ---

  let count = 0;
  const numbers = new WeakMap();
  const elements = new Map();
  const numberOf = (node) => {
    let id = numbers.get(node);
    if (!id) {
      id = ++count;
      numbers.set(node, id);
      elements.set(id, new WeakRef(node));
    }
    return id;
  };
  const toView = (box) => {
    const x = (v) => (v - view.offsetLeft) * view.scale;
    const y = (v) => (v - view.offsetTop) * view.scale;
    return [x(box.left), y(box.top), x(box.right), y(box.bottom)];
  };
  const ROLES = {
    a: "Link", area: "Link", button: "Button", summary: "Button", select: "Choice", option: "Option",
    textarea: "Field", img: "Picture", svg: "Picture", canvas: "Picture", ul: "List", ol: "List", dl: "List",
    li: "ListItem", dt: "ListItem", dd: "ListItem", table: "Table", tr: "Row", td: "Cell", th: "Cell",
    progress: "Progress", meter: "Progress", dialog: "Dialog", iframe: "Frame", video: "Media", audio: "Media",
    h1: "Heading", h2: "Heading", h3: "Heading", h4: "Heading", h5: "Heading", h6: "Heading",
  };
  const INPUTS = {
    checkbox: "CheckBox", radio: "RadioButton", range: "Slider", button: "Button", submit: "Button", reset: "Button",
    image: "Button", file: "Button", color: "Button",
  };
  const ARIA = {
    link: "Link", button: "Button", menuitem: "Button", tab: "Button", checkbox: "CheckBox", radio: "RadioButton",
    switch: "Switch", slider: "Slider", textbox: "Field", searchbox: "Field", combobox: "Choice", listbox: "List",
    option: "Option", img: "Picture", heading: "Heading", list: "List", listitem: "ListItem", table: "Table",
    grid: "Table", row: "Row", cell: "Cell", gridcell: "Cell", progressbar: "Progress", dialog: "Dialog",
    alertdialog: "Dialog",
  };
  const roleOf = (element) => {
    const aria = ARIA[(element.getAttribute("role") || "").toLowerCase()];
    if (aria) return aria;
    if (element.localName === "input") return INPUTS[element.type] || "Field";
    if (element.localName === "a" && !element.hasAttribute("href")) return "Group";
    if (element.isContentEditable && !element.parentElement?.isContentEditable) return "Field";
    return ROLES[element.localName] || "Group";
  };
  const clean = (text) => text.replace(/\s+/g, " ").trim();
  const labelOf = (element) => {
    const by = (element.getAttribute("aria-labelledby") || "").split(/\s+/).filter(Boolean);
    const named = by.map((id) => document.getElementById(id)?.textContent || "").join(" ");
    const direct = clean(named) || clean(element.getAttribute("aria-label") || "");
    if (direct) return direct;
    const labels = element.labels ? [...element.labels].map((l) => l.innerText).join(" ") : "";
    return clean(labels) || clean(element.getAttribute("alt") || "") || clean(element.title || "");
  };
  const LEAVES = ["Button", "CheckBox", "RadioButton", "Switch", "Slider", "Field", "Choice", "Picture", "Progress"];
  const isClickable = (element, style) =>
    element.onclick !== null || element.hasAttribute("onclick") ||
    (style.cursor === "pointer" && getComputedStyle(element.parentElement || element).cursor !== "pointer");
  const childrenOf = (element) => {
    if (element.shadowRoot) return element.shadowRoot.childNodes;
    if (element.localName === "slot") {
      const assigned = element.assignedNodes();
      if (assigned.length) return assigned;
    }
    return element.childNodes;
  };
  const union = (a, b) => [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[2], b[2]), Math.max(a[3], b[3])];
  const walk = (parent, out, block) => {
    for (const child of childrenOf(parent)) {
      if (child.nodeType === Node.TEXT_NODE) {
        const text = child.data.replace(/\s+/g, " ");
        if (!text.trim()) {
          const before = out[out.length - 1];
          if (text && before && before.block === block) before.text += " ";
          continue;
        }
        const range = document.createRange();
        range.selectNodeContents(child);
        const box = range.getBoundingClientRect();
        if (!box.width || !box.height) continue;
        const bounds = toView(box);
        const before = out[out.length - 1];
        // Bold or coloured words do not split a sentence.
        if (before && before.role === "Text" && before.block === block) {
          before.text += text;
          before.bounds = union(before.bounds, bounds);
        } else {
          out.push({ id: numberOf(child), role: "Text", text, bounds, block });
        }
        continue;
      }
      if (child.nodeType !== Node.ELEMENT_NODE || child.getAttribute("aria-hidden") === "true") continue;
      if (["script", "style", "template", "noscript", "head"].includes(child.localName)) continue;
      const style = getComputedStyle(child);
      if (style.display === "none") continue;
      const isInline = style.display.startsWith("inline") || style.display === "contents";
      const inner = isInline ? block : child;
      const role = roleOf(child);
      const isHidden = style.visibility !== "visible";
      const scrolls = (side, size, room) =>
        ["auto", "scroll"].includes(style[side]) && child[size] > child[room] + 1;
      const isScrollable = scrolls("overflowY", "scrollHeight", "clientHeight") ||
        scrolls("overflowX", "scrollWidth", "clientWidth");
      const clicks = isClickable(child, style);
      const label = child.getAttribute("aria-label");
      if (role === "Group" && !isScrollable && !clicks && !label && !child.id || isHidden) {
        walk(child, out, inner);
        continue;
      }
      const node = { id: numberOf(child), role, bounds: toView(child.getBoundingClientRect()), children: [] };
      if (child.id) node.name = child.id;
      if (clicks) node.click = true;
      if (isScrollable) node.scroll = true;
      if (document.activeElement === child) node.focused = true;
      if (child.tabIndex >= 0) node.focus = true;
      if (child.disabled || child.getAttribute("aria-disabled") === "true") node.disabled = true;
      if (child.selected || child.getAttribute("aria-selected") === "true") node.selected = true;
      if (LEAVES.includes(role)) {
        node.text = labelOf(child);
        if (role === "Field") {
          node.text = child.isContentEditable ? child.innerText : child.value;
          if (child.type === "password") {
            node.password = true;
            node.text = "\u2022".repeat(node.text.length);
          }
          node.hint = child.placeholder || labelOf(child);
          node.edit = !child.readOnly && !child.disabled;
        } else if (role === "Choice" && child.localName === "select") {
          node.text = clean([...child.selectedOptions].map((o) => o.text).join(", "));
          node.hint = labelOf(child);
        } else if (role === "Button") {
          node.text = node.text || clean(child.localName === "input" ? child.value : child.innerText || "");
        } else if (role === "CheckBox" || role === "RadioButton" || role === "Switch") {
          node.checked = child.checked ?? child.getAttribute("aria-checked") === "true";
        } else if (role === "Slider" || role === "Progress") {
          node.text = node.text || String(child.value ?? child.getAttribute("aria-valuenow") ?? "");
        }
        if (role !== "Field" && role !== "Picture" && role !== "Progress") node.click = true;
        if (role === "Picture" && !node.text && !clicks) continue;
      } else {
        const parts = [];
        const frame = role === "Frame" ? frameDocument(child) : null;
        if (frame) frame.walk(parts, child.getBoundingClientRect());
        else if (role !== "Frame") walk(child, parts, child);
        if (role === "Link" || role === "Heading" || role === "Option" || clicks) {
          const words = clean(labelOf(child) || parts.map((p) => p.text || "").join(" "));
          node.text = words;
          node.children = parts.filter((p) => p.role !== "Text");
          if (role === "Link") {
            node.click = true;
            node.url = child.href;
          }
          if (role === "Heading") node.level = Number(child.localName[1]) || Number(child.ariaLevel) || 2;
        } else {
          if (label) node.text = label;
          node.children = parts;
        }
        if (!node.children.length && !node.text && !node.scroll && role === "Group") continue;
      }
      if (node.bounds[0] === node.bounds[2] && node.bounds[1] === node.bounds[3] && !node.children.length) continue;
      out.push(node);
    }
  };
  // A frame of the same origin is a part of this tree.
  const frameDocument = (element) => {
    let inner = null;
    try { inner = element.contentWindow?.bareapk; } catch { return null; }
    if (!inner) return null;
    return {
      walk: (parts, box) => {
        const move = (node) => {
          node.bounds = node.bounds.map((v, i) => v * view.scale + toView(box)[i % 2]);
          (node.children || []).forEach(move);
        };
        const found = inner.tree().children;
        found.forEach(move);
        parts.push(...found);
      },
    };
  };
  const strip = (node) => {
    delete node.block;
    if (node.text !== undefined) node.text = node.text.trim();
    (node.children || []).forEach(strip);
    return node;
  };

  // --- Finding text ---

  let found = [];
  let current = 0;
  let findSheet = null;
  const paint = () => {
    if (!globalThis.Highlight) return;
    CSS.highlights.set("bareapk-found", new Highlight(...found));
    CSS.highlights.set("bareapk-current", new Highlight(...found.slice(current, current + 1)));
    if (findSheet) return;
    // The rules of many pages forbid new `<style>` elements, but not this.
    findSheet = new CSSStyleSheet();
    findSheet.replaceSync("::highlight(bareapk-found){background-color:#ff0;color:#000}"
      + "::highlight(bareapk-current){background-color:#ff9632;color:#000}");
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, findSheet];
  };
  const showCurrent = () => {
    paint();
    const range = found[current];
    if (range) range.startContainer.parentElement?.scrollIntoView({ block: "center" });
    return [current, found.length];
  };
  const find = (words) => {
    found = [];
    current = 0;
    const wanted = words.toLowerCase();
    if (!wanted || !document.body) return [0, 0];
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, (node) => {
      const parent = node.parentElement;
      const isText = parent && !["script", "style", "noscript", "textarea"].includes(parent.localName);
      return isText && parent.checkVisibility() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
    });
    // A match can go over several nodes, for example with a bold word in it.
    let text = "";
    const starts = [];
    while (walker.nextNode()) {
      starts.push([text.length, walker.currentNode]);
      text += walker.currentNode.data.toLowerCase();
    }
    const at = (offset) => {
      let low = 0, high = starts.length - 1;
      while (low < high) {
        const middle = (low + high + 1) >> 1;
        if (starts[middle][0] <= offset) low = middle; else high = middle - 1;
      }
      return [starts[low][1], Math.min(offset - starts[low][0], starts[low][1].data.length)];
    };
    for (let i = text.indexOf(wanted); i >= 0; i = text.indexOf(wanted, i + wanted.length)) {
      const range = document.createRange();
      range.setStart(...at(i));
      const [node, offset] = at(i + wanted.length - 1);
      range.setEnd(node, offset + 1);
      found.push(range);
    }
    const next = found.findIndex((r) => r.getBoundingClientRect().bottom > 0);
    current = Math.max(next, 0);
    return showCurrent();
  };

  const elementOf = (id) => {
    const node = elements.get(id)?.deref();
    return node && (node.nodeType === Node.TEXT_NODE ? node.parentElement : node);
  };
  const scrollParent = (element) => {
    for (let e = element; e; e = e.parentElement) {
      const overflow = getComputedStyle(e).overflowY;
      if (e.scrollHeight > e.clientHeight + 1 && ["auto", "scroll"].includes(overflow)) return e;
    }
    return document.scrollingElement;
  };
  /** What moves when somebody scrolls the page. Some pages keep the document still and let its body scroll. */
  const mainScroller = () => {
    const root = document.scrollingElement || document.documentElement, body = document.body;
    const moves = (e) => e.scrollHeight > e.clientHeight + 1 || e.scrollWidth > e.clientWidth + 1;
    if (!body || body === root || moves(root) || !moves(body)) return root;
    return ["auto", "scroll"].includes(getComputedStyle(body).overflowY) ? body : root;
  };
  const setField = (field, text) => {
    field.focus();
    if (field.isContentEditable) {
      getSelection().selectAllChildren(field);
    } else {
      field.select();
    }
    // This way the page gets the same events as from a keyboard.
    if (text) document.execCommand("insertText", false, text); else document.execCommand("delete");
  };
  const selectIn = (field, start, end) => {
    if (!field.isContentEditable) {
      try { field.setSelectionRange(start, end); } catch { /* This kind of field has no selection. */ }
      return;
    }
    const range = document.createRange();
    const walker = document.createTreeWalker(field, NodeFilter.SHOW_TEXT);
    let passed = 0;
    range.selectNodeContents(field);
    while (walker.nextNode()) {
      const length = walker.currentNode.data.length;
      if (start >= passed && start <= passed + length) range.setStart(walker.currentNode, start - passed);
      if (end >= passed && end <= passed + length) { range.setEnd(walker.currentNode, end - passed); break; }
      passed += length;
    }
    getSelection().removeAllRanges();
    getSelection().addRange(range);
  };

  globalThis.bareapk = {
    of: document,
    place,
    tree: () => {
      const parts = [];
      if (document.body) walk(document.body, parts, document.body);
      const root = { id: 0, role: "Group", text: document.title, children: parts };
      const size = document.documentElement;
      root.bounds = [0, 0, innerWidth, innerHeight];
      root.scroll = size.scrollHeight > innerHeight + 1 || size.scrollWidth > innerWidth + 1
        || mainScroller() !== document.scrollingElement;
      return strip(root);
    },
    act: (id, action, value) => {
      const element = id ? elementOf(id) : mainScroller();
      if (!element) return null;
      const page = (sign) => {
        const box = scrollParent(element);
        box.scrollBy({ top: sign * box.clientHeight * 0.8, behavior: "instant" });
      };
      switch (action) {
        case "Click": {
          element.scrollIntoView({ block: "nearest", inline: "nearest" });
          const box = element.getClientRects()[0] || element.getBoundingClientRect();
          const [left, top, right, bottom] = toView(box);
          return [(left + right) / 2, (top + bottom) / 2];
        }
        case "Focus": element.focus(); break;
        case "ClearFocus": element.blur(); break;
        case "ScrollForward": page(1); break;
        case "ScrollBackward": page(-1); break;
        case "ScrollIntoView": element.scrollIntoView({ block: "center" }); break;
        case "SetText": setField(element, value); break;
        case "SetSelection": element.focus(); selectIn(element, value[0], value[1]); break;
      }
      return null;
    },
    hit: (x, y) => {
      let element = document.elementFromPoint(x, y);
      while (element && element.shadowRoot) {
        const inner = element.shadowRoot.elementFromPoint(x, y);
        if (!inner || inner === element) break;
        element = inner;
      }
      if (!element) return {};
      const link = element.closest("a[href]");
      const picture = element.closest("img");
      return {
        link: link ? link.href : null,
        text: link ? clean(link.innerText) : "",
        picture: picture ? picture.currentSrc || picture.src : null,
        edit: !!fieldOf(element.closest("input,textarea,[contenteditable]")),
      };
    },
    hasPictures: () => document.images.length > 0,
    find,
    findNext: (forward) => {
      if (found.length) current = (current + (forward ? 1 : -1) + found.length) % found.length;
      return showCurrent();
    },
    clearFind: () => {
      found = [];
      if (globalThis.Highlight) CSS.highlights.clear();
      document.adoptedStyleSheets = document.adoptedStyleSheets.filter((sheet) => sheet !== findSheet);
      findSheet = null;
    },
    isTouchFree: () => !isTaken,
    selectAt: (x, y) => {
      const word = wordAt(x, y);
      if (!word) return false;
      const selection = getSelection();
      selection.removeAllRanges();
      selection.addRange(word);
      firstWord = word.cloneRange();
      return true;
    },
    selectTo: (x, y) => {
      const to = document.caretRangeFromPoint(x, y);
      if (!to || !firstWord || fieldOf(to.startContainer)) return;
      const [first, selection] = [firstWord, getSelection()];
      const start = first.comparePoint(to.startContainer, to.startOffset);
      if (start < 0) {
        selection.setBaseAndExtent(first.endContainer, first.endOffset, to.startContainer, to.startOffset);
      } else if (start > 0) {
        selection.setBaseAndExtent(first.startContainer, first.startOffset, to.startContainer, to.startOffset);
      } else {
        selection.setBaseAndExtent(first.startContainer, first.startOffset, first.endContainer, first.endOffset);
      }
    },
    selectAll: () => {
      const field = fieldOf(document.activeElement);
      if (field && !field.isContentEditable) field.select(); else document.execCommand("selectAll");
    },
    clearSelection: () => getSelection().empty(),
    loadPictures: (urls) => {
      const wanted = new Set(urls);
      for (const element of document.querySelectorAll("*")) {
        if (["img", "input"].includes(element.localName)) {
          // The same address again makes the browser forget the failure.
          if (wanted.has(element.currentSrc || element.src)) element.setAttribute("src", element.getAttribute("src"));
          continue;
        }
        const behind = getComputedStyle(element).backgroundImage;
        if (!behind.includes("url(")) continue;
        const all = Array.from(behind.matchAll(/url\("(.*?)"\)/g), (found) => found[1]);
        if (all.some((url) => wanted.has(url))) element.style.backgroundImage = behind;
      }
    },
    usesKey: () => {
      const event = lastKey;
      lastKey = null;
      if (event) return event.defaultPrevented || hasUse;
      // The keys of a frame go to the frame.
      return document.activeElement?.localName === "iframe";
    },
    composed: () => {
      const state = composing && describeField();
      return state ? state.text.slice(...composing) : null;
    },
    select: (start, end) => {
      const field = fieldOf(document.activeElement);
      if (field) selectIn(field, start, end);
    },
    erase: (before, after) => {
      const field = fieldOf(document.activeElement);
      const state = field && describeField();
      if (!state) return;
      selectIn(field, Math.max(state.range[0] - before, 0), Math.min(state.range[1] + after, state.text.length));
      document.execCommand("delete");
    },
    /** The percentage counts for all text, whatever the page says about it. */
    textZoom: (percent, keepsWidth) => {
      const others = document.adoptedStyleSheets.filter((sheet) => sheet !== zoomSheet);
      zoomSheet = percent === 100 ? null : new CSSStyleSheet();
      zoomSheet?.replaceSync(`* { text-size-adjust: ${percent}% !important }`);
      document.adoptedStyleSheets = zoomSheet ? [...others, zoomSheet] : others;
      keepWidth(keepsWidth && percent !== 100);
    },
  };

  const ready = () => {
    if (isMain) {
      tell("scale", leavesScale());
      watch();
      watchTitle(document.head || document.documentElement);
      readIcons();
    }
    readField();
    tell("ready", isMain);
  };
  if (document.readyState === "loading") {
    if (isMain) awaitTitle();
    document.addEventListener("DOMContentLoaded", ready, { once: true });
  } else {
    ready();
  }
  addEventListener("load", () => { if (isMain) placeLater(); });
})();
