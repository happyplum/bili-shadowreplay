#!/usr/bin/env bash
set -euo pipefail

# Exercise the native image decoder and encoder from the installed layout,
# with no SDK loader path and no FFmpeg command-line dependencies.
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
cargo test --manifest-path src-tauri/Cargo.toml -p ffmpeg_utils --lib --locked \
  --no-run --message-format=json > "$root/build.json"
binary=$(node --input-type=module - "$root/build.json" <<'NODE'
import fs from "node:fs";
const artifacts = fs.readFileSync(process.argv[2], "utf8").trim().split("\n").map(JSON.parse)
  .filter(entry => entry.reason === "compiler-artifact" && entry.target.name === "ffmpeg_utils" && entry.executable);
if (artifacts.length !== 1) throw new Error("Expected one ffmpeg_utils test executable");
console.log(artifacts[0].executable);
NODE
)
mkdir -p "$root/usr/bin"
cp "$binary" "$root/usr/bin/media-tests"
runtime="$root/usr/lib/bili-shadowreplay/ffmpeg-runtime"
node scripts/bundle-linux-ffmpeg.mjs --binary "$root/usr/bin/media-tests" --runtime "$runtime"
node scripts/bundle-linux-ffmpeg.mjs --verify --binary "$root/usr/bin/media-tests" --runtime "$runtime"
# libaom is a distro shared library outside the SDK prefix. The bundler must
# have copied it; registration is checked by the probe below.
libaom=$(find "$runtime" -name 'libaom.so.*' -type f -print -quit)
test -n "$libaom"
env -u LD_LIBRARY_PATH -u LD_PRELOAD "$root/usr/bin/media-tests" image::tests:: --skip matches_cli

# Model GTK loading a shared dependency before FFmpeg. With only RUNPATH,
# this indirect edge selects the system FriBidi even though we bundled it.
cat > "$root/parent.c" <<'C'
extern const char *fribidi_version_info;
const char *parent_version(void) { return fribidi_version_info; }
C
cat > "$root/probe.c" <<'C'
#include <stdio.h>
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
extern const char *parent_version(void);
int main(void) {
  if (!parent_version() || !avformat_version()) return 1;
  if (!avcodec_find_decoder_by_name("libdav1d")) {
    fprintf(stderr, "bundled closure lacks libdav1d decoder\n");
    return 1;
  }
  if (!avcodec_find_encoder_by_name("libaom-av1")) {
    fprintf(stderr, "bundled closure lacks libaom-av1 encoder\n");
    return 1;
  }
  return 0;
}
C
cc -shared -fPIC "$root/parent.c" -lfribidi -o "$root/libparent.so"
cc "$root/probe.c" "$root/libparent.so" $(pkg-config --cflags --libs libavformat libavcodec) -o "$root/usr/bin/probe"
node scripts/bundle-linux-ffmpeg.mjs --binary "$root/usr/bin/probe" --runtime "$runtime"
node scripts/bundle-linux-ffmpeg.mjs --verify --binary "$root/usr/bin/probe" --runtime "$runtime"
libaom=$(find "$runtime" -name 'libaom.so.*' -type f -print -quit)
test -n "$libaom"
env -u LD_LIBRARY_PATH -u LD_PRELOAD "$root/usr/bin/probe"
