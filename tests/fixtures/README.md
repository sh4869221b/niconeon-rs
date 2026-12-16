8 秒、320×180 の合成 H.264 映像に、無音の AAC ステレオトラックを加えたテスト用 MP4 です。外部の映像や音源は含みません。

リポジトリのルートから FFmpeg（libx264）で生成できます。

```sh
ffmpeg -hide_banner -loglevel error -f lavfi -i "nullsrc=s=320x180:r=15:d=8,geq=lum='40+mod(N*2,120)':cb=148:cr=98" -f lavfi -i "anullsrc=r=48000:cl=stereo:d=8" -c:a aac -b:a 64k -c:v libx264 -preset medium -profile:v baseline -pix_fmt yuv420p -g 30 -movflags +faststart -map_metadata -1 tests/fixtures/clock.mp4
```
