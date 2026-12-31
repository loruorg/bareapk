import { existsSync, readFileSync } from "node:fs";
import { defineConfig } from "astro/config";

/** `control.md` in the repository is `/docs/control` on the site. */
function docLinks() {
  const visit = (node) => {
    if (node.type === "link") node.url = node.url.replace(/^([\w-]+)\.md(?=#|$)/, "/docs/$1");
    node.children?.forEach(visit);
  };
  return visit;
}

/** Threads need these two on each page. `public/_headers` has them for bareapk.com. */
const isolation = { "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp" };

/** Gives out the files of the demo from the folder `.demo` while somebody works on the page. */
const demoFiles = {
  name: "demo-files",
  configureServer({ middlewares }) {
    middlewares.use("/demo/", (request, reply, next) => {
      const name = new URL(request.url, "http://localhost").pathname.slice(1);
      const file = new URL(name, new URL("./.demo/", import.meta.url));
      if (!/^[\w./-]+$/.test(name) || name.includes("..") || !existsSync(file)) return next();
      const body = readFileSync(file);
      const { apps, papers } = JSON.parse(readFileSync(new URL("./.demo/parts.json", import.meta.url), "utf8"));
      const plain = [...apps, ...papers].some(({ url, license }) => url === name || license === name);
      reply.writeHead(200, {
        ...isolation,
        "Content-Type": name.endsWith(".wasm") ? "application/wasm" : "application/octet-stream",
        "Content-Length": body.length,
        ...(plain ? {} : { "Content-Encoding": "br" }),
      });
      reply.end(body);
    });
  },
};

export default defineConfig({
  site: "https://bareapk.com",
  output: "static",
  trailingSlash: "never",
  server: { headers: isolation },
  vite: { plugins: [demoFiles], worker: { format: "es" } },
  build: { format: "file", inlineStylesheets: "always" },
  markdown: {
    remarkPlugins: [docLinks],
    shikiConfig: { theme: "css-variables" },
  },
});
