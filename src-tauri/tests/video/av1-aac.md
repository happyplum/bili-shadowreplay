`av1-aac.mp4` contains a generated test pattern (320x180, 24 fps, 2.0 s, AV1)
and a generated 440 Hz mono AAC tone. It contains no third-party media. Native
tests re-encode the picture with libx264 and copy the audio, including a
one-second trim, without an AV1 encoder at test time.

Reproduce with:

```sh
ffmpeg -f lavfi -i testsrc=size=320x180:rate=24:duration=2 \
  -f lavfi -i sine=frequency=440:sample_rate=44100:duration=2 \
  -c:v libaom-av1 -cpu-used 8 -crf 32 -b:v 0 -g 48 -pix_fmt yuv420p \
  -c:a aac -ac 1 -b:a 64k -shortest -y av1-aac.mp4
```
