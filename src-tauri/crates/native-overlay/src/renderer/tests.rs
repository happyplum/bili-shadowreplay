use super::*;
use skia_safe::EncodedImageFormat;

fn pixel_chunks(bytes: &[u8]) -> &[[u8; 4]] {
    let (pixels, remainder) = bytes.as_chunks::<4>();
    assert!(remainder.is_empty(), "incomplete pixel");
    pixels
}

#[test]
#[should_panic(expected = "incomplete pixel")]
fn pixel_chunks_rejects_partial_pixels() {
    pixel_chunks(&[0; 5]);
}

fn bbox(data: &[u8], w: usize) -> Option<(usize, usize, usize, usize)> {
    let mut r = (usize::MAX, usize::MAX, 0, 0);
    for (i, p) in pixel_chunks(data).iter().enumerate() {
        if p[3] > 8 {
            r.0 = r.0.min(i % w);
            r.1 = r.1.min(i / w);
            r.2 = r.2.max(i % w);
            r.3 = r.3.max(i / w);
        }
    }
    (r.0 != usize::MAX).then_some(r)
}

#[test]
fn safe_allocation_and_invalid_input_bounds() {
    assert!(Renderer::new(0, 1080, None).is_err());
    assert!(Renderer::new(u32::MAX, 1080, None).is_err());
    assert!(raster_bytes(16384.0, 16384.0, MAX_FRAME_BYTES).is_err());
    let mut r = Renderer::new(64, 64, None).unwrap();
    assert!(r.frame(f64::NAN).is_err());
    assert_eq!(r.frame(0.0).unwrap(), vec![0; 64 * 64 * 4]);
}

#[test]
fn image_artwork_is_contained_and_centered_in_reserved_footprint() {
    let path = std::env::temp_dir().join(format!(
        "native-overlay-image-contain-{}.png",
        std::process::id()
    ));
    let mut s = surface(16, 4, MAX_IMAGE_BYTES).unwrap();
    s.canvas().clear(Color::RED);
    fs::write(
        &path,
        s.image_snapshot()
            .encode(None, EncodedImageFormat::PNG, None)
            .unwrap()
            .as_bytes(),
    )
    .unwrap();
    let input = ProbeImage {
        path: path.clone(),
        start: 0.0,
        end: 1.0,
        position: (0.0, 0.0),
        width: 320.0,
        height: 160.0,
        opacity: 1.0,
    };
    let mut r = Renderer::new(192, 108, Some(input)).unwrap();
    assert_eq!(bbox(&r.frame(0.0).unwrap(), 192), Some((0, 4, 31, 11)));
    fs::remove_file(path).unwrap();
}

#[test]
fn probe_position_alpha_and_end_boundary() {
    let path = std::env::temp_dir().join(format!(
        "native-overlay-image-test-{}.png",
        std::process::id()
    ));
    let mut s = surface(8, 8, MAX_IMAGE_BYTES).unwrap();
    s.canvas().clear(Color::RED);
    fs::write(
        &path,
        s.image_snapshot()
            .encode(None, EncodedImageFormat::PNG, None)
            .unwrap()
            .as_bytes(),
    )
    .unwrap();
    let input = ProbeImage {
        path: path.clone(),
        start: 0.0,
        end: 2.0,
        position: (480.0, 270.0),
        width: 192.0,
        height: 192.0,
        opacity: 0.5,
    };
    let mut r = Renderer::new(192, 108, Some(input)).unwrap();
    let data = r.frame(1.0).unwrap();
    let b = bbox(&data, 192).unwrap();
    assert_eq!((b.0, b.1), (48, 27));
    assert!(pixel_chunks(&data)
        .iter()
        .any(|p| p[0] == 255 && (127..=128).contains(&p[3])));
    assert!(r.frame(2.0).unwrap().iter().all(|v| *v == 0));
    fs::remove_file(path).unwrap();
    assert_eq!(r.frame(0.0).unwrap(), data);
}
