use crate::comments::Comment;
use std::cell::Cell;
use std::io::{BufWriter, Write};
use windows::Win32::{
    Graphics::{Dxgi::IDXGIDevice, Imaging::*},
    System::{Com::*, ProcessStatus::*, Threading::*},
};
use windows::core::Interface;

#[derive(Clone, Copy, Default)]
pub(super) struct Times {
    pub render: u64,
    pub transfer: u64,
    pub upload: u64,
    pub advance: u64,
    pub ink: u64,
    pub controls: u64,
    pub end: u64,
    pub present: u64,
    pub shaped: u64,
}

thread_local! { pub(super) static SUBMIT_NS: Cell<Option<u64>> = const { Cell::new(None) }; }

thread_local! { static TIMES: Cell<Times> = Cell::new(Times::default()); }

pub(super) fn record(f: impl FnOnce(&mut Times)) {
    let mut t = TIMES.get();
    f(&mut t);
    TIMES.set(t);
}

fn synthetic(name: &str) -> Vec<Comment> {
    let mut rows = Vec::new();
    let duration = std::env::var("LAB_LENGTH_MS")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let count = match name {
        "none" => 0,
        "normal" => duration / 125,
        "burst" => 6000 + (duration - 1250) / 125,
        "dense" | "unique" | "repeat" | "simultaneous" | "shifts" => 12_000,
        "mixed" | "scripts" | "late" | "limit" => 480,
        _ => panic!("unexpected scene"),
    };
    for i in 0..count {
        let time_ms = match name {
            "normal" => i * 125,
            "mixed" | "scripts" | "late" | "limit" => i * duration / 480,
            "simultaneous" => i / 3000 * 1500,
            "burst" if i < 6000 => i / 5,
            "burst" => 1250 + (i - 6000) * 125,
            _ => i * duration / 12_000,
        };
        let text = match (i * 7 + i / 41) % 13 {
            0 => "草".to_owned(),
            1 => "！！".to_owned(),
            2 => "👏".to_owned(),
            3 => "８８８８８８８８８".to_owned(),
            4 => "ここすき".to_owned(),
            5 => "わこつ".to_owned(),
            6 => "速い！".to_owned(),
            7 => format!("流れるコメント {i:05}"),
            8 => format!("テスト {i} AAA あいうえお"),
            9 => format!("動作確認 {i}🎵"),
            10 => format!("{i}"),
            11 => format!("合成映像と日本語の表示確認 {i}"),
            _ => format!("合成 {i} {}", "長い弾幕のテスト".repeat(14)),
        };
        let text = match name {
            "repeat" => ["草", "ｗ", "👏", "！"][(i % 4) as usize].to_owned(),
            "unique" => match i % 8 {
                0 => format!("長文 {i:05} {}", "テスト最長文".repeat(19)),
                1 | 2 => format!("{i:x}"),
                3 => format!("時刻 {i:05} 🎶"),
                4 => format!("一意な投稿番号 {i}"),
                _ => format!("試験{i}"),
            },
            "shifts" if i % 1000 < 250 || i % 5 == 0 => format!("合成 {i}"),
            "shifts" => format!(
                "第{}場面 {}",
                i / 1000,
                [
                    "かわいい",
                    "もう一回！",
                    "これは速い👏",
                    "ｗｗｗｗ",
                    "音がいい🎵",
                    "草",
                    "うまい",
                    "👏👏👏"
                ][(i % 8) as usize]
            ),
            "late" if i < 256 => format!("初出 {i:03}"),
            "late" => "後から繰り返す文字列です".to_owned(),
            "limit" => format!("反復 {:03}", (i / 2) % 100),
            "scripts" => [
                "ひらがな「W」ω かな",
                "🧑🏾‍💻 VS 👩‍🚀",
                "بسم الله 日本語",
                "धन्यवाद्",
                "x\u{301}\u{327}g\u{308}",
                "مرحبا123🙂שָׁלוֹם",
                "カタカナ\t漢字",
                "🫶🏼🏳️‍🌈🇯🇵☺️",
                "𠮷・異體字・☃︎・雪",
                "♩🎵♪️🚃",
                "한글が流れる",
                "縦\n横",
                "123/\u{2067}שלום\u{2069}/Ｚ",
                "थोड़ा हिन्दी",
                "กขคภาษาไทย",
                "ffi fi fl ii 亜",
            ][(i % 16) as usize]
                .to_string(),
            "mixed" => [
                "日本語𠮷野家",
                "عربي・にほんご",
                "ab\u{301}c",
                "👍🏾⭐",
                "混在 123 ABC",
                "さようなら　",
                "🇯🇵",
                "אבגד Œ",
                "仕事が速い",
                "Æß",
                "声音🧑‍💻",
                "縁取り",
                "かな カナ 漢字",
            ][(i % 13) as usize]
                .trim()
                .to_string(),
            _ => text,
        };
        assert!(text.chars().count() <= 128);
        rows.push(Comment { time_ms, text });
    }
    if name == "shifts" {
        use std::collections::HashSet;
        assert_eq!(rows.len(), 12000);
        let mut names = HashSet::new();
        for (scene, part) in rows.chunks_exact(1000).enumerate() {
            let mut common = HashSet::new();
            for (j, row) in part.iter().enumerate() {
                if j < 250 || j % 5 == 0 {
                    assert!(names.insert(&row.text));
                } else {
                    assert!(row.text.starts_with(&format!("第{scene}場面 ")));
                    common.insert(&row.text);
                }
            }
            assert_eq!(common.len(), 8);
        }
        assert_eq!(names.len(), 4800);
    }
    rows
}

fn cycle_counts() -> Result<(u64, u64)> {
    use windows::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};
    let mut all = 0;
    let mut ui = 0;
    unsafe {
        QueryProcessCycleTime(GetCurrentProcess(), &mut all)?;
        QueryThreadCycleTime(GetCurrentThread(), &mut ui)?;
    }
    Ok((all, ui))
}

