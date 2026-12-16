"""Instrumentation for disposable Windows test checkouts. No changes to shipping sources."""
from pathlib import Path
import sys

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

    patch("Cargo.toml", ('"Win32_System_Threading",', '"Win32_System_Threading",\n    "Win32_System_ProcessStatus",'))
    patch("src/player/media.rs",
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
    patch("src/player/display.rs",
          ("    timeline: Timeline<", "    pub(super) timeline: Timeline<"),
          ("let layout = writer", "crate::player::smoke::record(|t| t.shaped += 1);\n            let layout = writer"),
          *timer("advance", "let step = Timeline::<", "unsafe {\n            self.context\n                .PushAxisAlignedClip"),
          *timer("ink", "unsafe {\n            self.context\n                .PushAxisAlignedClip", "Ok(())\n    }\n\n    pub fn draw("),
          ("let fraction = (clock.time_ms", "let lab_start_controls = std::time::Instant::now();\n        let fraction = (clock.time_ms"),
          ("        self.label(\n            status,", "        let result = self.label(\n            status,"),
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
    if "upload: Option<FrameUpload>" in display_text:
        how = 'if self.upload.is_some() { "dynamic" } else { "fallback" }'
    elif "frame_bytes: Vec<u8>" in display_text:
        how = 'if !self.frame_bytes.is_empty() { "scratch" } else { "fallback" }'
    else:
        how = '"default"'
    with display.open("a", encoding="utf-8") as dest:
        dest.write("\nimpl Display { pub(super) fn probe_commands(&self) -> usize { " + count + " } pub(super) fn probe_direct(&mut self) { " + direct + " } }\n")
        dest.write("\nimpl Display { pub(super) fn probe_upload_path(&self) -> &'static str { " + how + " } }\n")
    patch("src/timeline.rs",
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


if __name__ == "__main__":
    inject(Path(sys.argv[1]))
