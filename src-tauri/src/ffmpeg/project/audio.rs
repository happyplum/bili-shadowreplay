use std::path::Path;

use crate::progress::progress_reporter::ProgressReporterTrait;

use super::super::{
    project_plan::Segment,
    runner::{run_native_media, ProgressMode, ProgressTotal},
};
use super::cache::{segment_sound_name, segment_video_name};

/// Join each segment's video without re-encoding and encode the full PCM
/// stream once so the original audio remains continuous across cuts.
pub(super) async fn join_segments<R: ProgressReporterTrait>(
    reporter: &R,
    directory: &Path,
    (segments, keys): (&[Segment], &[String]),
    fps: f64,
    output: &Path,
    resource: ffmpeg_utils::MediaResourceLease,
) -> Result<(), String> {
    // Durations in the microseconds the demuxer reads, from the frames'
    // times, so that they add up to them.
    let micros = |frame: u64| (frame as f64 / fps * 1e6).round() as u64;
    let mut videos = String::new();
    let mut sounds = String::new();
    for (segment, key) in segments.iter().zip(keys) {
        let duration = micros(segment.first_frame + segment.frames) - micros(segment.first_frame);
        videos.push_str(&format!(
            "file '{}'\nduration {}.{:06}\n",
            segment_video_name(key),
            duration / 1_000_000,
            duration % 1_000_000,
        ));
        sounds.push_str(&format!("file '{}'\n", segment_sound_name(key)));
    }
    for (name, list) in [("videos.txt", videos), ("sounds.txt", sounds)] {
        tokio::fs::write(directory.join(name), list)
            .await
            .map_err(|error| error.to_string())?;
    }
    let total = segments.iter().map(|segment| segment.frames).sum::<u64>() as f64 / fps;
    let mut inputs = Vec::new();
    for name in ["videos.txt", "sounds.txt"] {
        let mut input = ffmpeg_utils::MediaInput::file(directory.join(name));
        input.format = Some("concat".into());
        inputs.push(input);
    }
    let mut target = ffmpeg_utils::MediaOutput::file(output);
    target.faststart = true;
    let plan = ffmpeg_utils::MediaPlan {
        inputs,
        outputs: vec![target],
        routes: vec![
            ffmpeg_utils::StreamRoute {
                source: ffmpeg_utils::StreamSource::Input {
                    input: 0,
                    selector: ffmpeg_utils::StreamSelector::FirstVideo,
                },
                output: 0,
                required: true,
                mode: ffmpeg_utils::StreamMode::Copy,
            },
            ffmpeg_utils::StreamRoute {
                source: ffmpeg_utils::StreamSource::Input {
                    input: 1,
                    selector: ffmpeg_utils::StreamSelector::FirstAudio,
                },
                output: 0,
                required: true,
                mode: ffmpeg_utils::StreamMode::Audio(ffmpeg_utils::AudioEncodeOptions {
                    encoder: "aac".into(),
                    bit_rate: Some(192_000),
                    ..Default::default()
                }),
            },
        ],
        resources: vec![resource],
        ..Default::default()
    };
    log::info!("Join project segments: {plan:?}");
    run_native_media(
        plan,
        ProgressMode::stage("合并片段", ProgressTotal::Known(total)),
        "Join project segments",
        Some(reporter),
    )
    .await?;
    Ok(())
}
