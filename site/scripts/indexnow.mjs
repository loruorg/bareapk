// Tells search engines which pages a deploy has changed: `indexnow.mjs before` keeps the live sitemap, `indexnow.mjs after`
// compares it with the new one and sends the new and changed addresses to IndexNow.
import { readdirSync, readFileSync, writeFileSync } from "node:fs";

const SITE = "https://bareapk.com";
const KEPT = "sitemap-before.xml";

const pages = (xml) =>
  new Map([...xml.matchAll(/<loc>([^<]+)<\/loc><lastmod>([^<]+)</g)].map(([, url, day]) => [url, day]));

if (process.argv[2] === "before") {
  const answer = await fetch(`${SITE}/sitemap.xml`);
  if (!answer.ok) throw new Error(`the live sitemap answers ${answer.status}`);
  writeFileSync(KEPT, await answer.text());
} else {
  const before = pages(readFileSync(KEPT, "utf8"));
  const urlList = [...pages(readFileSync("dist/sitemap.xml", "utf8"))]
    .filter(([url, day]) => before.get(url) !== day)
    .map(([url]) => url);
  const key = readdirSync("public")
    .find((file) => /^[0-9a-f]{32}\.txt$/.test(file))
    .slice(0, -4);
  if (urlList.length) {
    const answer = await fetch("https://api.indexnow.org/indexnow", {
      method: "POST",
      headers: { "Content-Type": "application/json; charset=utf-8" },
      body: JSON.stringify({ host: new URL(SITE).host, key, urlList }),
    });
    if (!answer.ok) throw new Error(`IndexNow answers ${answer.status}`);
  }
  console.log(`${urlList.length} new or changed pages`);
}
