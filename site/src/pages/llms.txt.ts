import { pages } from "../data/pages";
import { site } from "../data/site";

export const GET = () =>
  new Response(
    `# ${site.name}\n\n> ${site.description}\n\n- Source code: ${site.repo}\n- Licence: Apache-2.0\n\n## Pages\n\n${pages
      .map((page) => `- [${page.title}](${site.url}${page.path})`)
      .join("\n")}\n`,
  );