fn cpu() -> Result<u64> {
    let mut times = [FILETIME::default(); 4];
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut times[0],
            &mut times[1],
            &mut times[2],
            &mut times[3],
        )?;
    }
    Ok(times[2..]
        .iter()
        .map(|t| ((t.dwHighDateTime as u64) << 32) + t.dwLowDateTime as u64)
        .sum::<u64>()
        * 100)
}

fn memory() -> Result<(usize, usize)> {
    let mut data = PROCESS_MEMORY_COUNTERS::default();
    let bytes = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    data.cb = bytes;
    unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut data, bytes).ok()?;
    }
    Ok((data.WorkingSetSize, data.PeakWorkingSetSize))
}

struct Frame {
    wall: u64,
    position: u64,
    pts: i64,
    count: usize,
    ready: bool,
    t: Times,
}

struct LiveTrace {
    geometry: Vec<[u32; 6]>,
    sizes: Vec<(f32, f32)>,
}

impl LiveTrace {
    fn capture(&mut self, p: &Player, ms: u64) {
        let timeline = &p.display.timeline;
        let (width, height) = timeline.viewport;
        self.sizes.push((width, height));
        self.geometry.extend(timeline.visible.iter().map(|l| {
            [
                l.index,
                l.lane as u32,
                l.start as u32,
                l.width.to_bits(),
                l.left(ms, width).to_bits(),
                l.left(ms + 1, width).to_bits(),
            ]
        }));
    }
}

struct Pass {
    frames: Vec<Frame>,
    meta: Value,
    trace: Option<LiveTrace>,
}

// After both timed passes, replay the first arm's *actual* clock sequence on
// each subsequent build. This also catches differences between two executions
// of the identical executable due to presentation cadence and per-draw limits.
fn cross_clock(
    player: &mut Player,
    rows: &[Comment],
    status: &str,
    pass: &Pass,
    path: &Path,
    save: bool,
) -> Result<Value> {
    let length_ms = std::env::var("LAB_LENGTH_MS")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    if save {
        let geometry = pass.trace.as_ref().unwrap();
        let ticks: Vec<_> = pass
            .frames
            .iter()
            .zip(&geometry.sizes)
            .filter(|(f, _)| f.ready)
            .map(|(f, (w, h))| (f.position, w.to_bits(), h.to_bits(), f.count))
            .collect();
        fs::write(
            path,
            serde_json::to_vec(&(&ticks, &geometry.geometry)).unwrap(),
        )
        .unwrap();
        let ids: std::collections::BTreeSet<_> = geometry.geometry.iter().map(|g| g[0]).collect();
        return Ok(json!({"frames":ticks.len(),"lines":geometry.geometry.len(),"ids":ids}));
    }
    let (ticks, expected): (Vec<(u64, u32, u32, usize)>, Vec<[u32; 6]>) =
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    player.display.set_comments(rows.to_vec());
    let mut actual = LiveTrace {
        geometry: Vec::with_capacity(expected.len()),
        sizes: Vec::with_capacity(ticks.len()),
    };
    for &(ms, wb, hb, count) in &ticks {
        player.display.draw(
            player.window,
            Some(Clock {
                time_ms: ms,
                duration_ms: length_ms,
                paused: false,
                ended: ms >= length_ms,
            }),
            status,
        )?;
        let (w, h) = player.display.timeline.viewport;
        assert_eq!((w.to_bits(), h.to_bits()), (wb, hb));
        assert_eq!(
            player.display.timeline.visible.len(),
            count,
            "visible at {ms} ms"
        );
        let start = actual.geometry.len();
        actual.capture(player, ms);
        assert_eq!(
            &expected[start..start + count],
            &actual.geometry[start..],
            "ordered geometry at {ms} ms"
        );
    }
    assert_eq!(actual.geometry.len(), expected.len());
    let ids: std::collections::BTreeSet<_> = actual.geometry.iter().map(|g| g[0]).collect();
    Ok(json!({"frames":ticks.len(),"lines":actual.geometry.len(),"ids":ids}))
}

fn verify_live(p: &Player, data: &Pass, rows: &[Comment]) -> Value {
    let trace = data.trace.as_ref().unwrap();
    let mut old = reference::Timeline::<()>::new(rows.to_vec());
    let mut pos = 0;
    let mut shown = std::collections::BTreeSet::new();
    assert_eq!(trace.sizes.len(), data.frames.len());
    for (f, &(w, h)) in data.frames.iter().zip(&trace.sizes) {
        if !f.ready {
            assert_eq!(f.count, 0);
            continue;
        }
        let step = reference::Timeline::<()>::row_height(h);
        old.advance(f.position, w, h, |text| {
            p.display.measure_reference(text, step)
        });
        assert_eq!(
            old.visible.len(),
            f.count,
            "line count at {} ms",
            f.position
        );
        for l in &old.visible {
            let () = l.layout;
            let reference = [
                l.index,
                l.lane as u32,
                l.start as u32,
                l.width.to_bits(),
                l.left(f.position, w).to_bits(),
                l.left(f.position + 1, w).to_bits(),
            ];
            assert_eq!(
                trace.geometry[pos], reference,
                "ordered line at {} ms",
                f.position
            );
            shown.insert(l.index);
            pos += 1;
        }
    }
    assert_eq!(pos, trace.geometry.len());
    json!({"frames":data.frames.len(),"lines":pos,"distinct":shown.len(),"ids":shown})
}

thread_local! {
    static REQUEST_START:Cell<Option<Instant>>=const {Cell::new(None)};
    static REQUEST_DELAY:Cell<Option<u64>>=const {Cell::new(None)};
}
pub(super) fn event_consumed() {
    if let Some(start) = REQUEST_START.take() {
        REQUEST_DELAY.set(Some(start.elapsed().as_nanos() as u64));
    }
}

