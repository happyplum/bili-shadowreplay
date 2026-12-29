import { loadLibModule } from "./ts-module-fixture.mjs";

/**
 * Load invoker.ts against fake Tauri transports. invoker.ts keeps module-level
 * state (static port cache), so each call loads a fresh copy.
 * Unhandled transports throw, so a test that expects silence fails on contact.
 */
export function loadInvokerModule({
  invoke = async (command) => { throw new Error(`unexpected command ${command}`); },
  nativeFetch = async (url) => { throw new Error(`unexpected native fetch ${url}`); },
} = {}) {
  return loadLibModule("invoker", [], {
    "@tauri-apps/api/core": { invoke },
    "@tauri-apps/plugin-http": { fetch: nativeFetch },
    "@tauri-apps/plugin-shell": { open: async () => {} },
    "./events": { listen: async () => () => {} },
  });
}
