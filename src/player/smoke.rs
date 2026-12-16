//! Exercise the real HWND, message pump, MF decoder, clock and D3D11
//! buffer passed to Present. Only the opt-in guest test uses live HTTPS.
use super::*;
use crate::comments::{COMMENT_HOST, Response, WATCH_HOST};
use serde_json::{Value, json};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use windows::Win32::{Graphics::Direct3D11::*, System::Memory::*};

fn ok(data: Value) -> Response {
    Ok((
        200,
        json!({"meta":{"status":200}, "data":data})
            .to_string()
            .into_bytes(),
    ))
}

fn send_drop(window: HWND, name: &str) -> Result<()> {
    let dir = std::env::temp_dir().join(format!("niconeon-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    fs::copy("tests/fixtures/clock.mp4", &path).unwrap();
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let files = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        fWide: true.into(),
        ..Default::default()
    };
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, size_of::<DROPFILES>() + wide.len() * 2)?;
        let ptr = GlobalLock(block).cast::<DROPFILES>();
        assert!(!ptr.is_null());
        ptr.write_unaligned(files);
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.add(1).cast(), wide.len());
        let _ = GlobalUnlock(block);
        // The receiver now owns the block and must call DragFinish.
        SendMessageW(window, WM_DROPFILES, Some(WPARAM(block.0 as usize)), None);
    }
    Ok(())
}

#[derive(Debug)]
struct Sample {
    ms: u64,
    pts: i64,
    green: u8,
    caption_x: Option<f32>,
}

// Read back the actual composed surface, even on runners without a visible
// desktop. The synthetic movie has no white pixels. Exclude the controls.
fn sample(player: &mut Player, label: &str) -> Result<Sample> {
    read_back(player, Some(label))
}

fn read_back(player: &mut Player, synthetic_label: Option<&str>) -> Result<Sample> {
    unsafe {
        SendMessageW(player.window, WM_PAINT, None, None);
        assert!(player.render()?);
        let back: ID3D11Texture2D = player.display.chain.GetBuffer(0)?;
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
        let mut buffer = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut buffer))?;
        let (width, height) = (desc.Width as usize, desc.Height as usize);
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let row = buffer.pData.cast::<u8>().add(y * buffer.RowPitch as usize);
            pixels.extend_from_slice(std::slice::from_raw_parts(row, width * 4));
        }
        context.Unmap(&staging, 0);
        player.display.present()?;
        // Live frames never get a label and must not be saved, even if the
        // environment variable for synthetic snapshots happens to be set.
        if let Some(label) = synthetic_label
            && std::env::var_os("NICONEON_TEST_FRAMES").is_some()
        {
            let mut bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
            for p in pixels.as_chunks::<4>().0 {
                bytes.extend_from_slice(&[p[2], p[1], p[0]]);
            }
            fs::create_dir_all("target/proof").unwrap();
            fs::write(format!("target/proof/{label}.ppm"), bytes).unwrap();
        }
        let mut count = 0;
        let mut sum = 0;
        for (i, pixel) in pixels
            .as_chunks::<4>()
            .0
            .iter()
            .take(width * height * 2 / 3)
            .enumerate()
        {
            if pixel[..3].iter().all(|&c| c > 224) {
                count += 1;
                sum += i % width;
            }
        }
        let sample = Sample {
            ms: player.last_clock.unwrap_or_default().time_ms,
            pts: player
                .movie
                .as_ref()
                .and_then(|m| m.video.pts)
                .unwrap_or(-1),
            green: pixels[(width * (height / 2) + width / 2) * 4 + 1],
            caption_x: (count > 25).then(|| sum as f32 / (count as f32 * width as f32)),
        };
        eprintln!("{}: {sample:?}", synthetic_label.unwrap_or("guest"));
        Ok(sample)
    }
}

fn until(player: &mut Player, condition: impl Fn(&Player, Clock) -> bool) -> Result<()> {
    let timeout = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(player.step()?);
        assert!(player.movie.is_some(), "movie failed: {}", player.status);
        let clock = player.last_clock.unwrap();
        if condition(player, clock) {
            return Ok(());
        }
        assert!(
            Instant::now() < timeout,
            "timed out: {clock:?} / {}",
            player.status
        );
    }
}

