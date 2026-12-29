//! Packet clock and metadata mapping shared by media exports and audio previews.

use ffmpeg_next::packet::Mut;
use ffmpeg_next::{self as ffmpeg, codec, ffi, format, Dictionary, Packet, Rational};

use super::native_error;

/// Per-stream rescaling state used by fftools' audio streamcopy. Callers apply
/// their demux timestamp offset before this mapping. Coarse FLV clocks need
/// sample-grid recovery rather than independently rounding every packet.
pub(crate) struct AudioPacketClock {
    last: i64,
}

impl AudioPacketClock {
    pub(crate) fn new() -> Self {
        Self {
            last: ffi::AV_NOPTS_VALUE,
        }
    }

    pub(crate) fn rescale(
        &mut self,
        packet: &mut Packet,
        input_base: Rational,
        output_base: Rational,
        parameters: &codec::Parameters,
    ) -> Result<(), String> {
        let raw = unsafe { &*parameters.as_ptr() };
        if input_base.numerator() <= 0
            || input_base.denominator() <= 0
            || output_base.numerator() <= 0
            || output_base.denominator() <= 0
            || raw.sample_rate <= 0
        {
            return Err("音频包时基或采样率无效".into());
        }
        let mut duration = unsafe {
            ffi::av_get_audio_frame_duration2(parameters.as_ptr().cast_mut(), packet.size() as i32)
        };
        if duration == 0 {
            duration = raw.frame_size;
        }
        if duration < 0 {
            return Err("音频包样本长度无效".into());
        }
        if let Some(dts) = packet.dts() {
            let dts = unsafe {
                ffi::av_rescale_delta(
                    input_base.into(),
                    dts,
                    ffi::AVRational {
                        num: 1,
                        den: raw.sample_rate,
                    },
                    duration,
                    &mut self.last,
                    output_base.into(),
                )
            };
            packet.set_dts(Some(dts));
            packet.set_pts(Some(dts));
            let duration = unsafe {
                ffi::av_rescale_q(packet.duration(), input_base.into(), output_base.into())
            };
            packet.set_duration(duration);
        } else {
            packet.rescale_ts(input_base, output_base);
        }
        unsafe {
            (*packet.as_mut_ptr()).time_base = output_base.into();
        }
        Ok(())
    }
}

pub(crate) fn copy_chapters(
    input: &format::context::Input,
    output: &mut format::context::Output,
    origin: i64,
) -> Result<(), String> {
    for chapter in input.chapters() {
        let offset = if origin == ffi::AV_NOPTS_VALUE {
            0
        } else {
            unsafe {
                ffi::av_rescale_q(
                    origin,
                    ffi::AVRational {
                        num: 1,
                        den: ffi::AV_TIME_BASE,
                    },
                    chapter.time_base().into(),
                )
            }
        };
        if chapter.end() < offset {
            continue;
        }
        let start = chapter
            .start()
            .checked_sub(offset)
            .ok_or("音频章节时间戳溢出")?
            .max(0);
        let end = chapter
            .end()
            .checked_sub(offset)
            .ok_or("音频章节时间戳溢出")?;
        let mut copied = output
            .add_chapter(chapter.id(), chapter.time_base(), start, end, "")
            .map_err(|error| native_error("复制音频章节失败", error))?;
        // add_chapter's mandatory title must not invent a tag for an untitled
        // source chapter. Copy its complete dictionary instead.
        unsafe {
            ffi::av_dict_free(&mut (*copied.as_mut_ptr()).metadata);
            let result = ffi::av_dict_copy(
                &mut (*copied.as_mut_ptr()).metadata,
                chapter.metadata().as_ptr(),
                0,
            );
            if result < 0 {
                return Err(native_error(
                    "复制音频章节标签失败",
                    ffmpeg::Error::from(result),
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn input_metadata(
    input: &format::context::Input,
    index: usize,
) -> Result<(Dictionary<'static>, Dictionary<'static>), String> {
    let global = input
        .metadata()
        .iter()
        .filter(|(key, _)| {
            ![
                "creation_time",
                "company_name",
                "product_name",
                "product_version",
            ]
            .iter()
            .any(|removed| key.eq_ignore_ascii_case(removed))
        })
        .collect();
    let metadata = input
        .stream(index)
        .ok_or("找不到音轨")?
        .metadata()
        .iter()
        .collect();
    Ok((global, metadata))
}
