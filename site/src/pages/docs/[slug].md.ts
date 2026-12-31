import type { CollectionEntry } from "astro:content";
import { docs } from "../../data/pages";
import { site } from "../../data/site";

export const getStaticPaths = async () =>
  (await docs()).map((page) => ({ params: { slug: page.id }, props: { page } }));

/** The text of a page as it is in the repository, with addresses of the site in its links. */
export const GET = ({ props }: { props: { page: CollectionEntry<"docs"> } }) => {
  const { data, body = "" } = props.page;
  const text = body.replace(/\]\(([\w-]+)\.md(#[\w-]+)?\)/g, `](${site.url}/docs/$1.md)`);
  return new Response(`# ${data.title}\n\n${text.trim()}\n`);
};
