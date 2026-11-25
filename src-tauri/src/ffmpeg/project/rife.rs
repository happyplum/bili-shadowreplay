//! Optional Windows Vulkan interpolation using only app-encoded RGB24 frames.

use super::motion_io::{scene_change, RawFormat, RawSpec};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::{NamedTempFile, TempDir};

const RIFE_DIR: &str = "BILI_SHADOWREPLAY_RIFE_DIR";
const EXE: &str = "rife-ncnn-vulkan.exe";
const MODEL: &str = "rife-v4.6";
const MAX_PIXELS: u64 = 4096 * 2160;
const TARGET_FPS: u64 = 60;
const DEADLINE: Duration = Duration::from_secs(300);
static DEVICE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

#[derive(Clone)]
pub(crate) struct Runtime {
    dir: PathBuf,
    identity: String,
}

impl Runtime {
    /// Discovery only reads files. Setting this process-level variable is the
    /// operator's assertion that the directory is the trusted official package.
    pub(crate) async fn discover() -> Result<Self, String> {
        if !cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            return Err("RIFE Vulkan 目前只支持 Windows x64 官方便携包".into());
        }
        let dir = std::env::var_os(RIFE_DIR).ok_or_else(|| {
            format!("未配置 RIFE Vulkan：请设置 {RIFE_DIR} 为官方便携包的绝对路径")
        })?;
        tokio::task::spawn_blocking(move || Self::from_dir(Path::new(&dir)))
            .await
            .map_err(|error| format!("无法检查 RIFE Vulkan 便携包：{error}"))?
    }

    pub(crate) fn cache_identity(&self) -> &str {
        &self.identity
    }

    fn from_dir(dir: &Path) -> Result<Self, String> {
        if !dir.is_absolute() {
            return Err(format!("{RIFE_DIR} 必须是官方便携包的绝对路径"));
        }
        let dir = cli_path(dir, MODEL.len() + 1 + "/flownet.param".len())?;
        let model = dir.join(MODEL);
        let name = dir.to_string_lossy();
        if name.contains("rife-v2") || name.contains("rife-v3") {
            return Err("RIFE 便携包上级路径不能包含 rife-v2 或 rife-v3".into());
        }
        real_dir(&model).map_err(|error| format!("找不到 RIFE {MODEL} 模型目录：{error}"))?;
        let mut identity = String::from("rife-ncnn-vulkan-20221029/v4.6/rgb24/grid-v1");
        for (path, cap) in [
            (dir.join(EXE), 64 << 20),
            (dir.join("vcomp140.dll"), 8 << 20),
            (model.join("flownet.param"), 1 << 20),
            (model.join("flownet.bin"), 32 << 20),
        ] {
            let digest = hash_file(&path, cap).map_err(|error| {
                format!("RIFE Vulkan 组件 {} 无法读取：{error}", path.display())
            })?;
            use std::fmt::Write as _;
            write!(identity, ":{digest:x}").expect("writing to String cannot fail");
        }
        Ok(Self { dir, identity })
    }

    pub(super) async fn interpolate(
        &self,
        source: &Path,
        output: &Path,
        spec: RawSpec,
        frames: u64,
        scratch: &Arc<TempDir>,
    ) -> Result<(), String> {
        let grid = Grid::new(spec, frames)?;
        let permit = DEVICE
            .acquire()
            .await
            .map_err(|_| "RIFE Vulkan 设备队列已关闭")?;
        let runtime = self.clone();
        let source = source.to_owned();
        let destination = output.to_owned();
        let scratch = scratch.clone();
        let cancel = Cancel::default();
        let flag = cancel.0.clone();
        let staged = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            runtime.prepare(&source, &destination, grid, &scratch, &flag)
        })
        .await
        .map_err(|error| format!("RIFE Vulkan 工作线程异常：{error}"))??;
        // There is no await between taking ownership of this file and publishing it.
        staged
            .persist_noclobber(output)
            .map_err(|error| format!("无法保存 RIFE 补帧结果：{error}"))?;
        Ok(())
    }

    fn prepare(
        &self,
        source: &Path,
        output: &Path,
        grid: Grid,
        scratch: &TempDir,
        cancelled: &AtomicBool,
    ) -> Result<NamedTempFile, String> {
        check_cancelled(cancelled)?;
        if grid.frames > 1 && Self::from_dir(&self.dir)?.identity != self.identity {
            return Err("RIFE Vulkan 组件在检查后发生变化，请重新导出".into());
        }
        let expected = grid.frames * grid.bytes as u64;
        let (input, size) = open_capped(source, expected).map_err(frame_io)?;
        if size != expected {
            return Err("RIFE 输入原始帧大小与帧数不符".into());
        }
        let mut input = BufReader::new(input);
        let mut result =
            NamedTempFile::new_in(output.parent().ok_or("RIFE 输出路径无效")?).map_err(frame_io)?;
        let mut raw = BufWriter::new(result.as_file_mut());
        if grid.frames == 1 {
            let mut frame = vec![0; grid.bytes];
            input.read_exact(&mut frame).map_err(frame_io)?;
            for _ in 0..grid.count(1) {
                raw.write_all(&frame).map_err(frame_io)?;
            }
        } else {
            let mut start = 0;
            let mut pixels = vec![0; grid.bytes];
            while start < grid.frames {
                check_cancelled(cancelled)?;
                let (emit, staged) = grid.batch(grid.frames - start);
                let work = tempfile::Builder::new()
                    .prefix("rife-")
                    .tempdir_in(scratch.path())
                    .map_err(frame_io)?;
                let in_dir = work.path().join("in");
                let out_dir = work.path().join("out");
                fs::create_dir(&in_dir).map_err(frame_io)?;
                fs::create_dir(&out_dir).map_err(frame_io)?;
                let in_dir = cli_path(&in_dir, "/00000000.png".len())?;
                let out_dir = cli_path(&out_dir, "/00000000.png".len())?;

                let offset = start * grid.bytes as u64;
                input.seek(SeekFrom::Start(offset)).map_err(frame_io)?;
                for index in 1..=staged {
                    check_cancelled(cancelled)?;
                    input.read_exact(&mut pixels).map_err(frame_io)?;
                    write_png(&in_dir.join(frame_name(index)), grid.spec, &pixels)?;
                }
                let staged_outputs = grid.count(staged);
                run_child(
                    &mut self.command(&in_dir, &out_dir, staged_outputs),
                    cancelled,
                    DEADLINE,
                )?;
                input.seek(SeekFrom::Start(offset)).map_err(frame_io)?;
                stitch(
                    grid, emit, staged, &out_dir, &mut input, &mut raw, cancelled,
                )?;
                start += emit;
            }
        }
        check_cancelled(cancelled)?;
        raw.flush().map_err(frame_io)?;
        drop(raw);
        Ok(result)
    }

    fn command(&self, input: &Path, output: &Path, count: u64) -> Command {
        let mut command = Command::new(self.dir.join(EXE));
        command
            .current_dir(&self.dir)
            .arg("-i")
            .arg(input)
            .arg("-o")
            .arg(output)
            .arg("-m")
            .arg(self.dir.join(MODEL))
            .arg("-n")
            .arg(count.to_string())
            .args(["-f", "%08d.png", "-g", "0", "-j", "1:1:1"]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        command
    }
}

