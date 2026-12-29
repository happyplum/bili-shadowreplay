# native-overlay

This crate renders editable Bilibili covers, provides JPEG contact sheets for MCP, and wraps shared Vulkan images for hardware video encoding.

## Covers and project previews

- `cover::Project::render` uses the project's embedded background, stickers, framing and text to produce separate 16:9 and 4:3 JPEG files. The editor and native renderer share the style, card layout and icon definitions in `src/`.
- `cover::design` turns a frame and title into an editable project. Skia uses installed fonts and system fallbacks. Use the same fonts on each computer for consistent results.
- `cover::PreviewFrame` scales a decoded main-track JPEG onto a black canvas, reads its luminance, and places tiles on a contact sheet without re-encoding each tile.

## Hardware encoding

The optional `vulkan` feature wraps the application's Vulkan device and frame-pool images. The caller owns synchronization, keeps the device alive and retains each frame until the encoder has finished. The renderer returns the submitted image layout and queue family, enabling the next GPU operation to use the same texture.

The hardware probe draws a known translucent patch and inspects decoded samples from a short test video. This catches drivers that produce blank or incorrectly converted frames despite reporting a successful encode. Production jobs pass `None` in place of the probe image. CPU readback for the probe uses tightly packed straight RGBA.

## Building

Use the workspace lockfile and the platform setup in [the native rendering guide](../../../docs/development/native-overlay.md). On Windows, the desktop launcher prepares the matching Skia archive. When invoking Cargo directly, set `SKIA_BINARIES_URL` to the URL printed by `node scripts/prepare-windows-skia.mjs` and run `cargo test --manifest-path src-tauri/Cargo.toml -p native-overlay --features vulkan`. The CPU-only variant uses the archive from `node scripts/prepare-windows-skia.mjs --cpu` and omits the Vulkan feature.

Linux uses a source build with `FORCE_SKIA_BUILD=1`, `SKIA_USE_SYSTEM_LIBRARIES=1` and the system HarfBuzz subset library.
