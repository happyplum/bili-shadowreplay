use serde::{Deserialize, Serialize};

/// In and out points on the composed project (not source-material time).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct ProjectExportRange {
    pub start: f64,
    pub end: f64,
}

impl ProjectExportRange {
    pub fn validate(self, duration: f64) -> Result<(), String> {
        if !duration.is_finite() || duration <= 0.0 {
            return Err("切片时长无效".into());
        }
        if !self.start.is_finite()
            || !self.end.is_finite()
            || self.start < 0.0
            || self.end <= self.start
        {
            return Err("导出区间的出点必须晚于入点，且入点不能小于零".into());
        }
        if self.end > duration {
            return Err("导出区间超出切片时长".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