fn live(p: &mut Player, path: &Path, rate: u64, replay: bool, status: &str) -> Result<Pass> {
    let length_ms = std::env::var("LAB_LENGTH_MS")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let mut footprints = Vec::with_capacity(12);
    let mut next_check = 4000u64;
    let mut frames = Vec::with_capacity(4096);
    let mut trace = std::env::var_os("LAB_VERIFY_LIVE").map(|_| LiveTrace {
        geometry: Vec::with_capacity(350000),
        sizes: Vec::with_capacity(4096),
    });
    let mut paced = 0usize;
    let check_timer = std::env::var_os("LAB_SCOPED").is_some();
    let posted = std::env::var_os("LAB_POSTED").is_some();
    REQUEST_DELAY.set(None);
    let initial_cpu = cpu()?;
    let initial_cycles = cycle_counts()?;
    let start = Instant::now();
    REQUEST_START.set(Some(start));
    if !replay {
        send_drop_from_path(p.window, path)?;
    } else if posted {
        unsafe {
            PostMessageW(
                Some(p.window),
                WM_KEYDOWN,
                WPARAM(VK_SPACE.0 as usize),
                LPARAM(0),
            )?;
        }
    } else {
        unsafe {
            SendMessageW(
                p.window,
                WM_KEYDOWN,
                Some(WPARAM(VK_SPACE.0 as usize)),
                None,
            );
        }
    }
    let mut running = !replay;
    let mut observed_rate = 0.0;
    loop {
        TIMES.set(Times::default());
        assert!(p.step()?);
        let wall = start.elapsed().as_nanos() as u64;
        assert!(
            wall < 90_000_000_000,
            "playback timed out at {:?}",
            p.last_clock
        );
        if REQUEST_DELAY.get().is_none() {
            continue;
        }
        let movie = p
            .movie
            .as_ref()
            .unwrap_or_else(|| panic!("playback failed: {}", p.status));
        let clock = p.last_clock.unwrap();
        if !running && !clock.ended && clock.time_ms < 2000 {
            running = true;
        }
        let t = TIMES.get();
        if running
            && t.render > 0
            && let Some(pts) = movie.video.pts
        {
            if p.pacing_active() {
                paced += 1;
            }
            if check_timer {
                assert_eq!(
                    p.pacing_active(),
                    !clock.paused && !clock.ended && !p.display.timeline.visible.is_empty(),
                    "unexpected period at {}ms",
                    clock.time_ms
                );
            }
            if observed_rate == 0.0 && clock.time_ms >= 500 {
                observed_rate = unsafe { movie.video.engine.GetPlaybackRate() };
                assert!(
                    (observed_rate - rate as f64).abs() < 0.001,
                    "wrong media rate {observed_rate}"
                );
            }
            if let Some(t) = trace.as_mut() {
                t.capture(p, clock.time_ms);
            }
            frames.push(Frame {
                wall,
                position: clock.time_ms,
                pts,
                count: p.display.timeline.visible.len(),
                ready: p.status == status,
                t,
            });
        }
        if running && clock.time_ms >= next_check {
            let (ws, peak) = memory()?;
            let cpu_ns = cpu()? - initial_cpu;
            footprints.push(json!({"ms":clock.time_ms,"wall_ns":wall,"cpu_ns":cpu_ns,"ws":ws,"peak":peak,
                "frames":frames.len(),"lines":trace.as_ref().map(|t|t.geometry.len()).unwrap_or(0)}));
            next_check += 4000;
        }
        if running && clock.ended {
            break;
        }
    }
    let wall_ns = start.elapsed().as_nanos() as u64;
    let cpu_ns = cpu()? - initial_cpu;
    let cycles = cycle_counts()?;
    let process_cycles = cycles.0.checked_sub(initial_cycles.0).unwrap();
    let ui_cycles = cycles.1.checked_sub(initial_cycles.1).unwrap();
    assert!(process_cycles > 0 && ui_cycles > 0);
    let (ws, peak) = memory()?;
    assert_eq!(p.status, status);
    assert!(frames.len() > 20 && frames.last().unwrap().position > length_ms - 500);
    assert!(frames.iter().any(|f| f.count > 0) || status.contains("コメント 0 件"));
    Ok(Pass {
        trace,
        frames,
        meta: json!({
            "process_cycles":process_cycles,"ui_cycles":ui_cycles,"set_comments_ns":SUBMIT_NS.take(),"footprints":footprints,"length_ms":length_ms,"dispatch_ns":REQUEST_DELAY.take().unwrap(),"posted":posted,
            "paced":paced,"replay":replay, "wall_ns":wall_ns, "cpu_ns":cpu_ns, "rate":observed_rate,
            "ws":ws, "peak_ws":peak,
        }),
    })
}

fn csv(path: &Path, frames: &[Frame]) {
    let mut out = BufWriter::new(fs::File::create(path).unwrap());
    writeln!(
        out,
        "wall,ms,pts,visible,ready,render,transfer,upload,advance,ink,controls,end,present,shaped"
    )
    .unwrap();
    for f in frames {
        let t = f.t;
        writeln!(
            out,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            f.wall,
            f.position,
            f.pts,
            f.count,
            f.ready as u8,
            t.render,
            t.transfer,
            t.upload,
            t.advance,
            t.ink,
            t.controls,
            t.end,
            t.present,
            t.shaped
        )
        .unwrap();
    }
    out.flush().unwrap();
}

fn read_proof(p: &Player) -> Result<Vec<u8>> {
    unsafe {
        let back: ID3D11Texture2D = p.display.chain.GetBuffer(0)?;
        texture_bytes(&back)
    }
}

fn texture_bytes(back: &ID3D11Texture2D) -> Result<Vec<u8>> {
    unsafe {
        let device = back.GetDevice()?;
        let context = device.GetImmediateContext()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        back.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or(E_FAIL)?;
        context.CopyResource(&staging, back);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let pitch = desc.Width as usize * 4;
        let mut pixels = Vec::with_capacity(pitch * desc.Height as usize);
        for y in 0..desc.Height as usize {
            let ptr = map.pData.cast::<u8>().add(y * map.RowPitch as usize);
            pixels.extend_from_slice(std::slice::from_raw_parts(ptr, pitch));
        }
        context.Unmap(&staging, 0);
        Ok(pixels)
    }
}

