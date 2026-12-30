# MPEG-TS probe fixtures

These files exercise local H.264 metadata and frame decoding with and without
SPS/PPS parameters. The source is 0.4 seconds of generated black video at 25 FPS.

Generated using FFmpeg 9.0.2:

```sh
ffmpeg -f lavfi -i color=black:s=64x48:r=25:d=0.4 -c:v libx264 -preset ultrafast -g 10 -f mpegts probe-h264.ts
```

`probe-h264-no-parameters.ts` is derived from `probe-h264.ts` by replacing its
two Annex B SPS/PPS NAL headers with filler NAL headers. The packet layout and
timestamps stay intact. This models a file with a detectable stream
and duration but no decodable video parameters:

```python
import pathlib
import re

source = pathlib.Path("probe-h264.ts").read_bytes()
fragment, count = re.subn(b"\x00\x00\x01[\x67\x68]", b"\x00\x00\x01\x0c", source)
assert count == 2
pathlib.Path("probe-h264-no-parameters.ts").write_bytes(fragment)
```
