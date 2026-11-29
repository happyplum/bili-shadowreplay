use serde::{Deserialize, Serialize};

use super::{full_volume, new_id, Timeline, TimelineClip};

/// In and out positions in one material, in seconds.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct MaterialClipRange {
    start: f64,
    end: f64,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum MaterialClipRangeError {
    #[error("素材时长未知，无法按区间生成切片")]
    UnknownDuration,
    #[error("出点必须晚于入点，且入点不能小于零")]
    InvalidPoints,
    #[error("出点不能超出素材时长")]
    PastEnd,
}

impl MaterialClipRange {
    pub(crate) fn timeline(
        self,
        material_id: i64,
        duration: f64,
    ) -> Result<Timeline, MaterialClipRangeError> {
        if !duration.is_finite() || duration <= 0.0 {
            return Err(MaterialClipRangeError::UnknownDuration);
        }
        let Self { start, end } = self;
        if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
            return Err(MaterialClipRangeError::InvalidPoints);
        }
        if end > duration {
            return Err(MaterialClipRangeError::PastEnd);
        }
        Ok(Timeline {
            clips: vec![TimelineClip {
                id: new_id(),
                material_id,
                start,
                end,
                volume: full_volume(),
            }],
            ..Timeline::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::RenderSettings;

    #[test]
    fn material_range_is_one_trimmed_clip_with_existing_render_defaults() {
        let range = MaterialClipRange {
            start: 1.125,
            end: 7.0,
        };
        let timeline = range.timeline(42, 7.0).unwrap();
        let saved = Timeline::parse(&timeline.to_json()).unwrap();
        let [clip] = saved.clips.as_slice() else {
            panic!("expected one clip, got {:?}", saved.clips);
        };
        assert_eq!((clip.material_id, clip.start, clip.end), (42, 1.125, 7.0));
        assert_eq!(saved.duration(), 5.875);
        assert_eq!(saved.render_settings, RenderSettings::default());
    }

    #[test]
    fn material_range_rejects_empty_reversed_nonfinite_and_out_of_bounds_cuts() {
        use MaterialClipRangeError::{InvalidPoints, PastEnd, UnknownDuration};

        for (start, end, duration, error) in [
            (2.0, 2.0, 7.0, InvalidPoints),
            (3.0, 2.0, 7.0, InvalidPoints),
            (-0.125, 2.0, 7.0, InvalidPoints),
            (f64::NAN, 2.0, 7.0, InvalidPoints),
            (0.0, f64::INFINITY, 7.0, InvalidPoints),
            (1.0, 7.125, 7.0, PastEnd),
            (0.0, 2.0, 0.0, UnknownDuration),
        ] {
            assert_eq!(
                MaterialClipRange { start, end }
                    .timeline(42, duration)
                    .unwrap_err(),
                error
            );
        }
    }
}