fn real_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(io::Error::other("不是普通目录"));
    }
    Ok(())
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true; // FILE_ATTRIBUTE_REPARSE_POINT (includes junctions).
        }
    }
    meta.is_symlink()
}

fn open_capped(path: &Path, cap: u64) -> io::Result<(File, u64)> {
    let meta = fs::symlink_metadata(path)?;
    if is_link(&meta) || !meta.is_file() || meta.len() == 0 || meta.len() > cap {
        return Err(io::Error::other(
            "不是有效的非空普通文件，或文件超过大小上限",
        ));
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || opened.len() != meta.len() {
        return Err(io::Error::other("打开文件时文件发生变化"));
    }
    Ok((file, meta.len()))
}

fn hash_file(path: &Path, cap: u64) -> io::Result<sha2::digest::Output<Sha256>> {
    let (file, size) = open_capped(path, cap)?;
    let mut digest = Sha256::new();
    if io::copy(&mut file.take(cap + 1), &mut digest)? != size {
        return Err(io::Error::other("读取文件时文件大小发生变化"));
    }
    Ok(digest.finalize())
}

fn cli_path(path: &Path, suffix_len: usize) -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        use std::{
            ffi::OsString,
            os::windows::ffi::{OsStrExt, OsStringExt},
            path::{Component, Prefix},
        };
        let local = |path: &Path| {
            matches!(
                path.components().next(),
                Some(Component::Prefix(prefix))
                    if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            )
        };
        if !path.is_absolute() || !local(path) {
            return Err("RIFE Vulkan 只接受本地磁盘上的绝对路径".into());
        }
        real_dir(path).map_err(frame_io)?;
        let path = path.canonicalize().map_err(frame_io)?;
        if !local(&path) {
            return Err("RIFE Vulkan 只接受本地磁盘上的绝对路径".into());
        }
        // The legacy CLI appends forward slashes, which verbatim paths forbid.
        let wide: Vec<_> = path.as_os_str().encode_wide().collect();
        let dos = wide.strip_prefix(&[92, 92, 63, 92]).unwrap_or(&wide);
        if dos.len() + suffix_len >= 256 {
            return Err("RIFE Vulkan 路径过长，请缩短便携包或导出目录的路径".into());
        }
        Ok(PathBuf::from(OsString::from_wide(dos)))
    }
    #[cfg(not(windows))]
    {
        let _ = suffix_len;
        real_dir(path).map_err(frame_io)?;
        path.canonicalize().map_err(frame_io)
    }
}

