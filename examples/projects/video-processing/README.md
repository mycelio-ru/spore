# Video processing

[Guide](../../../docs/guides/video-processing.md)

With Spore and FFmpeg including `libx264` installed, run these commands from this directory. Generate the input only once.

```sh
ffmpeg -v error -f lavfi -i testsrc2=size=320x180:rate=10 -frames:v 20 -c:v libx264 source.mkv
spore serve
```

Expect `Recorded 20 frames`. Press Ctrl+C and open `marked.mkv`. Each frame has a white rectangle and a frame number. Move the existing output aside before repeating the run.
