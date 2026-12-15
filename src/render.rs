//! Software premultiplied-BGRA renderer using a single reusable DIB section
//! and `UpdateLayeredWindow`. Zero per-frame heap allocations.

use crate::atlas::Atlas;
use std::ptr::null_mut;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    None,
    Heart,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RenderKey {
    frame_idx: usize,
    flip_x: bool,
    overlay: Overlay,
    win_size: u32,
}

pub struct Renderer {
    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    bits_ptr: *mut u8,
    pub win_size: u32,
    last_blit: Option<RenderKey>,
    last_pos: Option<(i32, i32)>,
}

impl Renderer {
    pub fn new(initial_size: u32) -> Result<Self, String> {
        unsafe {
            let screen_dc = GetDC(HWND::default());
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_invalid() {
                ReleaseDC(HWND::default(), screen_dc);
                return Err("CreateCompatibleDC failed".to_string());
            }

            let mut renderer = Self {
                mem_dc,
                dib: HBITMAP::default(),
                old_obj: HGDIOBJ::default(),
                bits_ptr: null_mut(),
                win_size: 0,
                last_blit: None,
                last_pos: None,
            };
            renderer.ensure_dib_size(screen_dc, initial_size)?;
            ReleaseDC(HWND::default(), screen_dc);
            Ok(renderer)
        }
    }