#[derive(Clone, Copy)]
struct Grid {
    spec: RawSpec,
    frames: u64,
    in_step: u64,
    out_step: u64,
    bytes: usize,
}

impl Grid {
    fn new(spec: RawSpec, frames: u64) -> Result<Self, String> {
        let (in_step, out_step) = match spec.fps {
            15 => (1, 4),
            20 => (1, 3),
            24 => (2, 5),
            25 => (5, 12),
            30 => (1, 2),
            _ => return Err("RIFE Vulkan 仅支持 15、20、24、25 或 30 fps 输入".into()),
        };
        if !matches!(spec.format, RawFormat::Rgb24)
            || spec.width.min(spec.height) == 0
            || spec.width.max(spec.height) > 4096
            || u64::from(spec.width) * u64::from(spec.height) > MAX_PIXELS
        {
            return Err("RIFE Vulkan 要求有效的 RGB24 输入，像素总数不超过 4096×2160".into());
        }
        let bytes = spec.frame_bytes();
        if frames == 0
            || !frames.is_multiple_of(in_step)
            || (frames / in_step)
                .checked_mul(out_step)
                .and_then(|n| n.checked_mul(bytes as u64))
                .is_none()
        {
            return Err("RIFE 输入帧数无法对齐到 60 fps 时间网格".into());
        }
        Ok(Self {
            spec,
            frames,
            in_step,
            out_step,
            bytes,
        })
    }

    fn count(self, input: u64) -> u64 {
        (input / self.in_step) * self.out_step
    }

    fn sample(self, output: u64) -> (u64, bool) {
        let position = output * u64::from(self.spec.fps);
        (position / TARGET_FPS, position.is_multiple_of(TARGET_FPS))
    }

