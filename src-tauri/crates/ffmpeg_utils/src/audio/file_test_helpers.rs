use std::{
    f64::consts::TAU,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(super) fn pcm_wav(path: &Path, rate: u32, channels: u16, frames: usize) {
    let bytes = (frames * usize::from(channels) * 2) as u32;
    let mut data = Vec::with_capacity(44 + bytes as usize);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(36 + bytes).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&channels.to_le_bytes());
    data.extend_from_slice(&rate.to_le_bytes());
    data.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    data.extend_from_slice(&(channels * 2).to_le_bytes());
    data.extend_from_slice(&16u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&bytes.to_le_bytes());
    for index in 0..frames {
        for channel in 0..channels {
            let time = index as f64 / f64::from(rate);
            let frequency = 300.0 + f64::from(channel) * 211.0;
            let sample = (12_000.0 * (TAU * (frequency * time + 800.0 * time * time)).sin()) as i16;
            data.extend_from_slice(&sample.to_le_bytes());
        }
    }
    fs::write(path, data).unwrap();
}

pub(super) fn pcm_s16le_samples(bytes: &[u8]) -> Vec<i16> {
    let (samples, remainder) = bytes.as_chunks::<2>();
    assert!(remainder.is_empty(), "incomplete 16-bit PCM sample");
    samples.iter().copied().map(i16::from_le_bytes).collect()
}

pub(crate) async fn assert_cancelled_media<F, Fut>(encode: F, extension: &str, prefix: &str)
where
    F: FnOnce(PathBuf, PathBuf) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    struct AbortOnDrop(tokio::task::AbortHandle);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.wav");
    pcm_wav(&source, 16_000, 1, 160_000);
    let mut data = fs::read(&source).unwrap();
    data[4..8].copy_from_slice(&999_999_992u32.to_le_bytes());
    data[40..44].copy_from_slice(&999_999_956u32.to_le_bytes());
    let output = directory.path().join(format!("kept.{extension}"));
    fs::write(&output, b"previous output").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let mut server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut bytes = [0; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = socket.read(&mut bytes).await.unwrap();
            assert!(read > 0 && request.len() < 16 * 1024);
            request.extend_from_slice(&bytes[..read]);
        }
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: 1000000000\r\nConnection: close\r\n\r\n").await.unwrap();
        socket.write_all(&data).await.unwrap();
        let _ = ready_tx.send(());
        socket.read(&mut bytes).await
    });
    let _server_guard = AbortOnDrop(server.abort_handle());
    let url = PathBuf::from(format!("http://{address}/stalled.wav"));
    let target = output.clone();
    let task = tokio::spawn(async move { encode(url, target).await });
    let _task_guard = AbortOnDrop(task.abort_handle());
    tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .unwrap()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if fs::read_dir(directory.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(prefix)
        }) {
            break;
        }
        assert!(!task.is_finished());
        assert!(
            Instant::now() < deadline,
            "encoder did not begin its temporary output"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let closed = tokio::time::timeout(Duration::from_secs(5), &mut server)
        .await
        .unwrap()
        .unwrap();
    // Closing a socket with unread buffered input may send RST instead of FIN.
    assert!(
        matches!(closed, Ok(0))
            || matches!(closed, Err(error) if matches!(error.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted))
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let partial = fs::read_dir(directory.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(prefix)
        });
        if !partial {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "cancelled worker retained its temporary output"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fs::read(&output).unwrap(), b"previous output");
    assert!(fs::read_dir(directory.path()).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(prefix)));
}

pub(super) fn has_cli() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(super) fn cli(args: &[&str], output: &Path) {
    let result = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y"])
        .args(args)
        .arg(output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
