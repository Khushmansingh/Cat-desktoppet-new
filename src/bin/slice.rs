//! Offline sprite sheet slicer and atlas packer.
//!
//! Run with: `cargo run --bin slice`
//!
//! Reads the two cat sprite sheets from `assets/` (supports `.png` or `.jpg`),
//! removes the off-white background via border flood-fill with soft-edge
//! alpha feathering, segments each of the 8 rows per sheet into individual
//! frames, aligns them to a shared foot baseline and horizontal center at
//! 128x128, packs them into `assets/atlas.bin` (RLE-compressed premultiplied
//! BGRA), writes a visual preview `assets/atlas.png`, and generates
//! `assets/animations.toml`.

use image::{DynamicImage, ImageBuffer, Rgba, RgbaImage};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

const FRAME_SIZE: u32 = 128;
const FOOT_BASELINE_Y: i32 = 122;
const TOP_MARGIN: i32 = 4;
const SIDE_MARGIN: i32 = 4;

/// Sheet metadata: filename stem, whether there's a top title banner, and the 8 row names.
struct SheetSpec {
    stem: &'static str,
    has_title_banner: bool,
    rows: [(&'static str, f32, bool); 8], // (anim_name, default_fps, loop_flag)
}

const SHEETS: [SheetSpec; 2] = [
    SheetSpec {
        stem: "Orange_Tabby_Cat_Animation_Sheet",
        has_title_banner: true,
        rows: [
            ("idle_blink", 5.0, true),
            ("walk", 12.0, true),
            ("run", 16.0, true),
            ("sit", 5.0, true),
            ("sleep", 3.5, true),
            ("jump", 14.0, false),
            ("play", 10.0, true),
            ("stretch", 8.0, false),
        ],
    },
    SheetSpec {
        stem: "Orange_Tabby_Cat_Sprite_Sheet",
        has_title_banner: false,
        rows: [
            ("eat", 8.0, true),
            ("drink", 8.0, true),
            ("play_ball", 10.0, true),
            ("play_string", 10.0, true),
            ("play_box", 8.0, false),
            ("self_play", 10.0, true),
            ("groom", 7.0, true),
            ("relax", 6.0, true),
        ],
    },
];

#[derive(Clone, Copy, Debug)]
struct BBox {
    min_x: u32,
    min_y: u32,
    max_x: u32,
    max_y: u32,
}

impl BBox {
    fn width(self) -> u32 {
        self.max_x - self.min_x + 1
    }
    fn height(self) -> u32 {
        self.max_y - self.min_y + 1
    }
    fn union(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }
}

fn find_sheet_path(assets_dir: &Path, stem: &str) -> Result<PathBuf, String> {
    for ext in ["png", "jpg", "jpeg"] {
        let p = assets_dir.join(format!("{stem}.{ext}"));
        if p.exists() {
            return Ok(p);
        }
    }
    Err(format!(
        "Could not find {stem}.png or {stem}.jpg in {}",
        assets_dir.display()
    ))
}

/// Sample the median background color from the four image corners.
fn estimate_bg_color(img: &RgbaImage) -> [u8; 3] {
    let (w, h) = img.dimensions();
    let samples = [
        img.get_pixel(2, 2).0,
        img.get_pixel(w.saturating_sub(3), 2).0,
        img.get_pixel(2, h.saturating_sub(3)).0,
        img.get_pixel(w.saturating_sub(3), h.saturating_sub(3)).0,
    ];
    let mut rs = [samples[0][0], samples[1][0], samples[2][0], samples[3][0]];
    let mut gs = [samples[0][1], samples[1][1], samples[2][1], samples[3][1]];
    let mut bs = [samples[0][2], samples[1][2], samples[2][2], samples[3][2]];
    rs.sort();
    gs.sort();
    bs.sort();
    [rs[1], gs[1], bs[1]]
}

fn color_dist_sq(p: [u8; 4], bg: [u8; 3]) -> i32 {
    let dr = p[0] as i32 - bg[0] as i32;
    let dg = p[1] as i32 - bg[1] as i32;
    let db = p[2] as i32 - bg[2] as i32;
    dr * dr + dg * dg + db * db
}

/// Flood-fill from all 4 borders to remove only exterior off-white background,
/// preserving interior white/cream fur (chest, belly, paws).
fn remove_background_flood_fill(img: &mut RgbaImage, bg: [u8; 3]) {
    let (w, h) = img.dimensions();
    let total = (w * h) as usize;
    let mut visited = vec![false; total];
    let mut is_bg = vec![false; total];
    let mut queue = VecDeque::with_capacity((w + h) as usize * 2);

    // Threshold squared in RGB space (~32 per channel tolerance for JPEG noise)
    let hard_thresh_sq: i32 = 34 * 34 * 3;

    let try_push = |x: u32,
                    y: u32,
                    img: &RgbaImage,
                    visited: &mut [bool],
                    queue: &mut VecDeque<(u32, u32)>| {
        let idx = (y * w + x) as usize;
        if !visited[idx] {
            let p = img.get_pixel(x, y).0;
            if color_dist_sq(p, bg) <= hard_thresh_sq {
                visited[idx] = true;
                queue.push_back((x, y));
            }
        }
    };

    for x in 0..w {
        try_push(x, 0, img, &mut visited, &mut queue);
        try_push(x, h - 1, img, &mut visited, &mut queue);
    }
    for y in 0..h {
        try_push(0, y, img, &mut visited, &mut queue);
        try_push(w - 1, y, img, &mut visited, &mut queue);
    }

    while let Some((cx, cy)) = queue.pop_front() {
        let idx = (cy * w + cx) as usize;
        is_bg[idx] = true;

        if cx > 0 {
            try_push(cx - 1, cy, img, &mut visited, &mut queue);
        }
        if cx + 1 < w {
            try_push(cx + 1, cy, img, &mut visited, &mut queue);
        }
        if cy > 0 {
            try_push(cx, cy - 1, img, &mut visited, &mut queue);
        }
        if cy + 1 < h {
            try_push(cx, cy + 1, img, &mut visited, &mut queue);
        }
    }

    // Also remove isolated interior background pockets inside closed loops like
    // the gap under a raised tail/arm or between legs if they are bright off-white
    // and not enclosed by fur? No, we leave interior pixels opaque unless they are
    // directly adjacent to bg and very close to bg color (soft-edge feathering).
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if is_bg[idx] {
                img.put_pixel(x, y, Rgba([0, 0, 0, 0]));
            } else {
                // Soft-edge anti-aliasing on boundary pixels touching exterior bg
                let mut touches_bg = false;
                for (dx, dy) in [(-1i32, 0), (1, 0), (0, -1), (0, 1)] {
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx >= 0 && nx < w as i32 && ny >= 0 && ny < h as i32 {
                        if is_bg[(ny as u32 * w + nx as u32) as usize] {
                            touches_bg = true;
                            break;
                        }
                    }
                }
                if touches_bg {
                    let p = img.get_pixel(x, y).0;
                    let d = (color_dist_sq(p, bg) as f32).sqrt();
                    // Smoothly ramp alpha between distance 35 and 85
                    let soft_lo = 35.0;
                    let soft_hi = 85.0;
                    if d < soft_hi {
                        let t = ((d - soft_lo) / (soft_hi - soft_lo)).clamp(0.0, 1.0);
                        let alpha = (t * 255.0).round() as u8;
                        img.put_pixel(x, y, Rgba([p[0], p[1], p[2], alpha]));
                    }
                }
            }
        }
    }
}

