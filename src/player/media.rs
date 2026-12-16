//! Frame-server playback. The engine owns the audio clock. We keep the last
//! video surface independent of the swap chain so repainting cannot add trails.
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};
use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};
use windows::Win32::{
    Foundation::{E_FAIL, E_INVALIDARG, HANDLE, LPARAM, RECT, S_FALSE, WPARAM},
    Graphics::{Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, Imaging::*},
    Media::MediaFoundation::*,
    System::{
        Com::*,
        Threading::{GetCurrentThreadId, SetEvent},
    },
    UI::WindowsAndMessaging::{PostThreadMessageW, WM_NULL},
};
use windows::core::{BSTR, HRESULT, Interface, PCWSTR, Result, implement};

pub struct Runtime;

impl Runtime {
    pub fn start() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(err) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(err);
            }
        }
        Ok(Self)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

// The media engine calls this on its own threads. No mutable UI state or
// reference back to the engine crosses the callback boundary.
#[implement(IMFMediaEngineNotify)]
struct Notify {
    owner_thread: u32,
    error: Arc<AtomicI32>,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, first: usize, second: u32) -> Result<()> {
        match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_ERROR => {
                let code = if (second as i32) < 0 {
                    second as i32
                } else {
                    E_FAIL.0
                };
                self.error.store(code, Ordering::Release);
            }
            MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY
            | MF_MEDIA_ENGINE_EVENT_PLAYING
            | MF_MEDIA_ENGINE_EVENT_SEEKED => unsafe {
                // Let the player check for a fresh frame without waiting for
                // its next timer tick. The timer still handles missed wakes.
                let _ = PostThreadMessageW(self.owner_thread, WM_NULL, WPARAM(0), LPARAM(0));
            },
            MF_MEDIA_ENGINE_EVENT_NOTIFYSTABLESTATE => unsafe {
                // MF supplies this event handle, and retains ownership of it.
                SetEvent(HANDLE(first as *mut _))?;
            },
            _ => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Clock {
    pub time_ms: u64,
    pub duration_ms: u64,
    pub paused: bool,
    pub ended: bool,
}

pub struct Video {
    engine: IMFMediaEngine,
    error: Arc<AtomicI32>,
    surface: Option<IWICBitmap>,
    pub pts: Option<i64>,
}

impl Video {
    pub fn open(path: &Path) -> Result<Self> {
        // Pass local bytes to MF. Never interpret a dropped string as an
        // Internet URL or open a playlist containing other sources.
        let local = matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !local
            || !path.is_absolute()
            || !matches!(
                extension.as_str(),
                "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm"
            )
            || !path.is_file()
        {
            return Err(E_INVALIDARG.into());
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let error = Arc::new(AtomicI32::new(0));
        let notify: IMFMediaEngineNotify = Notify {
            owner_thread: unsafe { GetCurrentThreadId() },
            error: error.clone(),
        }
        .into();
        unsafe {
            let bytes = MFCreateFile(
                MF_ACCESSMODE_READ,
                MF_OPENMODE_FAIL_IF_NOT_EXIST,
                MF_FILEFLAGS_NONE,
                PCWSTR(wide.as_ptr()),
            )?;
            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.ok_or(E_FAIL)?;
            attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attributes.SetUINT32(
                &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
            )?;
            let engine = factory.CreateInstance(0, &attributes)?;
            let player = Self {
                engine,
                error,
                surface: None,
                pts: None,
            };
            let extended: IMFMediaEngineEx = player.engine.cast()?;
            let hint = BSTR::from(format!("file:///local.{extension}").as_str());
            extended.SetSourceFromByteStream(&bytes, &hint)?;
            player.engine.Play()?;
            Ok(player)
        }
    }

    pub fn clock(&self) -> Clock {
        unsafe {
            Clock {
                time_ms: (self.engine.GetCurrentTime() * 1000.0) as u64,
                duration_ms: (self.engine.GetDuration() * 1000.0) as u64,
                paused: self.engine.IsPaused().as_bool(),
                ended: self.engine.IsEnded().as_bool(),
            }
        }
    }

    #[cfg(test)]
    pub fn has_active_audio(&self) -> bool {
        unsafe {
            self.engine.HasAudio().as_bool()
                && !self.engine.GetMuted().as_bool()
                && self.engine.GetVolume() > 0.0
        }
    }

    pub fn toggle(&self) -> Result<()> {
        unsafe {
            if self.engine.IsEnded().as_bool() {
                self.engine.SetCurrentTime(0.0)?;
                self.engine.Play()
            } else if self.engine.IsPaused().as_bool() {
                self.engine.Play()
            } else {
                self.engine.Pause()
            }
        }
    }

    /// Return only fresh frames. S_FALSE is a successful COM call but means
    /// "keep the previous frame", which the projected Result<i64> cannot express.
    pub fn next_frame(&mut self) -> Result<Option<&IWICBitmap>> {
        HRESULT(self.error.load(Ordering::Acquire)).ok()?;
        unsafe {
            if self.engine.GetReadyState() < MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA.0 as u16 {
                return Ok(None);
            }
            if !self.engine.HasVideo().as_bool() {
                return Err(MF_E_INVALIDMEDIATYPE.into());
            }
            let mut pts = 0;
            let status = (self.engine.vtable().OnVideoStreamTick)(self.engine.as_raw(), &mut pts);
            if status == S_FALSE {
                return Ok(None);
            }
            status.ok()?;
            if self.surface.is_none() {
                let (mut width, mut height) = (0, 0);
                self.engine
                    .GetNativeVideoSize(Some(&mut width), Some(&mut height))?;
                if width == 0 || height == 0 || width > 8192 || height > 8192 {
                    return Err(MF_E_UNSUPPORTED_FORMAT.into());
                }
                let wic: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
                self.surface = Some(wic.CreateBitmap(
                    width,
                    height,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapCacheOnDemand,
                )?);
            }
            let bitmap = self.surface.as_ref().ok_or(E_FAIL)?;
            let (mut width, mut height) = (0, 0);
            bitmap.GetSize(&mut width, &mut height)?;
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
            self.engine
                .TransferVideoFrame(bitmap, None, &dst, Some(&border))?;
            self.pts = Some(pts);
            Ok(Some(bitmap))
        }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}
