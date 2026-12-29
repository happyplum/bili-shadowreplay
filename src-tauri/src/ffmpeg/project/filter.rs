use crate::project::MAX_VOLUME;

use super::super::{
    hwaccel,
    project_plan::{Segment, SAMPLE_RATE},
};
use super::{interpolation, motion, RenderClip, LAST_FRAME_MARGIN, PREROLL};

/// Where the input of a part of `clip` starting `skip` seconds into it is
/// seeked to in its file, and how long before the part that is. Near the end
/// of the file that is read from its last frames, to hold the last one.
pub(super) fn part_input(clip: &RenderClip, skip: f64) -> (f64, f64) {
    let start = clip.start + skip;
    let from = if clip.file_duration > 0.0 {
        start.min(clip.file_duration - LAST_FRAME_MARGIN)
    } else {
        start
    };
    let seek = (from - PREROLL).max(0.0);
    (seek, start - seek)
}

/// Join the parts of `segment` into `[joined]` (video) and `[outa]` (audio).
///
/// Each part is padded and cut to its length in the plan, so a file a little
/// shorter than its clip cannot shift later clips. Each part keeps the
/// source frame grid of its clip. Pictures and sound are joined separately
/// because a single concat would stretch every part to its longer stream.
#[cfg(test)]
pub(super) fn concat_filter(clips: &[RenderClip], segment: &Segment, fps: f64) -> String {
    concat_filter_for_canvas(clips, segment, fps, (1920, 1080), (false, None), false)
}

pub(super) fn concat_filter_for_canvas(
    clips: &[RenderClip],
    segment: &Segment,
    fps: f64,
    (width, height): (u32, u32),
    (interpolate, staged): (bool, Option<&(usize, motion::Staged)>),
    bounded: bool,
) -> String {
    let mut filter = String::new();
    let mut pictures = String::new();
    let mut sounds = String::new();
    let mut picture_count = 0;
    let mut sound_count = 0;
    for (index, part) in segment.parts.iter().enumerate() {
        let clip = &clips[part.clip];
        let (_, preroll) = part_input(clip, part.skip);
        let (frames, samples) = (part.frames, part.samples);
        if !bounded || frames > 0 {
            pictures.push_str(&format!("[pv{index}]"));
            picture_count += 1;
        }
        if let Some((_, staged)) = staged.filter(|(at, _)| *at == index) {
            filter.push_str(&staged.filter(segment.parts.len(), index, frames));
        } else if !bounded || frames > 0 {
            // Moved `lead` later, the in point is frame `first` of the grid.
            // Keep the earlier pictures so EOF doesn't lose its last frame.
            let video_preroll = preroll + (part.video_skip - part.skip);
            let first = (video_preroll * fps).ceil() as u64;
            let lead = first as f64 / fps - video_preroll;
            let padding = (first + frames) as f64 / fps;
            let mut cadence = format!("setpts=PTS+{lead:.6}/TB,");
            if let Some(window) = interpolation::window(interpolate, clip, part) {
                // No hidden future material. Clone before the lower trim to
                // retain the last picture, plus four periods for MCI lookahead.
                cadence = format!(
                    "trim=end={:.6},tpad=stop_mode=clone:stop_duration={:.6},\
                     trim=start={:.6},settb=AVTB,{cadence}minterpolate=fps={fps}:mi_mode=mci:scd=fdiff,",
                    window.end, window.start + 4.0 / clip.fps, window.start,
                );
            }
            filter.push_str(&format!(
                "[{index}:v]{cadence}fps={fps}:start_time=0,\
                 tpad=stop_mode=clone:stop_duration={padding:.6},\
                 trim=start_frame={first}:end_frame={},setpts=PTS-STARTPTS,{},\
                 format=yuv420p[pv{index}];\n",
                first + frames,
                hwaccel::scale_pad_filter(width, height, false),
            ));
        }
        if bounded && samples == 0 {
            continue;
        }
        sounds.push_str(&format!("[pa{index}]"));
        sound_count += 1;
        if clip.has_audio && clip.volume > 0.0 {
            filter.push_str(&format!(
                "[{index}:a]aresample={SAMPLE_RATE}:async=1:first_pts=0,atrim=start_sample={},\
                 aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS,\
                 {}apad,atrim=end_sample={samples}[pa{index}];\n",
                (preroll * SAMPLE_RATE).round() as u64,
                volume_filter(clip.volume),
            ));
        } else {
            filter.push_str(&format!(
                "anullsrc=r={SAMPLE_RATE}:cl=stereo,atrim=end_sample={samples},\
                 aformat=sample_fmts=fltp:channel_layouts=stereo[pa{index}];\n"
            ));
        }
    }
    // Concat can time a one-frame part as lasting no time. Set the joined
    // frame clock explicitly instead of accumulating those timing errors.
    let first = segment.first_frame;
    filter.push_str(&format!(
        "{pictures}concat=n={picture_count}:v=1:a=0,setpts=(N+{first})/{fps}/TB[joined];\n\
         {sounds}concat=n={sound_count}:v=0:a=1[outa];\n"
    ));
    filter
}

/// A volume filter followed by a comma, or nothing at full volume.
pub(super) fn volume_filter(volume: f64) -> String {
    if volume == 1.0 {
        String::new()
    } else {
        format!("volume={:.3},", volume.clamp(0.0, MAX_VOLUME))
    }
}
