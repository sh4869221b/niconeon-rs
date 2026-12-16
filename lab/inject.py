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
    video = root/"src/player/media.rs"
    mapped = "pub(super) struct VideoFrame {" in video.read_text(encoding="utf-8")
    kind = 'VideoFrame' if mapped else 'IWICBitmap'
    transfer_start = "let transfer = |target: &IWICBitmap| {" if mapped else "self.engine\n                .TransferVideoFrame("
    patch("src/player/media.rs",
          ("    pub fn open(path: &Path) -> Result<Self> {", """    pub fn open(path: &Path) -> Result<Self> {
        Self::test_engine(path, None)
    }
    pub(super) fn test_engine(path: &Path, manager: Option<&IMFDXGIDeviceManager>) -> Result<Self> {"""),
          ("            let engine = factory.CreateInstance(0, &attributes)?;", """            if let Some(device) = manager {
                attributes.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, device)?;
            }
            let engine = factory.CreateInstance(0, &attributes)?;"""),
          (f"    surface: Option<{kind}>,", f"    pub(super) surface: Option<{kind}>,"),
          ("    engine: IMFMediaEngine,", "    pub(super) engine: IMFMediaEngine,"),
          ("            player.engine.Play()?;", """            let rate: f64 = std::env::var("LAB_RATE").unwrap().parse().unwrap();
            player.engine.SetDefaultPlaybackRate(rate)?;
            player.engine.SetPlaybackRate(rate)?;
            player.engine.Play()?;"""),
          *timer("transfer", transfer_start, "self.pts = Some(pts);"))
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
          ("let dpi = unsafe { GetDpiForWindow(window) }.max(96) as f32 / 96.0;", """let screen = unsafe { GetDpiForWindow(window) };
        let dpi = std::env::var("LAB_DPI").ok().map(|v|v.parse::<u32>().unwrap()).unwrap_or(screen).max(96) as f32 / 96.0;"""),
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

    patch("src/player/display.rs",
          ("pub struct Display {","pub struct Display {\n    pub(super) audit_direct: bool,\n    pub(super) audit_anchor: bool,"),
          ("            Ok(Self {\n                chain,", "            Ok(Self {\n                audit_direct: false, audit_anchor:false, chain,"))
    if "self.record_layout(&line.layout.text, radius).ok()" in display_text:
        patch("src/player/display.rs",
              ("drawing: OnceCell<Option<ID2D1CommandList>>", "drawing: OnceCell<Option<(ID2D1CommandList,f32)>>"),
              ("fn record_layout(&self, layout: &IDWriteTextLayout, radius: f32)", "fn record_layout(&self, layout: &IDWriteTextLayout, radius: f32, anchor:f32)"),
              ("self.draw_layout(recorder, layout, 0.0, 0.0, radius);","self.draw_layout(recorder, layout, 0.0, anchor, radius);"),
              ("if let Some(commands) = line", "let anchor=if self.audit_anchor { y } else { 0.0 }; if !self.audit_direct && let Some((commands,base_y)) = line"),
              ("self.record_layout(&line.layout.text, radius).ok()", "self.record_layout(&line.layout.text, radius, anchor).ok().map(|cmd|(cmd,anchor))"),
              ("Some(&Vector2 { x, y }),", "Some(&Vector2 { x, y:y-*base_y }),"))
    if "fn record_caption(" in display_text:
        patch("src/player/display.rs",
            ("if let Some(commands) = line", "if !self.audit_direct && let Some(commands) = line"),
            ("self.context.DrawImage(","crate::player::smoke::record(|t|t.reused+=1); self.context.DrawImage("))
    if "if let Some(cached) = layers {" in display_text:
        patch("src/player/display.rs", ("if let Some(cached) = layers {","if !self.audit_direct && let Some(cached) = layers {crate::player::smoke::record(|t|t.reused+=1);"))
    if "by_text: HashMap<String, (IDWriteTextLayout, f32)>" in display_text:
        patch("src/player/display.rs", ("return Some(hit.clone());","crate::player::smoke::record(|t|t.reused+=1);return Some(hit.clone());"))
        storage="Some(self.layouts.as_ref().map(|c|(c.by_text.len(),c.step.to_bits() as usize)).unwrap_or_default())"
    elif "recent: VecDeque<Caption>" in display_text:
        patch("src/player/display.rs", ("return Some(hit);","crate::player::smoke::record(|t|t.reused+=1);return Some(hit);"))
        storage="""Some(self.layouts.as_ref().map(|c|{
            assert!(c.recent.len()<=32);
            for (i,r) in c.recent.iter().enumerate(){
                assert!(c.recent.iter().take(i).all(|v| v.text!=r.text));
            }
            (c.recent.len(),c.step.to_bits() as usize)
        }).unwrap_or_default())"""
    else:
        storage="None"
    with display.open("a",encoding="utf-8") as dest:
        dest.write("\nimpl Display {pub(super) fn probe_repeated(&self)->Option<(usize,usize)>{" + storage + "}}\n")
    if "fn control(" in display_text:
        patch("src/player/display.rs", ("        let slot = match align {","        if self.audit_direct { return self.label(text, area, size, rgb, align); }\n        let slot = match align {"))
    if "struct Caption {" in display_text:
        patch("src/player/display.rs", ("struct Caption {", "pub(super) struct Caption {"))
    if "if let Some(runs) = cache {" in display_text:
        patch("src/player/display.rs", ("if let Some(runs) = cache {","if !self.audit_direct && let Some(runs) = cache {if rgb==0xffffff {crate::player::smoke::record(|t|t.reused+=1);}"))
        count = 'self.timeline.visible.iter().filter(|line| matches!(line.layout.drawing.get(), Some(Some(_)))).count()'
        direct = 'self.audit_direct=true;'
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
          ("    let wide: Vec<u16> = path.as_os_str()", """    send_drop_from_path(window, &path)
}

fn send_drop_from_path(window: HWND, path: &Path) -> Result<()> {
    let wide: Vec<u16> = path.as_os_str()"""))
    with (root / "src/player/smoke.rs").open("a", encoding="utf-8") as dest:
        dest.write("\n" + (HERE / "probe.rs").read_text(encoding="utf-8"))


    if mapped:
        with video.open("a",encoding="utf-8") as dest:
            dest.write("""
impl VideoFrame {
    pub(super) fn for_proof(source:&IWICBitmap)->Self {
        Self {bitmap:source.clone(), pixels:None}
    }
}
""")
        patch("src/player/smoke.rs",
            ("let original = p.movie.as_ref().unwrap().video.surface.as_ref().unwrap();","let original=&p.movie.as_ref().unwrap().video.surface.as_ref().unwrap().bitmap;"),
            ("p.display.update_frame(&bitmap)?;","p.display.update_frame(&super::media::VideoFrame::for_proof(&bitmap))?;"),
            (".update_frame(if i % 2 == 0 { &bitmap } else { image })?;",".update_frame(&super::media::VideoFrame::for_proof(if i % 2 == 0 { &bitmap } else { image }))?;"),
        )

if __name__ == "__main__":
    inject(Path(sys.argv[1]))
