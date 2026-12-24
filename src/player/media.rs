//! Frame-server playback. The engine owns the audio clock. We keep the last
//! video surface independent of the swap chain so repainting cannot add trails.
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};
use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};
use windows::Win32::{
    Foundation::{E_FAIL, E_INVALIDARG, HANDLE, INVALID_HANDLE_VALUE, RECT, S_FALSE},
    Graphics::{
        Direct2D::{Common::D2D1_ALPHA_MODE_PREMULTIPLIED, ID2D1Bitmap1},
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
        Imaging::*,
    },
    Media::MediaFoundation::*,
    System::{Com::*, Memory::*, Threading::SetEvent},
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

// Own the WIC bitmap and the matching view together. WIC releases its
// reference to the section before the view and handle are dropped.
pub(super) struct VideoFrame {
    pub(super) bitmap: IWICBitmap,
    pixels: Option<Pixels>,
}

struct Pixels {
    _section: windows::core::Owned<HANDLE>,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    pitch: u32,
    height: u32,
}

impl Drop for Pixels {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
        }
    }
}

impl VideoFrame {
    fn mapped(width: u32, height: u32) -> Result<Self> {
        let pitch = width.checked_mul(4).ok_or(E_FAIL)?;
        let bytes = pitch.checked_mul(height).ok_or(E_FAIL)?;
        // Bound the extra address range to one 1080p image.
        if bytes == 0 || bytes > 1920 * 1080 * 4 {
            return Err(E_FAIL.into());
        }
        unsafe {
            // An unnamed, private, page-file-backed section. No on-disk file.
            let section = windows::core::Owned::new(CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                bytes,
                PCWSTR::null(),
            )?);
            let bitmap = WICCreateBitmapFromSectionEx(
                width,
                height,
                &GUID_WICPixelFormat32bppPBGRA,
                *section,
                pitch,
                0,
                WICSectionAccessLevelReadWrite,
            )?;
            let view = MapViewOfFile(*section, FILE_MAP_READ, 0, 0, bytes as usize);
            if view.Value.is_null() {
                return Err(E_FAIL.into());
            }
            Ok(Self {
                bitmap,
                pixels: Some(Pixels {
                    _section: section,
                    view,
                    pitch,
                    height,
                }),
            })
        }
    }

    fn plain(width: u32, height: u32) -> Result<Self> {
        unsafe {
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let bitmap = wic.CreateBitmap(
                width,
                height,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnDemand,
            )?;
            Ok(Self {
                bitmap,
                pixels: None,
            })
        }
    }

    pub(super) fn refresh(&self, target: &ID2D1Bitmap1) -> bool {
        let Some(p) = &self.pixels else {
            return false;
        };
        // TransferVideoFrame has returned and both operations are confined to
        // the UI thread. Copy exactly the initialized rows, with no conversion.
        unsafe {
            let size = target.GetPixelSize();
            let format = target.GetPixelFormat();
            size.width == p.pitch / 4
                && size.height == p.height
                && format.format == DXGI_FORMAT_B8G8R8A8_UNORM
                && format.alphaMode == D2D1_ALPHA_MODE_PREMULTIPLIED
                && target
                    .CopyFromMemory(None, p.view.Value.cast_const(), p.pitch)
                    .is_ok()
        }
    }
}

pub struct Video {
    engine: IMFMediaEngine,
    error: Arc<AtomicI32>,
    surface: Option<VideoFrame>,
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
    pub fn next_frame(&mut self) -> Result<Option<&VideoFrame>> {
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
                self.surface = Some(
                    VideoFrame::mapped(width, height)
                        .or_else(|_| VideoFrame::plain(width, height))?,
                );
            }
            let frame = self.surface.as_mut().ok_or(E_FAIL)?;
            let (mut width, mut height) = (0, 0);
            frame.bitmap.GetSize(&mut width, &mut height)?;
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
            let transfer = |target: &IWICBitmap| {
                self.engine
                    .TransferVideoFrame(target, None, &dst, Some(&border))
            };
            if let Err(error) = transfer(&frame.bitmap) {
                if frame.pixels.is_none() {
                    return Err(error);
                }
                // If the decoder rejects the section, keep using ordinary WIC.
                *frame = VideoFrame::plain(width, height)?;
                transfer(&frame.bitmap)?;
            }
            self.pts = Some(pts);
            Ok(Some(frame))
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

#[test]
fn video_section_matches_packed_rows_and_stays_bounded() -> Result<()> {
    let _runtime = super::Runtime::start()?;
    assert!(VideoFrame::mapped(0, 1).is_err());
    assert!(VideoFrame::mapped(u32::MAX, 2).is_err());
    assert!(VideoFrame::mapped(1920, 1081).is_err());
    let image = VideoFrame::mapped(5, 3)?;
    let pixels = image.pixels.as_ref().unwrap();
    assert_eq!((pixels.pitch, pixels.height), (20, 3));
    // A new page-file section reads as zero even for an odd row width.
    let mut bytes = [0xff; 60];
    unsafe {
        image
            .bitmap
            .CopyPixels(std::ptr::null(), pixels.pitch, &mut bytes)?;
    }
    assert_eq!(bytes, [0; 60]);
    assert!(VideoFrame::plain(5, 3)?.pixels.is_none());
    Ok(())
}
