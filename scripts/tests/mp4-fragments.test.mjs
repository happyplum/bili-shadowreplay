import test from "node:test";
import assert from "node:assert/strict";
import { loadLibModule } from "./ts-module-fixture.mjs";

const { readInit, readIndex, relativeFragment } = await loadLibModule("mp4-fragments");

const u32 = n => { const b = Buffer.alloc(4); b.writeUInt32BE(n); return b; };
const u64 = n => { const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(n)); return b; };
const box = (name, ...parts) => {
  const content = Buffer.concat(parts);
  return Buffer.concat([u32(content.length + 8), Buffer.from(name), content]);
};
const track = (id, kind, codec) => box("trak",
  box("tkhd", Buffer.alloc(12), u32(id)),
  box("mdia", box("mdhd", Buffer.alloc(12), u32(15360)),
    box("hdlr", Buffer.alloc(8), Buffer.from(kind)),
    box("minf", box("stbl", box("stsd", u32(0), u32(1), codec)))));
const picture = track(7, "vide", box("av01", Buffer.alloc(78), box("av1C", Buffer.from([129, 12, 12, 0]))));
const sound = track(1, "soun", box("mp4a"));
const init = Buffer.concat([box("ftyp"), box("moov", sound, picture, box("mvex"))]);
const offset = 6214002962;

test("read the video track and its timebase, not the first audio track or samples", () => {
  const result = readInit(Buffer.concat([init, box("moof"), box("mdat")]));
  assert.equal(result.id, 7);
  assert.equal(result.scale, 15360);
  assert.equal(result.mime, 'video/mp4; codecs="av01.0.12M.08,mp4a.40.2"');
  assert.equal(result.init.byteLength, init.length);
  assert.throws(() => readInit(box("moov", picture)));
  assert.throws(() => readInit(init.subarray(0, init.length - 1)));
});

function index(secondOffset = offset, count = 2) {
  const table = box("tfra", u32(0x1000000), u32(7), u32(0x06), u32(count),
    u64(0), u64(init.length), Buffer.alloc(6),
    u64(2758 * 15360), u64(secondOffset), Buffer.alloc(6));
  return box("mfra", box("tfra", u32(0), u32(1)), table, box("mfro", u32(0), u32(40 + table.length)));
}

test("TFRA handles 64-bit offsets and variable-width sample numbers and rejects bad bounds", () => {
  const info = readInit(init);
  assert.deepEqual(readIndex(index(), info, offset + 90), [
    { time: 0, offset: init.length }, { time: 2758, offset },
  ]);
  assert.throws(() => readIndex(index(init.length), info, offset + 90));
  assert.throws(() => readIndex(index(), info, offset));
  assert.throws(() => readIndex(index(offset, 5000000), info, offset + 90));
});

const traf = (base, id) => box("traf", box("tfhd", u32(0x39), u32(id), u64(base), u32(256), u32(162), u32(0)),
  box("trun", u32(1), u32(10), u32(200)));
test("rewrite both absolute track bases without moving any media bytes or trun offsets", () => {
  const moof = box("moof", traf(offset, 7), traf(offset, 1));
  const data = box("mdat", Buffer.from("original encoded payload"));
  const fragment = Buffer.concat([moof, data]);
  relativeFragment(fragment, offset);
  for (const start of [16, 16 + traf(offset, 7).length]) {
    assert.equal(fragment.readUInt32BE(start), 28);
    assert.equal(fragment.readUInt32BE(start + 8), 0x20038);
    assert.equal(fragment.readUInt32BE(start + 16), 256);
    assert.equal(fragment.toString("ascii", start+32, start+36), "free");
    assert.deepEqual(fragment.subarray(start + 36, start + 56), moof.subarray(start + 36, start + 56));
  }
  assert.deepEqual(fragment.subarray(moof.length), data);
  assert.throws(() => relativeFragment(Buffer.from(moof), offset + 1));
  assert.throws(() => relativeFragment(box("moof", Buffer.alloc(10)), 0));
});