    fn batch(self, remaining: u64) -> (u64, u64) {
        // A whole rational quantum keeps every invocation on the same grid.
        // Non-final invocations stage one extra quantum of real right context.
        let quantum_bytes = (self.in_step + self.out_step) * png_cap(self.bytes);
        let limit = (384 * 1024 * 1024 / quantum_bytes).clamp(2, 32) * self.in_step;
        if remaining <= limit {
            (remaining, remaining)
        } else {
            (limit - self.in_step, limit)
        }
    }
}

fn frame_name(index: u64) -> String {
    format!("{index:08}.png")
}

fn png_cap(bytes: usize) -> u64 {
    let bytes = bytes as u64;
    bytes + bytes / 8 + 64 * 1024
}

fn write_png(path: &Path, spec: RawSpec, rgb: &[u8]) -> Result<(), String> {
    let file = File::create_new(path).map_err(frame_io)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), spec.width, spec.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(frame_io)?;
    writer.write_image_data(rgb).map_err(frame_io)?;
    writer.finish().map_err(frame_io)
}

fn read_png(path: &Path, grid: Grid, rgb: &mut [u8]) -> Result<(), String> {
    let cap = png_cap(grid.bytes);
    let (file, _) = open_capped(path, cap).map_err(frame_io)?;
    let mut decoder = png::Decoder::new(BufReader::new(file.take(cap)));
    decoder.set_limits(png::Limits {
        bytes: grid.bytes + 2 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().map_err(frame_io)?;
    let info = reader.info();
    if info.width != grid.spec.width
        || info.height != grid.spec.height
        || info.color_type != png::ColorType::Rgb
        || info.bit_depth != png::BitDepth::Eight
        || info.animation_control.is_some()
        || info.trns.is_some()
    {
        return Err(format!(
            "RIFE 输出帧 {} 不是预期尺寸的 RGB24 PNG",
            path.display()
        ));
    }
    reader.next_frame(rgb).map_err(frame_io)?;
    reader.finish().map_err(frame_io)
}

fn validate_sequence(dir: &Path, count: u64) -> Result<(), String> {
    let mut entries = 0;
    for entry in fs::read_dir(dir).map_err(frame_io)? {
        let entry = entry.map_err(frame_io)?;
        let name = entry.file_name();
        let index = name
            .to_str()
            .and_then(|name| name.strip_suffix(".png"))
            .and_then(|name| name.parse::<u64>().ok())
            .filter(|index| (1..=count).contains(index));
        if !index.is_some_and(|index| name == frame_name(index).as_str())
            || !entry.file_type().map_err(frame_io)?.is_file()
        {
            return Err("RIFE 输出包含意外文件或帧编号".into());
        }
        entries += 1;
    }
    if entries != count {
        return Err(format!(
            "RIFE 输出帧数不符：预期 {count} 帧，实际 {entries} 帧"
        ));
    }
    Ok(())
}

fn stitch(
    grid: Grid,
    emit: u64,
    staged: u64,
    dir: &Path,
    source: &mut impl Read,
    output: &mut impl Write,
    cancelled: &AtomicBool,
) -> Result<(), String> {
    validate_sequence(dir, grid.count(staged))?;
    let mut left = vec![0; grid.bytes];
    let mut right = vec![0; grid.bytes];
    let mut inferred = vec![0; grid.bytes];
    source.read_exact(&mut left).map_err(frame_io)?;
    source.read_exact(&mut right).map_err(frame_io)?;
    let mut current = 0;
    // The caller can pad a one-frame clip to a complete rational quantum.
    // Byte-identical neighbours are a hold, not a model-generated transition.
    let hold_pair =
        |left: &[u8], right: &[u8]| left == right || scene_change(left, right, grid.spec);
    let mut hold_interior = hold_pair(&left, &right);
    for index in 0..grid.count(staged) {
        check_cancelled(cancelled)?;
        // Check every file, including inference results discarded by the
        // exact-anchor, hold, and right-context policies below.
        read_png(&dir.join(frame_name(index + 1)), grid, &mut inferred)?;
        if index >= grid.count(emit) {
            continue;
        }
        let (at, anchor) = grid.sample(index);
        if at > current {
            std::mem::swap(&mut left, &mut right);
            current = at;
            if current + 1 < staged {
                source.read_exact(&mut right).map_err(frame_io)?;
                hold_interior = hold_pair(&left, &right);
            }
        }
        let hold = current + 1 == staged || anchor || hold_interior;
        output
            .write_all(if hold { &left } else { &inferred })
            .map_err(frame_io)?;
    }
    Ok(())
}

fn frame_io(error: impl std::fmt::Display) -> String {
    format!("RIFE 帧处理失败：{error}")
}

#[derive(Default)]
struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) {
        return Err("RIFE Vulkan 补帧已取消".into());
    }
    Ok(())
}

