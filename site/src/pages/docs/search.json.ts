import { render } from "astro:content";
import type { APIRoute } from "astro";
import { docs } from "../../data/pages";

const plain = (text: string) =>
  text
    .replace(/```[\s\S]*?```/g, (block) => block.replace(/```\w*/g, " "))
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/[`*|#>]|-{3,}/g, " ")
    .replace(/\s+/g, " ")
    .trim();

/** Every section of the documentation, for the search on its pages. */
export const GET: APIRoute = async () => {
  const parts = await Promise.all(
    (await docs()).map(async (doc) => {
      const { id, data, body = "" } = doc;
      const { headings } = await render(doc);
      const slugs = new Map(headings.map(({ text, slug }) => [text, slug]));
      const [first = "", ...rest] = body.split(/^(?=#{2,3} )/m);
      const sections = rest.map((section) => {
        const [heading = "", ...lines] = section.split("\n");
        const title = plain(heading);
        return {
          page: data.title,
          title,
          url: `/docs/${id}#${slugs.get(title) ?? ""}`,
          text: plain(lines.join("\n")),
        };
      });
      const start = {
        page: data.title,
        title: data.title,
        url: `/docs/${id}`,
        text: plain(`${data.description} ${first}`),
      };
      return [start, ...sections];
    }),
  );
  return new Response(JSON.stringify(parts.flat()), { headers: { "Content-Type": "application/json" } });
};
