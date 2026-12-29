// Fails when a built page lacks a title, description, canonical address or single h1, or links to a page that is not built.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

const root = "dist";
const files = readdirSync(root, { recursive: true, encoding: "utf8" }).filter((file) => file.endsWith(".html"));
const problems = [];
for (const file of files) {
  const html = readFileSync(join(root, file), "utf8");
  const fail = (text) => problems.push(`${file}: ${text}`);
  const title = html.match(/<title>([^<]*)<\/title>/)?.[1] ?? "";
  const description = html.match(/<meta name="description" content="([^"]*)"/)?.[1] ?? "";
  if (title.length < 10 || title.length > 70) fail(`title has ${title.length} characters`);
  if (description.length < 40 || description.length > 170) fail(`description has ${description.length} characters`);
  if (!html.includes('rel="canonical"')) fail("no canonical address");
  if ((html.match(/<h1[\s>]/g) ?? []).length !== 1) fail("needs exactly one h1");
  for (const [, href] of html.matchAll(/href="(\/[^"#?]*)/g)) {
    const path = href === "/" ? "/index.html" : href;
    if (![path, `${path}.html`, `${path}/index.html`].some((name) => existsSync(join(root, name))))
      fail(`dead link ${href}`);
  }
}
if (problems.length) {
  console.error(problems.join("\n"));
  process.exit(1);
}
console.log(`${files.length} pages are fine`);
