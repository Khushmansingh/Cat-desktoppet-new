//! Compact premultiplied-BGRA sprite atlas loader.
//!
//! Decodes the offline-packed `CAT1` RLE binary (`assets/atlas.bin`) once at
//! startup into a single contiguous premultiplied-BGRA buffer. No PNG decoder
//! runs at runtime.

#[cfg(not(feature = "embed-atlas"))]
use std::fs;
#[cfg(not(feature = "embed-atlas"))]
use std::path::Path;

pub struct Atlas {
    pub frame_count: usize,
    pub frame_w: u32,
    pub frame_h: u32,
    /// Contiguous premultiplied BGRA pixels: `frame_count * frame_w * frame_h * 4`.
    data: Vec<u8>,
}

impl Atlas {
    /// Load the atlas from embedded bytes (if `embed-atlas` feature is active)
    /// or from `assets/atlas.bin` / `<exe_dir>/assets/atlas.bin`.
    pub fn load() -> Result<Self, String> {
        #[cfg(feature = "embed-atlas")]
        {
            const EMBEDDED: &[u8] = include_bytes!("../assets/atlas.bin");
            return Self::from_cat1_bytes(EMBEDDED);
        }

        #[cfg(not(feature = "embed-atlas"))]
        {
            let candidates = [
                Path::new("assets/atlas.bin").to_path_buf(),
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("assets/atlas.bin")))
                    .unwrap_or_default(),
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("atlas.bin")))
                    .unwrap_or_default(),
            ];

            for path in &candidates {
                if !path.as_os_str().is_empty() && path.exists() {
                    let bytes = fs::read(path)
                        .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
                    return Self::from_cat1_bytes(&bytes);
                }
            }

            Err("Could not find assets/atlas.bin. Run `cargo run --bin slice` first.".to_string())
        }
    }

    /// Decode `CAT1` RLE-compressed premultiplied BGRA atlas.
    pub fn from_cat1_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 10 || &bytes[0..4] != b"CAT1" {
            return Err("Invalid atlas.bin header (expected CAT1)".to_string());
        }
        let frame_count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
        let frame_w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let frame_h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;

        let expected_bytes = frame_count * (frame_w as usize) * (frame_h as usize) * 4;
        let mut data = Vec::with_capacity(expected_bytes);

        let src = &bytes[10..];
        let mut i = 0usize;
        while i < src.len() {
            let hdr = src[i];
            i += 1;
            if hdr & 0x80 != 0 {
                let run = ((hdr & 0x7F) as usize) + 1;
                if i + 4 > src.len() {
                    return Err("Truncated RLE repeat packet in atlas.bin".to_string());
                }
                let px = [src[i], src[i + 1], src[i + 2], src[i + 3]];
                i += 4;
                for _ in 0..run {
                    data.extend_from_slice(&px);
                }
            } else {
                let lit = (hdr as usize) + 1;
                let byte_len = lit * 4;
                if i + byte_len > src.len() {
                    return Err("Truncated RLE literal packet in atlas.bin".to_string());
                }
                data.extend_from_slice(&src[i..i + byte_len]);
                i += byte_len;
            }
        }

        if data.len() != expected_bytes {
            return Err(format!(
                "Atlas size mismatch: decoded {} bytes, expected {}",
                data.len(),
                expected_bytes
            ));
        }

        Ok(Self {
            frame_count,
            frame_w,
            frame_h,
            data,
        })
    }

    /// Returns a slice of premultiplied BGRA pixels for `frame_idx`.
    #[inline]
    pub fn frame_pixels(&self, frame_idx: usize) -> &[u8] {
        let idx = frame_idx.min(self.frame_count.saturating_sub(1));
        let stride = (self.frame_w * self.frame_h * 4) as usize;
        let start = idx * stride;
        &self.data[start..start + stride]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::AnimationSet;

    #[test]
    fn embedded_atlas_and_all_16_animations_are_valid() {
        let atlas = Atlas::load().expect("atlas should load");
        assert_eq!(atlas.frame_w, 128);
        assert_eq!(atlas.frame_h, 128);
        assert_eq!(atlas.frame_count, 113);

        let anims = AnimationSet::load();
        let expected = [
            "idle_blink",
            "walk",
            "run",
            "sit",
            "sleep",
            "jump",
            "play",
            "stretch",
            "eat",
            "drink",
            "play_ball",
            "play_string",
            "play_box",
            "self_play",
            "groom",
            "relax",
        ];
        for name in expected {
            let clip = anims.get(name);
            assert!(!clip.frames.is_empty(), "{name} should have frames");
            for &idx in &clip.frames {
                assert!(idx < atlas.frame_count, "{name} frame {idx} out of bounds");
            }
        }
    }
}
