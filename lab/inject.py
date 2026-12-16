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
        return [(start, f"let lab_cycles_{label} = crate::player::smoke::ui_sample(); let lab_start_{label} = std::time::Instant::now();\n        " + start),
                (end, f"let cycles = crate::player::smoke::ui_sample().checked_sub(lab_cycles_{label}).unwrap(); crate::player::smoke::record(|t| t.cy_{label} = cycles); crate::player::smoke::record(|t| t.{label} = lab_start_{label}.elapsed().as_nanos() as u64);\n        " + end)]

    patch("Cargo.toml", ('"Win32_System_Threading",', '"Win32_System_Threading",\n    "Win32_System_ProcessStatus",\n    "Win32_System_WindowsProgramming",'))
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
          ("let events = EVENTS.take();", """let events = EVENTS.take();
        if events.toggle || events.open.is_some() { smoke::event_consumed(); }"""),
          ("        WM_DROPFILES => {", """        WM_GETMINMAXINFO => unsafe {
            // Let the lab back buffer exceed the remote desktop's tracking bounds.
            let limits = &mut *(lp.0 as *mut MINMAXINFO);
            limits.ptMaxTrackSize = POINT { x: 4096, y: 4096 };
        },
        WM_DROPFILES => {"""),
          ("                    self.display.set_comments(rows);", """                    let started = std::time::Instant::now();
                    self.display.set_comments(rows);
                    smoke::SUBMIT_NS.set(Some(started.elapsed().as_nanos() as u64));"""),
          *timer("upload", "self.display.update_frame(frame)?;", "dirty = true;\n            if first"),
          ("if self.render()? {\n            self.display.present()?;", """let begin_ui=smoke::ui_sample(); let render = std::time::Instant::now();
        if self.render()? {
            let elapsed = render.elapsed().as_nanos() as u64;
            let ui_done=smoke::ui_sample(); let present = std::time::Instant::now();
            self.display.present()?;
            smoke::record(|t| {
                t.cy_render=ui_done-begin_ui; t.cy_present=smoke::ui_sample()-ui_done; t.render = elapsed;
                t.present = present.elapsed().as_nanos() as u64;
            });"""))
    control = "control" if "fn control(" in (root / "src/player/display.rs").read_text(encoding="utf-8") else "label"
    patch("src/player/display.rs",
          ("    frame: Option<ID2D1Bitmap1>,", "    pub(super) frame: Option<ID2D1Bitmap1>,"),
          ("    timeline: Timeline<", "    pub(super) timeline: Timeline<"),
          ("let layout = writer", "crate::player::smoke::record(|t| t.shaped += 1);\n            let layout = writer"),
          *timer("bitmap", "let native = unsafe { frame.GetPixelSize() };", "self.captions(clock.time_ms, area)?;"),
          *timer("advance", "let step = Timeline::<", "unsafe {\n            self.context\n                .PushAxisAlignedClip"),
          *timer("ink", "unsafe {\n            self.context\n                .PushAxisAlignedClip", "Ok(())\n    }\n\n    pub fn draw("),
          ("let fraction = (clock.time_ms", "let ui_controls=crate::player::smoke::ui_sample(); let lab_start_controls = std::time::Instant::now();\n        let fraction = (clock.time_ms"),
          (f"        self.{control}(\n            status,", f"        let result = self.{control}(\n            status,"),
          ("DWRITE_TEXT_ALIGNMENT_TRAILING,\n        )\n", """DWRITE_TEXT_ALIGNMENT_TRAILING,
        );
        crate::player::smoke::record(|t| t.cy_controls=crate::player::smoke::ui_sample()-ui_controls);
        crate::player::smoke::record(|t| t.controls = lab_start_controls.elapsed().as_nanos() as u64);
        result
"""),
          *timer("end", "unsafe {\n            self.context.EndDraw", "drawing?;"))
    display = root / "src/player/display.rs"
    display_text = display.read_text(encoding="utf-8")
    if "struct Caption {" in display_text:
        patch("src/player/display.rs", ("struct Caption {", "pub(super) struct Caption {"))
    if "if let Some(runs) = cache {" in display_text:
        count = 'self.timeline.visible.iter().filter(|line| matches!(line.layout.drawing.get(), Some(Some(_)))).count()'
        direct = ''
    elif "recorder: Option<ID2D1DeviceContext>" in display_text:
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

    # Test-only private mapping. Never pass a live texture through another thread.
    patch("Cargo.toml", ('"Win32_System_Threading",', '"Win32_System_Threading",\n    "Win32_Security",'))
    patch("src/player/media.rs",
          ("    pub(super) surface: Option<IWICBitmap>,", "    pub(super) surface: Option<IWICBitmap>,\n    plane: Option<Plane>,"),
          ("                surface: None,", "                surface: None,\n                plane: None,"),
          ("Result<Option<&IWICBitmap>>", "Result<Option<(&IWICBitmap, Option<&Plane>)>>"),
          ("                let wic: IWICImagingFactory =", """                if matches!(crate::player::smoke::storage_mode(),1..=4) {
                    let (surface,plane)=Plane::open(width,height)?;
                    self.surface=Some(surface);
                    self.plane=Some(plane);
                } else {
                let wic: IWICImagingFactory ="""),
          ("                    WICBitmapCacheOnDemand,\n                )?);", "                    WICBitmapCacheOnDemand,\n                )?);\n                }"),
          ("            Ok(Some(bitmap))", "            Ok(Some((bitmap,self.plane.as_ref())))"))
    with (root/"src/player/media.rs").open("a", encoding="utf-8") as dest:
        dest.write("""
use windows::Win32::System::Memory::*;
pub(super) struct Plane {
    _mapping: windows::core::Owned<HANDLE>,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    width: u32,
    height: u32,
    pitch: u32,
}
impl Plane {
    fn open(width:u32,height:u32)->Result<(IWICBitmap,Self)> {
        use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
        assert_eq!((width,height),(1920,1080));
        let pitch=width.checked_mul(4).ok_or(E_FAIL)?;
        let bytes=pitch.checked_mul(height).ok_or(E_FAIL)?;
        unsafe {
            let mapping=windows::core::Owned::new(CreateFileMappingW(INVALID_HANDLE_VALUE,None,PAGE_READWRITE,0,bytes,PCWSTR::null())?);
            let wic=WICCreateBitmapFromSectionEx(width,height,&GUID_WICPixelFormat32bppPBGRA,*mapping,pitch,0,WICSectionAccessLevelReadWrite)?;
            let view=MapViewOfFile(*mapping,FILE_MAP_READ,0,0,bytes as usize);
            if view.Value.is_null() {return Err(E_FAIL.into());}
            Ok((wic,Plane{_mapping:mapping,view,width,height,pitch}))
        }
    }
    pub(super) fn data(&self)->(*const core::ffi::c_void,u32,u32,u32){
        (self.view.Value.cast_const(),self.width,self.height,self.pitch)
    }
}
impl Drop for Plane {
    fn drop(&mut self){unsafe{let _=UnmapViewOfFile(self.view);}}
}
""")
    patch("src/player.rs",
          ("if let Some(frame) = movie.video.next_frame()?", "if let Some((frame,plane)) = movie.video.next_frame()?"),
          ("self.display.update_frame(frame)?;", """if let Some(view)=plane && smoke::storage_mode()>=2 {
                self.display.upload_plane(view)?;
            }else if smoke::storage_mode()==5 {
                self.display.upload_copy(frame)?;
            } else {
                self.display.update_frame(frame)?;
            }"""))
    patch("src/player/display.rs",
          ("    pub(super) frame: Option<ID2D1Bitmap1>,", "    pub(super) frame: Option<ID2D1Bitmap1>,\n    previous: Option<ID2D1Bitmap1>,\n    pixels:Vec<u8>,"),
          ("                frame: None,", "                frame: None,\n                previous: None,\n                pixels:Vec::new(),"),
          ("        self.frame = None;", "        self.frame = None;\n        self.previous = None;\n        self.pixels=Vec::new();"))
    with display.open("a",encoding="utf-8") as dest:
        dest.write("""
impl Display {
    pub(super) fn upload_copy(&mut self,frame:&IWICBitmap)->Result<()>{
        unsafe {
            let mut width=0;
            let mut height=0;
            frame.GetSize(&mut width, &mut height)?;
            assert_eq!((width,height), (1920,1080));
            assert_eq!(frame.GetPixelFormat()?,windows::Win32::Graphics::Imaging::GUID_WICPixelFormat32bppPBGRA);
            let dst=if let Some(dst)=self.previous.take(){
                self.pixels.resize(8294400,0);
                frame.CopyPixels(std::ptr::null(),width*4,&mut self.pixels)?;
                dst.CopyFromMemory(None,self.pixels.as_ptr().cast(),width*4)?;
                dst
            }else{
                self.context.CreateBitmapFromWicBitmap(frame,None)?
            };
            self.previous=self.frame.replace(dst);
            Ok(())
        }
    }
    pub(super) fn upload_plane(&mut self,plane:&super::media::Plane)->Result<()>{
        let (bytes,width,height,pitch)=plane.data();
        let mode=super::smoke::storage_mode();
        let prior=match mode {3=>self.previous.take(),4=>self.frame.take(),_=>None};
        unsafe {
            let bitmap=if let Some(dst)=prior{
                let current=dst.GetPixelSize();
                assert_eq!((current.width,current.height),(width,height));
                dst.CopyFromMemory(None,bytes,pitch)?;
                dst
            }else{
                self.context.CreateBitmap(D2D_SIZE_U{width,height},Some(bytes),pitch,&D2D1_BITMAP_PROPERTIES1{
                    pixelFormat:D2D1_PIXEL_FORMAT{format:DXGI_FORMAT_B8G8R8A8_UNORM,alphaMode:D2D1_ALPHA_MODE_PREMULTIPLIED},
                    dpiX:96.0,dpiY:96.0,..Default::default()
                })?
            };
            let old=self.frame.replace(bitmap);
            if mode==3 {self.previous=old;}
        }
        Ok(())
    }
}
""")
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
    if "caption_timer: Option<CaptionTimer>" in player_text:
        field = "active" if "struct CaptionTimer {" in player_text else "0"
        if "source: Option<Owned<HANDLE>>" in player_text:
            field = "source.is_some()"
        paced = "self.caption_timer.as_ref().is_some_and(|timer|timer." + field + ")"
    elif "timer_unavailable: bool" in player_text:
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
    patch("src/player/smoke.rs",
          ("SendMessageW(window, WM_DROPFILES, Some(WPARAM(block.0 as usize)), None);", """if std::env::var_os("LAB_POSTED").is_some() {
            if let Err(err) = PostMessageW(Some(window), WM_DROPFILES, WPARAM(block.0 as usize), LPARAM(0)) {
                DragFinish(HDROP(block.0 as *mut _));
                return Err(err);
            }
        } else {
            SendMessageW(window, WM_DROPFILES, Some(WPARAM(block.0 as usize)), None);
        }"""),
          ("    let wide: Vec<u16> = path.as_os_str()", """    send_drop_from_path(window, &path)
}

fn send_drop_from_path(window: HWND, path: &Path) -> Result<()> {
    let wide: Vec<u16> = path.as_os_str()"""))
    with (root / "src/player/smoke.rs").open("a", encoding="utf-8") as dest:
        dest.write("\n" + (HERE / "probe.rs").read_text(encoding="utf-8"))


if __name__ == "__main__":
    inject(Path(sys.argv[1]))
