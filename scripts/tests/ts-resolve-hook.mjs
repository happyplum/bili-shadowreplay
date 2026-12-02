// Node ESM loader hook for DOM tests that mount real components.
// 1. Resolve extensionless imports to their TypeScript source, as Vite does
//    for the app (production modules import each other without ".ts").
// 2. Resolve the bare `svelte` runtime for modules compiled into a temp dir,
//    where no node_modules is reachable, to the client entry the DOM needs.
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
// require.resolve("svelte") lands on the server entry under Node's default
// conditions; the client entry sits beside it.
const svelteClient = new URL("./index-client.js", pathToFileURL(require.resolve("svelte")).href).href;

export async function resolve(specifier, context, nextResolve) {
  if (specifier === "svelte") return { url: svelteClient, shortCircuit: true };
  // Only the runtime's internal subpaths need mapping; the public ones
  // (svelte/compiler) resolve natively as ESM.
  if (specifier.startsWith("svelte/internal/")) {
    try {
      return { url: pathToFileURL(require.resolve(specifier)).href, shortCircuit: true };
    } catch {
      // Not a public subpath; let Node report it.
    }
  }
  const isRelative = specifier.startsWith(".") && context.parentURL?.startsWith("file:");
  const isFile = specifier.startsWith("file:");
  if (!isRelative && !isFile) return nextResolve(specifier, context);
  const base = new URL(specifier, context.parentURL ?? "file:///");
  if (base.protocol !== "file:" || /\.[a-z]+$/i.test(base.pathname)) return nextResolve(specifier, context);
  for (const suffix of [".ts", ".js", "/index.ts"]) {
    const candidate = base.href + suffix;
    if (existsSync(fileURLToPath(candidate))) return { url: candidate, shortCircuit: true };
  }
  return nextResolve(specifier, context);
}

// Vite exposes both the default JSON document and named top-level fields.
export async function load(url, context, nextLoad) {
  if (!url.startsWith("file:") || !url.endsWith(".json")) return nextLoad(url, context);
  const json = await readFile(new URL(url), "utf8");
  const keys = Object.keys(JSON.parse(json)).filter((key) => /^[a-zA-Z_$][\w$]*$/.test(key));
  const source = 'const data = ' + json + '; export default data; export const { ' + keys.join(", ") + ' } = data;';
  return { format: "module", source, shortCircuit: true };
}
