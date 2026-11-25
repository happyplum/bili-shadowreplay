#!/usr/bin/env bash
set -euo pipefail

prefix=${1:?Usage: build.sh INSTALL_PREFIX}
source_dir=$(mktemp -d)
trap 'rm -rf "$source_dir"' EXIT
minimum=$(node -p "JSON.parse(require('fs').readFileSync('src-tauri/tauri.macos.conf.json', 'utf8')).bundle.macOS.minimumSystemVersion")
codec_cflags=""
codec_ldflags=""
codec_pkg_config=""
for formula in lame opus x264 x265 dav1d; do
  dependency=$(brew --prefix "$formula")
  codec_cflags="$codec_cflags -I$dependency/include"
  codec_ldflags="$codec_ldflags -L$dependency/lib"
  codec_pkg_config="$dependency/lib/pkgconfig:$codec_pkg_config"
done

# Not Homebrew aom. Its formula forces CONFIG_TUNE_VMAF and shared libvmaf,
# and publishes no Intel macOS bottle; tahoe/golden_gate bottles can also
# require a newer OS than minimumSystemVersion. This tree is shared, has
# tools/tests/docs off, and is built for the same deployment minimum.
# Runtime CPU detection stays on so the dylib is not pinned to the runner CPU.
aom_version=3.15.3
aom_archive="$source_dir/libaom.tar.gz"
curl --fail --location --retry 3 --connect-timeout 20 --max-time 180 \
  "https://storage.googleapis.com/aom-releases/libaom-${aom_version}.tar.gz" \
  --output "$aom_archive"
echo "12c01dc731ed7b5a999e28120b45bf58a002ba3435a4ba2cfbc1e084a27c9c04  $aom_archive" | shasum -a 256 --check
tar -xzf "$aom_archive" -C "$source_dir"
aom_src="$source_dir/libaom-${aom_version}"
# Keep the app's bundled notices in sync with the pinned source, apart from
# upstream's trailing blank lines.
diff -u -B "$aom_src/LICENSE" src-tauri/licenses/AOM-LICENSE
diff -u -B "$aom_src/PATENTS" src-tauri/licenses/AOM-PATENTS
export MACOSX_DEPLOYMENT_TARGET="$minimum"
cmake -S "$aom_src" -B "$source_dir/aom-build" \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$prefix" \
  -DCMAKE_INSTALL_NAME_DIR="$prefix/lib" \
  -DCMAKE_MACOSX_RPATH=OFF \
  -DCMAKE_OSX_DEPLOYMENT_TARGET="$minimum" \
  -DCMAKE_C_FLAGS="-mmacosx-version-min=$minimum" \
  -DCMAKE_CXX_FLAGS="-mmacosx-version-min=$minimum" \
  -DCMAKE_SHARED_LINKER_FLAGS="-Wl,-headerpad_max_install_names -mmacosx-version-min=$minimum" \
  -DBUILD_SHARED_LIBS=ON \
  -DENABLE_APPS=OFF \
  -DENABLE_DOCS=OFF \
  -DENABLE_EXAMPLES=OFF \
  -DENABLE_TESTDATA=OFF \
  -DENABLE_TESTS=OFF \
  -DENABLE_TOOLS=OFF \
  -DENABLE_NASM=ON \
  -DCONFIG_TUNE_VMAF=0 \
  -DCONFIG_RUNTIME_CPU_DETECT=1
cmake --build "$source_dir/aom-build" --parallel "$(sysctl -n hw.logicalcpu)"
cmake --install "$source_dir/aom-build"
mkdir -p "$prefix/share/aom"
cp "$aom_src/LICENSE" "$aom_src/PATENTS" "$prefix/share/aom/"
codec_cflags="$codec_cflags -I$prefix/include"
codec_ldflags="$codec_ldflags -L$prefix/lib"
codec_pkg_config="$prefix/lib/pkgconfig:$codec_pkg_config"
export PKG_CONFIG_PATH="$codec_pkg_config${PKG_CONFIG_PATH:-}"

mkdir -p "$source_dir/ffmpeg"
archive="$source_dir/ffmpeg.tar.gz"
curl --fail --location --retry 3 --connect-timeout 20 --max-time 180 \
  https://codeload.github.com/FFmpeg/FFmpeg/tar.gz/refs/tags/n9.0.2 \
  --output "$archive"
echo "6e374ed621e48faa40639307dff48ba6fe574a509977956d2cce9669b7cc27e9  $archive" | shasum -a 256 --check
tar -xzf "$archive" -C "$source_dir/ffmpeg" --strip-components=1
cd "$source_dir/ffmpeg"

# Avoid ffmpeg-full's unrelated OCR/ML dependencies, whose current bottles can
# require a newer macOS patch release. Keep all built-in codecs and filters,
# the application's external codecs, native TLS and Vulkan/VideoToolbox.
./configure \
  --prefix="$prefix" \
  --cc=clang --cxx=clang++ \
  --disable-autodetect --disable-debug --disable-doc --disable-ffplay \
  --disable-static --enable-shared \
  --enable-gpl --enable-version3 \
  --enable-libmp3lame --enable-libopus --enable-libx264 --enable-libx265 \
  --enable-libdav1d --enable-libaom \
  --disable-decoder=libaom_av1 \
  --enable-securetransport --enable-zlib \
  --enable-vulkan --enable-videotoolbox --enable-audiotoolbox \
  --extra-cflags="-mmacosx-version-min=$minimum -I$(brew --prefix vulkan-headers)/include$codec_cflags" \
  --extra-ldflags="-mmacosx-version-min=$minimum$codec_ldflags"
make -j"$(sysctl -n hw.logicalcpu)"
make install