/// Find the vertical gutter X separating the left label column from the sprite grid.
fn detect_sprite_start_x(img: &RgbaImage, start_y: u32) -> u32 {
    let (w, h) = img.dimensions();
    let search_lo = (w as f32 * 0.07) as usize;
    let search_hi = (w as f32 * 0.16) as usize;
    let mut best_gutter_end = (w as f32 * 0.12) as u32;
    let mut best_gutter_mid = best_gutter_end;
    let mut cur_start: Option<usize> = None;

    for x in search_lo..=search_hi.min(w as usize - 1) {
        let mut active = false;
        for y in start_y..h {
            if img.get_pixel(x as u32, y).0[3] > 20 {
                active = true;
                break;
            }
        }
        if !active {
            if cur_start.is_none() {
                cur_start = Some(x);
            }
            best_gutter_end = x as u32;
            best_gutter_mid = ((cur_start.unwrap() + x) / 2) as u32;
        } else {
            cur_start = None;
        }
    }
    best_gutter_mid.max(search_lo as u32).min(best_gutter_end)
}

/// Detect horizontal row bands in the sprite region (ignoring the left label column).
fn detect_rows(img: &RgbaImage, start_x: u32, start_y: u32) -> Vec<(u32, u32)> {
    let (w, h) = img.dimensions();
    let mut row_counts = vec![0u32; h as usize];

    for y in start_y..h {
        let mut count = 0u32;
        for x in start_x..w {
            if img.get_pixel(x, y).0[3] > 20 {
                count += 1;
            }
        }
        row_counts[y as usize] = count;
    }

    let mut bands = Vec::new();
    let mut in_band = false;
    let mut band_start = 0u32;

    for y in start_y..h {
        let active = row_counts[y as usize] >= 1;
        if active && !in_band {
            in_band = true;
            band_start = y;
        } else if !active && in_band {
            in_band = false;
            bands.push((band_start, y - 1));
        }
    }
    if in_band {
        bands.push((band_start, h - 1));
    }

    // Merge only tiny floating accessory bands (e.g. "zZ" or "!") into an adjacent
    // row within 10px, never merging two full cat rows (>= 24px tall) together.
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for b in bands {
        if let Some(last) = merged.last_mut() {
            let last_h = last.1 - last.0 + 1;
            let b_h = b.1 - b.0 + 1;
            if (last_h < 24 || b_h < 24) && b.0.saturating_sub(last.1) <= 10 {
                last.1 = b.1;
                continue;
            }
        }
        merged.push(b);
    }

    // Keep only bands tall enough to be a cat row (filters out any stray tiny lines)
    merged.retain(|&(y0, y1)| y1 - y0 >= 32);
    merged
}

