import { get_preview_audio_url } from "./invoker";
import { PreviewAudio, SAMPLE_RATE, type Voice } from "./preview-audio";
import { ProjectPlayer, type PlayerSegment } from "./project-player";
import type { PlacedClip } from "./project-timeline";

type Sources = ReadonlyMap<number, { file: string; url: string; duration: number }>;

/** The editor and the posting preview use the same source times and audio clock. */
export function playbackTracks(placed: PlacedClip[], materials: Sources) {
  const voices: Voice[] = [];
  const segments: PlayerSegment[] = [];
  for (const { clip, offset, duration } of placed) {
    const source = materials.get(clip.material_id);
    if (!source) continue;
    segments.push({
      clipId: clip.id, materialId: clip.material_id, url: source.url,
      start: clip.start, end: clip.end, offset, sourceDuration: source.duration,
    });
    voices.push({
      id: clip.id, file: source.file, start: offset, end: offset + duration,
      from: clip.start, volume: clip.volume ?? 1,
    });
  }
  return { voices, segments };
}

export function createPreviewAudio() {
  return new PreviewAudio(() => new AudioContext({ sampleRate: SAMPLE_RATE }), async (file, chunk) => {
    const response = await fetch(await get_preview_audio_url(file, chunk));
    if (response.status === 404) return null;
    if (!response.ok) throw new Error(`${response.status} ${await response.text()}`);
    return response.arrayBuffer();
  });
}

/** Present the whole cut as one seekable source for MaterialPlaybackControls.
 * The two video elements stay muted. Volume belongs to the shared audio clock. */
export class ProjectPreviewPlayer extends ProjectPlayer {
  private level = 1;
  private silent = false;

  constructor(first: HTMLVideoElement, second: HTMLVideoElement, private readonly audio: PreviewAudio) {
    super(first, second, audio);
  }

  get currentTime() { return super.currentTime; }
  set currentTime(seconds: number) { this.seek(seconds); }
  get ended() { return this.duration > 0 && this.currentTime >= this.duration; }
  get error() { return this.activeElement.error; }

  get volume() { return this.level; }
  set volume(value: number) {
    this.level = this.audio.volume = value;
    this.dispatchEvent(new Event("volumechange"));
  }

  get muted() { return this.silent; }
  set muted(value: boolean) {
    this.silent = this.audio.muted = value;
    this.dispatchEvent(new Event("volumechange"));
  }

  dispose() {
    super.dispose();
    this.audio.dispose();
  }
}
