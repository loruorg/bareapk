// Prepares the npm packages that hold the program for one platform each.
//   node platform.mjs <platform>-<arch> <file> <folder>   writes package.json and README.md of one such package
//   node platform.mjs --main                              makes this package depend on those in npm, before it is published
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const platforms = ["darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64", "win32-arm64", "win32-x64"];
// npm has not allowed the names for Windows. A name here that is not ours would let a stranger give our users a program.
const inNpm = platforms.filter((platform) => !platform.startsWith("win32"));
const path = join(import.meta.dirname, "../package.json");
const main = JSON.parse(readFileSync(path, "utf8"));
const write = (file, value) => writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
const [name, file, folder] = process.argv.slice(2);

if (name === "--main") {
  main.optionalDependencies = Object.fromEntries(inNpm.map((platform) => [`bareapk-${platform}`, main.version]));
  write(path, main);
  // The license is a link here, and npm leaves links out of a package.
  const license = join(import.meta.dirname, "../LICENSE");
  const text = readFileSync(license);
  rmSync(license);
  writeFileSync(license, text);
} else {
  if (!platforms.includes(name)) throw new Error(`no such platform: ${name}`);
  const [os, cpu] = name.split("-");
  const description = `The BareAPK program for ${name}, which runs Android apps without an emulator. The package \`bareapk\` installs it.`;
  const { version, homepage, bugs, repository, license, keywords } = main;
  write(join(folder, "package.json"), {
    name: `bareapk-${name}`,
    version,
    description,
    keywords,
    homepage,
    bugs,
    repository,
    license,
    os: [os],
    cpu: [cpu],
    files: [file, "NOTICE", "THIRD-PARTY.txt"],
  });
  writeFileSync(join(folder, "README.md"), `# bareapk-${name}\n\n${description}\n\nWebsite: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).\n`);
}
