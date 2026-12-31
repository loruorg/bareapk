import { getCollection } from "astro:content";
import { execFileSync } from "node:child_process";

/** Every indexable page. `updated` is the day its content last changed. */
export interface Page {
  path: string;
  title: string;
  description: string;
  updated: string;
}

/** The day of the last commit that changed one of the files. A file without a commit counts as new. */
function changed(...files: string[]): string {
  const day = execFileSync("git", ["log", "-1", "--format=%cs", "--", ...files], { encoding: "utf8" }).trim();
  return day || new Date().toISOString().slice(0, 10);
}

export const docs = async () => (await getCollection("docs")).sort((a, b) => a.data.order - b.data.order);

export async function pages(): Promise<Page[]> {
  const results = "src/data/apps.json";
  return [
    {
      path: "/",
      title: "BareAPK",
      description: "What BareAPK is and how to start.",
      updated: changed("src/pages/index.astro", results),
    },
    {
      path: "/compatibility",
      title: "Compatibility",
      description: "Tested apps by name, systems, and what does not work.",
      updated: changed("src/pages/compatibility.astro", results),
    },
    ...(await docs()).map(({ id, data }) => ({
      path: `/docs/${id}`,
      title: data.title,
      description: data.description,
      updated: changed(`../docs/${id}.md`),
    })),
  ];
}
