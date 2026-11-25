//! Picture-only bridge for the Windows AMF DX11 future-frame path. The
//! qualified driver delays picture content relative to its output timestamps.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;

use super::motion_io::{render_raw, scene_change, RawFormat, RawSpec};

const FIRST_ANCHOR: u64 = 6;
const FRC_FILTER: &str = "tpad=start=1:start_mode=clone:stop=2:stop_mode=clone,\
    settb=1/60000,setpts=N*2000,format=nv12,hwupload,\
    frc_amf=engine_type=dx11:profile=high:mv_search_mode=native:use_future_frame=1:fallback_mode=duplicate,\
    hwdownload,format=nv12,format=yuv420p";

#[derive(Clone, Copy)]
struct Layout {
    spec: RawSpec,
    frames: u64,
    frame_bytes: usize,
    source_bytes: u64,
    driver_frames: u64,
    driver_bytes: u64,
    driver_limit: i64,
}

impl Layout {
    fn new(spec: RawSpec, frames: u64) -> Result<Self, String> {
        if !matches!(spec.format, RawFormat::Yuv420p)
            || spec.fps != 30
            || spec.width == 0
            || spec.height == 0
            || !spec.width.is_multiple_of(2)
            || !spec.height.is_multiple_of(2)
            || frames == 0
        {
            return Err("AMD AMF 补帧需要非空的 30 fps YUV420P 素材，且宽高必须为偶数".into());
        }
        let overflow = "AMD AMF 补帧的原始画面大小或帧数超出限制";
        // Guard the packed YUV420P sizing calculation before calling frame_bytes.
        (spec.width as usize)
            .checked_mul(spec.height as usize)
            .and_then(|pixels| pixels.checked_add(pixels / 2))
            .filter(|&bytes| bytes <= isize::MAX as usize)
            .ok_or(overflow)?;
        let frame_bytes = spec.frame_bytes();
        let driver_frames = frames
            .checked_mul(2)
            .and_then(|doubled| doubled.checked_add(FIRST_ANCHOR - 1))
            .ok_or(overflow)?;
        let driver_bytes = (frame_bytes as u64)
            .checked_mul(driver_frames)
            .ok_or(overflow)?;
        // Keep one extra slot to detect bad counts without unbounded output.
        let driver_limit = driver_frames
            .checked_add(1)
            .and_then(|limit| i64::try_from(limit).ok())
            .ok_or(overflow)?;
        Ok(Self {
            spec,
            frames,
            frame_bytes,
            // The larger driver byte count has already been checked.
            source_bytes: frame_bytes as u64 * frames,
            driver_frames,
            driver_bytes,
            driver_limit,
        })
    }
}

pub(super) async fn interpolate(
    source: &Path,
    output: &Path,
    spec: RawSpec,
    frames: u64,
    scratch: &Arc<tempfile::TempDir>,
) -> Result<(), String> {
    let layout = Layout::new(spec, frames)?;
    if frames > 1 && !cfg!(target_os = "windows") {
        return Err("AMD AMF DX11 补帧仅支持 Windows".into());
    }
    let metadata = tokio::fs::metadata(source)
        .await
        .map_err(|error| format!("读取 AMD AMF 补帧输入失败：{error}"))?;
    check_size("补帧输入", metadata.len(), layout.source_bytes)?;
    let driver = if frames == 1 {
        None
    } else {
        let path = scratch
            .path()
            .join(format!("amf-{}.raw", uuid::Uuid::new_v4()));
        let chain = format!("{FRC_FILTER},trim=end_frame={}", layout.driver_limit);
        let result = render_raw(spec.input(source), &chain, &path, Some("amf"), scratch)
            .await
            .map_err(|error| format!("AMD AMF DX11 补帧失败，请检查显卡驱动和 FFmpeg SDK：{error}"))
            .and_then(|actual| {
                if actual != layout.driver_frames {
                    return Err(format!(
                        "AMD AMF 驱动输出帧数异常：预期 {} 帧，实际 {actual} 帧",
                        layout.driver_frames
                    ));
                }
                Ok(())
            });
        if let Err(error) = result {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(error);
        }
        Some(path)
    };

    let source = source.to_owned();
    let output = output.to_owned();
    let scratch = Arc::clone(scratch);
    // The worker keeps the scratch lease even if the waiting export is cancelled.
    tokio::task::spawn_blocking(move || {
        let result = assemble(&source, driver.as_deref(), &output, layout, scratch.path());
        if let Some(path) = driver {
            let _ = std::fs::remove_file(path);
        }
        result
    })
    .await
    .map_err(|error| format!("AMD AMF 补帧画面处理任务失败：{error}"))?
}

fn check_size(kind: &str, actual: u64, expected: u64) -> Result<(), String> {
    if actual != expected {
        return Err(format!(
            "AMD AMF {kind}大小异常：预期 {expected} 字节，实际 {actual} 字节"
        ));
    }
    Ok(())
}

fn assemble(
    source: &Path,
    driver: Option<&Path>,
    output: &Path,
    layout: Layout,
    scratch: &Path,
) -> Result<(), String> {
    let input_error = |error| format!("读取 AMD AMF 补帧输入失败：{error}");
    let driver_error = |error| format!("读取 AMD AMF 驱动画面失败：{error}");
    let output_error = |error| format!("写入 AMD AMF 补帧画面失败：{error}");
    let mut source = File::open(source).map_err(input_error)?;
    let mut staged = tempfile::NamedTempFile::new_in(scratch).map_err(output_error)?;
    let mut left = vec![0; layout.frame_bytes];
    source.read_exact(&mut left).map_err(input_error)?;

    if let Some(driver) = driver {
        let mut driver = File::open(driver).map_err(driver_error)?;
        check_size(
            "驱动画面",
            driver.metadata().map_err(driver_error)?.len(),
            layout.driver_bytes,
        )?;
        // The first real source is at raw ordinal 6. Thereafter a candidate
        // odd is immediately followed by the next source's exact even anchor.
        driver
            .seek(SeekFrom::Start(FIRST_ANCHOR * layout.frame_bytes as u64))
            .map_err(driver_error)?;
        let mut anchor = vec![0; layout.frame_bytes];
        let mut odd = vec![0; layout.frame_bytes];
        let mut right = vec![0; layout.frame_bytes];
        driver.read_exact(&mut anchor).map_err(driver_error)?;
        check_anchor(&left, &anchor, 0)?;

        for index in 1..layout.frames {
            source.read_exact(&mut right).map_err(input_error)?;
            driver.read_exact(&mut odd).map_err(driver_error)?;
            driver.read_exact(&mut anchor).map_err(driver_error)?;
            check_anchor(&right, &anchor, index)?;
            staged.write_all(&left).map_err(output_error)?;
            let between = if scene_change(&left, &right, layout.spec) {
                &left
            } else {
                &odd
            };
            staged.write_all(between).map_err(output_error)?;
            std::mem::swap(&mut left, &mut right);
        }
    }
    staged.write_all(&left).map_err(output_error)?;
    staged.write_all(&left).map_err(output_error)?;
    // No output at the requested path until every anchor and write succeeded.
    staged
        .into_temp_path()
        .persist(output)
        .map_err(|error| format!("保存 AMD AMF 补帧画面失败：{error}"))
}

fn check_anchor(source: &[u8], driver: &[u8], index: u64) -> Result<(), String> {
    if source != driver {
        return Err(format!(
            "AMD AMF 驱动画面与源帧 {index} 不一致（原始输出帧 {}）；此驱动或 SDK 的补帧时序不受支持",
            FIRST_ANCHOR + 2 * index
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
