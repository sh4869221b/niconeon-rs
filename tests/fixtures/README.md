Synthetic 8-second 320×180 H.264 clip. No audio or third-party footage.

Recreate with FFmpeg (libx264) from the repository root.

```sh
ffmpeg -hide_banner -loglevel error -f lavfi -i "nullsrc=s=320x180:r=15:d=8,geq=lum='40+mod(N*2,120)':cb=148:cr=98" -an -c:v libx264 -preset medium -profile:v baseline -pix_fmt yuv420p -g 30 -movflags +faststart -map_metadata -1 tests/fixtures/clock.mp4
```
