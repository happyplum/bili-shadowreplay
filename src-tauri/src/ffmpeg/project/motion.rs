//! Select and stage motion pictures without changing the project clock or PCM.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use crate::{handlers::utils::output_disk_info, project::FrameInterpolationEngine};

use crate::ffmpeg::project_plan::Part;

use super::{
    amf,
    filter::part_input,
    hwaccel, interpolation,
    motion_io::{render_raw, RawFormat, RawSpec},
    rife,
    segment::seeked_input,
    ProjectRender, RenderClip, SegmentLimits,
};

const VERSION: &str = "accelerated-motion60-v1";
const FPS: u64 = 60;
// A little same-clip context at internal boundaries; editorial cuts are
// always trimmed before the motion engine can see the source.
const CONTEXT: u64 = 8;
const MIB: u64 = 1024 * 1024;
const BT709: &str =
    "setparams=range=limited:color_primaries=bt709:color_trc=bt709:colorspace=bt709";
static GPU_SESSION: OnceLock<uuid::Uuid> = OnceLock::new();

#[derive(Default)]
pub(super) struct Motion {
    rates: HashMap<PathBuf, u32>,
    backend: Option<Backend>,
}

enum Backend {
    Amd,
    Rife(rife::Runtime),
}

fn rate_for(engine: FrameInterpolationEngine, rate: f64) -> Option<u32> {
    let rates: &[u32] = match engine {
        FrameInterpolationEngine::Cpu => &[],
        FrameInterpolationEngine::AmdFrc => &[30],
        FrameInterpolationEngine::RifeVulkan => &[15, 20, 24, 25, 30],
    };
    rates.iter().copied().find(|&fps| rate == f64::from(fps))
}

impl Motion {
    pub(super) async fn for_project(
        job: &ProjectRender<'_>,
        canvas: (u32, u32),
    ) -> Result<Self, String> {
        if !job.render_settings.accelerated_interpolation() {
            return Ok(Self::default());
        }
        let engine = job.render_settings.frame_interpolation_engine;
        let mut rates = HashMap::new();
        let mut checked = HashSet::new();
        for clip in &job.clips {
            if !interpolation::eligible(clip)
                || clip.duration * clip.fps < 1.0 - super::EPSILON
                || (clip.file_duration > 0.0 && clip.start >= clip.file_duration)
            {
                continue;
            }
            let Some(rate) = rate_for(engine, clip.fps) else {
                log::info!("补帧：源帧率 {} 不适用 {engine:?}，使用 CPU", clip.fps);
                continue;
            };
            if checked.insert(&clip.path)
                && ffmpeg_utils::video_supports_motion_grid(&clip.path, rate).await?
            {
                rates.insert(clip.path.clone(), rate);
            } else if !rates.contains_key(&clip.path) {
                log::info!("补帧：源色彩或帧率不适用 {engine:?}，使用 CPU");
            }
        }
        if rates.is_empty() {
            return Ok(Self::default());
        }
        if canvas.0.min(canvas.1) < 32
            || canvas.0.max(canvas.1) > 4096
            || u64::from(canvas.0) * u64::from(canvas.1) > 4096 * 2160
        {
            return Err("GPU 补帧需要每边 32–4096 像素、总像素数不超过 4096×2160 的画布".into());
        }
        let backend = match engine {
            FrameInterpolationEngine::Cpu => return Ok(Self::default()),
            FrameInterpolationEngine::AmdFrc => {
                if !cfg!(windows) {
                    return Err("AMD AMF FRC 补帧目前仅支持 Windows".into());
                }
                Backend::Amd
            }
            FrameInterpolationEngine::RifeVulkan => Backend::Rife(rife::Runtime::discover().await?),
        };
        Ok(Self {
            rates,
            backend: Some(backend),
        })
    }

    pub(super) fn rate(&self, clip: &RenderClip, part: &Part) -> Option<u32> {
        interpolation::window(true, clip, part)?;
        self.rates.get(&clip.path).copied()
    }

    pub(super) fn cache_key(&self) -> Option<String> {
        // GPU driver/device selection is local to a run. Do not reuse these
        // pictures after an application restart (including a driver update).
        let route = match self.backend.as_ref()? {
            Backend::Amd => "amf-dx11-future1",
            Backend::Rife(runtime) => runtime.cache_identity(),
        };
        Some(format!(
            "{VERSION} {} {} {route}",
            ffmpeg_utils::linked_ffmpeg_version(),
            GPU_SESSION.get_or_init(uuid::Uuid::new_v4)
        ))
    }