    /// Recreate the single DIB section only when window pixel dimensions change.
    pub fn ensure_dib_size(&mut self, screen_dc: HDC, size: u32) -> Result<(), String> {
        let size = size.clamp(48, 384);
        if self.win_size == size && !self.dib.is_invalid() {
            return Ok(());
        }

        unsafe {
            if !self.dib.is_invalid() {
                SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.dib);
                self.dib = HBITMAP::default();
                self.bits_ptr = null_mut();
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut std::ffi::c_void = null_mut();
            let dib = CreateDIBSection(screen_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection failed: {e}"))?;

            if bits.is_null() {
                let _ = DeleteObject(dib);
                return Err("CreateDIBSection returned null bits".to_string());
            }

            self.old_obj = SelectObject(self.mem_dc, dib);
            self.dib = dib;
            self.bits_ptr = bits as *mut u8;
            self.win_size = size;
            self.last_blit = None;
            Ok(())
        }
    }

    /// Returns the alpha value at `(local_x, local_y)` in the current back buffer
    /// for per-pixel click-through hit testing.
    #[inline]
    pub fn alpha_at(&self, local_x: i32, local_y: i32) -> u8 {
        if self.bits_ptr.is_null()
            || local_x < 0
            || local_y < 0
            || local_x >= self.win_size as i32
            || local_y >= self.win_size as i32
        {
            return 0;
        }
        let idx = ((local_y as u32 * self.win_size + local_x as u32) * 4 + 3) as usize;
        unsafe { *self.bits_ptr.add(idx) }
    }

    /// Blit `frame_idx` (with optional horizontal flip & scaling) and update the
    /// layered window at `(x, y)`. Skips work if nothing changed.
    pub fn draw(
        &mut self,
        hwnd: HWND,
        atlas: &Atlas,
        frame_idx: usize,
        flip_x: bool,
        overlay: Overlay,
        x: i32,
        y: i32,
        target_size: u32,
        visible: bool,
    ) {
        if !visible {
            return;
        }

        let target_size = target_size.clamp(48, 384);
        let key = RenderKey {
            frame_idx,
            flip_x,
            overlay,
            win_size: target_size,
        };

        let needs_blit = self.last_blit != Some(key);
        let needs_move = self.last_pos != Some((x, y));

        if !needs_blit && !needs_move {
            return;
        }

        unsafe {
            let screen_dc = GetDC(HWND::default());
            if self.ensure_dib_size(screen_dc, target_size).is_err() {
                ReleaseDC(HWND::default(), screen_dc);
                return;
            }

            if needs_blit {
                self.blit_frame(atlas, frame_idx, flip_x, overlay);
                self.last_blit = Some(key);
            }

            let pt_dst = POINT { x, y };
            let size = SIZE {
                cx: self.win_size as i32,
                cy: self.win_size as i32,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };

            let _ = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                Some(&pt_dst),
                Some(&size),
                if needs_blit { self.mem_dc } else { HDC::default() },
                if needs_blit { Some(&pt_src) } else { None },
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            self.last_pos = Some((x, y));
            ReleaseDC(HWND::default(), screen_dc);
        }
    }

    pub fn invalidate_cache(&mut self) {
        self.last_blit = None;
        self.last_pos = None;
    }

    /// Blit a 128x128 premultiplied-BGRA frame into the DIB section with
    /// optional horizontal flip and bilinear scaling.
    fn blit_frame(&mut self, atlas: &Atlas, frame_idx: usize, flip_x: bool, overlay: Overlay) {
        let src = atlas.frame_pixels(frame_idx);
        let sw = atlas.frame_w as i32;
        let sh = atlas.frame_h as i32;
        let dw = self.win_size as i32;
        let dh = self.win_size as i32;
        let dst = unsafe {
            std::slice::from_raw_parts_mut(self.bits_ptr, (dw * dh * 4) as usize)
        };

        if dw == sw && dh == sh {
            // Fast 1:1 path
            for y in 0..sh {
                let row_dst = (y * dw * 4) as usize;
                let row_src = (y * sw * 4) as usize;
                if !flip_x {
                    dst[row_dst..row_dst + (sw * 4) as usize]
                        .copy_from_slice(&src[row_src..row_src + (sw * 4) as usize]);
                } else {
                    for x in 0..sw {
                        let sx = sw - 1 - x;
                        let di = row_dst + (x * 4) as usize;
                        let si = row_src + (sx * 4) as usize;
                        dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
                    }
                }
            }
        } else {
            // Bilinear scaling on premultiplied BGRA
            let scale_x = sw as f32 / dw as f32;
            let scale_y = sh as f32 / dh as f32;

            for dy in 0..dh {
                let fy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f32);
                let y0 = fy.floor() as i32;
                let y1 = (y0 + 1).min(sh - 1);
                let wy = fy - y0 as f32;
                let wy_inv = 1.0 - wy;

                for dx in 0..dw {
                    let logical_dx = if flip_x { dw - 1 - dx } else { dx };
                    let fx =
                        ((logical_dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f32);
                    let x0 = fx.floor() as i32;
                    let x1 = (x0 + 1).min(sw - 1);
                    let wx = fx - x0 as f32;
                    let wx_inv = 1.0 - wx;

                    let i00 = ((y0 * sw + x0) * 4) as usize;
                    let i10 = ((y0 * sw + x1) * 4) as usize;
                    let i01 = ((y1 * sw + x0) * 4) as usize;
                    let i11 = ((y1 * sw + x1) * 4) as usize;

                    let w00 = wx_inv * wy_inv;
                    let w10 = wx * wy_inv;
                    let w01 = wx_inv * wy;
                    let w11 = wx * wy;

                    let di = ((dy * dw + dx) * 4) as usize;
                    for c in 0..4 {
                        let v = src[i00 + c] as f32 * w00
                            + src[i10 + c] as f32 * w10
                            + src[i01 + c] as f32 * w01
                            + src[i11 + c] as f32 * w11;
                        dst[di + c] = v.round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }

        // Optional subtle overlay (heart when petted)
        match overlay {
            Overlay::None => {}
            Overlay::Heart => {
                self.draw_mini_heart(dst, dw, dh);
            }
        }
    }

    /// Draw a tiny 9x8 premultiplied pink heart near the top-center of the cat.
    fn draw_mini_heart(&self, dst: &mut [u8], dw: i32, dh: i32) {
        #[rustfmt::skip]
        const HEART: [[u8; 9]; 8] = [
            [0,1,1,0,0,0,1,1,0],
            [1,2,2,1,0,1,2,2,1],
            [1,2,2,2,1,2,2,2,1],
            [1,2,2,2,2,2,2,2,1],
            [0,1,2,2,2,2,2,1,0],
            [0,0,1,2,2,2,1,0,0],
            [0,0,0,1,2,1,0,0,0],
            [0,0,0,0,1,0,0,0,0],
        ];
        let scale = (dw / 64).max(1);
        let ox = dw / 2 - (9 * scale) / 2;
        let oy = (dh / 10).max(2);
        for (hy, row) in HEART.iter().enumerate() {
            for (hx, &cell) in row.iter().enumerate() {
                if cell == 0 {
                    continue;
                }
                let (b, g, r, a) = if cell == 1 {
                    (90u8, 50u8, 220u8, 240u8)
                } else {
                    (150u8, 110u8, 255u8, 255u8)
                };
                for sy in 0..scale {
                    for sx in 0..scale {
                        let px = ox + (hx as i32) * scale + sx;
                        let py = oy + (hy as i32) * scale + sy;
                        if px >= 0 && px < dw && py >= 0 && py < dh {
                            let di = ((py * dw + px) * 4) as usize;
                            dst[di] = b;
                            dst[di + 1] = g;
                            dst[di + 2] = r;
                            dst[di + 3] = a;
                        }
                    }
                }
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            if !self.dib.is_invalid() {
                SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.dib);
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}
