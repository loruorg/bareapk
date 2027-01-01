// Runs in the world of the page before its own scripts. It makes the objects of the embedder and the messages between
// both. A call that needs an answer stops at a `debugger` statement until the embedder has put it into `box`.
((config, phone) => {
  const send = globalThis.bareapkCall;
  if (!send) return;
  delete globalThis.bareapkCall;
  const JSONText = JSON.stringify, parse = JSON.parse;
  const known = new WeakMap();
  const pack = (value, depth) => {
    switch (typeof value) {
      case "undefined": return ["u"];
      case "boolean": return ["b", value];
      case "number": return Number.isFinite(value) ? ["n", value] : ["n", String(value)];
      case "string": return ["s", value];
      case "bigint": case "symbol": case "function": return ["o"];
    }
    if (value === null) return ["z"];
    if (known.has(value)) return ["j", known.get(value)];
    if (depth > 8) return ["u"];
    if (Array.isArray(value) || ArrayBuffer.isView(value)) return ["a", Array.from(value, (v) => pack(v, depth + 1))];
    return ["o"];
  };
  const unpack = (value) => {
    switch (value[0]) {
      case "u": return undefined;
      case "z": return null;
      case "n": return typeof value[1] === "string" ? Number(value[1]) : value[1];
      case "a": return value[1].map(unpack);
      case "j": return make(value[1], value[2]);
      default: return value[1];
    }
  };
  // On a phone, a document from memory without an address has no origin, and no place to keep something. What it has here is for
  // the browser alone.
  const isNameless = /^http:\/\/page-\d+\.memory\.invalid$/.test(globalThis.origin);
  const home = isNameless ? "null" : globalThis.origin;
  if (isNameless) {
    const refuse = () => { throw new DOMException("Access is denied for this document.", "SecurityError"); };
    Object.defineProperty(globalThis, "origin", { configurable: true, enumerable: true, writable: true, value: home });
    const refused = { configurable: true, enumerable: true, get: refuse, set: refuse };
    for (const name of ["localStorage", "sessionStorage"]) Object.defineProperty(globalThis, name, refused);
    Object.defineProperty(Document.prototype, "cookie", refused);
    for (const name of ["open", "deleteDatabase", "databases"]) IDBFactory.prototype[name] = refuse;
  }
  let calls = 0;
  /** A script waits for an answer, so nothing else of the embedder may run. */
  let isAsking = false;
  /** Work for the time after that. */
  const late = [];
  // Until then a person uses the page. The browser would throw the input away during a `debugger` statement.
  let hurryUntil = 0, canRequest = true;
  const now = performance.now.bind(performance), soon = setTimeout.bind(globalThis), Request = XMLHttpRequest;
  const { open, send: start } = Request.prototype;
  const textOf = Object.getOwnPropertyDescriptor(Request.prototype, "responseText").get;
  const read = (id) => {
    const request = new Request();
    open.call(request, "GET", config.calls + id, false);
    start.call(request);
    return textOf.call(request) || null;
  };
  const ask = (message) => {
    const id = ++calls + "-" + Math.random().toString(36).slice(2);
    // The embedder names the call with its answer, because a late answer could reach the next call.
    const box = { answer: null, id };
    const requests = canRequest && now() < hurryUntil;
    isAsking = true;
    send(JSONText([requests ? "read" : "call", id, ...message]));
    if (requests) {
      try {
        box.answer = read(id);
      } catch {
        // The rules of the page forbid it.
        canRequest = false;
      }
    } else {
      debugger;
    }
    // Right after a change of the page, the browser can go on before the answer is there. The call is not made again.
    for (let i = 0; box.answer === null && i < 200; i++) {
      send(JSONText(["again", id]));
      debugger;
    }
    isAsking = false;
    if (late.length) soon(() => { while (late.length && !isAsking) late.shift()(); });
    if (box.answer !== null) return parse(box.answer);
    send(JSONText(["gave up", id]));
    return null;
  };
  const make = (id, methods) => {
    const object = {};
    known.set(object, id);
    for (const name of methods) {
      object[name] = function (...given) {
        if (!known.has(this)) throw new TypeError("Illegal invocation");
        const answer = ask([known.get(this), name, given.map((v) => pack(v, 0)), home]);
        if (!answer) return undefined;
        if (answer[0] === "e") throw new Error(answer[1]);
        return unpack(answer);
      };
    }
    return object;
  };
  for (const [name, id, methods] of config.objects) globalThis[name] = make(id, methods);

  // An address for another program is for the embedder. The browser would ask a question that nobody can see, or start the
  // program. `agent.js` does the same for links.
  const own = ["http", "https", "file", "data", "blob", "about", "javascript", "filesystem", "chrome-error"];
  const foreign = (value) => {
    const scheme = /^\s*([a-z][a-z0-9+.-]*):/i.exec(value);
    return scheme && !own.includes(scheme[1].toLowerCase()) ? String(value).trim() : null;
  };
  globalThis.open = new Proxy(globalThis.open, {
    apply: (target, self, given) => {
      const url = foreign(given[0]);
      if (!url) return Reflect.apply(target, self, given);
      send(JSONText(["leave", url, !!navigator.userActivation?.isActive, window === window.top]));
      return null;
    },
  });
  // Old bridges between a page and its app load such an address into a frame. It comes as a request that can be stopped.
  const frame = HTMLIFrameElement.prototype;
  const source = Object.getOwnPropertyDescriptor(frame, "src"), setAttribute = Element.prototype.setAttribute;
  const hidden = (value) => {
    const url = foreign(value);
    return url ? config.links + encodeURIComponent(url) : value;
  };
  Object.defineProperty(frame, "src", {
    ...source,
    get() {
      const url = source.get.call(this);
      return url.startsWith(config.links) ? decodeURIComponent(url.slice(config.links.length)) : url;
    },
    set(value) { source.set.call(this, hidden(value)); },
  });
  Object.defineProperty(frame, "setAttribute", {
    configurable: true,
    writable: true,
    value: function (name, value) {
      return setAttribute.call(this, name, String(name).toLowerCase() === "src" ? hidden(value) : value);
    },
  });

  const allows = (rules) => rules.some((rule) => {
    if (rule === "*") return true;
    const parts = /^([a-z][a-z0-9+.-]*):\/\/([^:/]*)(?::(\d+))?$/i.exec(rule);
    if (!parts) return false;
    const [, scheme, host, port] = parts;
    if (location.protocol !== scheme.toLowerCase() + ":") return false;
    if (host && !(host.startsWith("*.") ? location.hostname.endsWith(host.slice(1)) : location.hostname === host)) return false;
    const usual = { http: "80", https: "443" }[scheme.toLowerCase()] || "";
    return (location.port || usual) === (port || usual);
  });
  const bytes = (buffer) => {
    let text = "";
    const all = new Uint8Array(buffer);
    for (let i = 0; i < all.length; i += 0x8000) text += String.fromCharCode(...all.subarray(i, i + 0x8000));
    return btoa(text);
  };
  const receivers = new Map();
  const ports = new Map();
  // Ports that a page sends get numbers that no other document has. Those of the embedder are below 2 ** 31.
  let nextPort = (1 + Math.floor(Math.random() * 2 ** 20)) * 2 ** 31;
  const adopt = (port) => {
    const id = ++nextPort;
    keep(id, port);
    return id;
  };
  const keep = (id, port) => {
    ports.set(id, port);
    port.onmessage = (event) => tellMessage(id, event.data, event.ports);
  };
  const tellMessage = (id, data, given) => {
    const text = data instanceof ArrayBuffer ? null : String(data);
    const raw = data instanceof ArrayBuffer ? bytes(data) : null;
    send(JSONText(["message", id, text, raw, Array.from(given || [], adopt), home, window === window.top]));
  };
  for (const [id, name, rules] of config.listeners) {
    if (!allows(rules)) continue;
    const target = new EventTarget();
    let handler = null;
    const object = {
      postMessage: (data, given) => tellMessage(id, data, given),
      addEventListener: (...rest) => target.addEventListener(...rest),
      removeEventListener: (...rest) => target.removeEventListener(...rest),
      get onmessage() { return handler; },
      set onmessage(next) {
        if (handler) target.removeEventListener("message", handler);
        handler = typeof next === "function" ? next : null;
        if (handler) target.addEventListener("message", handler);
      },
    };
    receivers.set(id, target);
    globalThis[name] = object;
  }
  const dataOf = (message) => message.bytes === null ? message.text : Uint8Array.from(atob(message.bytes), (c) => c.charCodeAt(0)).buffer;
  const take = (ids) => ids.map((id) => {
    const channel = new MessageChannel();
    const own = ports.get(id);
    // A port that this frame holds already goes on as it is.
    if (own) { ports.delete(id); own.onmessage = null; return own; }
    keep(id, channel.port1);
    return channel.port2;
  });

  if (config.asks) {
    // The browser would refuse these without asking anybody, because it has no window.
    let count = 0;
    const waiting = new Map();
    const request = (kind, value) => new Promise((done) => {
      waiting.set(++count, done);
      send(JSONText(["ask", count, kind, value, home]));
    });
    globalThis.bareapkAnswer = undefined;
    const geo = navigator.geolocation && Object.getPrototypeOf(navigator.geolocation);
    if (geo && isSecureContext) {
      const { getCurrentPosition, watchPosition, clearWatch } = geo;
      const fields = { code: { value: 1, enumerable: true }, message: { value: "User denied Geolocation", enumerable: true } };
      /** First the app decides, and then the browser does what the page wants from it. */
      const allowed = (bad, go) => request("position", null).then((may) => {
        if (may) go();
        else if (bad) bad(Object.create(GeolocationPositionError.prototype, fields));
      });
      const asking = (original, make) => new Proxy(original, {
        // Without a function for the answer, the browser says what is wrong.
        apply: (_, self, given) => typeof given[0] === "function" && self === navigator.geolocation ? make(given) : Reflect.apply(original, self, given),
      });
      /** The browser says that nobody knows the place (2) for a moment before each new one. */
      const LOST = 2, MOMENT = 60;
      const watches = new Map();
      let count = 0;
      geo.getCurrentPosition = asking(getCurrentPosition, ([good, bad, how]) => {
        const go = (isLast) => getCurrentPosition.call(navigator.geolocation, good, (error) => {
          if (error.code === LOST && !isLast) soon(() => go(true), MOMENT);
          else if (bad) bad(error);
        }, how);
        allowed(bad, () => go(false));
      });
      geo.watchPosition = asking(watchPosition, ([good, bad, how]) => {
        const id = ++count;
        let changes = 0;
        const hear = (at) => { changes++; good(at); };
        const fail = (error) => {
          const now = ++changes;
          const tell = () => { if (now === changes && watches.has(id) && bad) bad(error); };
          if (error.code === LOST) soon(tell, MOMENT);
          else tell();
        };
        watches.set(id, 0);
        allowed(bad, () => { if (watches.has(id)) watches.set(id, watchPosition.call(navigator.geolocation, hear, fail, how)); });
        return id;
      });
      geo.clearWatch = new Proxy(clearWatch, {
        apply: (_, self, [id]) => {
          const own = watches.get(id);
          watches.delete(id);
          return Reflect.apply(clearWatch, self, [own ?? 0]);
        },
      });
    }
    const media = navigator.mediaDevices && Object.getPrototypeOf(navigator.mediaDevices);
    if (media && media.getUserMedia) {
      const original = media.getUserMedia;
      media.getUserMedia = async function (wish) {
        const wants = [];
        if (wish && wish.video) wants.push("camera");
        if (wish && wish.audio) wants.push("microphone");
        const granted = wants.length ? await request("media", wants) : [];
        if (wants.some((w) => !(granted || []).includes(w))) throw new DOMException("Permission denied", "NotAllowedError");
        return original.call(this, wish);
      };
    }
    config.answer = (id, value) => {
      waiting.get(id)?.(value);
      waiting.delete(id);
    };
  }

  const inTurn = (work) => (...given) => {
    if (isAsking || late.length) late.push(() => work(...given));
    else work(...given);
  };
  // The embedder reaches this closure through a name that no page can guess.
  Object.defineProperty(globalThis, config.key, {
    enumerable: false,
    value: {
      get isAsking() { return isAsking; },
      hurry: (time) => {
        hurryUntil = now() + time;
        // A service worker would see the requests. Some frames may not even ask for it.
        try { canRequest &&= !navigator.serviceWorker?.controller; } catch { canRequest = false; }
      },
      phone,
      answer: inTurn((id, value) => config.answer && config.answer(id, value)),
      post: inTurn((id, message) => {
        const given = take(message.ports);
        const port = ports.get(id);
        if (port) port.postMessage(dataOf(message), given);
        else receivers.get(id)?.dispatchEvent(new MessageEvent("message", { data: dataOf(message), ports: given }));
      }),
      close: inTurn((id) => {
        ports.get(id)?.close();
        ports.delete(id);
      }),
      window: inTurn((message, origin) => {
        if (origin !== "*" && origin !== location.origin) return;
        dispatchEvent(new MessageEvent("message", { data: dataOf(message), origin: "", ports: take(message.ports), source: null }));
      }),
    },
  });
})