// Compatibility diagnostic only. Each transfer reads the same paused video sample.
// No mapped bytes or second engine are part of a timed playback pass.
fn surface_check(p: &mut Player, path: &Path, dir: &Path, managed: bool) -> Result<Value> {
    use windows::Win32::{
        Graphics::Dxgi::{Common::*, IDXGISurface},
        Media::MediaFoundation::{
            MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA, MFARGB, MFCreateDXGIDeviceManager,
        },
    };
    unsafe {
        let device: ID3D11Device = p.display.chain.GetDevice()?;
        let mut manager = None;
        if managed {
            let guard: ID3D11Multithread = device.GetImmediateContext()?.cast()?;
            let _ = guard.SetMultithreadProtected(true);
            let mut token = 0;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            manager
                .as_ref()
                .ok_or(E_FAIL)?
                .ResetDevice(&device, token)?;
        }
        let video = Video::test_engine(path, manager.as_ref())?;
        let engine = &video.engine;
        let start = Instant::now();
        let mut pts = 0;
        loop {
            if !p.step()? || start.elapsed() > Duration::from_secs(10) {
                return Err(E_FAIL.into());
            }
            if engine.GetReadyState() < MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA.0 as u16 {
                continue;
            }
            let result = (engine.vtable().OnVideoStreamTick)(engine.as_raw(), &mut pts);
            result.ok()?;
            if result == S_OK {
                break;
            }
        }
        engine.Pause()?;
        let mut width = 0;
        let mut height = 0;
        engine.GetNativeVideoSize(Some(&mut width), Some(&mut height))?;
        assert_eq!((width, height), (1920, 1080));
        let dst = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        let border = MFARGB {
            rgbAlpha: 255,
            ..Default::default()
        };
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bitmap = wic.CreateBitmap(
            width,
            height,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapCacheOnDemand,
        )?;
        let stride = width * 4;
        let mut data = vec![0u8; (stride * height) as usize];
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: data.as_ptr().cast(),
            SysMemPitch: stride,
            SysMemSlicePitch: stride * height,
        };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            ..Default::default()
        };
        let mut dest = None;
        device.CreateTexture2D(&desc, Some(&initial), Some(&mut dest))?;
        let texture = dest.ok_or(E_FAIL)?;
        let surface: IDXGISurface = texture.cast()?;
        let mut results = json!({"pts":pts});
        let label = if managed { "manager" } else { "software" };
        for kind in ["wic", "surface", "texture", "wic2"] {
            let result = match kind {
                "surface" => engine.TransferVideoFrame(&surface, None, &dst, Some(&border)),
                "texture" => engine.TransferVideoFrame(&texture, None, &dst, Some(&border)),
                _ => engine.TransferVideoFrame(&bitmap, None, &dst, Some(&border)),
            };
            if let Err(err) = result {
                results[kind] = json!(format!("{:08x}", err.code().0));
                continue;
            }
            let bytes = if kind.starts_with("wic") {
                bitmap.CopyPixels(std::ptr::null(), stride, &mut data)?;
                data.clone()
            } else {
                texture_bytes(&texture)?
            };
            fs::write(dir.join(format!("sample-{label}-{kind}.raw")), &bytes).unwrap();
            results[kind] = json!("ok");
        }
        Ok(results)
    }
}

// WIC reference vs the texture actually kept by the player, after timing stops.
fn compare_upload(p: &Player) -> Result<Value> {
    let original = p.movie.as_ref().unwrap().video.surface.as_ref().unwrap();
    let bitmap = p.display.frame.as_ref().unwrap();
    let mut width = 0;
    let mut height = 0;
    let mut expected = vec![0u8; 1920 * 1080 * 4];
    unsafe {
        original.GetSize(&mut width, &mut height)?;
        assert_eq!((width, height), (1920, 1080));
        original.CopyPixels(std::ptr::null(), width * 4, &mut expected)?;
        let got = texture_bytes(&bitmap.GetSurface()?.cast()?)?;
        assert_eq!(got.len(), expected.len());
        let differences = got
            .iter()
            .zip(expected.iter())
            .filter(|(a, b)| a != b)
            .count();
        Ok(
            json!({"bytes":got.len(),"diff":differences,"copies":0,"path":p.display.probe_upload_path()}),
        )
    }
}

// Third, untimed pass. Check every transfer, including the reuse transition.
// All readbacks happen after the normal first and replay statistics are saved.
fn verify_each_transfer(p: &mut Player, dir: &Path) -> Result<()> {
    let restart = Instant::now();
    unsafe {
        PostMessageW(
            Some(p.window),
            WM_KEYDOWN,
            WPARAM(VK_SPACE.0 as usize),
            LPARAM(0),
        )?;
    }
    let mut captured = Vec::new();
    let mut playing = false;
    let mut fresh = false;
    loop {
        TIMES.set(Times::default());
        assert!(p.step()?);
        assert!(restart.elapsed() < Duration::from_secs(35));
        let clock = p.last_clock.expect("video present");
        playing |= !clock.ended && clock.time_ms < 2000;
        if playing && TIMES.get().transfer > 0 {
            let pts = p.movie.as_ref().unwrap().video.pts.unwrap();
            let frame = compare_upload(p)?;
            assert_eq!(frame["diff"], 0);
            assert_eq!(frame["bytes"], 8294400);
            captured.push(json!({"pts":pts,"pos":clock.time_ms,"observed":frame}));
            fresh |= pts >= 0 && pts < 10_000_000;
        }
        if playing && clock.ended {
            break;
        }
    }
    assert!(
        fresh && captured.len() >= 45,
        "only {} frames in the audit pass",
        captured.len()
    );
    fs::write(dir.join("transfers.json"), json!(captured).to_string()).unwrap();
    Ok(())
}

