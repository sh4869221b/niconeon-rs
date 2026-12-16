//! Capture the shaped runs once per admitted line. Keep every DirectWrite
//! glyph and replay in the same stroke order as DrawTextLayout.
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::Mutex;
use windows::Win32::{
    Foundation::{E_FAIL, E_NOTIMPL},
    Graphics::{
        Direct2D::{ID2D1DeviceContext, ID2D1SolidColorBrush},
        DirectWrite::*,
    },
};
use windows::core::{BOOL, ComObject, IUnknown, Ref, Result, implement};
use windows_numerics::Vector2;

pub(super) struct Run {
    origin: Vector2,
    mode: DWRITE_MEASURING_MODE,
    face: IDWriteFontFace,
    size: f32,
    sideways: BOOL,
    level: u32,
    indices: Box<[u16]>,
    advances: Box<[f32]>,
    offsets: Box<[DWRITE_GLYPH_OFFSET]>,
}

impl Run {
    pub(super) fn draw(
        &self,
        target: &ID2D1DeviceContext,
        brush: &ID2D1SolidColorBrush,
        origin: Vector2,
    ) {
        let point = Vector2 {
            x: origin.x + self.origin.x,
            y: origin.y + self.origin.y,
        };
        let run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(self.face.clone())),
            fontEmSize: self.size,
            glyphCount: self.indices.len() as u32,
            glyphIndices: self.indices.as_ptr(),
            glyphAdvances: self.advances.as_ptr(),
            glyphOffsets: self.offsets.as_ptr(),
            isSideways: self.sideways,
            bidiLevel: self.level,
        };
        // The three owned slices are valid for the whole call. windows-rs
        // marks the COM field as ManuallyDrop, so release our clone here.
        unsafe {
            target.DrawGlyphRun(point, &run, None, brush, self.mode);
        }
        drop(ManuallyDrop::into_inner(run.fontFace));
    }
}

pub(super) fn capture(layout: &IDWriteTextLayout) -> Option<Vec<Run>> {
    let collector = ComObject::new(Collector(Mutex::new(Vec::new())));
    let renderer = collector.to_interface::<IDWriteTextRenderer>();
    unsafe {
        layout.Draw(None, &renderer, 0.0, 0.0).ok()?;
    }
    let runs = std::mem::take(&mut *collector.get().0.lock().ok()?);
    (!runs.is_empty()).then_some(runs)
}

#[implement(IDWriteTextRenderer)]
struct Collector(Mutex<Vec<Run>>);

impl IDWritePixelSnapping_Impl for Collector_Impl {
    fn IsPixelSnappingDisabled(&self, _: *const c_void) -> Result<BOOL> {
        Ok(true.into())
    }

    fn GetCurrentTransform(&self, _: *const c_void, matrix: *mut DWRITE_MATRIX) -> Result<()> {
        if matrix.is_null() {
            return Err(E_FAIL.into());
        }
        unsafe {
            matrix.write(DWRITE_MATRIX {
                m11: 1.0,
                m22: 1.0,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _: *const c_void) -> Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for Collector_Impl {
    fn DrawGlyphRun(
        &self,
        _: *const c_void,
        x: f32,
        y: f32,
        mode: DWRITE_MEASURING_MODE,
        glyphs: *const DWRITE_GLYPH_RUN,
        _: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        effect: Ref<IUnknown>,
    ) -> Result<()> {
        let run = unsafe { glyphs.as_ref() }.ok_or(E_FAIL)?;
        let n = run.glyphCount as usize;
        if !effect.is_null()
            || n == 0
            || n > 65535
            || run.glyphIndices.is_null()
            || run.glyphAdvances.is_null()
        {
            return Err(E_NOTIMPL.into());
        }
        // DirectWrite lends glyphCount elements until this callback returns.
        // Copy them and retain the font face, never the callback pointers.
        self.0.lock().map_err(|_| E_FAIL)?.push(Run {
            origin: Vector2 { x, y },
            mode,
            face: run.fontFace.as_ref().ok_or(E_FAIL)?.clone(),
            size: run.fontEmSize,
            sideways: run.isSideways,
            level: run.bidiLevel,
            indices: unsafe { std::slice::from_raw_parts(run.glyphIndices, n) }.into(),
            advances: unsafe { std::slice::from_raw_parts(run.glyphAdvances, n) }.into(),
            offsets: if run.glyphOffsets.is_null() {
                // An unpositioned run has no per-glyph displacements.
                vec![DWRITE_GLYPH_OFFSET::default(); n].into_boxed_slice()
            } else {
                unsafe { std::slice::from_raw_parts(run.glyphOffsets, n) }.into()
            },
        });
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_UNDERLINE,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn DrawStrikethrough(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_STRIKETHROUGH,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn DrawInlineObject(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: Ref<IDWriteInlineObject>,
        _: BOOL,
        _: BOOL,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}
