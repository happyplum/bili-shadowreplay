import assert from "node:assert/strict";
import test, { after } from "node:test";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { JSDOM } from "jsdom";
import { build } from "vite";

const entry = "virtual:cover-typography";
const result = await build({
  configFile: false, publicDir: false, logLevel: "silent",
  resolve: { conditions: ["browser", "module", "svelte"] },
  plugins: [svelte(), {
    name: "cover-typography-fixture", enforce: "pre",
    resolveId(id) {
      if (id === entry) return `\0${id}`;
      if (id.endsWith("/invoker")) return "\0invoker";
    },
    load(id) {
      if (id === "\0invoker") return "export const invoke = null, get_static_url = null;";
      if (id === `\0${entry}`) return `
        import { mount, unmount } from "svelte";
        import TextEditField from "/src/lib/components/cover/TextEditField.svelte";
        import ElementToolbar from "/src/lib/components/cover/ElementToolbar.svelte";
        import { drawText } from "/src/lib/components/cover/render";
        import { newText, TEXT_STYLES, layoutCard } from "/src/lib/cover-elements";
        window.api = { newText, TEXT_STYLES, layoutCard, TextEditField, ElementToolbar, drawText, panel(props, view) {
          const component = mount(view, { target: document.body, props });
          return () => unmount(component);
        } };
      `;
    },
  }],
  build: { write: false, rollupOptions: { input: entry, output: { format: "iife" } } },
});
const { window } = new JSDOM("", { url: "https://editor.invalid", runScripts: "outside-only" });
// JSDOM has no canvas backend. Rendering tests supply their own 2D contexts.
window.HTMLCanvasElement.prototype.getContext = () => null;
after(() => window.close());
window.eval(result.output.find(file => file.type === "chunk").code);
const api = window.api;
const plain = value => JSON.parse(JSON.stringify(value));
const text = () => ({
  ...api.newText([], { x: 5, y: 9 }, api.TEXT_STYLES[2], "Custom"),
  rotation: 30, align: "left", bold: false,
});

test("old cover cards without a design keep their original metrics", () => {
  const el = { ...text(), content: "导航", fontSize: 60, background: "#10223A",
    card: { detail: "原路返回", icon: "signal", accent: "#98F5D6" } };
  const card = api.layoutCard(el, (s, font) => s.length * parseFloat(font.replace("bold ", "")));
  assert.equal(card.width, 60 * 0.68 * 4 + 60 * 1.65 + 60);
  assert.equal(card.height, 171);
  assert.equal(card.tracking, 0);
  assert.equal(card.plates.length, 1);
  assert.equal(card.plates[0].radius, 60 * 0.28);
  assert.equal(card.mark.size, 72);
});

test("broadcast plates, glyph tracking and detail baselines match while editing and drawing", async (t) => {
  const measure = (s, font, tracking = 0) => s.length * (parseFloat(font.replace("bold ", "")) + tracking);
  t.mock.method(window.HTMLCanvasElement.prototype, "getContext", () => ({
    measureText(s) { return { width: measure(s, this.font, parseFloat(this.letterSpacing)) }; },
  }));
  t.after(() => { delete window.Path2D; });
  window.Path2D = class { constructor(d) { this.d = d; } };
  for (const template of ["live", "story", "punch"]) {
    const el = {
      ...text(), content: "导航上线", fontSize: 60, background: "#10223A",
      card: { icon: "signal", detail: "欢迎收听", design: template, accent: "#98F5D6" },
    };
    const card = api.layoutCard(el, measure);
    assert.ok(card.tracking > 0);
    assert.equal(card.plates.length, template === "story" ? 3 : 2);
    assert.equal(card.detailFill, template === "punch" ? el.background : el.card.accent);
    assert.ok(card.mark.x + card.mark.size < card.x);
    assert.ok(card.detailTop + card.detailHeight <= card.height);
    const fills = [], rows = [];
    api.drawText({
      save() {}, restore() {}, translate() {}, rotate() {}, scale() {}, beginPath() {}, closePath() {}, moveTo() {}, arcTo() {},
      fill(path) { fills.push([this.fillStyle, path?.d]); },
      fillText(s, x, y) { rows.push([s, x, y, this.fillStyle, parseFloat(this.letterSpacing)]); },
    }, el);
    assert.deepEqual(fills, [...Array.from(card.plates, p => [p.fill, undefined]), [card.mark.fill, card.mark.path]]);
    assert.deepEqual(rows, [
      [el.content, card.x, card.top + card.title.lineHeight / 2, el.fill, card.tracking],
      [el.card.detail, card.x, card.detailTop + card.detailHeight / 2, card.detailFill, 0],
    ]);
    const cleanup = api.panel({ text: el, unit: 0.5, left: 100, top: 100, onInput() {}, onDone() {} }, api.TextEditField);
    const field = window.document.querySelector('[role="textbox"]');
    const container = field.parentElement;
    assert.equal(parseFloat(field.style.left), card.x / 2);
    assert.equal(parseFloat(field.style.letterSpacing), card.tracking / 2);
    assert.equal(parseFloat(container.querySelector("span").style.top), card.detailTop / 2);
    assert.deepEqual([...container.querySelectorAll("rect")].map(r => r.getAttribute("fill")), [...card.plates].map(p => p.fill));
    assert.equal(container.querySelector("path").getAttribute("fill"), card.mark.fill);
    await cleanup();
    const clear = api.layoutCard({ ...el, background: null }, measure);
    assert.equal(clear.plates.length, 0);
    assert.equal(clear.detailFill, el.fill);
  }
});