#[test]
fn drop_decode_overlay_pause_resume_and_replace() -> Result<()> {
    let _runtime = Runtime::start()?;
    let (release, blocked) = mpsc::channel();
    let blocked = Mutex::new(blocked);
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let mut player = Player::new(Arc::new(move |req| {
        seen.fetch_add(1, Ordering::Relaxed);
        if req.host == WATCH_HOST && req.post.is_none() {
            if req.path.contains("/sm12?") {
                return Err(Failure::Timeout);
            }
            let id = if req.path.contains("/sm11?") {
                "sm11"
            } else {
                assert!(req.path.contains("/sm9?"));
                "sm9"
            };
            return ok(json!({
                "video":{"id":id}, "viewer":null, "comment":{"nvComment":{
                    "server":"https://public.nvcomment.nicovideo.jp",
                    "params":{"targets":[{"id":"123","fork":"main"}]},
                    "threadKey":id
                }}
            }));
        }
        assert_eq!(req.host, COMMENT_HOST);
        let data: Value = serde_json::from_slice(req.post.unwrap()).unwrap();
        if data["threadKey"] == "sm11" {
            blocked
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(15))
                .unwrap();
        }
        ok(json!({"threads":[{"comments":[{"body":"同期テスト","vposMs":250}]}]}))
    }))?;
    let hwnd = player.window;
    assert!(unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_ACCEPTFILES.0 as isize != 0);
    sample(&mut player, "welcome")?;
    send_drop(hwnd, "確認用 #1 [sm9].mp4")?;
    until(&mut player, |p, c| {
        c.time_ms >= 1250 && p.status.contains("1 件")
    })?;
    let first = sample(&mut player, "playing")?;
    let initial_caption = player.display.cached_caption("同期テスト").unwrap();
    let playing = player.display.control_layouts();
    assert_eq!(
        player.caption_timer.is_some(),
        unsafe { player.display.chain.GetDesc1()? }.BufferCount > 2
    );
    assert!(first.pts >= 0 && first.caption_x.is_some());
    assert!(player.movie.as_ref().unwrap().video.has_active_audio());
    eprintln!("Media Engine reports an active audio stream");
    unsafe {
        SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(VK_SPACE.0 as usize)), None);
    }
    until(&mut player, |_, c| c.paused)?;
    let paused = sample(&mut player, "pause")?;
    let paused_labels = player.display.control_layouts();
    assert_ne!(playing[0], paused_labels[0]); // play icon replaces pause
    assert_eq!(playing[2], paused_labels[2]); // same comment status
    assert!(player.caption_timer.is_none());
    let until_release = Instant::now() + Duration::from_millis(350);
    until(&mut player, |_, _| Instant::now() >= until_release)?;
    let held = sample(&mut player, "held")?;
    assert_eq!(held.ms, paused.ms);
    assert_eq!(
        player.display.cached_caption("同期テスト").unwrap(),
        initial_caption
    );
    assert_eq!(player.display.control_layouts(), paused_labels);
    assert_eq!(held.caption_x, paused.caption_x);
    assert_eq!(held.green, paused.green);
    // Resize the swap chain while paused. The last video frame must survive.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            720,
            570,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
    }
    let resized = sample(&mut player, "resized")?;
    assert_eq!(resized.ms, held.ms);
    // A different row height must use a fresh DirectWrite layout.
    assert_ne!(
        player.display.cached_caption("同期テスト").unwrap(),
        initial_caption
    );
    // A different status box width requires a new right-aligned layout.
    assert_ne!(player.display.control_layouts()[2], paused_labels[2]);
    assert!(resized.caption_x.is_some());
    assert!(resized.green.abs_diff(held.green) <= 1);
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            976,
            629,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
    }
    unsafe {
        SendMessageW(hwnd, WM_LBUTTONUP, None, None);
    }
    until(&mut player, |_, c| !c.paused && c.time_ms >= held.ms + 800)?;
    let resumed = sample(&mut player, "resumed")?;
    assert_eq!(
        player.caption_timer.is_some(),
        unsafe { player.display.chain.GetDesc1()? }.BufferCount > 2
    );
    assert!(resumed.pts > held.pts && resumed.green.abs_diff(held.green) > 8);
    let motion = held.caption_x.unwrap() - resumed.caption_x.unwrap();
    let fraction = (resumed.ms - held.ms) as f32 / 4000.0;
    assert!(
        (motion / fraction - 1.05).abs() < 0.30,
        "motion={motion}, time={fraction}"
    );
    until(&mut player, |_, c| c.time_ms >= 4350)?;
    assert!(sample(&mut player, "expired")?.caption_x.is_none());
    let before_replay = player.display.cached_caption("同期テスト").unwrap();
    let later = player.display.control_layouts();
    assert_ne!(later[0], paused_labels[0]);
    assert_ne!(later[1], paused_labels[1]); // elapsed seconds changed
    assert!(player.caption_timer.is_none());

    until(&mut player, |_, clock| clock.ended)?;
    unsafe {
        SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(VK_SPACE.0 as usize)), None);
    }
    until(&mut player, |_, c| {
        !c.ended && !c.paused && (1100..3000).contains(&c.time_ms)
    })?;
    let replay = sample(&mut player, "replay")?;
    assert_eq!(
        player.display.cached_caption("同期テスト").unwrap(),
        before_replay
    );
    assert_eq!(
        player.caption_timer.is_some(),
        unsafe { player.display.chain.GetDesc1()? }.BufferCount > 2
    );
    assert!(replay.pts < resumed.pts && replay.caption_x.is_some());
    assert_eq!(
        calls.load(Ordering::Relaxed),
        2,
        "replay must reuse the same comments"
    );

    // Keep a reply in flight while a file without an ID takes over.
    send_drop(hwnd, "late-sm11.mp4")?;
    until(&mut player, |_, c| {
        c.time_ms > 150 && calls.load(Ordering::Relaxed) == 4
    })?;
    send_drop(hwnd, "ローカルのみ.mp4")?;
    until(&mut player, |p, c| {
        c.time_ms >= 100 && p.status == Failure::NoId.message()
    })?;
    release.send(()).unwrap();
    until(&mut player, |_, c| c.time_ms >= 1100)?;
    assert_eq!(player.status, Failure::NoId.message());
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    assert!(sample(&mut player, "no-id")?.caption_x.is_none());
    assert!(player.display.cached_caption("同期テスト").is_none());
    assert!(player.caption_timer.is_none());

    send_drop(hwnd, "offline [sm12].mp4")?;
    until(&mut player, |p, c| {
        c.time_ms >= 200 && p.status == Failure::Timeout.message()
    })?;
    let offline = sample(&mut player, "offline")?;
    until(&mut player, |_, c| c.time_ms >= offline.ms + 700)?;
    let continued = sample(&mut player, "continued")?;
    assert!(continued.pts > offline.pts && continued.green != offline.green);
    assert!(continued.caption_x.is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 5);
    unsafe {
        DestroyWindow(hwnd)?;
    }
    drop(player);
    let dir = std::env::temp_dir().join(format!("niconeon-test-{}", std::process::id()));
    for name in [
        "確認用 #1 [sm9].mp4",
        "late-sm11.mp4",
        "ローカルのみ.mp4",
        "offline [sm12].mp4",
    ] {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}

