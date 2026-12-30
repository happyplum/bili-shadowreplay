//! A vision model selects a frame and title layout for an editable upload cover.

use base64::Engine;

use crate::config::LlmConfig;
use crate::database::upload::UploadRow;
use crate::handlers::upload::{ensure_editable, frame_video_path};
use crate::handlers::utils::parse_json_response;
use crate::llm::{llm_prompt, llm_prompt_with_images, LlmImage};
use crate::project::Timeline;
use crate::state::State;
use crate::state_type;

#[cfg(not(test))]
use tauri::State as TauriState;

// The style ids in the prompt are the ones `TEXT_STYLES` in
// `src/lib/cover-elements.ts` can draw. Keep the two lists in sync.
const COVER_PREAMBLE: &str = r#"
你是 Bilibili 视频封面设计师。用户会给出视频标题、简介和标签，并按编号 0 到 N-1 依次附上候选画面帧。
请完成三件事：
1. 选出最适合做封面的一帧：画面清晰、有代表性、信息量足、构图适合叠加文字，避免大面积纯色、过暗或模糊的画面。
2. 为标题大字从这些样式中选择对比度和可读性最好的一个：yellow、white、red、orange、pink、blue、tag-yellow、tag-red、tag-black、shadow。深色或杂乱画面优先选亮色描边样式（如 yellow），浅色画面可选带底色样式（如 tag-yellow）。
3. 给出文字中心的摆放位置：x、y 分别是封面宽和高的比例（0 到 1），避开画面主体，通常放在下方居中。
输出必须是合法 JSON，不要使用 Markdown 代码块，不要输出 JSON 之外的任何文字。
返回结构：{"frame_index":0,"style":"yellow","position":{"x":0.5,"y":0.78}}
"#;

/// Candidate frames spread over the body of the recording, skipping the black
/// head most recordings start with.
const CANDIDATE_FRAMES: usize = 6;

/// Width of the frames sent to the model, to keep the request small.
const CANDIDATE_WIDTH: u32 = 512;
/// Width of the background embedded in the editable project.
const COVER_WIDTH: u32 = 1920;

#[derive(Debug, serde::Deserialize)]
struct CoverPosition {
    x: f64,
    y: f64,
}

/// What the model returns for one cover.
#[derive(Debug, serde::Deserialize)]
struct FrameSuggestion {
    #[serde(default)]
    frame_index: usize,
    #[serde(default = "default_style")]
    style: String,
    #[serde(default = "default_position")]
    position: CoverPosition,
}

impl Default for FrameSuggestion {
    fn default() -> Self {
        Self {
            frame_index: 0,
            style: default_style(),
            position: default_position(),
        }
    }
}

fn default_style() -> String {
    "yellow".to_string()
}

fn default_position() -> CoverPosition {
    CoverPosition { x: 0.5, y: 0.78 }
}

#[derive(Debug, serde::Serialize)]
pub struct CoverDesign {
    pub project: native_overlay::cover::Project,
    /// Only a preview. save_upload_draft derives its own JPEGs from the project.
    pub cover: String,
    /// Set when the vision call failed and defaults were used instead.
    pub warning: Option<String>,
}

/// The `[start, end]` material intervals a project actually keeps, in file
/// time, sorted: the posted video renders only its timeline clips, so a
/// candidate frame picked outside them would never appear in the upload.
/// `None` when the whole file is the video (material and file sources).
async fn frame_clip_ranges(state: &State, upload: &UploadRow) -> Option<Vec<(f64, f64)>> {
    if upload.source != "project" {
        return None;
    }
    let project = state.db.get_project(upload.source_id).await.ok()?;
    let timeline = Timeline::parse(&project.timeline).ok()?;
    // `frame_video_path` samples the first clip's material, so only the
    // clips cut from that same material can be shown as candidates: on a
    // multi-material timeline the other materials get no candidates. The
    // upload view's frame slider shares the limitation.
    let material_id = timeline.clips.first()?.material_id;
    let mut ranges: Vec<(f64, f64)> = timeline
        .clips
        .iter()
        .filter(|clip| clip.material_id == material_id && clip.duration() > 0.0)
        .map(|clip| (clip.start, clip.end))
        .collect();
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    (!ranges.is_empty()).then_some(ranges)
}

/// Evenly spread `count` timestamps over `ranges` in file time, each range
/// getting a share of the candidates proportional to its length.
fn spread_over_ranges(ranges: &[(f64, f64)], count: usize) -> Vec<f64> {
    let total: f64 = ranges.iter().map(|(start, end)| end - start).sum();
    (0..count)
        .map(|i| {
            let target = total * (0.1 + 0.8 * (i as f64 / (count - 1) as f64));
            let mut before = 0.0;
            for (start, end) in ranges {
                if target <= before + (end - start) {
                    return start + (target - before);
                }
                before += end - start;
            }
            ranges.last().expect("non-empty ranges").1
        })
        .collect()
}