test("Canvas, outline and plaintext editor share spacing and the first exact color range", async t => {
  t.mock.method(window.HTMLCanvasElement.prototype, "getContext", () => ({
    measureText(s) { return { width: s.length * (parseFloat(this.font.replace("bold ", "")) + parseFloat(this.letterSpacing)) }; },
  }));
  const el = { ...text(), content: "甲乙乙", fontSize: 100, tracking: 0.1,
    fill: "#FFFFFF", stroke: "#000000", background: null, shadow: false,
    emphasis: { phrase: "乙", color: "#FF3300" } };
  for (const align of ["left", "center", "right"]) {
    const calls = [];
    api.drawText({
      save() {}, restore() {}, translate() {}, rotate() {},
      strokeText(s, x) { calls.push([s, this.strokeStyle, this.letterSpacing, this.textAlign]); },
      fillText(s, x) { calls.push([s, this.fillStyle, this.letterSpacing, x]); },
    }, { ...el, align });
    assert.deepEqual(calls, [
      ["甲乙乙", el.stroke, "10px", align],
      ["甲", el.fill, "10px", -165], ["乙", "#FF3300", "10px", -55], ["乙", el.fill, "10px", 55],
    ]);
  }
  const css = window.CSS;
  const highlights = new Map();
  window.CSS = { ...css, highlights };
  window.Highlight = Set;
  t.after(() => { window.CSS = css; delete window.Highlight; });
  const cleanup = api.panel({ text: el, unit: 0.5, left: 100, top: 100, onInput() {}, onDone() {} }, api.TextEditField);
  await Promise.resolve(); // Let onMount install the plaintext and its highlight.
  const field = window.document.querySelector('[role="textbox"]');
  assert.equal(field.style.letterSpacing, "5px");
  assert.equal(field.style.getPropertyValue("--emphasis-color"), "#FF3300");
  assert.equal(field.childNodes.length, 1);
  const firstRange = () => [...highlights.get("cover-emphasis")][0];
  assert.equal(firstRange().startOffset, 1);
  assert.equal(firstRange().toString(), "乙");
  field.textContent = field.innerText = "乙甲乙";
  field.dispatchEvent(new window.Event("input", { bubbles: true }));
  assert.equal(firstRange().startOffset, 0);
  await cleanup();
  assert.equal(highlights.size, 0);
});

test("shared toolbar edits tracking and emphasis without exposing them on cards", async () => {
  const el = { ...text(), content: "甲乙乙", emphasis: { phrase: "甲", color: "#FF3300" } };
  const edits = [];
  const props = { text: el, onFont() {}, onUpdate: change => edits.push(change) };
  const cleanup = api.panel(props, api.ElementToolbar);
  const query = selector => window.document.querySelector(selector);
  const button = '[title="字距和局部着色"]';
  query(button).click();
  await Promise.resolve();
  const input = (label, value) => {
    const field = query(`[aria-label="${label}"]`);
    field.value = value;
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
  };
  input("字距", "0.25");
  input("强调文字", "未匹配");
  assert.deepEqual(plain(edits), [{ tracking: 0.25 }]);
  input("强调文字", "乙");
  input("强调颜色", "#11aabb");
  assert.deepEqual(plain(edits.at(-1)), { emphasis: { phrase: "乙", color: "#11AABB" } });
  input("强调文字", "");
  assert.equal(edits.at(-1).emphasis, undefined);
  await cleanup();
  const removeCard = api.panel({ ...props, text: { ...el, card: {} } }, api.ElementToolbar);
  assert.equal(query(button), null);
  await removeCard();
});