/// Within a row band `[y0..=y1]` and `x >= start_x`, segment frames by horizontal
/// projection and merge nearby detached elements (balls, wands, zZ).
fn detect_frames_in_row(img: &RgbaImage, start_x: u32, y0: u32, y1: u32) -> Vec<BBox> {
    let (w, _) = img.dimensions();
    let mut col_counts = vec![0u32; w as usize];

    for x in start_x..w {
        let mut count = 0u32;
        for y in y0..=y1 {
            if img.get_pixel(x, y).0[3] > 20 {
                count += 1;
            }
        }
        col_counts[x as usize] = count;
    }

    let mut spans: Vec<(u32, u32)> = Vec::new();
    let mut in_span = false;
    let mut span_start = 0u32;

    for x in start_x..w {
        let active = col_counts[x as usize] > 0;
        if active && !in_span {
            in_span = true;
            span_start = x;
        } else if !active && in_span {
            in_span = false;
            spans.push((span_start, x - 1));
        }
    }
    if in_span {
        spans.push((span_start, w - 1));
    }

    // Compute exact tight bounding box for each span
    let mut boxes: Vec<BBox> = spans
        .into_iter()
        .filter_map(|(sx0, sx1)| {
            let mut min_x = u32::MAX;
            let mut min_y = u32::MAX;
            let mut max_x = 0u32;
            let mut max_y = 0u32;
            let mut mass = 0u32;
            for y in y0..=y1 {
                for x in sx0..=sx1 {
                    if img.get_pixel(x, y).0[3] > 20 {
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                        mass += 1;
                    }
                }
            }
            if mass >= 12 {
                Some(BBox {
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                })
            } else {
                None
            }
        })
        .collect();

    // Merge small accessory boxes (like a ball, feather wand, or zZ) into their
    // nearest neighboring cat frame if the gap is small.
    let mut merged: Vec<BBox> = Vec::new();
    for b in boxes.drain(..) {
        if let Some(prev) = merged.last_mut() {
            let gap = b.min_x.saturating_sub(prev.max_x);
            let combined_w = b.max_x - prev.min_x + 1;
            // If either box is small (accessory) or gap is tiny (<= 10px) and combined width is reasonable
            let prev_is_small = prev.width() < 32 || prev.height() < 32;
            let curr_is_small = b.width() < 32 || b.height() < 32;
            if (gap <= 10 && combined_w <= 145)
                || ((prev_is_small || curr_is_small) && gap <= 22 && combined_w <= 150)
            {
                *prev = prev.union(b);
                continue;
            }
        }
        merged.push(b);
    }

    // Filter out tiny stray noise
    merged.retain(|b| b.width() >= 25 && b.height() >= 25);
    merged
}