async fn request_frame_suggestion(
    config: &LlmConfig,
    prompt: &str,
    images: &[LlmImage],
) -> Result<FrameSuggestion, String> {
    let first = llm_prompt_with_images(config, COVER_PREAMBLE, prompt, images).await?;
    match parse_json_response::<FrameSuggestion>(&first) {
        Ok(suggestion) => Ok(suggestion),
        Err(first_error) => {
            // Repairing the shape needs no images again.
            let repair_prompt = format!(
                "请把下面的响应修复成指定结构的合法 JSON。不得增加原响应中没有的内容。\n\n错误：{first_error}\n\n响应：\n{first}\n\n结构：{{\"frame_index\":0,\"style\":\"yellow\",\"position\":{{\"x\":0.5,\"y\":0.78}}}}"
            );
            let repaired = llm_prompt(config, COVER_PREAMBLE, &repair_prompt).await?;
            parse_json_response(&repaired).map_err(|_| "模型未返回有效的封面设计".to_string())
        }
    }
}

/// Return an unsaved design for the editor and unattended clients.
#[cfg_attr(not(test), tauri::command)]
pub async fn design_upload_cover(
    state: state_type!(),
    id: i64,
    source: Option<crate::handlers::upload::draft::DraftSource>,
    profile: Option<serde_json::Value>,
) -> Result<CoverDesign, String> {
    let upload = if id == 0 {
        source
            .ok_or("缺少投稿来源")?
            .row(&state, serde_json::Value::Null)
            .await?
    } else {
        state.db.get_upload(id).await?
    };
    ensure_editable(&upload)?;
    let profile = match profile {
        Some(profile) => profile,
        None if id != 0 => serde_json::from_str(&upload.profile).map_err(|e| e.to_string())?,
        None => return Err("缺少封面标题".into()),
    };
    let field = |name: &str| profile[name].as_str().unwrap_or_default().trim();
    let title = field("title").to_owned();
    if title.is_empty() {
        return Err("缺少封面标题".into());
    }
    let video = frame_video_path(&state, &upload)
        .await
        .ok_or_else(|| "没有可用于生成封面的视频画面".to_string())?;

    let config = state.config.read().await.llm.clone();
    config
        .model_connection()
        .map_err(|error| format!("请先在设置中配置 AI 模型：{error}"))?;

    let metadata = ffmpeg_utils::extract_video_metadata(&video)
        .await
        .map_err(|e| format!("无法读取视频信息：{e}"))?;
    let duration = metadata.duration;
    if !duration.is_finite() || duration <= 0.0 {
        return Err("无法确定视频时长".to_string());
    }

    // Candidates must come from footage the upload actually keeps: a project
    // renders only its timeline clips, so spreading over the raw material's
    // duration would offer the model frames excluded from the posted video.
    let timestamps = match frame_clip_ranges(&state, &upload).await {
        Some(ranges) => spread_over_ranges(&ranges, CANDIDATE_FRAMES),
        // The whole file is the video: the usual spread, skipping the black
        // head most recordings start with.
        None => (0..CANDIDATE_FRAMES)
            .map(|i| duration * (0.1 + 0.8 * (i as f64 / (CANDIDATE_FRAMES - 1) as f64)))
            .collect(),
    };
    let mut candidates: Vec<(usize, String)> = Vec::new();
    for (index, timestamp) in timestamps.iter().enumerate() {
        match ffmpeg_utils::extract_jpeg_scaled(&video, *timestamp, Some(7), Some(CANDIDATE_WIDTH))
            .await
        {
            Ok(data) => candidates.push((
                index,
                base64::engine::general_purpose::STANDARD.encode(&data),
            )),
            Err(error) => log::warn!("候选帧 {index} 抽取失败：{error}"),
        }
    }
    if candidates.is_empty() {
        return Err("无法从视频中抽取画面帧".to_string());
    }

    let prompt = format!(
        "视频标题：{}\n视频简介：{}\n视频标签：{}\n\n下面按编号 0 到 {} 依次附上候选画面帧，请选出封面画面帧，并给出标题大字的样式与摆放位置。",
        title,
        field("desc"),
        field("tag"),
        candidates.len() - 1,
    );
    let images: Vec<LlmImage> = candidates
        .iter()
        .map(|(_, data)| LlmImage {
            mime_type: "image/jpeg".to_string(),
            data: data.clone(),
        })
        .collect();

    let (suggestion, warning) = match request_frame_suggestion(&config, &prompt, &images).await {
        Ok(suggestion) => (suggestion, None),
        Err(error) => {
            log::warn!("AI 封面建议失败，使用默认画面：{error}");
            (FrameSuggestion::default(), Some(error))
        }
    };

    // `frame_index` numbers the attached candidates, exactly as the prompt
    // promises: attachment position into `candidates`, whose failed slots are
    // already absent. An out-of-range answer clamps to the last attached
    // candidate; without an AI pick, a middle candidate stands in, close to
    // the usual default-cover rule.
    let slot = if warning.is_some() {
        candidates.len() / 2
    } else {
        suggestion.frame_index.min(candidates.len() - 1)
    };
    let timestamp = timestamps[candidates[slot].0];

    let frame = ffmpeg_utils::extract_jpeg_scaled(&video, timestamp, Some(2), Some(COVER_WIDTH))
        .await
        .map_err(|e| format!("封面帧抽取失败：{e}"))?;

    tokio::task::spawn_blocking(move || {
        let project = native_overlay::cover::design(
            native_overlay::cover::jpeg_url(&frame),
            &title,
            &suggestion.style,
            suggestion.position.x as f32,
            suggestion.position.y as f32,
        )?;
        let cover = native_overlay::cover::jpeg_url(&project.render()?.wide);
        Ok(CoverDesign {
            project,
            cover,
            warning,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
