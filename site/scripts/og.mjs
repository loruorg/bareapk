// Renders public/og.png and public/apple-touch-icon.png. Run after a visual change, with the site on localhost:
//   pnpm build && pnpm astro preview --port 44351 & node scripts/og.mjs http://localhost:44351
import { readFileSync } from "node:fs";
import { chromium } from "playwright-core";

const base = process.argv[2] ?? "http://localhost:44351";
const browser = await chromium.launch();
const context = await browser.newContext({
  viewport: { width: 1200, height: 630 },
  colorScheme: "light",
  deviceScaleFactor: 2,
});
const page = await context.newPage();
await page.goto(base);
await page.addStyleTag({
  content: `header, .side > *, .pitch, section:not(.hero), footer, astro-dev-toolbar { display: none !important }
    .hero { --k: 0.76 !important; height: 630px; grid-template-columns: 34rem 1fr !important; gap: 0 !important }
    h1 { grid-column: 1 !important; align-self: center; padding-bottom: 2rem; font-size: 100px !important }
    .stage { grid-column: 2; grid-row: 1; align-self: end; padding-bottom: 1.5rem !important }`,
});
await page.waitForSelector(".stage.ready");
await page.waitForTimeout(3000);
await page.evaluate(() => document.querySelector("#toggle").click());
// The moment when most of the phone is off. Another number gives another picture.
await page.waitForTimeout(Number(process.argv[3] ?? 1150));
await page.screenshot({ path: "public/og.png", scale: "css" });
await page.setViewportSize({ width: 180, height: 180 });
await page.setContent(
  `<style>body{margin:0}svg{width:180px;height:180px;display:block}</style>${readFileSync("public/favicon.svg", "utf8").replace('rx="15"', "")}`,
);
await page.screenshot({ path: "public/apple-touch-icon.png" });
await browser.close();
