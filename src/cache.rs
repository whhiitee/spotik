use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use image::imageops::FilterType;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

/// Maximum GPU textures kept alive simultaneously to keep VRAM/RAM minimal.
const MAX_TEXTURES: usize = 96;
/// Downscale artwork to a crisp square thumbnail for fast GPU upload & low memory.
const MAX_ART_PX: u32 = 384;

pub struct DecodedArtwork {
    pub key: String,
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub accent: Color32,
}

pub struct ArtworkCache {
    textures: HashMap<String, (TextureHandle, Color32)>,
    order: VecDeque<String>,
    pending: HashSet<String>,
    failed: HashSet<String>,
}

impl Default for ArtworkCache {
    fn default() -> Self {
        Self {
            textures: HashMap::new(),
            order: VecDeque::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
        }
    }
}

impl ArtworkCache {
    pub fn get(&mut self, key: &str) -> Option<(&TextureHandle, Color32)> {
        if self.textures.contains_key(key) {
            if let Some(pos) = self.order.iter().position(|k| k == key) {
                self.order.remove(pos);
            }
            self.order.push_back(key.to_string());
            let (tex, color) = self.textures.get(key)?;
            return Some((tex, *color));
        }
        None
    }

    pub fn should_request(&mut self, key: &str) -> bool {
        if self.textures.contains_key(key)
            || self.pending.contains(key)
            || self.failed.contains(key)
        {
            return false;
        }
        self.pending.insert(key.to_string());
        true
    }

    pub fn mark_failed(&mut self, key: &str) {
        self.pending.remove(key);
        self.failed.insert(key.to_string());
    }

    pub fn insert(&mut self, ctx: &Context, art: DecodedArtwork) {
        self.pending.remove(&art.key);
        let img = ColorImage::from_rgba_unmultiplied([art.width, art.height], &art.rgba);
        let handle = ctx.load_texture(
            format!("art:{}", &art.key),
            img,
            TextureOptions::LINEAR,
        );
        self.textures.insert(art.key.clone(), (handle, art.accent));
        self.order.push_back(art.key);

        while self.order.len() > MAX_TEXTURES {
            if let Some(oldest) = self.order.pop_front() {
                self.textures.remove(&oldest);
            }
        }
    }

    pub fn clear(&mut self) {
        self.textures.clear();
        self.order.clear();
        self.pending.clear();
        self.failed.clear();
    }
}

pub fn disk_cache_path(covers_dir: &PathBuf, key: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(28);
    for b in &digest[..14] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    covers_dir.join(format!("{hex}.img"))
}

pub async fn load_artwork_async(
    client: &reqwest::Client,
    covers_dir: &PathBuf,
    key: &str,
) -> Option<DecodedArtwork> {
    let bytes = if let Some(path_str) = key.strip_prefix("file:") {
        tokio::fs::read(path_str).await.ok()?
    } else {
        let cached_path = disk_cache_path(covers_dir, key);
        if let Ok(disk_bytes) = tokio::fs::read(&cached_path).await {
            disk_bytes
        } else {
            let resp = client.get(key).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let downloaded = resp.bytes().await.ok()?.to_vec();
            let _ = tokio::fs::write(&cached_path, &downloaded).await;
            downloaded
        }
    };

    let key_owned = key.to_string();
    tokio::task::spawn_blocking(move || decode_and_extract_accent(key_owned, &bytes))
        .await
        .ok()
        .flatten()
}

fn decode_and_extract_accent(key: String, bytes: &[u8]) -> Option<DecodedArtwork> {
    let img = image::load_from_memory(bytes).ok()?;
    let resized = if img.width() > MAX_ART_PX || img.height() > MAX_ART_PX {
        img.resize_to_fill(MAX_ART_PX, MAX_ART_PX, FilterType::Triangle)
    } else {
        img
    };
    let rgba_img = resized.to_rgba8();
    let width = rgba_img.width() as usize;
    let height = rgba_img.height() as usize;
    let rgba = rgba_img.into_raw();
    let accent = extract_dominant_accent(&rgba, width, height);
    Some(DecodedArtwork {
        key,
        rgba,
        width,
        height,
        accent,
    })
}

/// Computes a vibrant, readable accent color suitable for dark Windows 11 surfaces.
pub fn extract_dominant_accent(rgba: &[u8], width: usize, height: usize) -> Color32 {
    let mut r_sum: u64 = 0;
    let mut g_sum: u64 = 0;
    let mut b_sum: u64 = 0;
    let mut weight_sum: u64 = 0;

    let step = ((width * height) / 512).max(1);
    for idx in (0..(width * height)).step_by(step) {
        let p = idx * 4;
        if p + 3 >= rgba.len() {
            break;
        }
        let r = rgba[p] as f32;
        let g = rgba[p + 1] as f32;
        let b = rgba[p + 2] as f32;
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let sat = if max_c > 0.0 {
            (max_c - min_c) / max_c
        } else {
            0.0
        };
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        // Skip near-black, near-white, and desaturated pixels so accent stays pleasing.
        if lum < 30.0 || lum > 235.0 || sat < 0.20 {
            continue;
        }
        let w = ((sat * sat) * 100.0) as u64 + 1;
        r_sum += (r as u64) * w;
        g_sum += (g as u64) * w;
        b_sum += (b as u64) * w;
        weight_sum += w;
    }

    if weight_sum == 0 {
        return Color32::from_rgb(29, 185, 84); // Signature crisp green fallback
    }

    let r = (r_sum / weight_sum) as u8;
    let g = (g_sum / weight_sum) as u8;
    let b = (b_sum / weight_sum) as u8;
    boost_luminance_for_dark_bg(Color32::from_rgb(r, g, b))
}

fn boost_luminance_for_dark_bg(c: Color32) -> Color32 {
    let r = c.r() as f32;
    let g = c.g() as f32;
    let b = c.b() as f32;
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if lum < 105.0 && lum > 1.0 {
        let factor = (120.0 / lum).min(2.2);
        Color32::from_rgb(
            (r * factor).min(255.0) as u8,
            (g * factor).min(255.0) as u8,
            (b * factor).min(255.0) as u8,
        )
    } else {
        c
    }
}