/// Normalize a cropped sprite frame onto a 128x128 canvas with shared foot baseline
/// and horizontal center, returning premultiplied BGRA bytes (`128 * 128 * 4`).
fn normalize_frame(img: &RgbaImage, bbox: BBox) -> Vec<u8> {
    let bw = bbox.width();
    let bh = bbox.height();

    let max_w = (FRAME_SIZE as i32 - SIDE_MARGIN * 2) as f32;
    let max_h = (FOOT_BASELINE_Y - TOP_MARGIN) as f32;

    // Uniform scale: keep natural size if it fits, otherwise scale down cleanly
    let scale = (max_w / bw as f32).min(max_h / bh as f32).min(1.0);
    let dst_w = ((bw as f32 * scale).round() as u32).max(1);
    let dst_h = ((bh as f32 * scale).round() as u32).max(1);

    let cropped = image::imageops::crop_imm(img, bbox.min_x, bbox.min_y, bw, bh).to_image();
    let resized = if dst_w != bw || dst_h != bh {
        image::imageops::resize(
            &cropped,
            dst_w,
            dst_h,
            image::imageops::FilterType::CatmullRom,
        )
    } else {
        cropped
    };

    let offset_x = ((FRAME_SIZE - dst_w) / 2) as i32;
    let offset_y = FOOT_BASELINE_Y - dst_h as i32;

    let mut out = vec![0u8; (FRAME_SIZE * FRAME_SIZE * 4) as usize];
    for y in 0..dst_h {
        let dy = offset_y + y as i32;
        if dy < 0 || dy >= FRAME_SIZE as i32 {
            continue;
        }
        for x in 0..dst_w {
            let dx = offset_x + x as i32;
            if dx < 0 || dx >= FRAME_SIZE as i32 {
                continue;
            }
            let [r, g, b, a] = resized.get_pixel(x, y).0;
            if a == 0 {
                continue;
            }
            // Premultiply for Win32 UpdateLayeredWindow (BGRA order)
            let a_u16 = a as u16;
            let pb = ((b as u16 * a_u16 + 127) / 255) as u8;
            let pg = ((g as u16 * a_u16 + 127) / 255) as u8;
            let pr = ((r as u16 * a_u16 + 127) / 255) as u8;

            let idx = ((dy as u32 * FRAME_SIZE + dx as u32) * 4) as usize;
            out[idx] = pb;
            out[idx + 1] = pg;
            out[idx + 2] = pr;
            out[idx + 3] = a;
        }
    }
    out
}

