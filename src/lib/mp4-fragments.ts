// A narrow reader for independently seekable, single-video fragmented MP4.
// Unknown boxes/layouts fall back to native playback. Never scan the media payload.
function check(valid: unknown): asserts valid {
  if (!valid) throw new Error("Unsupported MP4 fragment layout");
}

function view(bytes: Uint8Array) {
  return new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
}

function* boxes(bytes: Uint8Array, from = 8) {
  const data = view(bytes);
  for (let at = from; at < bytes.length;) {
    const size = data.getUint32(at);
    check(size >= 8 && size <= bytes.length - at);
    const type = String.fromCharCode(...bytes.subarray(at + 4, at + 8));
    yield { type, bytes: bytes.subarray(at, at + size) };
    at += size;
  }
}

function child(bytes: Uint8Array, name: string, from = 8) {
  for (const box of boxes(bytes, from)) if (box.type === name) return box.bytes;
  throw new Error("Missing MP4 box " + name);
}

function videoCodec(entry: Uint8Array, type: string) {
  // VisualSampleEntry has 78 bytes before the codec configuration boxes.
  if (type === "av01") {
    const config = child(entry, "av1C", 86);
    check(config.length >= 12);
    const profile = config[9] >> 5;
    const level = String(config[9] & 31).padStart(2, "0");
    const tier = config[10] & 128 ? "H" : "M";
    const depth = config[10] & 64 ? (config[10] & 32 ? "12" : "10") : "08";
    return `av01.${profile}.${level}${tier}.${depth}`;
  }
  check(type === "avc1");
  const config = child(entry, "avcC", 86);
  check(config.length >= 12);
  return "avc1." + Array.from(config.subarray(9, 12), b => b.toString(16).padStart(2, "0")).join("");
}

export function readInit(head: Uint8Array) {
  const moov = child(head, "moov", 0);
  child(moov, "mvex");
  let id = 0, scale = 0, codec = "", audio = "";
  for (const track of boxes(moov)) {
    if (track.type !== "trak") continue;
    const media = child(track.bytes, "mdia");
    const handler = child(media, "hdlr");
    const kind = String.fromCharCode(...handler.subarray(16, 20));
    const stsd = child(child(child(media, "minf"), "stbl"), "stsd");
    const entries = [...boxes(stsd, 16)];
    check(entries.length === 1);
    const entry = entries[0];
    if (kind === "soun") {
      check(!audio && entry.type === "mp4a");
      audio = ",mp4a.40.2";
    } else {
      check(kind === "vide" && !codec);
      const tkhd = child(track.bytes, "tkhd");
      const mdhd = child(media, "mdhd");
      id = view(tkhd).getUint32(tkhd[8] === 1 ? 28 : 20);
      scale = view(mdhd).getUint32(mdhd[8] === 1 ? 28 : 20);
      codec = videoCodec(entry.bytes, entry.type);
    }
  }
  check(id && scale && codec);
  const init = head.subarray(0, moov.byteOffset - head.byteOffset + moov.length);
  return { init, id, scale, mime: `video/mp4; codecs="${codec}${audio}"` };
}

export interface Fragment { time: number; offset: number }

export function readIndex(tail: Uint8Array, info: ReturnType<typeof readInit>, end: number): Fragment[] {
  const mfra = child(tail, "mfra", 0);
  for (const box of boxes(mfra)) {
    if (box.type !== "tfra") continue;
    const data = view(box.bytes);
    if (data.getUint32(12) !== info.id) continue;
    const version = data.getUint8(8);
    check(version <= 1);
    const width = version ? 8 : 4;
    const flags = data.getUint32(16);
    const stride = 2 * width + 3 + ((flags >> 4) & 3) + ((flags >> 2) & 3) + (flags & 3);
    const count = data.getUint32(20);
    check(count > 0 && 24 + count * stride === data.byteLength);
    const value = (p: number) => version ? Number(data.getBigUint64(p)) : data.getUint32(p);
    const entries: Fragment[] = [];
    for (let p = 24; p < data.byteLength; p += stride) {
      const time = value(p) / info.scale;
      const offset = value(p + width);
      const previous = entries[entries.length - 1];
      check(Number.isSafeInteger(offset) && offset >= info.init.length && offset < end);
      check(previous ? time > previous.time && offset > previous.offset : time === 0);
      entries.push({ time, offset });
    }
    return entries;
  }
  throw new Error("Missing video fragment index");
}

// MSE requires movie-fragment-relative addressing. For a tfhd whose explicit
// base is already the moof start, replace the 8-byte absolute field with a
// trailing free box. This keeps every trun data offset and sample byte intact.
export function relativeFragment(bytes: Uint8Array, offset: number) {
  const moof = child(bytes, "moof", 0);
  check(moof.byteOffset === bytes.byteOffset);
  let tracks = 0;
  for (const track of boxes(moof)) {
    if (track.type !== "traf") continue;
    const header = child(track.bytes, "tfhd");
    const data = view(header);
    const flags = data.getUint32(8);
    tracks++;
    if (!(flags & 1)) {
      check(flags & 0x20000);
      continue;
    }
    check(Number(data.getBigUint64(16)) === offset);
    const size = header.length - 8;
    data.setUint32(0, size);
    data.setUint32(8, (flags & ~1) | 0x20000);
    header.copyWithin(16, 24);
    data.setUint32(size, 8);
    data.setUint32(size + 4, 0x66726565); // free
  }
  check(tracks > 0);
}