struct ReapChild(Child);

impl ReapChild {
    fn stop(&mut self) -> io::Result<()> {
        // A child that exited concurrently may reject kill; wait still reaps it.
        let _ = self.0.kill();
        self.0.wait().map(|_| ())
    }
}

impl Drop for ReapChild {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn run_child(
    command: &mut Command,
    cancelled: &AtomicBool,
    deadline: Duration,
) -> Result<(), String> {
    check_cancelled(cancelled)?;
    let mut child = ReapChild(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("无法启动 RIFE Vulkan 便携程序：{error}"))?,
    );
    let stderr = child.0.stderr.take().expect("stderr was piped");
    let started = Instant::now();
    // The blocking worker owns both this direct child and the scratch lease.
    // On cancellation it kills and reaps before releasing either directory.
    thread::scope(move |scope| {
        let read = thread::Builder::new()
            .spawn_scoped(scope, move || diagnostics(stderr))
            .map_err(|error| format!("无法读取 RIFE Vulkan 日志：{error}"))?;
        let completion = loop {
            if let Err(message) = check_cancelled(cancelled) {
                break Err(message);
            }
            if started.elapsed() >= deadline {
                break Err("RIFE Vulkan 处理超时，请检查显卡驱动或降低导出分辨率".into());
            }
            match child.0.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(error) => break Err(format!("无法等待 RIFE Vulkan 进程：{error}")),
            }
        };
        if completion.is_err() {
            child
                .stop()
                .map_err(|error| format!("无法结束 RIFE Vulkan 进程：{error}"))?;
        }
        let status = completion?;
        let (failed, log) = read
            .join()
            .map_err(|_| "RIFE Vulkan 日志线程异常")?
            .map_err(|error| format!("无法读取 RIFE Vulkan 日志：{error}"))?;
        if failed || !status.success() {
            return Err(format!(
                "RIFE Vulkan 补帧失败（{status}），请检查 Vulkan 显卡驱动和官方便携包：{}",
                String::from_utf8_lossy(&log).trim()
            ));
        }
        Ok(())
    })
}

fn diagnostics(mut stderr: impl Read) -> io::Result<(bool, Vec<u8>)> {
    let mut tail = Vec::with_capacity(8192);
    let mut buffer = [0; 4096];
    let mut failed = false;
    loop {
        let n = stderr.read(&mut buffer)?;
        if n == 0 {
            return Ok((failed, tail));
        }
        let check_from = tail.len().saturating_sub(64);
        tail.extend_from_slice(&buffer[..n]);
        if !failed {
            let check = tail[check_from..].to_ascii_lowercase();
            failed = [
                "invalid gpu device",
                "decode image ",
                "encode image ",
                " failed",
                "out of memory",
                "vk_error_",
            ]
            .iter()
            .any(|word| {
                check
                    .windows(word.len())
                    .any(|part| part == word.as_bytes())
            });
        }
        if tail.len() > 4096 {
            tail.drain(..tail.len() - 4096);
        }
    }
}

#[cfg(test)]
mod tests;
