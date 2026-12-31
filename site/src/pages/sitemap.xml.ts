import { pages } from "../data/pages";
import { site } from "../data/site";

export const GET = async () => {
  const urls = (await pages()).map(
    (page) => `  <url><loc>${site.url}${page.path}</loc><lastmod>${page.updated}</lastmod></url>`,
  );
  return new Response(
    `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls.join("\n")}\n</urlset>\n`,
    { headers: { "Content-Type": "application/xml" } },
  );
};
