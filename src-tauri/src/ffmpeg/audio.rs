use std::path::Path;

pub(crate) use ffmpeg_utils::AudioTiming;
use ffmpeg_utils::{encode_flac_preview, probe_media, AudioRange, AudioStreamMetadata};

/// The timing of a file's first sound stream; `None` without one.
pub(crate) async fn probe_audio_timing(file: &Path) -> Result<Option<AudioTiming>, String> {
    Ok(probe_media(file)
        .await?
        .audio
        .as_ref()
        .and_then(audio_timing))
}

fn audio_timing(audio: &AudioStreamMetadata) -> Option<AudioTiming> {
    let sample_rate = audio.sample_rate;
    if sample_rate == 0 {
        return None;
    }
    let start = audio.start_time.unwrap_or(0.0);
    Some(AudioTiming {
        sample_rate,
        start: (start * f64::from(sample_rate)).round() as i64,
        aac: audio.codec == "aac",
    })
}

/// Cut `duration` seconds from file playback time `start` as 48 kHz stereo
/// 16-bit FLAC for the editor's preview, decoded from up to `pre_roll`
/// seconds before so that its first samples are as in the whole file.
pub(crate) async fn extract_preview_audio(
    file: &Path,
    timing: AudioTiming,
    start: f64,
    duration: f64,
    pre_roll: f64,
    output_path: &Path,
) -> Result<(), String> {
    encode_flac_preview(
        file,
        output_path,
        timing,
        AudioRange { start, duration },
        pre_roll,
    )
    .await
}

/// Get the container duration in whole seconds, rounding up for audio chunks.
#[cfg(test)]
pub(crate) async fn get_audio_duration(file: &Path) -> Result<u64, String> {
    probe_media(file)
        .await?
        .container_duration
        .map(|seconds| seconds.ceil() as u64)
        .ok_or_else(|| "Failed to read container duration".to_string())
}

#[cfg(test)]
mod preview_audio_tests {
    use super::*;

    #[test]
    fn audio_timing_identifies_the_first_sample_and_aac_frame_grid() {
        let aac = audio_timing(&AudioStreamMetadata {
            codec: "aac".to_string(),
            sample_rate: 48000,
            channels: 2,
            start_time: Some(0.0),
        });
        assert_eq!(
            aac,
            Some(AudioTiming {
                sample_rate: 48000,
                start: 0,
                aac: true,
            })
        );
        // The priming an MP3 encoder leaves.
        let mp3 = audio_timing(&AudioStreamMetadata {
            codec: "mp3".to_string(),
            sample_rate: 44100,
            channels: 2,
            start_time: Some(0.025057),
        })
        .unwrap();
        assert_eq!((mp3.start, mp3.aac), (1105, false));
        let unknown = audio_timing(&AudioStreamMetadata {
            codec: "opus".to_string(),
            sample_rate: 48000,
            channels: 2,
            start_time: None,
        })
        .unwrap();
        assert_eq!(unknown.start, 0);
        assert_eq!(
            audio_timing(&AudioStreamMetadata {
                codec: "aac".to_string(),
                sample_rate: 0,
                channels: 0,
                start_time: None,
            }),
            None
        );
    }

    #[tokio::test]
    async fn native_audio_probe_keeps_sample_rate_duration_and_silent_video_behavior() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
        let wav = fixtures.join("audio/test.wav");
        assert_eq!(
            probe_audio_timing(&wav).await.unwrap(),
            Some(AudioTiming {
                sample_rate: 16000,
                start: 0,
                aac: false,
            })
        );
        assert_eq!(get_audio_duration(&wav).await.unwrap(), 84);
        assert_eq!(
            probe_audio_timing(&fixtures.join("video/test.mp4"))
                .await
                .unwrap(),
            None
        );
    }
}
