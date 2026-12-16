# Niconeon Rust

Windows 11 x64 用のローカル動画プレーヤーです。動画をドロップすると再生が始まり、ファイル名に含まれるニコニコ動画の ID から公開コメントを取得して、映像に重ねて流します。

## 試す

1. [Windows のビルド一覧](https://github.com/sh4869221b/niconeon-rs/actions/workflows/windows.yml?query=branch%3Amain)から、成功した最新の実行を開きます。
2. **Artifacts** の **niconeon-rs-windows-x64** をダウンロードして ZIP を展開します。GitHub へのサインインが必要です。試用用の未署名ビルドで、保存期間は 30 日です。
3. `niconeon-rs.exe` を起動し、エクスプローラーから動画ファイルをウィンドウにドロップします。まずは H.264 / AAC の MP4 をおすすめします。

| 操作 | 動作 |
| --- | --- |
| 動画をドロップ | 先頭の 1 ファイルを再生。別の動画をドロップすると切り替え |
| Space または画面をクリック | 映像と弾幕を一時停止・再開。終了後は先頭から再生 |
| ウィンドウのサイズ変更 | 縦横比を保って映像と弾幕の表示領域を調整 |

**ファイル名の例**

- `タイトル [sm9].mp4`、`nm123_動画.mp4`、`作品名（SO456）.mp4` のように、ID とタイトルを空白・括弧・記号で区切ります。
- 対応する ID は `sm`、`nm`、`so` と正の半角整数です。拡張子とフォルダー名は判定に使いません。
- `映像.mp4`、`作品sm9.mp4` や `sm9_so10.mp4` など、ID がない場合や異なる ID が複数ある場合は通信せずローカル再生します。

## コメントと通信

映像の最初のフレームが開けた後、バックグラウンドでニコニコ動画のゲスト向け動画情報とコメントを各 1 回取得します。送信先は HTTPS の `www.nicovideo.jp` と `public.nvcomment.nicovideo.jp` です。送るのは動画 ID、リクエストごとの識別子、公開コメント要求に必要なスレッド情報などです。動画ファイル、ファイル名、フォルダー名は送信しません。ログイン、Cookie、自動認証、コメント投稿、動画本体のダウンロードは行いません。

取得状況は画面下部に表示します。地域やアクセス条件、サービスの仕様変更、通信障害などでコメントを取得できないときも、動画はそのまま再生できます。返されたコメントと一時的なスレッド情報はメモリー内で扱い、アプリは本文やキーをファイルに保存しません。

- 弾幕は Media Foundation の再生位置と `vposMs` に合わせて右から左に約 4 秒かけて流れます。取得が遅れた場合、表示時間を過ぎたものは遡って流しません。
- 最大 12 段、各コメントは先頭 128 文字までの黒い縁取りの付いた白文字です。重なりを避けられないものは間引きます。件数は取得後に表示対象となった件数で、実際に画面を通過する数と異なることがあります。
- 色・位置などのコマンド再現、過去ログの全件取得、ログインが必要な動画、ストリーミングには対応していません。
- 通信仕様の参考資料は[非公式の動画情報 API 資料](https://niconicolibs.github.io/api/other/index.html)と[ゲスト取得の公開実装](https://github.com/yt-dlp/yt-dlp/blob/master/yt_dlp/extractor/niconico.py)です。サービス公式のサポート対象ではありません。

## 動作環境と制約

Windows 標準の Media Foundation で再生可能なファイルが対象です。拡張子は `.mp4`、`.m4v`、`.mov`、`.wmv`、`.avi`、`.mkv`、`.webm` を受け付けます。実際に再生できる映像・音声形式はインストール済みのコーデックに依存します。Windows N エディションなどではメディア機能の追加が必要です。ネットワークの UNC パス、URL、プレイリストは対象外です。

Win32 の `WM_DROPFILES` でパスを受け取り、Media Foundation の Media Engine でローカルのバイトストリームを再生します。デコードしたフレームは WIC のビットマップを経由し、Direct3D 11 のスワップチェーンに Direct2D と DirectWrite で合成します。高解像度動画の性能は未調整です。

## ソースからビルド

Windows x64 用の Rust stable（MSVC）、Visual Studio の C++ ビルドツール、Windows SDK を用意します。

```powershell
cargo build --release --locked
.\target\release\niconeon-rs.exe
```

試用 ZIP の `source.txt` にはコミット、Git ツリー、Actions 実行 ID を収録しています。展開先で `Get-FileHash .\niconeon-rs.exe -Algorithm SHA256` を実行し、`SHA256SUMS` と照合できます。

## テスト

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --release --locked -- --nocapture
```

通常のテストは外部サービスに接続しません。WinHTTP の要求ヘッダー、本文、UTF-8 応答の処理とリダイレクト拒否は、テスト時だけ有効なローカルサーバーで検証します。Windows では[合成 MP4](tests/fixtures/README.md)（H.264 映像と無音の AAC ステレオトラック）を実際のウィンドウにドロップ通知で渡し、合成したゲスト応答から弾幕を表示します。画面への提示直前に D3D11 の画素を読み戻し、映像の進行、音声トラックの認識、文字の移動と消失、停止・再開、サイズ変更、終了後の再生、別動画への切り替え、通信失敗時の継続を確認します。CI では試用 EXE も別プロセスで起動し、ID のない動画でドロップと停止・再開を確認します。音声の試聴、実機でのマウスドラッグ、公開サービスの可用性はこの試験に含みません。

公開ゲスト経路を確認する場合は、次のテストを明示的に実行します。合成 MP4 を `sm9` の付いた名前でドロップし、通常の WinHTTP 経路で 1 回だけ取得します。再生を進めて一時停止し、同一フレームの弾幕あり・なしの画素を比較します。ログには HTTP ステータス、件数、描画の測定値を出力します。コメント本文、スレッド情報、画面は保存しません。拒否された場合はそこで終了します。

```powershell
cargo test --release --locked public_guest_sm9 -- --ignored --nocapture
```

GitHub Actions では [Public guest smoke test](https://github.com/sh4869221b/niconeon-rs/actions/workflows/guest-smoke.yml) を手動で実行できます。修正ブランチで検証するときは、`verify-guest/` で始まるブランチに、先頭コミットのメッセージに `[guest-smoke]` を含めてプッシュした場合だけ実行します。外部サービスの状態や冒頭 8 秒間のコメントの有無に依存するため、通常のビルドとは分けています。
