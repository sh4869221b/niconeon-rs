//! Direct2D draws into a D3D11 flip-model swap chain. The same path works
//! on an ordinary GPU and the Windows software adapter (WARP).
use super::media::Clock;
use crate::{comments::Comment, timeline::Timeline};
use std::cell::OnceCell;
use windows::Win32::{
    Foundation::{E_FAIL, HMODULE, HWND, RECT},
    Graphics::{
        Direct2D::{Common::*, *},
        Direct3D::*,
        Direct3D11::*,
        DirectWrite::*,
        Dxgi::{Common::*, *},
        Imaging::IWICBitmap,
    },
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetClientRect},
};
use windows::core::{Interface, Result, w};
use windows_numerics::Vector2;

const INK: u32 = 0x0e111b;
const PANEL: u32 = 0x171d2b;
const PAPER: u32 = 0xf4f7ff;
const MUTED: u32 = 0xacb6ca;
const MINT: u32 = 0x60e5c4;
const STROKE: u32 = 0x344055;

fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (rgb >> 16) as f32 / 255.0,
        g: ((rgb >> 8) & 255) as f32 / 255.0,
        b: (rgb & 255) as f32 / 255.0,
        a: 1.0,
    }
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

fn create_device(driver: D3D_DRIVER_TYPE) -> Result<ID3D11Device> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    Ok(device.ok_or(E_FAIL)?)
}

// Keep the original layout for devices that cannot record or close a list.
struct Caption {
    text: IDWriteTextLayout,
    drawing: OnceCell<Option<ID2D1CommandList>>,
}

// One layout for each of the three labels in the playback bar.
struct Control {
    text: String,
    bounds: (f32, f32),
    size: f32,
    color: u32,
    layout: IDWriteTextLayout,
}

pub struct Display {
    pub(crate) chain: IDXGISwapChain1,
    context: ID2D1DeviceContext,
    writer: IDWriteFactory,
    brush: ID2D1SolidColorBrush,
    size: (u32, u32),
    frame: Option<ID2D1Bitmap1>,
    timeline: Timeline<Caption>,
    controls: [Option<Control>; 3],
    recorder: Option<ID2D1DeviceContext>,
}