    fn spec(&self, canvas: (u32, u32), fps: u32) -> Option<RawSpec> {
        Some(RawSpec {
            width: canvas.0,
            height: canvas.1,
            fps,
            format: match self.backend.as_ref()? {
                Backend::Amd => RawFormat::Yuv420p,
                Backend::Rife(_) => RawFormat::Rgb24,
            },
        })
    }

    pub(super) fn limits(&self, canvas: (u32, u32), mut limits: SegmentLimits) -> SegmentLimits {
        if let Some(spec) = self.spec(canvas, 30) {
            // At most one motion part per segment. Budget input, result and
            // AMF driver output together; RIFE separately caps its PNG batch.
            let frames_per_second = match spec.format {
                RawFormat::Yuv420p => 30 + 60 + 60,
                RawFormat::Rgb24 => 30 + 60,
            };
            limits.seconds = limits
                .seconds
                .min((1536 * MIB) as f64 / (spec.frame_bytes() as f64 * frames_per_second as f64));
        }
        limits
    }

    pub(super) async fn stage(
        &self,
        directory: &Path,
        clip: &RenderClip,
        part: &Part,
        canvas: (u32, u32),
    ) -> Result<Staged, String> {
        let rate = self.rate(clip, part).ok_or("没有可用的 GPU 补帧帧率")?;
        let spec = self.spec(canvas, rate).ok_or("没有可用的 GPU 补帧引擎")?;
        let grid = Grid::new(clip, part, rate);
        let frames = grid.frames;
        let estimate = match spec.format {
            RawFormat::Yuv420p => (frames * 5 + 6) * spec.frame_bytes() as u64,
            RawFormat::Rgb24 => {
                (frames + grid.output_count()) * spec.frame_bytes() as u64 + 1024 * MIB
            }
        };
        if let Some(disk) = output_disk_info(directory).await? {
            if !disk.can_fit_write(estimate) {
                return Err(format!(
                    "GPU 补帧临时空间不足：请在缓存所在磁盘留出至少 {} MiB",
                    (estimate + 1024 * MIB).div_ceil(MIB)
                ));
            }
        }
        let scratch = Arc::new(
            tempfile::Builder::new()
                .prefix(".motion-")
                .tempdir_in(directory)
                .map_err(|error| format!("无法建立补帧工作目录：{error}"))?,
        );
        let source = scratch.path().join("source.raw");
        let output = scratch.path().join("result.raw");
        let (seek, _) = part_input(clip, grid.from as f64 / f64::from(rate));
        let (start, end) = grid.bounds(clip, seek);
        let input = seeked_input(&clip.path, Some(seek), end + 2.0 / f64::from(rate))?;
        let (width, height) = canvas;
        let scale = hwaccel::scale_pad_filter(width, height, false);
        let rgb = match spec.format {
            RawFormat::Yuv420p => "",
            RawFormat::Rgb24 => {
                ",scale=in_color_matrix=bt709:in_range=tv:out_range=pc,format=rgb24"
            }
        };
        let filter = format!(
            "settb=AVTB,trim=start={start:.6}:end={end:.6},setpts=PTS-STARTPTS,\
             fps={rate}:start_time=0,tpad=stop_mode=clone:stop={frames},trim=end_frame={frames},\
             {scale},scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,{BT709}{rgb}"
        );
        let actual = render_raw(input, &filter, &source, None, &scratch)
            .await
            .map_err(|error| format!("读取 GPU 补帧源画面失败：{error}"))?;
        if frames != actual {
            return Err(format!(
                "GPU 补帧源画面应有 {frames} 帧，实际为 {actual} 帧"
            ));
        }
        match self.backend.as_ref().ok_or("没有可用的 GPU 补帧引擎")? {
            Backend::Amd => {
                log::info!("AMD AMF FRC: {width}x{height}, {frames} source frames");
                amf::interpolate(&source, &output, spec, frames, &scratch).await?;
            }
            Backend::Rife(runtime) => {
                log::info!("RIFE Vulkan: {width}x{height}, {frames} source frames at {rate} fps");
                runtime
                    .interpolate(&source, &output, spec, frames, &scratch)
                    .await?;
            }
        }
        let _ = tokio::fs::remove_file(&source).await;
        let spec = RawSpec {
            fps: FPS as u32,
            ..spec
        };
        Ok(Staged {
            input: spec.input(&output),
            scratch,
            skip: grid.skip,
            format: spec.format,
        })
    }
}

