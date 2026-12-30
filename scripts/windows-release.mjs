import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

// Only published builds advance the stable version. A test installer must still
// be able to discover the following release.
export function windowsVersion(base, tags, publish) {
  const stable = /^\d+\.\d+\.\d+$/;
  if (!stable.test(base)) throw new Error("Expected a stable package version");
  const versions = [base, ...tags.filter(tag => /^v\d+\.\d+\.\d+$/.test(tag)).map(tag => tag.slice(1))];
  const [major, minor, patch] = versions.map(v => v.split(".").map(Number))
    .sort(([a, b, c], [x, y, z]) => x - a || y - b || z - c)[0];
  const next = [major, minor, patch + (publish ? 1 : 0)];
  if (next.some(part => part > 65535)) throw new Error("Windows version component exceeds 65535");
  return next.join(".");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { version: base } = JSON.parse(readFileSync("package.json", "utf8"));
  const refs = execFileSync("git", ["ls-remote", "--tags", "--refs", "origin", "v*"], { encoding: "utf8" });
  const tags = refs.trim().split(/\r?\n/).filter(Boolean).map(line => line.split("refs/tags/")[1]);
  const version = windowsVersion(base, tags, process.argv[2] === "true");
  execFileSync(process.execPath, ["scripts/bump.cjs", version], { stdio: "inherit" });
  appendFileSync(process.env.GITHUB_OUTPUT, "version=" + version + "\n");
}
