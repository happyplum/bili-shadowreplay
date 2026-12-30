use serde::{Deserialize, Serialize};

use super::{new_id, Timeline, TimelineClip};

/// In and out points on the composed project (not source-material time).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct ProjectExportRange {
    pub start: f64,
    pub end: f64,
}

impl ProjectExportRange {
    /// Translate the editor's marks back to each material's own clock.
    /// Adjacent clips meet at a half-open boundary, so an exact out point
    /// does not add an empty clip from the next material.
    pub(crate) fn timeline(self, source: &Timeline) -> Result<Timeline, String> {
        self.validate(source.duration())?;
        let clips = source
            .placements()
            .filter_map(|placed| {
                let clip = placed.clip;
                let start = self.start.max(placed.offset);
                let end = self.end.min(placed.offset + clip.duration());
                (start < end).then(|| TimelineClip {
                    id: new_id(),
                    material_id: clip.material_id,
                    start: clip.start + (start - placed.offset),
                    end: (clip.start + (end - placed.offset)).min(clip.end),
                    volume: clip.volume,
                })
            })
            .collect();
        Ok(Timeline {
            clips,
            render_settings: source.render_settings.clone(),
            ..Timeline::default()
        })
    }

    pub fn validate(self, duration: f64) -> Result<(), String> {
        if !duration.is_finite() || duration <= 0.0 {
            return Err("切片时长无效".into());
        }
        if !self.start.is_finite()
            || !self.end.is_finite()
            || self.start < 0.0
            || self.end <= self.start
        {
            return Err("出点必须晚于入点，且入点不能小于零".into());
        }
        if self.end > duration {
            return Err("所选区间超出切片时长".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_range_keeps_only_selected_source_times_and_edits() {
        let mut original = Timeline::from_materials(&[(11, 14.), (12, 9.), (13, 8.)]);
        original.clips[0].start = 10.;
        original.clips[1].start = 3.;
        original.clips[1].volume = 0.5;
        original.render_settings.frame_interpolation = true;

        let cut = ProjectExportRange { start: 2., end: 7. }
            .timeline(&original)
            .unwrap();
        assert_eq!(cut.material_ids(), [11, 12]);
        assert_eq!(cut.duration(), 5.);
        assert_eq!((cut.clips[0].start, cut.clips[0].end), (12., 14.));
        assert_eq!((cut.clips[1].start, cut.clips[1].end), (3., 6.));
        assert_eq!(cut.clips[1].volume, 0.5);
        assert_eq!(cut.render_settings, original.render_settings);

        let exact = ProjectExportRange {
            start: 4.,
            end: 10.,
        }
        .timeline(&original)
        .unwrap();
        assert_eq!(exact.material_ids(), [12]);
        assert_eq!(exact.duration(), 6.);
    }

    #[test]
    fn project_range_checks_seconds_before_frame_rounding() {
        for (start, end, duration) in [
            (0.0, 0.0, 3.0),
            (2.0, 1.0, 3.0),
            (-0.01, 1.0, 3.0),
            (0.0, 3.000001, 3.0),
            (f64::NAN, 1.0, 3.0),
            (0.0, f64::INFINITY, 3.0),
            (0.0, 1.0, f64::NAN),
            (0.0, 1.0, f64::INFINITY),
            (0.0, 1.0, 0.0),
        ] {
            assert!(ProjectExportRange { start, end }
                .validate(duration)
                .is_err());
        }
        assert!(ProjectExportRange {
            start: 0.0,
            end: 3.0
        }
        .validate(3.0)
        .is_ok());
    }
}
