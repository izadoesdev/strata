use gpui::{prelude::*, *};
use image::{Frame, RgbaImage};
use std::{cell::RefCell, collections::HashMap, ffi::CString, sync::Arc};

unsafe extern "C" {
    pub fn reduce_motion() -> bool;
    fn strata_icon(key: *const libc::c_char, pixels: *mut u8, side: i32) -> bool;
    fn strata_readout(value: *const libc::c_char, x: f64, y: f64, width: f64, height: f64);
}

fn native_canvas(paint: impl FnOnce(f64, f64, f64, f64) + 'static) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, _, _| {
            paint(
                bounds.left().into(),
                bounds.top().into(),
                bounds.size.width.into(),
                bounds.size.height.into(),
            )
        },
    )
}

// Feed AppKit the same labels and on-screen bounds GPUI actually painted.
pub fn readout(value: Option<String>) -> impl IntoElement {
    native_canvas(move |x, y, w, h| {
        let value = value.map(|s| CString::new(s).unwrap_or_default());
        let text = value.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
        unsafe { strata_readout(text, x, y, w, h) };
    })
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[derive(Default)]
pub struct Icons(RefCell<HashMap<(SharedString, u32), Arc<RenderImage>>>);

impl Icons {
    pub fn get(&self, key: impl Into<SharedString>, side: f32, tint: u32) -> Div {
        let mut cache = self.0.borrow_mut();
        let image = cache
            .entry((key.into(), tint))
            .or_insert_with_key(|(key, _)| {
                let mut pixels = RgbaImage::new(64, 64);
                if let Ok(name) = CString::new(key.as_str()) {
                    // AppKit draws synchronously on the UI thread into this 64x64 BGRA buffer.
                    unsafe {
                        strata_icon(name.as_ptr(), pixels.as_mut_ptr(), 64);
                    }
                }
                if tint != 0 {
                    for p in pixels.pixels_mut() {
                        p.0 = [tint as u8, (tint >> 8) as u8, (tint >> 16) as u8, p.0[3]];
                    }
                }
                Arc::new(RenderImage::new([Frame::new(pixels)]))
            })
            .clone();
        // AppKit already decoded these pixels. Skip GPUI's file and URL image loaders.
        let icon = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if let Err(error) = window.paint_image(bounds, Default::default(), image, 0, false)
                {
                    eprintln!("Strata icon: {error}");
                }
            },
        );
        div().flex_none().size(px(side)).child(icon.size_full())
    }
}

// Each column is a share of indexed allocation. Ordered dithering keeps the matrix crisp at 1×.
pub fn spectrum(color: u32, active: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, w, _| {
            let cols = (f32::from(b.size.width) / 5.).round().max(1.) as usize;
            let rows = (f32::from(b.size.height) / 5.).round().max(1.) as usize;
            let step = f32::from(b.size.width) / cols as f32;
            let matrix = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
            let mut tint = rgb(color);
            for x in 0..cols {
                for y in 0..rows {
                    let threshold = matrix[(y % 4) * 4 + x % 4] as f32;
                    let amount = (1. - y as f32 / rows as f32) * 11.;
                    tint.a = if !active {
                        0.18
                    } else if threshold < amount {
                        0.38
                    } else {
                        0.96
                    };
                    let origin =
                        b.origin + point(px((x as f32 * step).round()), px((y * 5) as f32));
                    let bounds = Bounds::new(origin, size(px(step.min(4.)), px(4.)));
                    w.paint_quad(fill(bounds, tint));
                }
            }
        },
    )
    .size_full()
}
