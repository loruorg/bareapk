import { defineConfig } from "astro/config";

/** `control.md` in the repository is `/docs/control` on the site. */
function docLinks() {
  const visit = (node) => {
    if (node.type === "link") node.url = node.url.replace(/^([\w-]+)\.md(?=#|$)/, "/docs/$1");
    node.children?.forEach(visit);
  };
  return visit;
}

export default defineConfig({
  site: "https://bareapk.com",
  output: "static",
  trailingSlash: "never",
  build: { format: "file", inlineStylesheets: "always" },
  markdown: {
    remarkPlugins: [docLinks],
    shikiConfig: { themes: { light: "github-light", dark: "github-dark" }, defaultColor: false },
  },
});