fn background(tint: [u8; 4]) -> Vec<u8> {
    let mut pixels = tint.repeat(1920 * 1080);
    if std::env::var_os("LAB_PATTERN").is_some() {
        for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let x = i % 1920;
            let y = i / 1920;
            pixel[0] = (tint[0] as usize + 3 * x + y).rem_euclid(184) as u8;
            pixel[1] = (tint[1] as usize + 2 * y + 7 * x).rem_euclid(192) as u8;
            pixel[2] = (tint[2] as usize + 11 * (x ^ y)).rem_euclid(168) as u8;
        }
    }
    pixels
}

// Same synthetic background, status and media timestamps across builds, independent
// of the scheduler and decoder. Never read back the swapchain in timed playback.
fn proof(p: &mut Player, dir: &Path, rows: Vec<Comment>, rate: u64) -> Result<()> {
    let pixels = background([83u8, 66, 39, 255]);
    let bitmap = unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        wic.CreateBitmapFromMemory(
            1920,
            1080,
            &GUID_WICPixelFormat32bppPBGRA,
            1920 * 4,
            &pixels,
        )?
    };
    let alternate = if std::env::var_os("LAB_UPLOAD").is_some() {
        let pixels = background([162u8, 122, 89, 255]);
        let image = unsafe {
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            wic.CreateBitmapFromMemory(
                1920,
                1080,
                &GUID_WICPixelFormat32bppPBGRA,
                1920 * 4,
                &pixels,
            )?
        };
        Some(image)
    } else {
        None
    };
    p.display.update_frame(&bitmap)?;
    let prepare = Instant::now();
    p.display.set_comments(rows);
    let setup = prepare.elapsed().as_nanos() as u64;
    let mut out = BufWriter::new(fs::File::create(dir.join("geometry.txt")).unwrap());
    let mut trace = Vec::new();
    let mut times: Vec<_> = (0..480 / rate).map(|i| i * rate * 1000 / 60).collect();
    let last = times.len();
    times.extend([7999, 8000, 80, 1300, 1300, 3999, 4000, 6456, 5400, 7950]);
    let extra = times.len();
    let sizes = [
        (1383, 860),
        (729, 481),
        (471, 303),
        (1197, 672),
        (747, 1191),
    ];
    if std::env::var_os("LAB_EDGES").is_some() {
        for _ in sizes {
            times.extend([173, 2045, 2379, 3821, 4320, 6891, 7654]);
        }
    }
    let labels = times.len();
    if std::env::var_os("LAB_LABELS").is_some() {
        times.extend([
            0, 900, 1001, 59998, 60001, 3599999, 3600000, 3601000, 1000, 1000,
        ]);
    }
    let mut recorded = 0;
    for (i, ms) in times.into_iter().enumerate() {
        if i >= extra && i < labels && (i - extra) % 7 == 0 {
            let (w, h) = sizes[(i - extra) / 7];
            unsafe {
                SetWindowPos(
                    p.window,
                    None,
                    0,
                    0,
                    w,
                    h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )?;
            }
        }
        if i == last + 4 {
            unsafe {
                SetWindowPos(
                    p.window,
                    None,
                    0,
                    0,
                    720,
                    570,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )?;
            }
        }
        let clock = Clock {
            time_ms: ms,
            duration_ms: if i >= labels { 3601000 } else { 8000 },
            paused: if i >= labels {
                i % 2 == 1
            } else {
                i >= last + 3
            },
            ended: i >= labels && ms == 3601000,
        };
        TIMES.set(Times::default());
        let started = Instant::now();
        if let Some(image) = &alternate {
            p.display
                .update_frame(if i % 2 == 0 { &bitmap } else { image })?;
            record(|t| t.upload = started.elapsed().as_nanos() as u64);
        }
        let display_status = if i >= labels {
            [
                "",
                "sm9　コメントを取得中…",
                "sm9　コメント 12,000 件",
                "再生中　あいうえお　🌱　合成確認用",
                "試験中の読み込み",
            ][(i - labels) % 5]
        } else {
            &p.status
        };
        p.display.draw(p.window, Some(clock), display_status)?;
        let mut t = TIMES.get();
        t.render = started.elapsed().as_nanos() as u64;
        recorded += p.display.probe_commands();
        let lines = &p.display.timeline.visible;
        trace.push(Frame {
            wall: 0,
            position: ms,
            pts: 0,
            count: lines.len(),
            ready: true,
            t,
        });
        let (w, h) = p.display.timeline.viewport;
        write!(
            out,
            "{i} {ms} {} {:x} {:x}",
            lines.len(),
            w.to_bits(),
            h.to_bits()
        )
        .unwrap();
        for l in lines {
            write!(
                out,
                " {}:{}:{}:{:x}:{:x}:{:x}",
                l.index,
                l.lane,
                l.start,
                l.width.to_bits(),
                l.left(ms, w).to_bits(),
                l.left(ms + 1, w).to_bits()
            )
            .unwrap();
        }
        writeln!(out).unwrap();
        if matches!(
            ms,
            0 | 100 | 300 | 500 | 1100 | 2000 | 3000 | 3700 | 4000 | 5500 | 7500
        ) || i >= last
        {
            let data = read_proof(p)?;
            fs::write(dir.join(format!("frame-{i:04}-{ms:04}.bgra")), &data).unwrap();
            if ms == 2000 && !lines.is_empty() {
                assert!(
                    data[..data.len() / 2]
                        .chunks_exact(4)
                        .any(|p| p[..3].iter().all(|&v| v > 224)),
                    "no ink on proof frame"
                );
            }
        }
    }
    out.flush().unwrap();
    csv(&dir.join("fixed.csv"), &trace);
    let (ws, peak) = memory()?;
    let extra = json!({"prepare_ns":setup,"ws":ws,"peak":peak,"upload":p.display.probe_upload_path(), "recorded":recorded});
    fs::write(dir.join("post.json"), extra.to_string()).unwrap();
    Ok(())
}