pub(super) struct Staged {
    pub(super) input: ffmpeg_utils::MediaInput,
    pub(super) scratch: Arc<tempfile::TempDir>,
    skip: u64,
    format: RawFormat,
}

impl Staged {
    pub(super) fn filter(&self, input: usize, index: usize, frames: u64) -> String {
        let colour = match self.format {
            RawFormat::Yuv420p => "",
            RawFormat::Rgb24 => {
                "scale=in_range=pc:out_range=tv:out_color_matrix=bt709,format=yuv420p,"
            }
        };
        format!(
            "[{input}:v]trim=start_frame={}:end_frame={},setpts=PTS-STARTPTS,setsar=1,\
             {colour}{BT709}[pv{index}];\n",
            self.skip,
            self.skip + frames,
        )
    }
}

#[derive(Debug)]
struct Grid {
    from: u64,
    until: u64,
    frames: u64,
    skip: u64,
    rate: u64,
}

impl Grid {
    fn new(clip: &RenderClip, part: &Part, rate: u32) -> Self {
        let rate = u64::from(rate);
        let quantum = match rate {
            24 => 2,
            25 => 5,
            _ => 1,
        };
        let first = (part.video_skip * FPS as f64).round() as u64;
        let next = ((first + part.frames) * rate).div_ceil(FPS);
        let from = (first * rate / FPS).saturating_sub(CONTEXT) / quantum * quantum;
        let visible = (clip.duration * rate as f64 - super::EPSILON).ceil() as u64;
        let until = (next + CONTEXT).min(visible);
        // Sequence mode needs an integer output count. Synthetic tail slots
        // clone the last visible frame, never the next shot's hidden pixels.
        let frames = until
            .max(next)
            .saturating_sub(from)
            .max(1)
            .next_multiple_of(quantum);
        Self {
            from,
            until,
            frames,
            skip: first - from * FPS / rate,
            rate,
        }
    }

    fn output_count(&self) -> u64 {
        self.frames * FPS / self.rate
    }

    fn bounds(&self, clip: &RenderClip, seek: f64) -> (f64, f64) {
        let visible = clip.start - seek;
        let period = 1.0 / self.rate as f64;
        // Cover seek/time-base rescaling at an internal boundary, but never
        // relax the trim at the actual editor in or out point.
        let start = (visible + self.from as f64 * period - 2e-6).max(visible);
        let end = (visible + self.until as f64 * period).min(visible + clip.duration);
        (start.max(0.0), end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(duration: f64) -> RenderClip {
        RenderClip {
            id: "shot".into(),
            path: "shot.mp4".into(),
            start: 0.2,
            duration,
            has_audio: true,
            fps: 30.0,
            file_duration: 8.0,
            volume: 1.0,
        }
    }

    fn part(first: u64, frames: u64) -> Part {
        let skip = first as f64 / 60.0;
        Part {
            clip: 0,
            skip,
            video_skip: skip,
            frames,
            samples: frames * 800,
        }
    }

    #[test]
    fn an_odd_internal_split_keeps_its_source_neighbours_and_phase() {
        let clip = clip(5.0);
        let part = part(101, 11);
        let grid = Grid::new(&clip, &part, 30);
        assert_eq!(
            (grid.from, grid.until, grid.frames, grid.skip),
            (42, 64, 22, 17)
        );
        assert_eq!(grid.from * 2 + grid.skip, 101);
        assert!(grid.skip + part.frames < grid.output_count());
    }

    #[test]
    fn fractional_ratio_pads_its_clipped_tail_without_reading_the_next_shot() {
        let mut clip = clip(2.021);
        clip.fps = 24.0;
        let part = part(97, 25);
        let grid = Grid::new(&clip, &part, 24);
        assert_eq!((grid.from, grid.until, grid.frames), (30, 49, 20));
        assert_eq!(grid.from * 5 / 2 + grid.skip, 97);
        assert!(grid.skip + part.frames <= grid.output_count());
        let seek = 0.8;
        let (_, end) = grid.bounds(&clip, seek);
        assert_eq!(end, (clip.start - seek) + clip.duration);
    }
}