impl Display {
    pub fn new(window: HWND) -> Result<Self> {
        let device = create_device(D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| create_device(D3D_DRIVER_TYPE_WARP))?;
        unsafe {
            let dxgi: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let chain = factory.CreateSwapChainForHwnd(&device, window, &desc, None, None)?;
            let _ = factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER);
            let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let context = d2d
                .CreateDevice(&dxgi)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            // Keep the swap chain bound to the drawing context while recording.
            let recorder = context
                .GetDevice()
                .and_then(|device| device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE))
                .ok();
            if let Some(recorder) = &recorder {
                recorder.SetDpi(96.0, 96.0);
                recorder.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            }
            let writer = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let brush = context.CreateSolidColorBrush(&color(PAPER), None)?;
            Ok(Self {
                chain,
                context,
                writer,
                brush,
                size: (0, 0),
                frame: None,
                timeline: Timeline::new(Vec::new()),
                controls: [None, None, None],
                recorder,
            })
        }
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if self.size == (width, height) {
            return Ok(());
        }
        unsafe {
            // DXGI requires all references to the old target to be released.
            self.context.SetTarget(None);
            self.chain.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )?;
            let surface: IDXGISurface = self.chain.GetBuffer(0)?;
            let target = self.context.CreateBitmapFromDxgiSurface(
                &surface,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                }),
            )?;
            self.context.SetTarget(&target);
            self.context.SetDpi(96.0, 96.0);
        }
        self.size = (width, height);
        Ok(())
    }

    pub fn clear_movie(&mut self) {
        self.frame = None;
        self.controls = [None, None, None];
        self.set_comments(Vec::new());
    }

    pub fn set_comments(&mut self, rows: Vec<Comment>) {
        self.timeline = Timeline::new(rows);
    }

    pub fn update_frame(&mut self, source: &IWICBitmap) -> Result<()> {
        self.frame = Some(unsafe { self.context.CreateBitmapFromWicBitmap(source, None)? });
        Ok(())
    }

    fn ink(&self, rgb: u32) -> &ID2D1SolidColorBrush {
        unsafe {
            self.brush.SetColor(&color(rgb));
        }
        &self.brush
    }

    fn fill(&self, area: D2D_RECT_F, rgb: u32) {
        unsafe {
            self.context.FillRectangle(&area, self.ink(rgb));
        }
    }

    fn tile(&self, area: D2D_RECT_F, radius: f32, rgb: u32) {
        let rounded = D2D1_ROUNDED_RECT {
            rect: area,
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.context.FillRoundedRectangle(&rounded, self.ink(rgb));
        }
    }

    fn format(&self, size: f32, bold: bool) -> Result<IDWriteTextFormat> {
        unsafe {
            let weight = if bold {
                DWRITE_FONT_WEIGHT_BOLD
            } else {
                DWRITE_FONT_WEIGHT_NORMAL
            };
            let style = self.writer.CreateTextFormat(
                w!("Yu Gothic UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("ja-jp"),
            )?;
            style.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(style)
        }
    }

    fn label(
        &self,
        text: &str,
        area: D2D_RECT_F,
        size: f32,
        rgb: u32,
        align: DWRITE_TEXT_ALIGNMENT,
    ) -> Result<()> {
        let style = self.format(size, rgb == PAPER || rgb == MINT)?;
        unsafe {
            style.SetTextAlignment(align)?;
            style.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            self.context.DrawText(
                &text.encode_utf16().collect::<Vec<_>>(),
                &style,
                &area,
                self.ink(rgb),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        Ok(())
    }

    fn control(
        &mut self,
        text: &str,
        area: D2D_RECT_F,
        size: f32,
        rgb: u32,
        align: DWRITE_TEXT_ALIGNMENT,
    ) -> Result<()> {
        let slot = match align {
            DWRITE_TEXT_ALIGNMENT_CENTER => 0,
            DWRITE_TEXT_ALIGNMENT_LEADING => 1,
            DWRITE_TEXT_ALIGNMENT_TRAILING => 2,
            _ => return self.label(text, area, size, rgb, align),
        };
        let bounds = (area.right - area.left, area.bottom - area.top);
        let hit = self.controls[slot].as_ref().filter(|item| {
            item.text == text && item.size == size && item.bounds == bounds && item.color == rgb
        });
        unsafe {
            self.brush.SetColor(&color(rgb));
            let item = if let Some(cached) = hit {
                cached
            } else {
                let style = self.format(size, rgb == PAPER || rgb == MINT)?;
                style.SetTextAlignment(align)?;
                style.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let Ok(layout) = self.writer.CreateTextLayout(
                    &text.encode_utf16().collect::<Vec<_>>(),
                    &style,
                    bounds.0,
                    bounds.1,
                ) else {
                    return self.label(text, area, size, rgb, align);
                };
                self.controls[slot].insert(Control {
                    text: text.to_owned(),
                    bounds,
                    size,
                    color: rgb,
                    layout,
                })
            };
            self.context.DrawTextLayout(
                Vector2 {
                    x: area.left,
                    y: area.top,
                },
                &item.layout,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
        Ok(())
    }

    fn welcome(&self, w: f32, h: f32, s: f32, notice: &str) -> Result<()> {
        let (x, y) = (w * 0.5, h * 0.5);
        let box_at =
            |l: f32, t: f32, r: f32, b: f32| rect(x + l * s, y + t * s, x + r * s, y + b * s);
        let center = DWRITE_TEXT_ALIGNMENT_CENTER;
        self.tile(box_at(-222.0, -130.0, 222.0, 130.0), 20.0 * s, PANEL);
        self.tile(box_at(-30.0, -102.0, 30.0, -58.0), 11.0 * s, MINT);
        self.tile(box_at(-21.0, -64.0, -12.0, -51.0), 3.0 * s, MINT);
        for left in [-17.0, -3.0, 11.0] {
            self.tile(box_at(left, -83.0, left + 6.0, -77.0), 3.0 * s, INK);
        }
        self.label(
            "Niconeon",
            box_at(-200.0, -45.0, 200.0, -18.0),
            16.0 * s,
            MINT,
            center,
        )?;
        self.label(
            "動画をドロップ",
            box_at(-218.0, -17.0, 218.0, 30.0),
            29.0 * s,
            PAPER,
            center,
        )?;
        self.label(
            "ファイル名の動画 ID からコメントを取得します",
            box_at(-220.0, 35.0, 220.0, 65.0),
            15.0 * s,
            MUTED,
            center,
        )?;
        self.label(
            if notice.is_empty() {
                "例　タイトル [sm9].mp4"
            } else {
                notice
            },
            box_at(-219.0, 73.0, 219.0, 109.0),
            14.0 * s,
            if notice.is_empty() { MUTED } else { 0xffbc88 },
            center,
        )
    }

    fn movie(&mut self, w: f32, h: f32, s: f32, clock: Clock, status: &str) -> Result<()> {
        let bottom = h - 50.0 * s;
        self.fill(rect(0.0, 0.0, w, bottom), 0);
        if let Some(frame) = &self.frame {
            let native = unsafe { frame.GetPixelSize() };
            let zoom = (w / native.width as f32).min(bottom / native.height as f32);
            let (width, height) = (zoom * native.width as f32, zoom * native.height as f32);
            let (x, y) = ((w - width) * 0.5, (bottom - height) * 0.5);
            let area = rect(x, y, x + width, y + height);
            unsafe {
                self.context.DrawBitmap(
                    frame,
                    Some(&area),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }
            self.captions(clock.time_ms, area)?;
        } else {
            self.label(
                "動画を開いています…",
                rect(0.0, 0.0, w, bottom),
                18.0 * s,
                MUTED,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            )?;
        }
        let fraction = (clock.time_ms as f32 / clock.duration_ms.max(1) as f32).min(1.0);
        self.fill(rect(0.0, bottom, w, bottom + 3.0 * s), STROKE);
        self.fill(rect(0.0, bottom, w * fraction, bottom + 3.0 * s), MINT);
        let symbol = if clock.ended || clock.paused {
            "▶"
        } else {
            "Ⅱ"
        };
        self.control(
            symbol,
            rect(10.0 * s, bottom, 50.0 * s, h),
            18.0 * s,
            MINT,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        )?;
        self.control(
            &format!(
                "{}  /  {}",
                timestamp(clock.time_ms),
                timestamp(clock.duration_ms)
            ),
            rect(58.0 * s, bottom, 220.0 * s, h),
            15.0 * s,
            PAPER,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        self.control(
            status,
            rect(222.0 * s, bottom, w - 20.0 * s, h),
            14.0 * s,
            MUTED,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
        )
    }

    fn draw_layout(
        &self,
        context: &ID2D1DeviceContext,
        layout: &IDWriteTextLayout,
        x: f32,
        y: f32,
        radius: f32,
    ) {
        unsafe {
            for (dx, dy) in [(-radius, 0.0), (radius, 0.0), (0.0, -radius), (0.0, radius)] {
                context.DrawTextLayout(
                    Vector2 {
                        x: x + dx,
                        y: y + dy,
                    },
                    layout,
                    self.ink(0x000000),
                    D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                );
            }
            context.DrawTextLayout(
                Vector2 { x, y },
                layout,
                self.ink(0xffffff),
                D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
            );
        }
    }

    fn record_layout(&self, layout: &IDWriteTextLayout, radius: f32) -> Result<ID2D1CommandList> {
        unsafe {
            let recorder = self.recorder.as_ref().ok_or(E_FAIL)?;
            let commands = recorder.CreateCommandList()?;
            recorder.SetTarget(&commands);
            recorder.BeginDraw();
            self.draw_layout(recorder, layout, 0.0, 0.0, radius);
            let result = recorder.EndDraw(None, None);
            recorder.SetTarget(None);
            result?;
            commands.Close()?;
            Ok(commands)
        }
    }

    fn captions(&mut self, now: u64, area: D2D_RECT_F) -> Result<()> {
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        let step = Timeline::<Caption>::row_height(height);
        let style = self.format(step * 0.68, true)?;
        let writer = &self.writer;
        self.timeline.advance(now, width, height, |text| unsafe {
            let layout = writer
                .CreateTextLayout(
                    &text.encode_utf16().collect::<Vec<_>>(),
                    &style,
                    65536.0,
                    step,
                )
                .ok()?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics).ok()?;
            Some((
                Caption {
                    text: layout,
                    drawing: OnceCell::new(),
                },
                metrics.width,
            ))
        });
        unsafe {
            self.context
                .PushAxisAlignedClip(&area, D2D1_ANTIALIAS_MODE_ALIASED);
            for line in &self.timeline.visible {
                let x = area.left + line.left(now, width);
                let y = area.top + step * line.lane as f32;
                let radius = (step * 0.04).max(1.0);
                // Record only admitted lines. Replaying the original four strokes
                // and fill at a fractional offset avoids resampling a text bitmap.
                if let Some(commands) = line
                    .layout
                    .drawing
                    .get_or_init(|| self.record_layout(&line.layout.text, radius).ok())
                {
                    self.context.DrawImage(
                        commands,
                        Some(&Vector2 { x, y }),
                        None,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                } else {
                    self.draw_layout(&self.context, &line.layout.text, x, y, radius);
                }
            }
            self.context.PopAxisAlignedClip();
        }
        Ok(())
    }

    pub fn draw(&mut self, window: HWND, clock: Option<Clock>, status: &str) -> Result<()> {
        let mut bounds = RECT::default();
        unsafe {
            GetClientRect(window, &mut bounds)?;
        }
        if bounds.right <= 0 || bounds.bottom <= 0 {
            return Ok(());
        }
        self.resize(bounds.right as u32, bounds.bottom as u32)?;
        let (w, h) = (bounds.right as f32, bounds.bottom as f32);
        let dpi = unsafe { GetDpiForWindow(window) }.max(96) as f32 / 96.0;
        let s = dpi.min(w / 520.0).min(h / 300.0);
        unsafe {
            self.context.BeginDraw();
            self.context.Clear(Some(&color(INK)));
        }
        let drawing = match clock {
            Some(clock) => self.movie(w, h, s, clock, status),
            None => self.welcome(w, h, s, status),
        };
        unsafe {
            self.context.EndDraw(None, None)?;
        }
        drawing?;
        Ok(())
    }

    pub fn present(&self) -> Result<()> {
        unsafe { self.chain.Present(1, DXGI_PRESENT(0)).ok() }
    }
}

pub fn timestamp(ms: u64) -> String {
    let t = ms / 1000;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        format!("{:02}:{:02}", t / 60, t % 60)
    }
}
