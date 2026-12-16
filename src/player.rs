mod display;
mod media;

use crate::comments::{Failure, Loader, Pending, Transport, VideoId, winhttp};
use display::{Display, timestamp};
use media::{Clock, Runtime, Video};
use std::cell::RefCell;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::ValidateRect,
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW,
            SYNCHRONIZATION_SYNCHRONIZE, SetWaitableTimer, TIMER_MODIFY_STATE,
        },
    },
    UI::{HiDpi::*, Input::KeyboardAndMouse::VK_SPACE, Shell::*, WindowsAndMessaging::*},
};
use windows::core::{Error, HSTRING, Owned, Result, w};

#[derive(Default)]
struct Events {
    open: Option<PathBuf>,
    toggle: bool,
    redraw: bool,
    quit: bool,
}

// DispatchMessage, COM and DXGI may reenter the window procedure. Keep all
// of the mutable player state in the outer loop, never behind a window pointer.
thread_local! {
    static EVENTS: RefCell<Events> = RefCell::new(Events::default());
}

fn dropped_file(drop: HDROP) -> Option<PathBuf> {
    unsafe {
        let length = DragQueryFileW(drop, 0, None);
        let mut buf = vec![0; length as usize + 1];
        let copied = DragQueryFileW(drop, 0, Some(&mut buf));
        DragFinish(drop);
        (length != 0 && length == copied)
            .then(|| PathBuf::from(OsString::from_wide(&buf[..length as usize])))
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DROPFILES => {
            let path = dropped_file(HDROP(wp.0 as *mut _));
            EVENTS.with_borrow_mut(|events| {
                events.open = path;
                events.toggle = false;
            });
        }
        WM_KEYDOWN if wp.0 == VK_SPACE.0 as usize && lp.0 & (1 << 30) == 0 => {
            EVENTS.with_borrow_mut(|e| e.toggle = !e.toggle);
        }
        WM_LBUTTONUP => EVENTS.with_borrow_mut(|e| e.toggle = !e.toggle),
        WM_SIZE => EVENTS.with_borrow_mut(|e| e.redraw = true),
        WM_PAINT => {
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
            EVENTS.with_borrow_mut(|e| e.redraw = true);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_DPICHANGED => unsafe {
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        },
        WM_DESTROY => {
            EVENTS.with_borrow_mut(|e| e.quit = true);
            unsafe {
                PostQuitMessage(0);
            }
        }
        WM_TIMER => {}
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

fn create_window() -> Result<HWND> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: w!("Niconeon.Player"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_thread());
        }
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            w!("Niconeon"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            976,
            629,
            None,
            None,
            Some(instance),
            None,
        )?;
        DragAcceptFiles(window, true);
        if SetTimer(Some(window), 1, 16, None) == 0 {
            return Err(Error::from_thread());
        }
        let _ = ShowWindow(window, SW_SHOW);
        Ok(window)
    }
}

struct Movie {
    video: Video,
    name: String,
    id: std::result::Result<VideoId, Failure>,
    pending: Option<Pending>,
}

// Leave the ordinary window timer in place for idle windows and older systems.
struct FrameClock {
    timer: Owned<HANDLE>,
    next: Instant,
}

impl FrameClock {
    const INTERVAL: Duration = Duration::from_nanos(16_666_667);

    fn new() -> Result<Self> {
        let timer = unsafe {
            Owned::new(CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                (TIMER_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE).0,
            )?)
        };
        Ok(Self {
            timer,
            next: Instant::now() + Self::INTERVAL,
        })
    }

    fn wait(&mut self, window: HWND) -> Result<Option<MSG>> {
        let left = self.next.saturating_duration_since(Instant::now());
        let mut message = MSG::default();
        unsafe {
            if !left.is_zero() {
                let due = -(left.as_nanos().div_ceil(100) as i64);
                SetWaitableTimer(*self.timer, &due, 0, None, None, false)?;
                loop {
                    let signal = MsgWaitForMultipleObjectsEx(
                        Some(&[*self.timer]),
                        100,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                    if signal == WAIT_OBJECT_0 {
                        break;
                    }
                    if signal == WAIT_FAILED || signal == WAIT_TIMEOUT {
                        return Err(E_FAIL.into());
                    }
                    if !PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        // A synchronous window message can also set player events.
                        return Ok(None);
                    }
                    if message.message != WM_TIMER
                        || message.hwnd != window
                        || message.wParam.0 != 1
                    {
                        return Ok(Some(message));
                    }
                }
            }
            // A late frame must neither starve input nor queue catch-up draws.
            let now = Instant::now();
            self.next += Self::INTERVAL;
            if self.next <= now {
                self.next = now + Self::INTERVAL;
            }
            Ok(PeekMessageW(&mut message, None, 0, 0, PM_REMOVE)
                .as_bool()
                .then_some(message))
        }
    }
}

struct Player {
    window: HWND,
    display: Display,
    loader: Option<Loader>,
    movie: Option<Movie>,
    status: String,
    title: String,
    last_clock: Option<Clock>,
    timer: Option<FrameClock>,
    timer_unavailable: bool,
}

