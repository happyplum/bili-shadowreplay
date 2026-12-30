export interface VideoItem {
  id: number;
  cover: string;
  /** Library key used by the video and audio preview endpoints. */
  file: string;
  /** Original recording selected by the user, absent for managed videos. */
  external_path?: string;
  length: number;
  size: number;
  status: number;
  bvid: string;
  title: string;
  note: string;
  desc: string;
  tags: string;
  area: number;
  created_at: string;
  /** Exact length in seconds; 0 for old rows that were never probed. */
  duration?: number;
}

/** A material is one video file; `VideoItem` keeps its historical name. */
export type MaterialItem = VideoItem;

export interface TimelineClip {
  id: string;
  material_id: number;
  /** In point within the material, in seconds. */
  start: number;
  /** Out point within the material, in seconds. */
  end: number;
  /** Of the material's own sound, 0 to 1.5; full when absent. */
  volume?: number;
}

export type RenderResolution = "original" | "4k" | "2k" | "1080p" | "portrait" | "square";
export type FrameInterpolationEngine = "amd_frc" | "rife_vulkan";

export interface RenderSettings {
  codec: "h264" | "hevc" | "av1";
  priority: "quality" | "speed";
  /** Target video bitrate in Kbps, independent of encoding priority. */
  bitrate_kbps: number;
  /** Presets use fixed canvases; original preserves source dimensions. */
  resolution: RenderResolution;
  /** Interpolate lower-frame-rate main clips to 60 fps for project output; absent is off. */
  frame_interpolation?: boolean;
  /** Project-only backend preference, kept while disabled. Absent selects CPU. */
  frame_interpolation_engine?: FrameInterpolationEngine;
}

export interface ProjectTimeline {
  version: number;
  /** The main track: clips play back to back. */
  clips: TimelineClip[];
  render_settings: RenderSettings;
}

/** A project (切片) as listed by the backend. */
export interface ProjectItem {
  id: number;
  title: string;
  note: string;
  /** Relative to the output directory; empty to use the first material's thumbnail. */
  cover: string;
  /** `ProjectTimeline` JSON. */
  timeline: string;
  /** Upload `Profile` JSON carried over from before uploads existed. */
  profile: string;
  status: number;
  bvid: string;
  created_at: string;
  updated_at: string;
  duration: number;
  clip_count: number;
  needs_render: boolean;
  /** Cover to show, relative to the output directory. */
  display_cover: string;
  unavailable_reason?: string | null;
}

export interface ExportStarted {
  task: { id: string };
  /** The file being written. */
  path: string;
}

export type UploadSource = "material" | "project" | "file";
export type UploadStatus = "draft" | "exporting" | "posting" | "submitting" | "unconfirmed" | "posted" | "failed";

/** A file the static server serves under `base`. */
export interface StaticFile {
  base: "output";
  path: string;
}

/** An upload (投稿) as listed by the backend. */
export interface UploadItem {
  id: number;
  source: UploadSource;
  /** Material or project id; 0 for files. */
  source_id: number;
  /** Absolute path of a `file` source. */
  file: string;
  /** Bilibili account that posts it. */
  uid: string;
  /** Relative to output; empty to use the source's cover. */
  cover: string;
  /** 4:3 homepage cover, relative to output; empty to let Bilibili crop `cover`. */
  cover43: string;
  /** Relative path to the editable source, absent on legacy drafts. */
  cover_project?: string;
  /** Profile JSON; may be partial for uploads from before this page. */
  profile: string;
  status: UploadStatus;
  /** Why the last attempt failed. */
  message: string;
  bvid: string;
  created_at: string;
  updated_at: string;
  /** Name of the source; empty when it no longer exists. */
  source_title: string;
  source_state: "material" | "render" | "file" | "missing" | "unsupported";
  unavailable_reason?: string | null;
  render_settings: RenderSettings;
  /** Relative to output. */
  display_cover: string;
  /** Video to pick cover frames from, when it can be served. */
  video: StaticFile | null;
}

export interface MaterialPeaks {
  rate: number;
  peaks: number[];
}

export interface UploadArchive {
  aid: number;
  bvid: string;
  title: string;
}

export interface NamedId {
  id: number;
  title: string;
}

export type UploadTarget =
  | { kind: "append"; archive?: UploadArchive }
  | { kind: "season"; season?: NamedId; section?: NamedId };

// Fields required by the Bilibili submission API.
interface SubmissionVideo {
  title: string;
  filename: string;
  desc: string;
  cid: number;
}

export interface Profile {
  target?: UploadTarget;
  videos: SubmissionVideo[];
  cover: string;
  cover43: string | null;
  title: string;
  copyright: 1 | 2;
  tid: number;
  tag: string;
  desc_format_id: number;
  desc: string;
  recreate: number;
  dynamic: string;
  interactive: 0 | 1;
  act_reserve_create: 0 | 1;
  no_disturbance: 0 | 1;
  no_reprint: 0 | 1;
  subtitle: { open: 0 | 1; lan: string };
  dolby: 0 | 1;
  lossless_music: 0 | 1;
  up_selection_reply: boolean;
  up_close_reply: boolean;
  up_close_danmu: boolean;
  web_os: 0 | 1;
}

export function default_profile(): Profile {
  return {
    videos: [],
    cover: "",
    cover43: null,
    title: "",
    copyright: 1,
    tid: 27,
    tag: "",
    desc_format_id: 9999,
    desc: "",
    recreate: -1,
    dynamic: "",
    interactive: 0,
    act_reserve_create: 0,
    no_disturbance: 0,
    no_reprint: 0,
    subtitle: {
      open: 0,
      lan: "",
    },
    dolby: 0,
    lossless_music: 0,
    up_selection_reply: false,
    up_close_danmu: false,
    up_close_reply: false,
    web_os: 0,
  };
}

export interface Config {
  output: string;
  clip_notify: boolean;
  post_notify: boolean;
  mcp_enabled: boolean;
  mcp_port: number;
  llm: LlmConfig;
}

export interface McpServerStatus {
  enabled: boolean;
  running: boolean;
  port: number;
  url: string;
  error: string | null;
}

export type LlmProvider = "glm" | "kimi" | "deepseek" | "openrouter" | "openai" | "ollama" | "custom";

export interface LlmConfig {
  provider: LlmProvider;
  endpoint: string;
  api_key_configured: boolean;
  model: string;
}

export interface VideoType {
  id: number;
  parent: number;
  parent_name: string;
  name: string;
  description: string;
  desc: string;
  intro_original: string;
  intro_copy: string;
  notice: string;
  copy_right: number;
  show: boolean;
  rank: number;
  children: Children[];
  max_video_count: number;
  request_id: string;
}

export interface Children {
  id: number;
  parent: number;
  parent_name: string;
  name: string;
  description: string;
  desc: string;
  intro_original: string;
  intro_copy: string;
  notice: string;
  copy_right: number;
  show: boolean;
  rank: number;
  max_video_count: number;
  request_id: string;
}

export interface StageProgress {
  stage: string;
  processed: number;
  total?: number;
  /** Processing speed relative to realtime. */
  speed?: number;
}

export interface ProgressUpdate {
  id: string;
  /** Plain-text form, always present. */
  content: string;
  /** Present when the stage reports measurable progress. */
  progress?: StageProgress;
}

export interface ProgressFinished {
  id: string;
  success: boolean;
  message: string;
}

export function generateEventId() {
  return Math.random().toString(36).substring(2, 15);
}
