#!/usr/bin/env node
/**
 * Serves a pack of `demo-files.ts` to a browser on a device, such as Safari of an iPhone in the simulator. Its page starts the
 * first app by itself and sends each word of the engine to this terminal, because nobody sees the console of a phone.
 *
 *   node scripts/phone.ts FOLDER [APK]...
 *
 * With `/phone?own` it waits for a file of the device in place of that. The links there save the given files on the device first.
 * `/phone?room=384` is a browser that gives no more than this memory.
 *
 * Browsers share memory between threads only for pages with HTTPS or from the same computer, so a real phone needs a tunnel.
 */

import { readFileSync } from "node:fs";
import type { ServerResponse } from "node:http";
import { basename } from "node:path";
import { headers, serveLab } from "./lab.ts";

const page = `<!doctype html><html lang="en"><meta name="viewport" content="width=device-width"><title>Phone</title>
<style>body{margin:0;font:11px monospace}#phone{position:relative;width:360px;height:640px;margin:auto}pre{white-space:pre-wrap}
#under,#canvas{position:absolute;inset:0;width:100%;height:100%}#under{overflow:hidden;background:#000}</style>
<input id="file" type="file" accept=".apk,.apks,.xapk,.apkm,application/vnd.android.package-archive,application/octet-stream" style="font-size:20px"><span id="links"></span>
<div id="phone"><div id="under"></div><canvas id="canvas" tabindex="0"></canvas></div><pre id="log"></pre>
<script type="module">
import { engineFor } from "/host/index.ts";
const began = performance.now();
const log = document.getElementById("log");
const say = (text) => {
  const line = Math.round(performance.now() - began) + " ms  " + text;
  log.textContent = line.slice(0, 600) + "\\n" + log.textContent.slice(0, 3000);
  fetch("/log", { method: "POST", body: line });
};
for (const name of ["warn", "error"]) console[name] = (...all) => say(name + ": " + all.map(String).join(" "));
addEventListener("error", (event) => say("page: " + event.message));
say(navigator.userAgent);
const parts = await (await fetch("/parts")).json();
const words = new URLSearchParams(location.search);
if (words.has("room")) parts.program.memory.maximum = Number(words.get("room")) * 16;
const engine = engineFor(parts, new URL("/demo/", location.href), (text) => {
  const { type, event } = JSON.parse(text);
  if (type !== "answer") say(event ? event.event + " " + (event.tag ?? "") + " " + (event.message ?? event.trace ?? "") : type);
});
say("missing: " + JSON.stringify(engine.missing()));
const file = document.getElementById("file");
file.hidden = !words.has("own");
let own;
if (words.has("own")) {
  document.getElementById("links").innerHTML = FILES;
  own = await new Promise((resolve) => (file.onchange = () => resolve(file.files[0])));
  say("chosen: " + own.name + ", " + own.size + " bytes, type " + own.type);
}
try {
  let last = "";
  const session = await engine.start({
    canvas: document.getElementById("canvas"), under: document.getElementById("under"), dark: false,
    apk: own ?? new URL("/demo/" + parts.apps[0].url, location.href), signal: new AbortController().signal,
    onProgress({ step, loaded, total }) {
      const now = step + " " + Math.floor((loaded / total) * 4) * 25 + "%";
      if (now !== last) say(now);
      last = now;
    },
  });
  say("RUNS: " + session.app.label);
  session.ended.then((end) => say("ENDED by " + end.by + " " + (end.error?.message ?? "")));
} catch (error) {
  say("NO START " + error);
}
</script></html>`;

const [folder, ...files] = process.argv.slice(2);
if (!folder) throw new Error("usage: node scripts/phone.ts FOLDER [APK]...");
const links = files.map((_, i) => ` <a style="font-size:20px" href="/save/${i}">Save ${i}</a>`).join("");

const answered = (reply: ServerResponse, type: string, body: string) => {
  reply.writeHead(200, { ...headers, "Content-Type": type }).end(body);
  return true;
};
const lab = await serveLab(
  {
    folder,
    answer(path, reply, request) {
      if (path.startsWith("/phone")) {
        return answered(
          reply,
          "text/html",
          page.replace("FILES", () => JSON.stringify(links)),
        );
      }
      const saved = files[Number(/^\/save\/(\d+)$/.exec(path)?.[1] ?? Number.NaN)];
      if (saved) {
        const name = `attachment; filename="${basename(saved)}"`;
        reply.writeHead(200, { "Content-Type": "application/octet-stream", "Content-Disposition": name });
        reply.end(readFileSync(saved));
        return true;
      }
      if (path === "/parts") return answered(reply, "application/json", JSON.stringify(lab.parts));
      if (path !== "/log") return false;
      let text = "";
      request.setEncoding("utf8").on("data", (piece: string) => {
        text += piece;
      });
      request.on("end", () => {
        console.log(text);
        answered(reply, "text/plain", "");
      });
      return true;
    },
  },
  "webkit",
);
console.log(`open ${lab.url}phone in the browser of the device`);
