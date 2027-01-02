import { summary } from "../data/compatibility";
import { docs } from "../data/pages";
import { site } from "../data/site";

export const GET = async () => {
  const lines = (await docs()).map(
    ({ id, data }) => `- [${data.title}](${site.url}/docs/${id}.md): ${data.description}`,
  );
  return new Response(`# ${site.name}

> ${site.description}

BareAPK is free, has the license Apache-2.0, and needs no account. The version is ${site.version}. Commands and interfaces can still change.

Start:

\`\`\`sh
pip install bareapk             # or: npm install -g @bareapk/bareapk, cargo install --locked bareapk
bareapk setup --accept-license  # downloads about 700 MB of Android files from Google, once. Read the license before with \`bareapk setup\`
bareapk run app.apk             # opens the app in a window. --headless shows none
\`\`\`

AI clients use \`bareapk mcp\`. Scripts use a package for their language or the HTTP API of \`bareapk serve\`.

${summary} Google Play services, Play Integrity and DRM video are missing. Cameras exist only as you describe them in the option \`device\`. The full list: ${site.url}/compatibility

## Documentation

${lines.join("\n")}

## Source

- [Code and issues](${site.repo})
`);
};
