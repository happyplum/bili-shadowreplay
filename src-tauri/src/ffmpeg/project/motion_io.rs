//! Video-only staging for the optional motion engines. Audio continues to
//! use the original input, timestamps and sample boundaries.

use std::{path::Path, sync::Arc};

use ffmpeg_utils::{
    FilterGraphPlan, FrameRatePolicy, GraphOutput, HardwareDevice, MediaInput, MediaKind,
    MediaOutput, MediaPlan, MediaResourceLease, StreamMode, StreamRoute, StreamSource,
    VideoEncodeOptions,
};
use tempfile::TempDir;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RawFormat {
    Yuv420p,
    Rgb24,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RawSpec {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fps: u32,
    pub(super) format: RawFormat,
}

impl RawSpec {
    pub(super) fn pixel_format(self) -> &'static str {
        match self.format {
            RawFormat::Yuv420p => "yuv420p",
            RawFormat::Rgb24 => "rgb24",
        }
    }

    pub(super) fn frame_bytes(self) -> usize {
        let pixels = self.width as usize * self.height as usize;
        match self.format {
            RawFormat::Yuv420p => pixels + pixels / 2,
            RawFormat::Rgb24 => pixels * 3,
        }
    }

    pub(super) fn input(self, path: &Path) -> MediaInput {
        let mut input = MediaInput::file(path);
        input.format = Some("rawvideo".into());
        input.options = [
            (
                "video_size".into(),
                format!("{}x{}", self.width, self.height),
            ),
            ("pixel_format".into(), self.pixel_format().into()),
            ("framerate".into(), self.fps.to_string()),
        ]
        .into();
        input
    }
}

pub(super) async fn render_raw(
    input: MediaInput,
    filter: &str,
    output: &Path,
    device: Option<&str>,
    scratch: &Arc<TempDir>,
) -> Result<u64, String> {
    let mut target = MediaOutput::file(output);
    target.format = Some("rawvideo".into());
    let spec = format!("[0:v]{filter}[outv]");
    let plan = MediaPlan {
        inputs: vec![input],
        outputs: vec![target],
        filter_graph: Some(FilterGraphPlan {
            inputs: crate::ffmpeg::runner::first_stream_graph_inputs(&spec, 1),
            spec,
            outputs: vec![GraphOutput {
                label: "outv".into(),
                kind: MediaKind::Video,
            }],
        }),
        routes: vec![StreamRoute {
            source: StreamSource::Filter {
                label: "outv".into(),
            },
            output: 0,
            required: true,
            mode: StreamMode::Video(VideoEncodeOptions {
                encoder: "rawvideo".into(),
                frame_rate: FrameRatePolicy::Passthrough,
                threads: Some(1),
                hardware_device: device.map(|kind| HardwareDevice {
                    kind: kind.into(),
                    device: None,
                }),
                ..Default::default()
            }),
        }],
        resources: vec![MediaResourceLease::new(scratch.clone())],
        ..Default::default()
    };
    ffmpeg_utils::execute_media_plan(plan, None)
        .await
        .map(|result| result.video_frames)
        .map_err(|error| error.to_string())
}

/// Refuse to generate an in-between picture when a large share of the
/// downsampled frame changed abruptly. Explicit editor cuts are kept
/// separate regardless of this heuristic for cuts within a source file.
pub(super) fn scene_change(left: &[u8], right: &[u8], spec: RawSpec) -> bool {
    let sample = |frame: &[u8], index: usize| match spec.format {
        RawFormat::Yuv420p => i32::from(frame[index]),
        RawFormat::Rgb24 => {
            let rgb = &frame[index * 3..][..3];
            let [r, g, b] = [rgb[0], rgb[1], rgb[2]].map(i32::from);
            (54 * r + 183 * g + 19 * b) / 256
        }
    };
    let mut delta = 0;
    let mut large = 0;
    for y in 0..18 {
        for x in 0..32 {
            let row = ((2 * y + 1) * spec.height / 36) as usize;
            let column = ((2 * x + 1) * spec.width / 64) as usize;
            let index = row * spec.width as usize + column;
            let diff = (sample(left, index) - sample(right, index)).abs();
            delta += diff;
            large += i32::from(diff >= 40);
        }
    }
    delta > 32 * 18 * 48 && large > (32 * 18 * 3 / 5)
}