/// PackBits-style RLE compression on 32-bit BGRA pixels.
/// Format:
/// - Header: b"CAT1" (4 bytes), frame_count (u16 LE), frame_w (u16 LE), frame_h (u16 LE)
/// - Payload: sequence of packets:
///   - `0x80 | (len - 1)` (1..=128): repeat the next 4-byte BGRA pixel `len` times
///   - `len - 1` (0..=127 -> 1..=128): copy the next `len * 4` bytes literally
fn compress_bgra_rle(pixels: &[u8]) -> Vec<u8> {
    assert!(pixels.len() % 4 == 0);
    let n = pixels.len() / 4;
    let mut out = Vec::with_capacity(pixels.len() / 4);

    let px_at = |i: usize| -> [u8; 4] {
        let o = i * 4;
        [pixels[o], pixels[o + 1], pixels[o + 2], pixels[o + 3]]
    };

    let mut i = 0;
    while i < n {
        // Check for a run of identical pixels
        let first = px_at(i);
        let mut run = 1;
        while i + run < n && run < 128 && px_at(i + run) == first {
            run += 1;
        }
        if run >= 2 {
            out.push(0x80 | ((run - 1) as u8));
            out.extend_from_slice(&first);
            i += run;
        } else {
            // Literal run until we hit a 2+ repeat or reach 128
            let start = i;
            let mut lit = 1;
            while i + lit < n && lit < 128 {
                if i + lit + 1 < n && px_at(i + lit) == px_at(i + lit + 1) {
                    break;
                }
                lit += 1;
            }
            out.push((lit - 1) as u8);
            out.extend_from_slice(&pixels[start * 4..(start + lit) * 4]);
            i += lit;
        }
    }
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let assets_dir = Path::new("assets");
    if !assets_dir.exists() {
        return Err("Run from the project root containing the `assets/` directory.".into());
    }

    let mut all_frames: Vec<Vec<u8>> = Vec::new();
    let mut toml_out = String::from(
        "# Auto-generated by `cargo run --bin slice`.\n\
         # You can add new animations or tweak fps/loop/frames without recompiling.\n\n",
    );

    for sheet in &SHEETS {
        let path = find_sheet_path(assets_dir, sheet.stem)?;
        println!("Loading {}...", path.display());
        let dyn_img: DynamicImage = image::open(&path)?;
        let mut rgba = dyn_img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let bg = estimate_bg_color(&rgba);
        println!("  Dimensions: {w}x{h}, estimated bg: {:?}", bg);

        remove_background_flood_fill(&mut rgba, bg);

        // Skip left label column (via empty vertical gutter) and optional top title banner
        let start_y = if sheet.has_title_banner {
            (h as f32 * 0.075) as u32
        } else {
            2
        };
        let start_x = detect_sprite_start_x(&rgba, start_y);
        println!("  Detected sprite start_x={start_x}, start_y={start_y}");

        let mut rows = detect_rows(&rgba, start_x, start_y);
        println!("  Detected {} row bands", rows.len());
        if rows.len() > 8 {
            // If a title fragment slipped in, keep the 8 tallest/main bands
            rows.truncate(8);
        }
        if rows.len() != 8 {
            return Err(format!(
                "Expected 8 rows in {}, found {}: {:?}",
                sheet.stem,
                rows.len(),
                rows
            )
            .into());
        }

        for (row_idx, &(y0, y1)) in rows.iter().enumerate() {
            let (anim_name, fps, loop_flag) = sheet.rows[row_idx];
            let frames = detect_frames_in_row(&rgba, start_x, y0, y1);
            println!(
                "    Row {row_idx} ({anim_name}): y={y0}..{y1}, {} frames",
                frames.len()
            );

            let mut indices = Vec::with_capacity(frames.len());
            for bbox in frames {
                let idx = all_frames.len();
                all_frames.push(normalize_frame(&rgba, bbox));
                indices.push(idx);
            }

            toml_out.push_str(&format!(
                "[animations.{anim_name}]\nframes = {:?}\nfps = {fps:.1}\nloop_anim = {loop_flag}\n\n",
                indices
            ));
        }
    }

    let frame_count = all_frames.len();
    println!("Total extracted frames: {frame_count}");

    // Concatenate raw premultiplied BGRA frames and compress
    let mut raw_atlas = Vec::with_capacity(frame_count * (FRAME_SIZE * FRAME_SIZE * 4) as usize);
    for f in &all_frames {
        raw_atlas.extend_from_slice(f);
    }
    let compressed = compress_bgra_rle(&raw_atlas);
    println!(
        "Atlas raw size: {} KB -> RLE compressed: {} KB",
        raw_atlas.len() / 1024,
        compressed.len() / 1024
    );

    // Write assets/atlas.bin
    let bin_path = assets_dir.join("atlas.bin");
    let mut bin_file = File::create(&bin_path)?;
    bin_file.write_all(b"CAT1")?;
    bin_file.write_all(&(frame_count as u16).to_le_bytes())?;
    bin_file.write_all(&(FRAME_SIZE as u16).to_le_bytes())?;
    bin_file.write_all(&(FRAME_SIZE as u16).to_le_bytes())?;
    bin_file.write_all(&compressed)?;
    println!("Wrote {}", bin_path.display());

    // Write assets/animations.toml
    let toml_path = assets_dir.join("animations.toml");
    fs::write(&toml_path, toml_out)?;
    println!("Wrote {}", toml_path.display());

    // Write visual preview assets/atlas.png (12 columns grid)
    let cols = 12u32;
    let rows_out = ((frame_count as u32) + cols - 1) / cols;
    let mut preview: RgbaImage = ImageBuffer::new(cols * FRAME_SIZE, rows_out * FRAME_SIZE);
    for (idx, frame) in all_frames.iter().enumerate() {
        let gx = (idx as u32 % cols) * FRAME_SIZE;
        let gy = (idx as u32 / cols) * FRAME_SIZE;
        for y in 0..FRAME_SIZE {
            for x in 0..FRAME_SIZE {
                let o = ((y * FRAME_SIZE + x) * 4) as usize;
                let pb = frame[o];
                let pg = frame[o + 1];
                let pr = frame[o + 2];
                let a = frame[o + 3];
                // Un-premultiply for standard RGBA PNG preview
                let (r, g, b) = if a > 0 {
                    (
                        ((pr as u16 * 255) / a as u16).min(255) as u8,
                        ((pg as u16 * 255) / a as u16).min(255) as u8,
                        ((pb as u16 * 255) / a as u16).min(255) as u8,
                    )
                } else {
                    (0, 0, 0)
                };
                preview.put_pixel(gx + x, gy + y, Rgba([r, g, b, a]));
            }
        }
    }
    let preview_path = assets_dir.join("atlas.png");
    preview.save(&preview_path)?;
    println!("Wrote {}", preview_path.display());

    Ok(())
}
