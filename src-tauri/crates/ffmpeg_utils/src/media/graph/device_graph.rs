use super::{ffi, ffmpeg, filter, util, Device};
use std::{
    ffi::{CStr, CString},
    ptr,
};

#[derive(Default)]
struct Segment(*mut ffi::AVFilterGraphSegment);

impl Drop for Segment {
    fn drop(&mut self) {
        // SAFETY: the segment is owned here; filter contexts belong to the graph.
        unsafe { ffi::avfilter_graph_segment_free(&mut self.0) };
    }
}

#[derive(Default)]
struct Pads(*mut ffi::AVFilterInOut);

impl Drop for Pads {
    fn drop(&mut self) {
        // SAFETY: each list is returned to this caller by libavfilter.
        unsafe { ffi::avfilter_inout_free(&mut self.0) };
    }
}

/// The one-shot parser initializes filters before returning, which is too
/// late to attach a device for filters such as hwupload.
pub(super) fn parse(
    graph: &mut filter::Graph,
    device: &Device,
    script: &str,
    sources: &[String],
    sinks: &[(usize, String)],
) -> Result<(), String> {
    let script = CString::new(script).map_err(|_| "共享滤镜图含有 NUL 字符")?;
    let mut segment = Segment::default();
    let mut inputs = Pads::default();
    let mut outputs = Pads::default();
    // SAFETY: all calls operate on this live graph with the segment and lists
    // owned by RAII wrappers. The created filter contexts live in the graph.
    unsafe {
        check(ffi::avfilter_graph_segment_parse(
            graph.as_mut_ptr(),
            script.as_ptr(),
            0,
            &mut segment.0,
        ))?;
        check(ffi::avfilter_graph_segment_create_filters(segment.0, 0))?;
        device.attach(graph)?;
        check(ffi::avfilter_graph_segment_apply(
            segment.0,
            0,
            &mut inputs.0,
            &mut outputs.0,
        ))?;
    }
    for (pads, input) in [(inputs, true), (outputs, false)] {
        let mut cursor = pads.0;
        // SAFETY: nodes and NUL-terminated labels are owned by `pads`. The
        // matching filter context and pad index were created on this graph.
        while let Some(pad) = unsafe { cursor.as_ref() } {
            let name = if pad.name.is_null() {
                return Err("共享硬件滤镜图存在无标签的端口".into());
            } else {
                unsafe { CStr::from_ptr(pad.name) }.to_bytes()
            };
            let allowed = if input {
                sources.iter().any(|source| source.as_bytes() == name)
            } else {
                sinks.iter().any(|(_, sink)| sink.as_bytes() == name)
            };
            let external = if allowed {
                unsafe { ffi::avfilter_graph_get_filter(graph.as_mut_ptr(), pad.name) }
            } else {
                ptr::null_mut()
            };
            if external.is_null() || pad.pad_idx < 0 {
                return Err(format!(
                    "共享硬件滤镜图端口无效：{}",
                    String::from_utf8_lossy(name)
                ));
            }
            let index = pad.pad_idx as u32;
            check(unsafe {
                if input {
                    ffi::avfilter_link(external, 0, pad.filter_ctx, index)
                } else {
                    ffi::avfilter_link(pad.filter_ctx, index, external, 0)
                }
            })?;
            cursor = pad.next;
        }
    }
    Ok(())
}

fn check(result: i32) -> Result<(), String> {
    if result < 0 {
        Err(util::error(
            "解析共享滤镜图失败",
            ffmpeg::Error::from(result),
        ))
    } else {
        Ok(())
    }
}
