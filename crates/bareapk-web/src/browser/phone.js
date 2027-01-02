// Runs before all scripts of a page and of a worker. It answers for the phone where the browser answers for the computer, and
// takes away what a browser for people has and a web view has not.
((phone, moveClock) => {
  /** Changes what a getter or a method answers. Everything else of it stays as the browser made it. */
  const answer = (owner, name, make) => {
    const own = owner && Object.getOwnPropertyDescriptor(owner, name);
    if (!own) return;
    const part = own.get ? "get" : "value";
    const apply = (original, self, given) => make(Reflect.apply(original, self, given), self, given);
    own[part] = new Proxy(own[part], { apply });
    Object.defineProperty(owner, name, own);
  };
  const shared = Object.getPrototypeOf(navigator);
  const setClock = moveClock(answer, phone.clock);
  answer(shared, "platform", () => phone.platform);
  answer(shared, "deviceMemory", () => phone.memory);
  // Without a number, a connection has no limit.
  answer(globalThis.NetworkInformation?.prototype, "downlinkMax", (own, self) => (own >= 0 ? own : self.type === "none" ? 0 : Infinity));

  const graphics = phone.graphics;
  if (graphics) {
    const VENDOR = 0x9245, RENDERER = 0x9246;
    /** What the card of the phone must have for an extension of WebGL. Others are made from what every phone has. */
    const needs = {
      WEBGL_compressed_texture_s3tc: /texture_compression_(s3tc|dxt1)/, WEBGL_compressed_texture_s3tc_srgb: /texture_compression_s3tc_srgb/,
      WEBGL_compressed_texture_astc: /texture_compression_astc/, WEBGL_compressed_texture_pvrtc: /texture_compression_pvrtc/,
      EXT_texture_compression_bptc: /texture_compression_bptc/, EXT_texture_compression_rgtc: /texture_compression_rgtc/,
      EXT_texture_filter_anisotropic: /texture_filter_anisotropic/, EXT_texture_mirror_clamp_to_edge: /texture_mirror_clamp_to_edge/,
      EXT_texture_norm16: /texture_norm16/, EXT_render_snorm: /render_snorm/, EXT_clip_control: /clip_control/, EXT_depth_clamp: /depth_clamp/,
      EXT_polygon_offset_clamp: /polygon_offset_clamp/, EXT_float_blend: /float_blend|color_buffer_float/, EXT_conservative_depth: /conservative_depth/,
      OES_texture_float_linear: /texture_float_linear/, WEBGL_blend_func_extended: /blend_func_extended/,
      WEBGL_clip_cull_distance: /clip_cull_distance/, NV_shader_noperspective_interpolation: /shader_noperspective_interpolation/,
      EXT_disjoint_timer_query: /disjoint_timer_query/, EXT_disjoint_timer_query_webgl2: /disjoint_timer_query/,
    };
    const all = graphics.extensions.join(" ");
    const has = (name) => !all || !needs[name] || needs[name].test(all);
    for (const kind of [globalThis.WebGLRenderingContext, globalThis.WebGL2RenderingContext]) {
      if (!kind) continue;
      const limits = new Map();
      for (const [name, value] of Object.entries(graphics.limits)) {
        const number = kind[name.replace(/^GL_/, "")];
        if (number !== undefined) limits.set(number, value);
      }
      answer(kind.prototype, "getParameter", (own, _, [name]) => {
        // Nothing of it is there before the page has asked for the extension.
        if (name === VENDOR) return own && graphics.vendor;
        if (name === RENDERER) return own && graphics.renderer;
        return typeof own === "number" && limits.has(name) ? Math.min(own, limits.get(name)) : own;
      });
      answer(kind.prototype, "getSupportedExtensions", (own) => own && own.filter(has));
      answer(kind.prototype, "getExtension", (own, _, [name]) => (has(String(name)) ? own : null));
    }
  }
  if (!globalThis.document) return (change) => setClock(change.clock);

  for (const name of ["chrome", "WindowControlsOverlay", "WindowControlsOverlayGeometryChangeEvent"]) delete globalThis[name];
  delete shared.windowControlsOverlay;
  delete globalThis.HTMLAnchorElement.prototype.hrefTranslate;
  // The window of the browser is never smaller than one for a computer.
  answer(globalThis, "outerWidth", (own) => Math.min(own, screen.width));
  answer(globalThis, "outerHeight", (own) => Math.min(own, screen.height));

  const battery = globalThis.BatteryManager?.prototype;
  /** The battery that the page has asked for, and the event that comes from here. */
  let known = null, told = null;
  const kinds = { charging: "chargingchange", level: "levelchange", chargingTime: "chargingtimechange", dischargingTime: "dischargingtimechange" };
  const now = { ...phone.battery };
  // A phone does not know the time until it is full or empty.
  const timeOf = { chargingTime: () => (now.charging && now.level === 1 ? 0 : Infinity), dischargingTime: () => Infinity };
  for (const name of Object.keys(kinds)) answer(battery, name, () => (timeOf[name] ? timeOf[name]() : now[name]));
  answer(shared, "getBattery", (promise) => promise.then((manager) => {
    if (manager !== known) {
      known = manager;
      // The battery of the computer changes too.
      for (const kind of Object.values(kinds)) manager.addEventListener(kind, (event) => event !== told && event.stopImmediatePropagation());
    }
    return manager;
  }));

  const media = globalThis.MediaDevices?.prototype, device = globalThis.MediaDeviceInfo?.prototype;
  /** Kinds of devices whose names the page may see, and the names that a phone has for them. */
  const open = new Set(), names = new WeakMap();
  const nameOf = (kind, isFront) => (kind.startsWith("video") ? (isFront ? "camera2 1, facing front" : "camera2 0, facing back") : "Default");
  const kindOf = device && Object.getOwnPropertyDescriptor(device, "kind").get;
  answer(media, "getUserMedia", (promise, _, [wish]) => promise.then((stream) => {
    if (wish?.audio) open.add("audioinput").add("audiooutput");
    if (wish?.video) open.add("videoinput");
    const isFront = !JSON.stringify(wish?.video?.facingMode ?? "").includes("environment");
    for (const track of stream.getTracks()) names.set(track, nameOf(track.kind, isFront));
    return stream;
  }));
  answer(media, "enumerateDevices", (promise) => promise.then((all) => {
    const counts = {};
    return all.filter((one) => {
      const kind = kindOf.call(one), count = (counts[kind] = (counts[kind] ?? 0) + 1);
      names.set(one, nameOf(kind, count > 1));
      return count === 1 || (count === 2 && kind === "videoinput" && open.has(kind));
    });
  }));
  const isOpen = (one) => open.has(kindOf.call(one));
  answer(device, "label", (_, self) => (isOpen(self) ? (names.get(self) ?? "") : ""));
  for (const name of ["deviceId", "groupId"]) answer(device, name, (own, self) => (isOpen(self) ? own : ""));
  answer(device, "toJSON", (own, self) => ({ ...own, deviceId: self.deviceId, label: self.label, groupId: self.groupId }));
  answer(globalThis.MediaStreamTrack?.prototype, "label", (own, self) => names.get(self) ?? own);

  return (change) => {
    const was = [now.charging, now.level, timeOf.chargingTime()];
    Object.assign(now, change.battery);
    setClock(change.clock);
    const is = [now.charging, now.level, timeOf.chargingTime()];
    ["charging", "level", "chargingTime"].forEach((name, at) => {
      if (known && was[at] !== is[at]) known.dispatchEvent((told = new Event(kinds[name])));
    });
  };
})
