import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { expect } from "@playwright/test";

function ffmpeg(...args: string[]) {
  return execFileSync("ffmpeg", ["-nostdin", "-v", "error", ...args], {
    maxBuffer: 16 << 20,
    windowsHide: true,
  });
}

export function makeMedia(dir: string) {
  const media = join(dir, "timecode.mp4");
  // One marker position per source second, plus simultaneous flashes and tone
  // bursts at N + 0.5s. No dependencies on installed fonts or drawtext.
  ffmpeg(
    "-f",
    "lavfi",
    "-i",
    "color=c=black:s=640x360:r=30:d=12",
    "-f",
    "lavfi",
    "-i",
    "aevalsrc='if(between(mod(t,1),0.5,0.65),0.5*sin(2*PI*880*t),0)':s=48000:d=12",
    "-vf",
    [
      ...Array.from({ length: 12 }, (_, i) =>
        `drawbox=x=${20 + i * 50}:y=100:w=40:h=80:c=white:t=fill:enable='eq(floor(t),${i})'`),
      "drawbox=x=0:y=0:w=80:h=80:c=white:t=fill:enable='between(mod(t,1),0.5,0.65)'",
    ].join(","),
    "-c:v",
    "libx264",
    "-g",
    "30",
    "-sc_threshold",
    "0",
    "-pix_fmt",
    "yuv420p",
    "-c:a",
    "aac",
    "-movflags",
    "+faststart",
    media,
  );
  return media;
}

function pixels(file: string, filter: string) {
  return ffmpeg("-i", file, "-vf", filter, "-pix_fmt", "gray", "-f", "rawvideo", "-");
}

export function expectEditorExport(file: string, source: string) {
  type Stream = { codec_name: string; duration: string; start_time: string; avg_frame_rate: string; nb_frames: string };
  const { streams }: { streams: Stream[] } = JSON.parse(
    execFileSync(
      "ffprobe",
      ["-v", "error", "-show_entries", "stream=codec_name,duration,start_time,avg_frame_rate,nb_frames", "-of", "json", file],
      { encoding: "utf8", windowsHide: true },
    ),
  );
  const video = streams.find((s) => s.codec_name === "h264")!;
  const audio = streams.find((s) => s.codec_name === "aac")!;
  for (const track of [video, audio]) {
    expect(track).toBeDefined();
    expect(Math.abs(Number(track.duration) - 6)).toBeLessThan(0.1);
  }
  expect(video.avg_frame_rate).toBe("60/1");
  expect(Number(video.nb_frames)).toBe(360);

  // Compare the decoded marker at three points to the source [2, 8).
  const clock = "fps=30,crop=640:120:0:80,scale=320:60";
  const reference = pixels(source, clock);
  const actual = pixels(file, clock);
  const size = 320 * 60;
  for (const frame of [6, 96, 171]) {
    const start = frame * size;
    const sample = actual.subarray(start, start + size);
    expect(sample.length).toBe(size);
    // A global average would hide a missing marker behind the black background.
    expect(sample.filter((p) => p > 160).length).toBeGreaterThan(500);
    const changed = sample.filter((p, i) => Math.abs(p - reference[start + 60 * size + i]) > 96);
    expect(changed.length, `timecode at frame ${frame}`).toBeLessThan(40);
  }

  const flashes = pixels(file, "fps=30,crop=64:64:0:0,scale=1:1");
  const samples = ffmpeg("-i", file, "-ac", "1", "-ar", "8000", "-f", "s16le", "-");
  for (let second = 0; second < 6; second++) {
    const flash = flashes.subarray(second * 30, (second + 1) * 30).findIndex((p) => p > 160);
    expect(flash).toBeGreaterThanOrEqual(14);
    expect(flash).toBeLessThanOrEqual(16);
    let tone = 0;
    while (tone < 8000 && Math.abs(samples.readInt16LE((second * 8000 + tone) * 2)) < 2000) tone++;
    const skew = Number(audio.start_time) + tone / 8000 - Number(video.start_time) - flash / 30;
    expect(Math.abs(skew), `A/V skew at ${second + 0.5}s`).toBeLessThan(0.08);
  }
}
