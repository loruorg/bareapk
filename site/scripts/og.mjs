// Renders public/og.png and public/apple-touch-icon.png. Run after a visual change, with the site on localhost:
//   pnpm build && pnpm astro preview --port 44351 & node scripts/og.mjs http://localhost:44351
import { readFileSync } from "node:fs";
import { chromium } from "playwright-core";

const base = process.argv[2] ?? "http://localhost:44351";
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1200, height: 630 }, reducedMotion: "reduce" });
await page.goto(base);
await page.addStyleTag({
  content: `header, figcaption, .how, .use, .works, footer, .pitch p, .pitch .code, .pitch .button, astro-dev-toolbar { display: none !important }
    .hero { height: 630px; padding: 0 4.5rem !important; grid-template-columns: 1.1fr 1fr !important }
    h1 { font-size: 88px !important } .peel { --w: 14.2rem !important; translate: 1rem 0 }`,
});
await page.waitForTimeout(300);
await page.screenshot({ path: "public/og.png" });
await page.setViewportSize({ width: 180, height: 180 });
await page.setContent(
  `<style>body{margin:0}svg{width:180px;height:180px;display:block}</style>${readFileSync("public/favicon.svg", "utf8").replace('rx="15"', "")}`,
);
await page.screenshot({ path: "public/apple-touch-icon.png" });
await browser.close();
