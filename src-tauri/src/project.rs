//! A project plays its clips back to back on a single track.
//! Clip in/out points are measured in the original material's seconds.

use std::collections::HashSet;

use serde::{de::IgnoredAny, Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod export_range;
mod material_range;
pub use export_range::ProjectExportRange;
pub use material_range::MaterialClipRange;

pub const TIMELINE_VERSION: u32 = 1;
pub(crate) const MAX_FPS: f64 = 60.0;
const EPSILON: f64 = 1e-6;
/// Maximum gain for the original sound of a video clip.
pub const MAX_VOLUME: f64 = 1.5;

/// First frame at or after a time on the editor's frame grid.
pub(crate) fn timeline_frame(seconds: f64, fps: f64) -> u64 {
    (seconds * fps - EPSILON).ceil().max(0.0) as u64
}

/// A frame index is only meaningful for this exact timeline and output rate.
pub(crate) fn timeline_revision(id: i64, saved: &str, fps: f64) -> String {
    let mut hash = Sha256::new();
    hash.update(id.to_le_bytes());
    hash.update(fps.to_le_bytes());
    hash.update(saved);
    format!("{:x}", hash.finalize())
}

fn timeline_version() -> u32 {
    TIMELINE_VERSION
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    #[default]
    Hevc,
    H264,
    Av1,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncodingPriority {
    #[default]
    Speed,
    Quality,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameInterpolationEngine {
    #[default]
    Cpu,
    AmdFrc,
    RifeVulkan,
}

impl FrameInterpolationEngine {
    fn is_cpu(&self) -> bool {
        *self == Self::Cpu
    }
}

/// Presets use fixed canvases; original preserves source dimensions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenderResolution {
    #[default]
    #[serde(rename = "original")]
    Original,
    #[serde(rename = "4k")]
    Uhd4k,
    #[serde(rename = "2k")]
    Qhd2k,
    #[serde(rename = "1080p")]
    FullHd1080p,
    #[serde(rename = "portrait")]
    Portrait,
    #[serde(rename = "square")]
    Square,
}

impl RenderResolution {
    pub fn dimensions(self, source_width: u32, source_height: u32) -> (u32, u32) {
        match self {
            Self::Original => {
                // YUV 4:2:0 encoders require even dimensions. Round up instead
                // of cropping the last row/column of an odd-sized source.
                let even = |value: u32| value.max(2).saturating_add(1) & !1;
                (even(source_width), even(source_height))
            }
            Self::Uhd4k => (3840, 2160),
            Self::Qhd2k => (2560, 1440),
            Self::FullHd1080p => (1920, 1080),
            Self::Portrait => (1080, 1920),
            Self::Square => (1080, 1080),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredRenderSettings")]
pub struct RenderSettings {
    pub codec: VideoCodec,
    pub priority: EncodingPriority,
    pub bitrate_kbps: u32,
    pub resolution: RenderResolution,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub frame_interpolation: bool,
    #[serde(skip_serializing_if = "FrameInterpolationEngine::is_cpu")]
    pub frame_interpolation_engine: FrameInterpolationEngine,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            codec: VideoCodec::Hevc,
            priority: EncodingPriority::Speed,
            bitrate_kbps: 10_000,
            resolution: RenderResolution::default(),
            frame_interpolation: false,
            frame_interpolation_engine: FrameInterpolationEngine::Cpu,
        }
    }
}

/// Read old projects without writing their obsolete quality-mode fields back.
#[derive(Deserialize)]
struct StoredRenderSettings {
    codec: Option<VideoCodec>,
    priority: Option<EncodingPriority>,
    quality: Option<String>,
    #[serde(default = "default_bitrate_kbps")]
    bitrate_kbps: u32,
    #[serde(default)]
    resolution: RenderResolution,
    #[serde(default)]
    frame_interpolation: bool,
    #[serde(default)]
    frame_interpolation_engine: FrameInterpolationEngine,
}

fn default_bitrate_kbps() -> u32 {
    RenderSettings::default().bitrate_kbps
}

impl From<StoredRenderSettings> for RenderSettings {
    fn from(stored: StoredRenderSettings) -> Self {
        let legacy = stored.codec.is_none() && stored.priority.is_none();
        let defaults = Self::default();
        Self {
            codec: stored.codec.unwrap_or(defaults.codec),
            priority: stored.priority.unwrap_or_else(|| {
                if legacy && stored.quality.as_deref() == Some("high") {
                    EncodingPriority::Quality
                } else {
                    defaults.priority
                }
            }),
            bitrate_kbps: match stored.bitrate_kbps {
                0 if legacy => defaults.bitrate_kbps,
                bitrate => bitrate,
            },
            resolution: stored.resolution,
            frame_interpolation: stored.frame_interpolation,
            frame_interpolation_engine: stored.frame_interpolation_engine,
        }
    }
}

impl RenderSettings {
    pub fn accelerated_interpolation(&self) -> bool {
        self.frame_interpolation && !self.frame_interpolation_engine.is_cpu()
    }

    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(500..=100_000).contains(&self.bitrate_kbps) {
            return Err("视频码率须在 500–100000 Kbps 之间".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "StoredTimeline")]
pub struct Timeline {
    pub version: u32,
    pub clips: Vec<TimelineClip>,
    #[serde(skip_serializing_if = "RenderSettings::is_default")]
    pub render_settings: RenderSettings,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            version: TIMELINE_VERSION,
            clips: Vec::new(),
            render_settings: RenderSettings::default(),
        }
    }
}

/// The project list and deletion checks must still see sources belonging to
/// older projects. Only convert to an editable timeline after checking that
/// saving or rendering just the main track would not discard any content.
#[derive(Deserialize)]
struct StoredTimeline {
    #[serde(default = "timeline_version")]
    version: u32,
    #[serde(default)]
    clips: Vec<TimelineClip>,
    #[serde(default)]
    render_settings: RenderSettings,
    #[serde(default)]
    subtitles: Vec<IgnoredAny>,
    #[serde(default)]
    tracks: Vec<LegacyTrack>,
    #[serde(default)]
    audio_tracks: Vec<LegacyTrack>,
    #[serde(default)]
    danmu: bool,
    graphic_template: Option<String>,
}

#[derive(Deserialize)]
struct LegacyTrack {
    #[serde(default)]
    items: Vec<LegacyItem>,
}

#[derive(Deserialize)]
struct LegacyItem {
    // Video overlays and sounds taken from other materials both stored
    // material_id directly on the item. Audio library IDs are unrelated.
    material_id: Option<i64>,
}

impl StoredTimeline {
    fn read(json: &str) -> Result<Self, String> {
        let json = if json.trim().is_empty() { "{}" } else { json };
        serde_json::from_str(json).map_err(|e| format!("时间轴数据无效: {e}"))
    }
}

impl TryFrom<StoredTimeline> for Timeline {
    type Error = String;

    fn try_from(saved: StoredTimeline) -> Result<Self, String> {
        if saved.version != TIMELINE_VERSION {
            return Err(format!(
                "不支持时间轴版本 {}，原工程已保留。",
                saved.version
            ));
        }
        // Empty tracks and a remembered subtitle style are common even when
        // nothing has been added to a project.
        if saved.danmu
            || !saved.subtitles.is_empty()
            || saved.graphic_template.is_some_and(|name| !name.is_empty())
            || saved
                .tracks
                .iter()
                .chain(&saved.audio_tracks)
                .any(|track| !track.items.is_empty())
        {
            return Err("这份切片包含新版不支持的字幕、叠加画面、额外音频或弹幕，原工程已保留。请用原版本编辑、导出或投稿。".into());
        }
        Ok(Self {
            version: saved.version,
            clips: saved.clips,
            render_settings: saved.render_settings,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineClip {
    pub id: String,
    pub material_id: i64,
    /// In point within the material, in seconds.
    pub start: f64,
    /// Out point within the material, in seconds.
    pub end: f64,
    /// Of the material's own sound, 0 to [`MAX_VOLUME`].
    #[serde(default = "full_volume", skip_serializing_if = "is_full_volume")]
    pub volume: f64,
}

impl TimelineClip {
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    /// A split with no change of source or time is not an editorial cut.
    pub(crate) fn continues_into(&self, next: &Self, fps: f64) -> bool {
        self.material_id == next.material_id && (self.end - next.start).abs() <= 0.5 / fps
    }
}

fn full_volume() -> f64 {
    1.0
}

fn is_full_volume(volume: &f64) -> bool {
    *volume == 1.0
}

/// A clip together with where it starts on the project timeline.
pub struct PlacedClip<'a> {
    pub clip: &'a TimelineClip,
    pub offset: f64,
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

impl Timeline {
    pub fn parse(json: &str) -> Result<Self, String> {
        StoredTimeline::read(json)?.try_into()
    }

    /// Includes references on legacy tracks, even in an uneditable project.
    pub(crate) fn saved_material_ids(json: &str) -> Result<Vec<i64>, String> {
        let saved = StoredTimeline::read(json)?;
        let main = saved.clips.iter().map(|clip| clip.material_id);
        let extra = saved
            .tracks
            .iter()
            .chain(&saved.audio_tracks)
            .flat_map(|track| &track.items)
            .filter_map(|item| item.material_id);
        Ok(distinct(main.chain(extra)))
    }

    pub fn to_json(&self) -> String {
        // Serializing plain data cannot fail.
        serde_json::to_string(self).unwrap_or_default()
    }

    /// One full-length clip per material, in order.
    pub fn from_materials(materials: &[(i64, f64)]) -> Self {
        Self {
            clips: materials
                .iter()
                .map(|&(material_id, duration)| TimelineClip {
                    id: new_id(),
                    material_id,
                    start: 0.0,
                    end: duration,
                    volume: 1.0,
                })
                .collect(),
            ..Self::default()
        }
    }

    pub fn placed(&self) -> Vec<PlacedClip<'_>> {
        self.placements().collect()
    }

    /// Resolve an inspected frame on the same half-open grid as the editor.
    pub(crate) fn main_picture(&self, fps: f64, frame: u64) -> Option<(&TimelineClip, f64)> {
        let placed = self.placements().find(|p| {
            let span =
                timeline_frame(p.offset, fps)..timeline_frame(p.offset + p.clip.duration(), fps);
            span.contains(&frame)
        })?;
        let at = placed.clip.start + (frame as f64 / fps - placed.offset).max(0.);
        Some((placed.clip, at))
    }

    fn placements(&self) -> impl Iterator<Item = PlacedClip<'_>> {
        let mut offset = 0.0;
        self.clips.iter().map(move |clip| {
            let placed = PlacedClip { clip, offset };
            offset += clip.duration();
            placed
        })
    }

    /// How long the clips of the main track last together.
    pub fn main_duration(&self) -> f64 {
        self.clips.iter().map(TimelineClip::duration).sum()
    }

    pub fn duration(&self) -> f64 {
        self.main_duration()
    }

    /// Output settings and material deletions can change while an editor is
    /// open. Replay those changes, but reject conflicting edits to the cut.
    pub fn merge_saved_edits(&mut self, base: &Timeline, saved: &Timeline) -> Result<(), String> {
        self.render_settings = saved.render_settings.clone();
        // Replay the same deletions on the base. Any other structural change
        // belongs to another editor, not to the snapshot we're about to save.
        let mut expected = base.clone();
        let remaining: HashSet<_> = saved.material_references().collect();
        for material_id in base.material_ids() {
            if !remaining.contains(&material_id) {
                expected.remove_material(material_id);
                self.remove_material(material_id);
            }
        }
        if expected.clips != saved.clips && self.clips != saved.clips {
            return Err("时间轴已在其他窗口修改。请先保留本地修改，再重新载入切片。".into());
        }
        Ok(())
    }

    pub fn material_ids(&self) -> Vec<i64> {
        distinct(self.material_references())
    }

    fn material_references(&self) -> impl Iterator<Item = i64> + '_ {
        self.clips.iter().map(|clip| clip.material_id)
    }

    pub fn remove_material(&mut self, material_id: i64) -> bool {
        let before = self.clips.len();
        self.clips.retain(|clip| clip.material_id != material_id);
        before != self.clips.len()
    }

    pub fn replace_clips(&mut self, clips: Vec<TimelineClip>) {
        self.clips = clips;
    }

    /// Check clip ranges against the materials' lengths.
    pub fn validate(&self, material_duration: impl Fn(i64) -> Option<f64>) -> Result<(), String> {
        self.render_settings.validate()?;
        if self.clips.is_empty() {
            return Err("时间轴上没有片段".to_string());
        }
        for (index, clip) in self.clips.iter().enumerate() {
            let Some(duration) = material_duration(clip.material_id) else {
                return Err(format!("第 {} 个片段的素材不存在", index + 1));
            };
            let valid = clip.start.is_finite()
                && clip.end.is_finite()
                && clip.start >= 0.0
                && clip.end > clip.start
                // Durations of legacy materials are probed lazily and may be 0.
                && (duration <= 0.0 || clip.end <= duration + 0.5)
                && is_volume(clip.volume);
            if !valid {
                return Err(format!("第 {} 个片段的范围无效", index + 1));
            }
        }
        Ok(())
    }

    /// Identifies an export: a different hash means the output is stale.
    pub fn render_hash(&self, extra: &str) -> String {
        let mut hasher = Sha256::new();
        // Invalidate complete upload renders made with source-oriented presets.
        // Segment keys already include the resolved canvas dimensions.
        hasher.update(b"project-render-v4\0");
        hasher.update(self.to_json().as_bytes());
        hasher.update([0]);
        hasher.update(extra.as_bytes());
        hasher
            .finalize()
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

fn is_volume(volume: f64) -> bool {
    (0.0..=MAX_VOLUME).contains(&volume)
}

/// `ids` without repeats, in order.
fn distinct(mut ids: impl Iterator<Item = i64>) -> Vec<i64> {
    // Most edits reuse a handful of sources. Only pay for a hash table once
    // the distinct list grows, regardless of how many times a clip is split.
    let mut result = Vec::new();
    for id in ids.by_ref() {
        if result.contains(&id) {
            continue;
        }
        result.push(id);
        if result.len() == 32 {
            let mut seen: HashSet<_> = result.iter().copied().collect();
            result.extend(ids.filter(|&id| seen.insert(id)));
            break;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: &str, material_id: i64, start: f64, end: f64) -> TimelineClip {
        TimelineClip {
            id: id.into(),
            material_id,
            start,
            end,
            volume: 1.0,
        }
    }

    fn timeline() -> Timeline {
        Timeline {
            clips: vec![clip("a", 1, 10.0, 20.0), clip("b", 2, 0.0, 5.0)],
            ..Timeline::default()
        }
    }

    #[test]
    fn render_settings_defaults_and_legacy_migration() {
        use serde_json::json;

        let defaults = RenderSettings::default();
        assert_eq!(
            serde_json::to_value(&defaults).unwrap(),
            json!({ "codec": "hevc", "priority": "speed", "bitrate_kbps": 10000, "resolution": "original" })
        );
        assert_eq!(
            serde_json::from_str::<RenderSettings>("{}").unwrap(),
            defaults
        );
        for quality in ["high", "balanced", "compact", "unknown"] {
            for bitrate in [None, Some(0), Some(500), Some(12_000), Some(100_000)] {
                let mut legacy = json!({ "quality": quality });
                if let Some(bitrate) = bitrate {
                    legacy["bitrate_kbps"] = json!(bitrate);
                }
                let migrated: RenderSettings = serde_json::from_value(legacy).unwrap();
                assert_eq!(migrated.codec, VideoCodec::Hevc);
                assert_eq!(
                    migrated.priority,
                    if quality == "high" {
                        EncodingPriority::Quality
                    } else {
                        EncodingPriority::Speed
                    }
                );
                assert_eq!(
                    migrated.bitrate_kbps,
                    bitrate.filter(|value| *value > 0).unwrap_or(10_000)
                );
                assert!(migrated.validate().is_ok());
                let serialized = serde_json::to_value(&migrated).unwrap();
                assert!(serialized.get("quality").is_none());
                assert_eq!(
                    serde_json::from_value::<RenderSettings>(serialized).unwrap(),
                    migrated
                );
            }
        }
        let explicit: RenderSettings = serde_json::from_value(json!({
            "codec": "h264", "priority": "speed", "quality": "high"
        }))
        .unwrap();
        assert_eq!(explicit.codec, VideoCodec::H264);
        assert_eq!(explicit.priority, EncodingPriority::Speed);
        assert_eq!(explicit.bitrate_kbps, 10_000);
        assert_eq!(explicit.resolution, RenderResolution::Original);

        let av1 = json!({
            "codec": "av1", "priority": "quality", "bitrate_kbps": 4000, "resolution": "original"
        });
        let settings: RenderSettings = serde_json::from_value(av1.clone()).unwrap();
        assert_eq!(settings.codec, VideoCodec::Av1);
        assert!(settings.validate().is_ok());
        assert_eq!(serde_json::to_value(settings).unwrap(), av1);
    }

    #[test]
    fn output_resolution_presets_use_fixed_canvases_and_roundtrip() {
        for (resolution, name, dimensions) in [
            (RenderResolution::Uhd4k, "4k", (3840, 2160)),
            (RenderResolution::Qhd2k, "2k", (2560, 1440)),
            (RenderResolution::FullHd1080p, "1080p", (1920, 1080)),
            (RenderResolution::Portrait, "portrait", (1080, 1920)),
            (RenderResolution::Square, "square", (1080, 1080)),
        ] {
            for (width, height) in [(1280, 720), (720, 1280), (1080, 1080)] {
                assert_eq!(resolution.dimensions(width, height), dimensions);
            }
            let settings: RenderSettings =
                serde_json::from_value(serde_json::json!({ "resolution": name })).unwrap();
            assert_eq!(settings.resolution, resolution);
            assert_eq!(serde_json::to_value(settings).unwrap()["resolution"], name);
        }
        assert!(serde_json::from_str::<RenderSettings>(r#"{"resolution":"720p"}"#).is_err());
    }

    #[test]
    fn original_resolution_preserves_source_dimensions_and_rounds_up_to_even() {
        for (source, expected) in [
            ((1280, 720), (1280, 720)),
            ((720, 1280), (720, 1280)),
            ((1080, 1080), (1080, 1080)),
            ((853, 479), (854, 480)),
            ((479, 853), (480, 854)),
        ] {
            assert_eq!(
                RenderResolution::Original.dimensions(source.0, source.1),
                expected
            );
        }
        let settings: RenderSettings =
            serde_json::from_value(serde_json::json!({ "resolution": "original" })).unwrap();
        assert_eq!(settings.resolution, RenderResolution::Original);
        assert_eq!(
            serde_json::to_value(settings).unwrap()["resolution"],
            "original"
        );
    }

    #[test]
    fn source_oriented_preset_renders_are_not_reused() {
        let mut project = timeline();
        project.render_settings.resolution = RenderResolution::FullHd1080p;
        let mut previous = Sha256::new();
        previous.update(b"project-render-v3\0");
        previous.update(project.to_json().as_bytes());
        previous.update([0]);
        assert_ne!(
            project.render_hash(""),
            format!("{:x}", previous.finalize())
        );
    }

    #[test]
    fn changing_only_resolution_invalidates_render_cache() {
        let base = timeline();
        let mut hashes = HashSet::from([base.render_hash("")]);
        for resolution in [
            RenderResolution::FullHd1080p,
            RenderResolution::Uhd4k,
            RenderResolution::Qhd2k,
            RenderResolution::Portrait,
            RenderResolution::Square,
        ] {
            let mut changed = base.clone();
            changed.render_settings.resolution = resolution;
            assert!(hashes.insert(changed.render_hash("")), "{resolution:?}");
            assert_eq!(Timeline::parse(&changed.to_json()).unwrap(), changed);
        }
    }

    #[test]
    fn current_render_settings_reject_invalid_bitrates() {
        use serde_json::json;

        for bitrate in [0, 1, 499, 100_001] {
            let settings: RenderSettings = serde_json::from_value(json!({
                "codec": "hevc", "priority": "speed", "bitrate_kbps": bitrate
            }))
            .unwrap();
            assert_eq!(settings.bitrate_kbps, bitrate);
            assert!(settings.validate().is_err());
        }
        // Either new field marks current settings; zero must not migrate.
        for current in [
            json!({ "codec": "hevc", "bitrate_kbps": 0 }),
            json!({ "priority": "quality", "bitrate_kbps": 0 }),
        ] {
            assert!(serde_json::from_value::<RenderSettings>(current)
                .unwrap()
                .validate()
                .is_err());
        }
        for bitrate in [
            json!(-1),
            json!(1.5),
            json!(10000.0),
            json!(null),
            json!("10000"),
            json!(u64::MAX),
        ] {
            assert!(serde_json::from_value::<RenderSettings>(json!({
                "codec": "hevc", "priority": "speed", "bitrate_kbps": bitrate
            }))
            .is_err());
        }
        for value in ["NaN", "Infinity", "1e999"] {
            assert!(serde_json::from_str::<RenderSettings>(&format!(
                r#"{{"codec":"hevc","priority":"speed","bitrate_kbps":{value}}}"#
            ))
            .is_err());
        }
        for bitrate_kbps in [500, 10_000, 100_000] {
            assert!(RenderSettings {
                bitrate_kbps,
                ..RenderSettings::default()
            }
            .validate()
            .is_ok());
        }
    }

    #[test]
    fn output_settings_survive_old_projects_and_editor_merges() {
        let mut edited =
            Timeline::parse(r#"{"clips":[{"id":"a","material_id":1,"start":0,"end":30}]}"#)
                .unwrap();
        assert_eq!(edited.render_settings, RenderSettings::default());
        let base = edited.clone();
        let mut saved = base.clone();
        saved.render_settings = RenderSettings {
            codec: VideoCodec::H264,
            priority: EncodingPriority::Quality,
            bitrate_kbps: 12_000,
            resolution: RenderResolution::Qhd2k,
            frame_interpolation: true,
            frame_interpolation_engine: FrameInterpolationEngine::RifeVulkan,
        };
        edited.clips[0].end = 20.0;
        edited.merge_saved_edits(&base, &saved).unwrap();
        assert_eq!(edited.clips[0].end, 20.0);
        assert_eq!(edited.render_settings, saved.render_settings);
        assert_ne!(base.render_hash(""), saved.render_hash(""));
        assert_eq!(Timeline::parse(&saved.to_json()).unwrap(), saved);
        saved.render_settings.bitrate_kbps = 100_001;
        assert!(saved.validate(|_| Some(30.0)).is_err());
    }

    #[test]
    fn only_library_deletions_can_be_replayed_over_a_different_cut() {
        let base = timeline();
        let mut local = base.clone();
        local.clips[0].end -= 1.0;
        let mut reordered = base.clone();
        reordered.clips.reverse();
        assert!(local.clone().merge_saved_edits(&base, &reordered).is_err());
        let mut deleted = base.clone();
        deleted.remove_material(2);
        let mut merged = local.clone();
        merged.merge_saved_edits(&base, &deleted).unwrap();
        assert_eq!(merged.clips, local.clips[..1]);
        deleted.clips[0].volume = 0.5;
        assert!(local.merge_saved_edits(&base, &deleted).is_err());
    }

    #[test]
    fn clips_play_back_to_back() {
        let timeline = timeline();
        let offsets: Vec<f64> = timeline.placed().iter().map(|p| p.offset).collect();
        assert_eq!(offsets, vec![0.0, 10.0]);
        assert_eq!(timeline.duration(), 15.0);
    }

    #[test]
    fn removing_a_material_drops_all_its_clips() {
        let mut timeline = Timeline::from_materials(&[(1, 2.0), (2, 1.0), (1, 2.0)]);
        assert!(timeline.remove_material(1));
        assert_eq!(timeline.clips.len(), 1);
        assert_eq!(timeline.clips[0].material_id, 2);
        assert!(!timeline.remove_material(1));
    }

    #[test]
    fn validation_rejects_missing_materials_and_bad_ranges() {
        let mut timeline = timeline();
        assert!(timeline.validate(|_| Some(30.0)).is_ok());
        assert!(timeline.validate(|id| (id == 1).then_some(30.0)).is_err());
        assert!(timeline.validate(|_| Some(12.0)).is_err());
        assert!(Timeline::default().validate(|_| Some(1.0)).is_err());
        timeline.clips[0].volume = MAX_VOLUME;
        assert!(timeline.validate(|_| Some(30.0)).is_ok());
        for volume in [-0.1, MAX_VOLUME + 0.1, f64::NAN] {
            timeline.clips[0].volume = volume;
            assert!(timeline.validate(|_| Some(30.0)).is_err());
        }
    }

    #[test]
    fn hash_changes_with_the_timeline() {
        let timeline = timeline();
        let mut changed = timeline.clone();
        changed.clips[0].end = 19.0;
        assert_eq!(timeline.render_hash(""), timeline.render_hash(""));
        assert_ne!(timeline.render_hash(""), changed.render_hash(""));
        assert_ne!(
            timeline.render_hash(""),
            timeline.render_hash("changed encoder")
        );
    }

    #[test]
    fn long_reference_lists_keep_first_occurrences_across_the_index_boundary() {
        let ids = (0..64).rev().flat_map(|id| [id, 63, id]).chain(0..64);
        assert_eq!(distinct(ids), (0..64).rev().collect::<Vec<_>>());
    }

    #[test]
    fn empty_legacy_tracks_allow_editing_and_keep_original_sound() {
        let json = r#"{
            "version":1,
            "clips":[{"id":"c","material_id":1,"start":0.0,"end":9.0,"volume":0.25}],
            "subtitles":[], "subtitle_style":{"fontSize":48}, "danmu":false,
            "tracks":[{"id":"t","items":[]}], "audio_tracks":[{"id":"a"}]
        }"#;
        let timeline = Timeline::parse(json).unwrap();
        assert_eq!(timeline.clips[0].volume, 0.25);
        assert_eq!(Timeline::parse(&timeline.to_json()).unwrap(), timeline);
        assert!(!timeline.to_json().contains("tracks"));

        let plain = Timeline::from_materials(&[(1, 9.0)]).to_json();
        assert!(!plain.contains("volume"));
        assert_eq!(Timeline::parse(&plain).unwrap().clips[0].volume, 1.0);
    }

    #[test]
    fn legacy_edits_cannot_be_dropped_by_project_loads_or_editor_commands() {
        for json in [
            r#"{"tracks":[{"items":[{"kind":"text","element":{}}]}]}"#,
            r#"{"audio_tracks":[{"items":[{"kind":"file","audio_id":10}]}]}"#,
            r#"{"subtitles":[{"text":"保留原字幕"}]}"#,
            r#"{"graphic_template":"story"}"#,
            r#"{"danmu":true}"#,
            r#"{"version":2}"#,
        ] {
            assert!(Timeline::parse(json).unwrap_err().contains("原工程已保留"));
            assert!(serde_json::from_str::<Timeline>(json).is_err());
        }
    }

    #[test]
    fn old_project_references_include_overlays_and_material_sounds() {
        let json = r#"{
            "clips":[{"id":"a","material_id":7,"start":0,"end":2}],
            "tracks":[{"items":[{"kind":"video","material_id":3},{"kind":"text"}]}],
            "audio_tracks":[{"items":[{"kind":"material","material_id":2},
                                      {"kind":"file","audio_id":5},{"kind":"material","material_id":7}]}]
        }"#;
        assert!(Timeline::parse(json).is_err());
        assert_eq!(Timeline::saved_material_ids(json).unwrap(), [7, 3, 2]);
        assert!(Timeline::saved_material_ids("{").is_err());
        assert!(Timeline::saved_material_ids("").unwrap().is_empty());
    }
}