#[test]
#[ignore = "Windows laboratory only"]
fn profile_synthetic() -> Result<()> {
    let scene = std::env::var("LAB_SCENE").unwrap();
    let rate: u64 = std::env::var("LAB_RATE").unwrap().parse().unwrap();
    let dir = PathBuf::from(std::env::var_os("LAB_DIR").unwrap());
    let path = dir.join("テスト [sm9].mp4");
    fs::copy(std::env::var_os("LAB_CLIP").unwrap(), &path).unwrap();
    let rows = synthetic(scene.split('_').next().unwrap());
    let count = rows.len();
    let entries: Vec<_> = rows
        .iter()
        .map(|row| json!({"vposMs":row.time_ms,"body":row.text}))
        .collect();
    let bytes = ok(json!({"threads":[{"comments":entries}]})).unwrap().1;
    drop(entries);
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let start = Instant::now();
    let _runtime = Runtime::start()?;
    let mut p = Player::new(Arc::new(move |req| {
        seen.fetch_add(1, Ordering::Relaxed);
        if req.host == WATCH_HOST && req.post.is_none() {
            return ok(json!({
                "video":{"id":"sm9"}, "viewer":null, "comment":{"nvComment":{
                    "server":"https://public.nvcomment.nicovideo.jp",
                    "params":{"targets":[{"id":"123","fork":"main"}]},
                    "threadKey":"synthetic"
                }}
            }));
        }
        assert_eq!(req.host, COMMENT_HOST);
        Ok((200, bytes.clone()))
    }))?;
    if std::env::var_os("LAB_DIRECT").is_some() {
        p.display.probe_direct();
    }
    unsafe {
        SendMessageW(p.window, WM_PAINT, None, None);
    }
    assert!(p.render()?);
    p.display.present()?;
    // A separate diagnostic can vary only WM_TIMER on the same binary.
    if let Ok(ms) = std::env::var("LAB_TIMER_MS") {
        let ms: u32 = ms.parse().unwrap();
        assert!((10..=16).contains(&ms));
        assert_ne!(unsafe { SetTimer(Some(p.window), 1, ms, None) }, 0);
    }
    let init_ns = start.elapsed().as_nanos() as u64;
    let requested: Option<(i32, i32)> = std::env::var("LAB_VIEW")
        .ok()
        .map(|v| {
            let (w, h) = v.split_once('x').unwrap();
            (w.parse().unwrap(), h.parse().unwrap())
        })
        .or_else(|| std::env::var_os("LAB_LARGE").map(|_| (1920, 1130)));
    if let Some((client_w, client_h)) = requested {
        assert!((360..=2560).contains(&client_w) && (270..=1490).contains(&client_h));
        unsafe {
            let mut rc = RECT::default();
            GetClientRect(p.window, &mut rc)?;
            let mut window = RECT::default();
            GetWindowRect(p.window, &mut window)?;
            SetWindowPos(
                p.window,
                None,
                0,
                0,
                client_w + (window.right - window.left) - rc.right,
                client_h + (window.bottom - window.top) - rc.bottom,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
        }
    }
    let (adapter, width, height) = unsafe {
        let back: ID3D11Texture2D = p.display.chain.GetBuffer(0)?;
        let desc = back
            .GetDevice()?
            .cast::<IDXGIDevice>()?
            .GetAdapter()?
            .GetDesc()?;
        let mut bounds = RECT::default();
        GetClientRect(p.window, &mut bounds)?;
        (
            String::from_utf16_lossy(&desc.Description)
                .trim_end_matches('\0')
                .to_owned(),
            bounds.right,
            bounds.bottom,
        )
    };
    if let Some(dims) = requested {
        assert_eq!((width, height), dims, "client clamped");
    }
    let status = format!("sm9　コメント {count} 件");
    if std::env::var_os("LAB_SURFACES").is_some() {
        let mut modes = json!({});
        for (name, managed) in [("software", false), ("manager", true)] {
            modes[name] = surface_check(&mut p, &path, &dir, managed)
                .unwrap_or_else(|e| json!({"error":format!("{:08x}",e.code().0)}));
        }
        fs::write(dir.join("surfaces.json"), modes.to_string()).unwrap();
    }
    if std::env::var_os("LAB_FIXED_ONLY").is_some() {
        p.status = status;
        let metadata = json!({
            "scene":scene,"count":count,"width":width,"height":height,"adapter":adapter,
            "init_ns":init_ns,"rate":rate,"fixed_only":true
        });
        fs::write(dir.join("meta.json"), metadata.to_string()).unwrap();
        proof(&mut p, &dir, rows, rate)?;
        unsafe {
            DestroyWindow(p.window)?;
        }
        drop(p);
        fs::remove_file(path).unwrap();
        return Ok(());
    }
    struct Period(u32);
    impl Drop for Period {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::Media::timeEndPeriod(self.0);
            }
        }
    }
    let period = std::env::var("LAB_PERIOD").ok().map(|v| {
        let ms: u32 = v.parse().unwrap();
        assert!((1..=8).contains(&ms));
        assert_eq!(unsafe { windows::Win32::Media::timeBeginPeriod(ms) }, 0);
        Period(ms)
    });
    let first = live(&mut p, &path, rate, false, &status)?;
    let replay = live(&mut p, &path, rate, true, &status)?;
    drop(period);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    csv(&dir.join("first.csv"), &first.frames);
    csv(&dir.join("replay.csv"), &replay.frames);
    let metadata = json!({
        "scene":scene,"count":count,"width":width,"height":height,"adapter":adapter,
        "init_ns":init_ns, "first":first.meta, "replay":replay.meta
    });
    fs::write(dir.join("meta.json"), metadata.to_string()).unwrap();
    eprintln!("LAB {metadata}");
    if std::env::var_os("LAB_PATTERN").is_some() {
        let result =
            compare_upload(&p).unwrap_or_else(|e| json!({"error":format!("{:08x}",e.code().0)}));
        fs::write(dir.join("source.json"), result.to_string()).unwrap();
    }
    if first.trace.is_some() {
        let proof =
            json!({"first":verify_live(&p,&first,&rows),"replay":verify_live(&p,&replay,&rows)});
        fs::write(dir.join("verified.json"), proof.to_string()).unwrap();
        if let Some(schedules) = std::env::var_os("LAB_TRANSFER_CLOCK") {
            let schedules = PathBuf::from(schedules);
            let save = std::env::var_os("LAB_SAVE_CLOCK").is_some();
            let a = cross_clock(
                &mut p,
                &rows,
                &status,
                &first,
                &schedules.join("first.json"),
                save,
            )?;
            let b = cross_clock(
                &mut p,
                &rows,
                &status,
                &replay,
                &schedules.join("replay.json"),
                save,
            )?;
            fs::write(
                dir.join("retimed.json"),
                json!({"first":a,"replay":b}).to_string(),
            )
            .unwrap();
        }
    }
    if std::env::var_os("LAB_ALL_TRANSFERS").is_some() {
        verify_each_transfer(&mut p, &dir)?;
    }
    if let Ok(n) = std::env::var("LAB_SWITCHES") {
        switches(&mut p, &rows, &dir, &status, n.parse().unwrap())?;
    }
    if std::env::var_os("LAB_PROOF").is_some() {
        proof(&mut p, &dir, rows, rate)?;
    }
    if std::env::var_os("LAB_CYCLE").is_some() {
        assert!(!p.pacing_active());
        let hwnd = p.window;
        unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(VK_SPACE.0 as usize)), None);
        }
        until(&mut p, |p, c| {
            !c.ended && c.time_ms >= 400 && p.pacing_active()
        })?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
        until(
            &mut p,
            |p, _| unsafe { IsIconic(p.window).as_bool() } && !p.pacing_active(),
        )?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        until(&mut p, |p, _| p.pacing_active())?;
        unsafe {
            SendMessageW(hwnd, WM_LBUTTONUP, None, None);
        }
        until(&mut p, |_, c| c.paused)?;
        assert!(!p.pacing_active());
        unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(VK_SPACE.0 as usize)), None);
        }
        until(&mut p, |p, _| p.pacing_active())?;
        p.reset();
        assert!(!p.pacing_active());
        fs::write(dir.join("cycle.json"),r#"{"ended":true,"minimized":true,"restored":true,"paused":true,"resumed":true,"cleared":true}"#).unwrap();
    }
    unsafe {
        DestroyWindow(p.window)?;
    }
    drop(p);
    fs::remove_file(path).unwrap();
    Ok(())
}

