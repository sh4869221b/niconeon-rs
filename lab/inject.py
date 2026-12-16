"""Instrumentation for disposable Windows test checkouts. No changes to shipping sources."""
from pathlib import Path
import sys
import hashlib

HERE = Path(__file__).resolve().parent


def inject(root):
    def patch(path, *edits):
        file = root / path
        source = file.read_text(encoding="utf-8")
        for old, new in edits:
            if source.count(old) != 1:
                raise ValueError(f"{file}: expected exactly one {old!r}")
            source = source.replace(old, new)
        file.write_text(source, encoding="utf-8")

    def timer(label, start, end):
        return [(start, f"let lab_start_{label} = std::time::Instant::now();\n        " + start),
                (end, f"crate::player::smoke::record(|t| t.{label} = lab_start_{label}.elapsed().as_nanos() as u64);\n        " + end)]

    patch("Cargo.toml", ('"Win32_System_Threading",', '"Win32_System_Threading",\n    "Win32_System_ProcessStatus",\n    "Win32_Security_Cryptography",'))
    patch("src/player/media.rs",
          ("    pub fn open(path: &Path) -> Result<Self> {", """    pub fn open(path: &Path) -> Result<Self> {
        Self::test_engine(path, None)
    }
    pub(super) fn test_engine(path: &Path, manager: Option<&IMFDXGIDeviceManager>) -> Result<Self> {"""),
          ("            let engine = factory.CreateInstance(0, &attributes)?;", """            if let Some(device) = manager {
                attributes.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, device)?;
            }
            let engine = factory.CreateInstance(0, &attributes)?;"""),
          ("    surface: Option<IWICBitmap>,", "    pub(super) surface: Option<IWICBitmap>,"),
          ("    engine: IMFMediaEngine,", "    pub(super) engine: IMFMediaEngine,"),
          ("            player.engine.Play()?;", """            let rate: f64 = std::env::var("LAB_RATE").unwrap().parse().unwrap();
            player.engine.SetDefaultPlaybackRate(rate)?;
            player.engine.SetPlaybackRate(rate)?;
            player.engine.Play()?;"""),
          *timer("transfer", "self.engine\n                .TransferVideoFrame(", "self.pts = Some(pts);"))
    patch("src/player.rs",
          ("        WM_DROPFILES => {", """        WM_GETMINMAXINFO => unsafe {
            // Let the lab back buffer exceed the remote desktop's tracking bounds.
            let limits = &mut *(lp.0 as *mut MINMAXINFO);
            limits.ptMaxTrackSize = POINT { x: 4096, y: 4096 };
        },
        WM_DROPFILES => {"""),
          *timer("upload", "self.display.update_frame(frame)?;", "dirty = true;\n            if first"),
          ("if self.render()? {\n            self.display.present()?;", """let render = std::time::Instant::now();
        if self.render()? {
            let elapsed = render.elapsed().as_nanos() as u64;
            let present = std::time::Instant::now();
            self.display.present()?;
            smoke::record(|t| {
                t.render = elapsed;
                t.present = present.elapsed().as_nanos() as u64;
            });"""))
    control = "control" if "fn control(" in (root / "src/player/display.rs").read_text(encoding="utf-8") else "label"
    patch("src/player/display.rs",
          ("    frame: Option<ID2D1Bitmap1>,", "    pub(super) frame: Option<ID2D1Bitmap1>,"),
          ("    timeline: Timeline<", "    pub(super) timeline: Timeline<"),
          ("let layout = writer", "crate::player::smoke::record(|t| t.shaped += 1);\n            let layout = writer"),
          *timer("advance", "let step = Timeline::<", "unsafe {\n            self.context\n                .PushAxisAlignedClip"),
          *timer("ink", "unsafe {\n            self.context\n                .PushAxisAlignedClip", "Ok(())\n    }\n\n    pub fn draw("),
          ("let fraction = (clock.time_ms", "let lab_start_controls = std::time::Instant::now();\n        let fraction = (clock.time_ms"),
          (f"        self.{control}(\n            status,", f"        let result = self.{control}(\n            status,"),
          ("DWRITE_TEXT_ALIGNMENT_TRAILING,\n        )\n", """DWRITE_TEXT_ALIGNMENT_TRAILING,
        );
        crate::player::smoke::record(|t| t.controls = lab_start_controls.elapsed().as_nanos() as u64);
        result
"""),
          *timer("end", "unsafe {\n            self.context.EndDraw", "drawing?;"))
    display = root / "src/player/display.rs"
    display_text = display.read_text(encoding="utf-8")
    if "struct Caption {" in display_text:
        patch("src/player/display.rs", ("struct Caption {", "pub(super) struct Caption {"))
    if "recorder: Option<ID2D1DeviceContext>" in display_text:
        count = 'self.timeline.visible.iter().filter(|line| matches!(line.layout.drawing.get(), Some(Some(_)))).count()'
        direct = 'self.recorder = None;'
    else:
        count = '0'
        direct = ''
    if "VecDeque<FrameUpload>" in display_text:
        how = 'if self.upload.is_some() { "ring" } else { "fallback" }'
    elif "upload: Option<FrameUpload>" in display_text:
        how = 'if self.upload.is_some() { "dynamic" } else { "fallback" }'
    elif "frame_bytes: Vec<u8>" in display_text:
        how = 'if !self.frame_bytes.is_empty() { "scratch" } else { "fallback" }'
    else:
        how = '"default"'
    with display.open("a", encoding="utf-8") as dest:
        dest.write("\nimpl Display { pub(super) fn probe_commands(&self) -> usize { " + count + " } pub(super) fn probe_direct(&mut self) { " + direct + " } }\n")
        dest.write("\nimpl Display { pub(super) fn probe_upload_path(&self) -> &'static str { " + how + " } }\n")

    # Compile the original d3c6ac8d timeline alongside the candidate in the
    # disposable test tree. Only replay it after both real-time passes finish.
    src = HERE.parent / "src/timeline.rs"
    if not src.exists():
        src = HERE / "reference.rs"
    original = src.read_text(encoding="utf-8")
    if hashlib.sha256(original.encode()).hexdigest() != "cde696f1c1346d61cf19d4f535523521f6039d681569dfa3a55300dc71a8cab8":
        raise RuntimeError("baseline timeline mismatch")
    (root / "src/player/reference.rs").write_text(original.split("#[cfg(test)]")[0], encoding="utf-8")
    with (root / "src/player.rs").open("a", encoding="utf-8") as dest:
        dest.write("\n#[cfg(test)] mod reference;\n")
    player_text = (root / "src/player.rs").read_text(encoding="utf-8")
    paced = "false"
    if "timer_unavailable: bool" in player_text:
        paced = "self.timer.is_some()"
    elif "frame_ready: Option<Owned<HANDLE>>" in display_text:
        paced = "self.display.frame_ready.is_some()"
    with (root / "src/player.rs").open("a", encoding="utf-8") as dest:
        dest.write("\n#[cfg(test)] impl Player { fn pacing_active(&self) -> bool { " + paced + " } }\n")
    with display.open("a", encoding="utf-8") as dest:
        dest.write("""
impl Display {
    pub(super) fn measure_reference(&self, text: &str, step: f32) -> Option<((), f32)> {
        let style = self.format(step * 0.68, true).ok()?;
        unsafe {
            let layout = self.writer.CreateTextLayout(
                &text.encode_utf16().collect::<Vec<_>>(), &style, 65536., step
            ).ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).ok()?;
            Some(((),m.width))
        }
    }
}
""")
    for timeline in ["src/timeline.rs", "src/player/reference.rs"]:
        patch(timeline,
          ("    pub lane: usize,", "    pub lane: usize,\n    pub index: u32,"),
          ("    viewport: (f32, f32),", "    pub(crate) viewport: (f32, f32),"),
          ("for row in &self.comments[self.next..end] {", "for (offset,row) in self.comments[self.next..end].iter().enumerate() {"),
          ("self.visible.push(Line {", "self.visible.push(Line {\n                    index: (self.next + offset) as u32,"),
          ("    start: u64,\n    width: f32,", "    pub(crate) start: u64,\n    pub(crate) width: f32,"))

    # Experimental direct Media Foundation output. Enabled only by the explicit
    # direct_video arm of the lab. Keep the WIC path as the control.
    patch("src/player.rs",
          ("let video = Video::open(path)?;", "let video = Video::lab_open(path, &self.display.chain)?;"),
          ("self.display.update_frame(frame)?;", "self.display.lab_frame(frame)?;"))
    patch("src/player/media.rs",
          ("pub struct Video {", """use windows::Win32::Graphics::{Direct3D11::*, Dxgi::{Common::DXGI_SAMPLE_DESC,IDXGISwapChain1}};

pub(super) enum LabFrame<'a> {
    Wic(&'a IWICBitmap),
    Texture(&'a ID3D11Texture2D),
}
pub struct Video {
    gpu: Option<(ID3D11Device, IMFDXGIDeviceManager)>,
    target: Option<(ID3D11Texture2D, RECT)>,"""),
          ("impl Video {", """impl Video {
    pub(super) fn lab_open(path:&Path, chain:&IDXGISwapChain1) -> Result<Self>{
        if std::env::var_os("LAB_DIRECT_VIDEO").is_none() { return Self::open(path); }
        unsafe {
            let device: ID3D11Device=chain.GetDevice()?;
            let guard:ID3D11Multithread=device.GetImmediateContext()?.cast()?;
            let _=guard.SetMultithreadProtected(true);
            let mut manager=None;
            let mut token=0;
            MFCreateDXGIDeviceManager(&mut token,&mut manager)?;
            let manager=manager.ok_or(E_FAIL)?;
            manager.ResetDevice(&device,token)?;
            let mut video=Self::test_engine(path,Some(&manager))?;
            video.gpu=Some((device,manager));
            Ok(video)
        }
    }
    pub(super) fn direct(&self)->bool { self.target.is_some() }"""),
          ("                surface: None,", "                surface: None, gpu:None, target:None,"),
          ("Result<Option<&IWICBitmap>>", "Result<Option<LabFrame<'_>>>"),
          ("            if self.surface.is_none() {", """            if let Some((device,_))=&self.gpu {
                if self.target.is_none(){
                    let (mut width,mut height)=(0,0);
                    self.engine.GetNativeVideoSize(Some(&mut width),Some(&mut height))?;
                    if width==0 || height==0 || width>8192 || height>8192 {
                        return Err(MF_E_UNSUPPORTED_FORMAT.into());
                    }
                    let desc=D3D11_TEXTURE2D_DESC{
                        Width:width, Height:height, MipLevels:1,ArraySize:1,Format:DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},
                        Usage:D3D11_USAGE_DEFAULT,
                        BindFlags:(D3D11_BIND_SHADER_RESOURCE.0|D3D11_BIND_RENDER_TARGET.0)as u32,
                        ..Default::default()
                    };
                    let mut dest=None;
                    device.CreateTexture2D(&desc,None,Some(&mut dest))?;
                    let rect=RECT{left:0,top:0,right:width as i32,bottom:height as i32};
                    self.target=Some((dest.ok_or(E_FAIL)?,rect));
                }
                let (texture,rect)=self.target.as_ref().unwrap();
                let border=MFARGB{rgbAlpha:255,..Default::default()};
                let timer=std::time::Instant::now();
                self.engine.TransferVideoFrame(texture,None,rect,Some(&border))?;
                crate::player::smoke::record(|t| t.transfer=timer.elapsed().as_nanos()as u64);
                self.pts=Some(pts);
                return Ok(Some(LabFrame::Texture(texture)));
            }
            if self.surface.is_none() {"""),
          ("Ok(Some(bitmap))", "Ok(Some(LabFrame::Wic(bitmap)))"))
    with display.open("a",encoding="utf-8") as dest:
        dest.write("""
impl Display {
    pub(super) fn lab_frame(&mut self,frame:super::media::LabFrame<'_>)->Result<()>{
        match frame{
            super::media::LabFrame::Wic(bitmap)=>self.update_frame(bitmap),
            super::media::LabFrame::Texture(tex)=>{
                if self.frame.is_none(){
                    let dxgi:IDXGISurface=tex.cast()?;
                    self.frame=Some(unsafe{self.context.CreateBitmapFromDxgiSurface(&dxgi,None)?});
                }
                Ok(())
            }
        }
    }
}
""")
    patch("src/player/smoke.rs",
          ("    let wide: Vec<u16> = path.as_os_str()", """    send_drop_from_path(window, &path)
}

fn send_drop_from_path(window: HWND, path: &Path) -> Result<()> {
    let wide: Vec<u16> = path.as_os_str()"""))
    with (root / "src/player/smoke.rs").open("a", encoding="utf-8") as dest:
        dest.write("\n" + (HERE / "probe.rs").read_text(encoding="utf-8"))


if __name__ == "__main__":
    inject(Path(sys.argv[1]))
