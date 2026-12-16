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

thread_local! { static TIMES: Cell<Times> = Cell::new(Times::default()); }

pub(super) fn record(f: impl FnOnce(&mut Times)) {
    let mut t = TIMES.get();
    f(&mut t);
    TIMES.set(t);
}

fn synthetic(name: &str) -> Vec<Comment> {
    let mut rows = Vec::new();
    let count = match name {
        "none" => 0,
        "normal" => 64,
        "burst" => 6054,
        "dense" => 12_000,
        _ => panic!("unexpected scene"),
    };
    for i in 0..count {
        let time_ms = match name {
            "normal" => i * 125,
            "burst" if i < 6000 => i / 5,
            "burst" => 1250 + (i - 6000) * 125,
            _ => i * 8000 / 12_000,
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
        rows.push(Comment { time_ms, text });
    }
    rows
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

struct Pass {
    frames: Vec<Frame>,
    meta: Value,
}

fn live(p: &mut Player, path: &Path, rate: u64, replay: bool, status: &str) -> Result<Pass> {
    let mut frames = Vec::with_capacity(2048);
    let initial_cpu = cpu()?;
    let start = Instant::now();
    if !replay {
        send_drop_from_path(p.window, path)?;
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
            wall < 30_000_000_000,
            "playback timed out at {:?}",
            p.last_clock
        );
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
            if observed_rate == 0.0 && clock.time_ms >= 500 {
                observed_rate = unsafe { movie.video.engine.GetPlaybackRate() };
                assert!(
                    (observed_rate - rate as f64).abs() < 0.001,
                    "wrong media rate {observed_rate}"
                );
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
        if running && clock.ended {
            break;
        }
    }
    let wall_ns = start.elapsed().as_nanos() as u64;
    let cpu_ns = cpu()? - initial_cpu;
    let (ws, peak) = memory()?;
    assert_eq!(p.status, status);
    assert!(frames.len() > 20 && frames.last().unwrap().position > 7500);
    assert!(frames.iter().any(|f| f.count > 0) || status.contains("コメント 0 件"));
    Ok(Pass {
        frames,
        meta: json!({
            "replay":replay, "wall_ns":wall_ns, "cpu_ns":cpu_ns, "rate":observed_rate,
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

fn read_back(p: &Player) -> Result<Vec<u8>> {
    unsafe {
        let back: ID3D11Texture2D = p.display.chain.GetBuffer(0)?;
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
        context.CopyResource(&staging, &back);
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

// Same synthetic background, status and media timestamps across builds, independent
// of the scheduler and decoder. Never read back the swapchain in timed playback.
fn proof(p: &mut Player, dir: &Path, rows: Vec<Comment>, rate: u64) -> Result<()> {
    let pixels = [83u8, 66, 39, 255].repeat(1920 * 1080);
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
    p.display.update_frame(&bitmap)?;
    p.display.set_comments(rows);
    let mut out = BufWriter::new(fs::File::create(dir.join("geometry.txt")).unwrap());
    let mut trace = Vec::new();
    let mut times: Vec<_> = (0..480 / rate).map(|i| i * rate * 1000 / 60).collect();
    let last = times.len();
    times.extend([7999, 8000, 80, 1300, 1300, 3999, 4000, 6456, 5400, 7950]);
    for (i, ms) in times.into_iter().enumerate() {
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
            duration_ms: 8000,
            paused: i >= last + 3,
            ended: false,
        };
        TIMES.set(Times::default());
        let started = Instant::now();
        p.display.draw(p.window, Some(clock), &p.status)?;
        let mut t = TIMES.get();
        t.render = started.elapsed().as_nanos() as u64;
        let lines = &p.display.timeline.visible;
        trace.push(Frame {
            wall: 0,
            position: ms,
            pts: 0,
            count: lines.len(),
            ready: true,
            t,
        });
        write!(out, "{i} {ms} {}", lines.len()).unwrap();
        for l in lines {
            write!(
                out,
                " {}:{}:{:x}:{:x}",
                l.lane,
                l.start,
                l.width.to_bits(),
                l.left(ms, 960.0).to_bits()
            )
            .unwrap();
        }
        writeln!(out).unwrap();
        if matches!(
            ms,
            0 | 100 | 300 | 500 | 1100 | 2000 | 3000 | 3700 | 4000 | 5500 | 7500
        ) || i >= last
        {
            let data = read_back(p)?;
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
    let rows = synthetic(&scene);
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
    let status = format!("sm9　コメント {count} 件");
    let first = live(&mut p, &path, rate, false, &status)?;
    let replay = live(&mut p, &path, rate, true, &status)?;
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    csv(&dir.join("first.csv"), &first.frames);
    csv(&dir.join("replay.csv"), &replay.frames);
    let metadata = json!({
        "scene":scene,"count":count,"width":width,"height":height,"adapter":adapter,
        "init_ns":init_ns, "first":first.meta, "replay":replay.meta
    });
    fs::write(dir.join("meta.json"), metadata.to_string()).unwrap();
    eprintln!("LAB {metadata}");
    if std::env::var_os("LAB_PROOF").is_some() {
        proof(&mut p, &dir, rows, rate)?;
    }
    unsafe {
        DestroyWindow(p.window)?;
    }
    drop(p);
    fs::remove_file(path).unwrap();
    Ok(())
}