// Exercise the release player's messages and actual MF transfers after
// the initial playback and EOF replay measurements. Seeking is lab-only.
fn switches(
    p: &mut Player,
    rows: &[Comment],
    dir: &Path,
    status: &str,
    expected: u32,
) -> Result<()> {
    let hwnd = p.window;
    let post_key = || unsafe {
        PostMessageW(
            Some(hwnd),
            WM_KEYDOWN,
            WPARAM(VK_SPACE.0 as usize),
            LPARAM(0),
        )
    };
    let post_mouse = || unsafe { PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), LPARAM(0)) };
    let set_size = |w: i32, h: i32| -> Result<()> {
        unsafe {
            let mut client = RECT::default();
            GetClientRect(hwnd, &mut client)?;
            let mut wnd = RECT::default();
            GetWindowRect(hwnd, &mut wnd)?;
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                w + wnd.right - wnd.left - client.right,
                h + wnd.bottom - wnd.top - client.bottom,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
    };
    let original = unsafe { p.display.chain.GetDesc1()? };
    let size = (original.Width as i32, original.Height as i32);
    assert_eq!(original.BufferCount, expected);
    let mut samples = Pass {
        frames: Vec::new(),
        trace: Some(LiveTrace {
            geometry: Vec::with_capacity(80000),
            sizes: Vec::with_capacity(500),
        }),
        meta: Value::Null,
    };
    let mut events = Vec::new();
    let begin = Instant::now();
    let pts = |p: &Player| p.movie.as_ref().unwrap().video.pts.unwrap();
    let mut drive = |p: &mut Player, start: Instant| -> Result<(Clock, Times, u64)> {
        TIMES.set(Times::default());
        assert!(p.step()?);
        let ns = start.elapsed().as_nanos() as u64;
        let c = p.last_clock.unwrap();
        let t = TIMES.get();
        if t.render > 0 {
            samples.trace.as_mut().unwrap().capture(p, c.time_ms);
            samples.frames.push(Frame {
                wall: begin.elapsed().as_nanos() as u64,
                position: c.time_ms,
                pts: pts(p),
                count: p.display.timeline.visible.len(),
                ready: p.status == status,
                t,
            });
        }
        assert!(
            begin.elapsed() < Duration::from_secs(40),
            "transition diagnostic timed out"
        );
        Ok((c, t, ns))
    };
    let first = pts(p);
    assert!(p.last_clock.unwrap().ended);
    for round in 0..4u32 {
        // Give the moving image time to advance before pausing it.
        if round == 0 {
            let start = Instant::now();
            post_key()?;
            loop {
                let (c, t, ns) = drive(p, start)?;
                if t.transfer > 0 && pts(p) != first && pts(p) < 10_000_000 && !c.ended && !c.paused
                {
                    events.push(json!({"op":"restart","round":round,"ns":ns,"from":first,"pts":pts(p),"ms":c.time_ms}));
                    break;
                }
                assert!(ns < 4_000_000_000, "fresh restart frame missing");
            }
        }
        let pos = p.last_clock.unwrap().time_ms;
        let start = Instant::now();
        while p.last_clock.unwrap().time_ms < pos + 250 {
            let (_, _, ns) = drive(p, start)?;
            assert!(ns < 2_000_000_000);
        }
        let start = Instant::now();
        post_mouse()?;
        loop {
            let (c, t, ns) = drive(p, start)?;
            if c.paused && t.render > 0 {
                events
                    .push(json!({"op":"pause","round":round,"ns":ns,"pts":pts(p),"ms":c.time_ms}));
                break;
            }
            assert!(ns < 2_000_000_000);
        }
        let settle = Instant::now();
        while settle.elapsed() < Duration::from_millis(130) {
            let (c, _, _) = drive(p, settle)?;
            assert!(c.paused && !c.ended);
        }
        if round == 1 || round == 2 {
            let dest = if round == 1 { 1500u64 } else { 2700u64 };
            let prior = pts(p);
            let start = Instant::now();
            unsafe {
                p.movie
                    .as_ref()
                    .unwrap()
                    .video
                    .engine
                    .SetCurrentTime(dest as f64 / 1000.0)?;
            }
            loop {
                let (c, t, ns) = drive(p, start)?;
                let actual = pts(p);
                if t.transfer > 0
                    && actual != prior
                    && c.paused
                    && actual.abs_diff(dest as i64 * 10000) < 1_000_000
                {
                    events.push(json!({"op":"paused_seek","round":round,"ns":ns,"from":prior,"target_ms":dest,"pts":actual,"ms":c.time_ms}));
                    break;
                }
                assert!(
                    ns < 3_000_000_000,
                    "paused seek missing fresh PTS for {dest}ms: {actual}, {c:?}"
                );
            }
            let saved = pts(p);
            for (i, (w, h)) in [
                (1280, 770),
                (1920, 1130),
                (1279, 769),
                (813, 740),
                (1600, 950),
                (960, 590),
                (729, 481),
                size,
            ]
            .into_iter()
            .enumerate()
            {
                let start = Instant::now();
                set_size(w, h)?;
                loop {
                    let (c, t, ns) = drive(p, start)?;
                    if t.render != 0 {
                        let actual = unsafe { p.display.chain.GetDesc1()? };
                        assert_eq!((actual.Width as i32, actual.Height as i32), (w, h));
                        assert_eq!(actual.BufferCount, expected);
                        assert!(c.paused && !c.ended);
                        assert_eq!(pts(p), saved);
                        events.push(json!({"op":"resize","round":round,"ns":ns,"i":i,"width":w,"height":h,"count":actual.BufferCount,
                            "pts":pts(p),"ms":c.time_ms,"visible":p.display.timeline.visible.len(),"render_ns":t.render,"present_ns":t.present}));
                        break;
                    }
                    assert!(ns < 2_000_000_000);
                }
            }
        }
        let prior = pts(p);
        let start = Instant::now();
        post_key()?;
        loop {
            let (c, t, ns) = drive(p, start)?;
            let actual = pts(p);
            if t.transfer > 0 && actual > prior && !c.paused && !c.ended {
                events.push(
                    json!({"op":if round==1||round==2 {"resume_after_size"} else {"resume"},
                    "round":round,"ns":ns,"from":prior,"pts":actual,"ms":c.time_ms}),
                );
                break;
            }
            assert!(ns < 3_000_000_000, "resume missing fresh PTS");
        }
        let dest = [4200u64, 5000, 3800, 1000][round as usize];
        let prior = pts(p);
        let start = Instant::now();
        unsafe {
            p.movie
                .as_ref()
                .unwrap()
                .video
                .engine
                .SetCurrentTime(dest as f64 / 1000.0)?;
        }
        loop {
            let (c, t, ns) = drive(p, start)?;
            let actual = pts(p);
            if t.transfer > 0
                && actual != prior
                && !c.paused
                && !c.ended
                && actual.abs_diff(dest as i64 * 10000) < 5_000_000
            {
                events.push(json!({"op":"playing_seek","round":round,"ns":ns,"from":prior,"target_ms":dest,"pts":actual,"ms":c.time_ms}));
                break;
            }
            assert!(
                ns < 3_000_000_000,
                "playing seek missing new PTS at {dest}ms"
            );
        }
    }
    post_mouse()?;
    while !p.last_clock.unwrap().paused {
        drive(p, begin)?;
    }
    // Vary the input offset across the full timer cycle. Wait only while
    // paused, before posting a message and starting the measurement.
    let mut tests = Vec::new();
    if std::env::var_os("LAB_RESUMES").is_some() {
        for i in 0..32u32 {
            let settled = Instant::now();
            while settled.elapsed() < Duration::from_millis(126) {
                let (c, _, _) = drive(p, settled)?;
                assert!(c.paused && !c.ended);
            }
            let offset = i * 17 % 32;
            let wait = Instant::now();
            std::thread::sleep(Duration::from_millis(offset.into()));
            let idle = wait.elapsed().as_nanos() as u64;
            let prev = pts(p);
            let start = Instant::now();
            post_key()?;
            let mut unpaused = None;
            let (position, now, ns) = loop {
                let (c, t, ns) = drive(p, start)?;
                if !c.paused && t.render > 0 {
                    unpaused.get_or_insert(ns);
                    if t.transfer > 0 && pts(p) > prev {
                        break (c.time_ms, pts(p), ns);
                    }
                }
                assert!(ns < 1_000_000_000 && !c.ended, "resume #{i} took too long");
            };
            while p.last_clock.unwrap().time_ms < position + 36 {
                let (c, _, latency) = drive(p, start)?;
                assert!(!c.ended && !c.paused && latency < 1_500_000_000);
            }
            let start = Instant::now();
            post_mouse()?;
            let latency = loop {
                let (c, t, ns) = drive(p, start)?;
                if c.paused && t.render > 0 {
                    break ns;
                }
                assert!(ns < 1_000_000_000 && !c.ended);
            };
            tests.push(
                json!({"i":i,"offset":offset,"idle_ns":idle,"first_ns":unpaused.unwrap(),
                "fresh_ns":ns,"from":prev,"pts":now,"ms":position,"pause_ns":latency}),
            );
        }
        let d = unsafe { p.display.chain.GetDesc1()? };
        assert_eq!((d.Width as i32, d.Height as i32), size);
        assert_eq!(d.BufferCount, expected);
        fs::write(dir.join("resumes.json"), json!(tests).to_string()).unwrap();
    }
    let checked = verify_live(p, &samples, rows);
    let (_, peak) = memory()?;
    fs::write(
        dir.join("switches.json"),
        json!({"events":events,"initial":size,"buffers":expected,
        "geometry":checked,"peak_ws":peak})
        .to_string(),
    )
    .unwrap();
    Ok(())
}
