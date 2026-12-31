import type { PlayerSegment } from "./project-player";

/** Expose the selected interval on a zero-based clock for the playback controls. */
export function clipPreview(video: HTMLVideoElement, { url, start, end }: PlayerSegment, gain: number) {
  const duration = end - start;
  let finished = false;
  let timer: ReturnType<typeof setTimeout>;

  // Native volume cannot exceed 1. Only boosted clips need a gain node.
  let audio: AudioContext | undefined;
  if (gain > 1) {
    video.crossOrigin = "anonymous";
    audio = new AudioContext();
    const boost = audio.createGain();
    boost.gain.value = gain;
    audio.createMediaElementSource(video).connect(boost).connect(audio.destination);
  }
  const scale = Math.min(1, gain);
  video.volume = scale;

  function finish() {
    finished = true;
    video.pause();
    // The out point belongs to the next frame. Hold a picture inside the cut.
    video.currentTime = Math.max(start, end - 0.001);
  }

  // timeupdate alone can be hundreds of milliseconds apart. Recheck the
  // media clock after stalls, seeks and rate changes instead of counting wall time.
  function checkEnd() {
    clearTimeout(timer);
    if (finished || video.seeking) return;
    const remaining = end - video.currentTime;
    if (remaining <= 0) finish();
    else if (!video.paused && video.playbackRate > 0) {
      timer = setTimeout(checkEnd, Math.max(5, remaining * 1000 / video.playbackRate));
    }
  }

  const events = ["playing", "pause", "timeupdate", "seeking", "seeked", "ratechange"];
  for (const event of events) video.addEventListener(event, checkEnd);
  video.src = url;
  video.currentTime = start;

  return {
    addEventListener: video.addEventListener.bind(video),
    removeEventListener: video.removeEventListener.bind(video),
    dispatchEvent: video.dispatchEvent.bind(video),
    duration,
    get currentTime() {
      return finished ? duration : Math.max(0, Math.min(duration, video.currentTime - start));
    },
    set currentTime(seconds: number) {
      if (seconds >= duration) {
        finish();
        return;
      }
      finished = false;
      video.currentTime = start + Math.max(0, seconds);
    },
    get paused() { return video.paused; },
    get ended() { return finished || video.ended; },
    get error() { return video.error; },
    get muted() { return video.muted; },
    set muted(value: boolean) { video.muted = value; },
    get volume() { return scale ? video.volume / scale : 0; },
    set volume(value: number) { video.volume = scale * value; },
    get playbackRate() { return video.playbackRate; },
    set playbackRate(value: number) { video.playbackRate = value; },
    play() {
      if (this.ended || video.currentTime < start) this.currentTime = 0;
      void audio?.resume();
      return video.play();
    },
    pause() { video.pause(); },
    dispose() {
      clearTimeout(timer);
      for (const event of events) video.removeEventListener(event, checkEnd);
      void audio?.close();
    },
  };
}