impl Player {
    fn new(send: Transport) -> Result<Self> {
        let window = create_window()?;
        Ok(Self {
            window,
            display: Display::new(window)?,
            loader: Loader::new(send).ok(),
            movie: None,
            status: String::new(),
            title: String::new(),
            last_clock: None,
            timer: None,
            timer_unavailable: false,
        })
    }

    fn reset(&mut self) {
        // Dropping Pending detaches this movie's reply, including same-ID reopens.
        self.movie = None;
        self.display.clear_movie();
        self.last_clock = None;
        self.status.clear();
    }

    fn open(&mut self, path: &Path) -> Result<()> {
        self.reset();
        let video = Video::open(path)?;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        self.movie = Some(Movie {
            video,
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            id: VideoId::detect(&stem),
            pending: None,
        });
        Ok(())
    }

    fn update(&mut self, toggle: bool) -> Result<bool> {
        let Some(movie) = self.movie.as_mut() else {
            return Ok(false);
        };
        if toggle {
            movie.video.toggle()?;
        }
        let mut dirty = toggle;
        let first = movie.video.pts.is_none();
        if let Some(frame) = movie.video.next_frame()? {
            self.display.update_frame(frame)?;
            dirty = true;
            if first {
                // Never contact the service for an unreadable/non-video file.
                self.status = match (&movie.id, &self.loader) {
                    (Ok(id), Some(loader)) => {
                        movie.pending = Some(loader.start(id.clone()));
                        format!("{}　コメントを取得中…", id.as_str())
                    }
                    (Err(err), _) => err.message().to_owned(),
                    (_, None) => Failure::Network.message().to_owned(),
                };
            }
        }
        if let Some(result) = movie.pending.as_ref().and_then(Pending::poll) {
            movie.pending = None;
            dirty = true;
            self.status = match result {
                Ok(rows) => {
                    let count = rows.len();
                    self.display.set_comments(rows);
                    let id = movie.id.as_ref().map(VideoId::as_str).unwrap_or_default();
                    format!("{id}　コメント {count} 件")
                }
                Err(failure) => failure.message().to_owned(),
            };
        }
        let clock = movie.video.clock();
        dirty |= self.last_clock != Some(clock);
        self.last_clock = Some(clock);
        Ok(dirty)
    }

    // Called after dispatching window messages, including the frame timer.
    // Return true if the completed D3D back buffer is ready to present.
    fn render(&mut self) -> Result<bool> {
        let events = EVENTS.take();
        if events.quit {
            return Ok(false);
        }
        let mut dirty = events.redraw || events.open.is_some();
        let opened = events.open.as_deref().map_or(Ok(()), |p| self.open(p));
        match opened.and_then(|_| self.update(events.toggle)) {
            Ok(changed) => dirty |= changed,
            Err(error) => {
                self.reset();
                self.status = format!("動画を再生できません  (0x{:08X})", error.code().0);
                dirty = true;
            }
        }
        if !dirty || unsafe { IsIconic(self.window).as_bool() } {
            return Ok(false);
        }
        let title = match (&self.movie, self.last_clock) {
            (Some(movie), Some(clock)) => {
                let state = if clock.ended {
                    "終了"
                } else if clock.paused {
                    "一時停止"
                } else {
                    "再生中"
                };
                format!(
                    "Niconeon  •  {}  —  {}  {}",
                    movie.name,
                    state,
                    timestamp(clock.time_ms)
                )
            }
            _ => "Niconeon".to_owned(),
        };
        if self.title != title {
            unsafe {
                SetWindowTextW(self.window, &HSTRING::from(&title))?;
            }
            self.title = title;
        }
        self.display
            .draw(self.window, self.last_clock, &self.status)?;
        Ok(true)
    }

    fn wait_for_input(&mut self) -> Result<Option<MSG>> {
        let playing = self.last_clock.is_some_and(|c| !c.paused && !c.ended)
            && self.movie.as_ref().is_some_and(|m| m.video.pts.is_some())
            && !unsafe { IsIconic(self.window).as_bool() };
        if !playing {
            self.timer = None;
        } else if self.timer.is_none() && !self.timer_unavailable {
            self.timer = FrameClock::new().ok();
            self.timer_unavailable = self.timer.is_none();
        }

        if let Some(timer) = self.timer.as_mut() {
            match timer.wait(self.window) {
                Ok(message) => return Ok(message),
                Err(_) => {
                    self.timer = None;
                    self.timer_unavailable = true;
                }
            }
        }
        let mut msg = MSG::default();
        if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 == -1 {
            return Err(Error::from_thread());
        }
        Ok(Some(msg))
    }

    fn step(&mut self) -> Result<bool> {
        if let Some(msg) = self.wait_for_input()? {
            if msg.message == WM_QUIT {
                return Ok(false);
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if self.render()? {
            self.display.present()?;
        }
        Ok(true)
    }
}

pub fn run() -> Result<()> {
    let _runtime = Runtime::start()?;
    let mut player = Player::new(Arc::new(winhttp::send))?;
    while player.step()? {}
    Ok(())
}
#[cfg(test)]
mod smoke;
