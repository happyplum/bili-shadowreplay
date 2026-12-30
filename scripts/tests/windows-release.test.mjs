import assert from "node:assert/strict";
import test from "node:test";
import { windowsVersion } from "../windows-release.mjs";

test("Windows test builds can upgrade to the first published build from the same source", () => {
  assert.equal(windowsVersion("2.30.1", [], false), "2.30.1");
  assert.equal(windowsVersion("2.30.1", [], true), "2.30.2");
});

test("manual releases follow the highest stable version and ignore preview tags", () => {
  const tags = ["v2.30.9", "v2.30.10", "v3.0.0-beta.1", "notes", "v2.4.99"];
  assert.equal(windowsVersion("2.30.1", tags, true), "2.30.11");
  assert.equal(windowsVersion("2.31.0", tags, true), "2.31.1");
  assert.throws(() => windowsVersion("2.31.65535", [], true), /65535/);
});