#[test]
#[ignore = "opt-in: one public guest lookup with real WinHTTP and live overlay"]
fn public_guest_sm9() -> Result<()> {
    let _runtime = Runtime::start()?;
    let mut player = Player::new(Arc::new(|req| {
        let host = req.host;
        let response = winhttp::send(req);
        if let Ok((status, _)) = response.as_ref() {
            eprintln!("{host} HTTP {status}");
        }
        response
    }))?;
    let hwnd = player.window;
    let toggle = || unsafe {
        SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(VK_SPACE.0 as usize)), None);
    };
    let name = "公開確認 [sm9].mp4";
    send_drop(hwnd, name)?;
    // Keep the short fixture near its beginning while the background
    // request completes. Never retry a refused request.
    until(&mut player, |p, c| {
        !c.paused && c.time_ms >= 150 && p.movie.as_ref().unwrap().video.pts.is_some()
    })?;
    toggle();
    until(&mut player, |p, c| {
        c.paused && p.movie.as_ref().unwrap().pending.is_none()
    })?;
    let count = player
        .status
        .split_whitespace()
        .rev()
        .nth(1)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or_default();
    assert!(count > 0, "guest lookup failed: {}", player.status);
    eprintln!("sm9: {count} comments");
    let start = player.movie.as_ref().unwrap().video.pts.unwrap();
    toggle();
    let mut next = 900;
    loop {
        until(&mut player, |_, c| {
            c.ended || (!c.paused && c.time_ms >= next)
        })?;
        let frame = read_back(&mut player, None)?;
        if frame.caption_x.is_some() && frame.pts > start {
            break;
        }
        assert!(
            !player.last_clock.unwrap().ended,
            "no guest glyphs during fixture"
        );
        next = frame.ms + 250;
    }

    // Compare the same decoded frame with and without its guest captions.
    // No response, thread information or image leaves this process.
    toggle();
    until(&mut player, |_, c| c.paused)?;
    let overlay = read_back(&mut player, None)?;
    assert!(overlay.caption_x.is_some());
    player.display.set_comments(Vec::new());
    let bare = read_back(&mut player, None)?;
    assert_eq!((overlay.ms, overlay.pts), (bare.ms, bare.pts));
    assert!(bare.caption_x.is_none());
    eprintln!("D3D11: guest glyphs verified against the same uncaptioned frame");
    unsafe {
        DestroyWindow(hwnd)?;
    }
    drop(player);
    let dir = std::env::temp_dir().join(format!("niconeon-test-{}", std::process::id()));
    let _ = fs::remove_file(dir.join(name));
    let _ = fs::remove_dir(dir);
    Ok(())
}
