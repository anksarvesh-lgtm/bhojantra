//! Animated & static desktop wallpaper engine (GIF / PNG / JPEG / Gradient).
//! Defaults to the bundled watermark-free Bhojanantra animated GIF.
//! Uses ONE GPU `TextureHandle` updated in place when the frame advances (low VRAM)
//! and schedules exactly one repaint per frame delay (or none when paused/static).

use crate::shell::glass::GlassBackdrop;
use egui::{pos2, Color32, ColorImage, Context, Mesh, Painter, Rect, TextureHandle, TextureOptions};
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, RgbaImage};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static DEFAULT_GIF_BYTES: &[u8] = include_bytes!("../../assets/wallpapers/default_animated.gif");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WallpaperMode {
    AnimatedDefault,
    StaticGradient,
    CustomFile,
}

impl Default for WallpaperMode {
    fn default() -> Self {
        Self::AnimatedDefault
    }
}

struct DecodedFrame {
    pixels: Vec<u8>,
    size: [usize; 2],
    delay: Duration,
}

const QHD_FRAME_DELAY: Duration = Duration::from_millis(83); // 12 fps × 120 frames ≈ 10s

struct PrefetchedFrame {
    generation: u64,
    index: usize,
    is_hero: bool,
    image: ColorImage,
    blurred: ColorImage,
}

fn find_qhd_bundle_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // macOS: BHOJANTRA.app/Contents/MacOS/bhojantra-macos -> ../Resources/wallpaper_qhd
            let mac_res = dir.join("../Resources/wallpaper_qhd");
            if mac_res.join("frame_000.jpg").is_file() {
                return Some(mac_res);
            }
            // Windows / portable side-by-side layout
            let sib = dir.join("wallpaper_qhd");
            if sib.join("frame_000.jpg").is_file() {
                return Some(sib);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for rel in ["assets/wallpaper_qhd", "native/assets/wallpaper_qhd"] {
            let cand = cwd.join(rel);
            if cand.join("frame_000.jpg").is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn decode_truecolor_image(path: &Path) -> Result<(ColorImage, ColorImage), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Read error: {e}"))?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("Image decode error: {e}"))?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let raw = rgba.into_raw();
    let blurred = build_blurred_image(&raw, size[0], size[1]);
    Ok((ColorImage::from_rgba_unmultiplied(size, &raw), blurred))
}

pub struct WallpaperEngine {
    mode: Option<WallpaperMode>,
    loaded_path: String,
    frames: Vec<DecodedFrame>,
    stream_paths: Vec<PathBuf>,
    hero_path: Option<PathBuf>,
    generation: u64,
    prefetch_slot: Arc<Mutex<Option<PrefetchedFrame>>>,
    prefetch_in_flight: Option<usize>,
    frame_idx: usize,
    next_swap: Option<Instant>,
    tex: Option<TextureHandle>,
    blurred_tex: Option<TextureHandle>,
    blurred_gradient_ready: bool,
    pub last_error: Option<String>,
    pub paused: bool,
    pub finished_once: bool,
}

impl Default for WallpaperEngine {
    fn default() -> Self {
        Self {
            mode: None,
            loaded_path: String::new(),
            frames: Vec::new(),
            stream_paths: Vec::new(),
            hero_path: None,
            generation: 0,
            prefetch_slot: Arc::new(Mutex::new(None)),
            prefetch_in_flight: None,
            frame_idx: 0,
            next_swap: None,
            tex: None,
            blurred_tex: None,
            blurred_gradient_ready: false,
            last_error: None,
            paused: false,
            finished_once: false,
        }
    }
}

/// Crisp silk frost pass (`256x144`, 2 gentle passes, r=1) tuned after `liquidGL`'s light frost:
/// keeps wallpaper rings, glows, sparks, and circuit traces clearly readable right through Liquid Glass.
fn build_blurred_image(src_rgba: &[u8], w: usize, h: usize) -> ColorImage {
    let bw = 256usize;
    let bh = 144usize;
    let mut buf = vec![[0.0f32; 4]; bw * bh];
    for y in 0..bh {
        let sy = (y * h / bh).min(h.saturating_sub(1));
        for x in 0..bw {
            let sx = (x * w / bw).min(w.saturating_sub(1));
            let i = (sy * w + sx) * 4;
            buf[y * bw + x] = [
                src_rgba[i] as f32,
                src_rgba[i + 1] as f32,
                src_rgba[i + 2] as f32,
                255.0,
            ];
        }
    }
    let mut tmp = vec![[0.0f32; 4]; bw * bh];
    let r: isize = 2;
    for _ in 0..2 {
        for y in 0..bh {
            for x in 0..bw {
                let mut acc = [0.0f32; 3];
                let mut cnt = 0.0f32;
                for dx in -r..=r {
                    let nx = (x as isize + dx).clamp(0, (bw - 1) as isize) as usize;
                    let c = buf[y * bw + nx];
                    acc[0] += c[0];
                    acc[1] += c[1];
                    acc[2] += c[2];
                    cnt += 1.0;
                }
                tmp[y * bw + x] = [acc[0] / cnt, acc[1] / cnt, acc[2] / cnt, 255.0];
            }
        }
        for y in 0..bh {
            for x in 0..bw {
                let mut acc = [0.0f32; 3];
                let mut cnt = 0.0f32;
                for dy in -r..=r {
                    let ny = (y as isize + dy).clamp(0, (bh - 1) as isize) as usize;
                    let c = tmp[ny * bw + x];
                    acc[0] += c[0];
                    acc[1] += c[1];
                    acc[2] += c[2];
                    cnt += 1.0;
                }
                buf[y * bw + x] = [acc[0] / cnt, acc[1] / cnt, acc[2] / cnt, 255.0];
            }
        }
    }
    let mut out = Vec::with_capacity(bw * bh * 4);
    for c in buf {
        // Gentle vibrancy boost (+12% saturation luminance balance) matching macOS-web vibrancy
        let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let sat = 1.18f32;
        out.push((lum + (c[0] - lum) * sat).round().clamp(0.0, 255.0) as u8);
        out.push((lum + (c[1] - lum) * sat).round().clamp(0.0, 255.0) as u8);
        out.push((lum + (c[2] - lum) * sat).round().clamp(0.0, 255.0) as u8);
        out.push(255);
    }
    ColorImage::from_rgba_unmultiplied([bw, bh], &out)
}

fn build_gradient_blurred() -> ColorImage {
    let bw = 128usize;
    let bh = 72usize;
    let mut out = Vec::with_capacity(bw * bh * 4);
    let tl = (31.0_f32, 59.0_f32, 77.0_f32);
    let tr = (49.0_f32, 74.0_f32, 84.0_f32);
    let ml = (61.0_f32, 63.0_f32, 66.0_f32);
    let mr = (107.0_f32, 74.0_f32, 58.0_f32);
    let bl = (107.0_f32, 74.0_f32, 58.0_f32);
    let br = (217.0_f32, 149.0_f32, 79.0_f32);
    let lerp = |a: (f32, f32, f32), b: (f32, f32, f32), t: f32| {
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
    };
    for y in 0..bh {
        let v = y as f32 / (bh - 1) as f32;
        for x in 0..bw {
            let u = x as f32 / (bw - 1) as f32;
            let top = lerp(tl, tr, u);
            let mid = lerp(ml, mr, u);
            let bot = lerp(bl, br, u);
            let c = if v < 0.52 { lerp(top, mid, v / 0.52) } else { lerp(mid, bot, (v - 0.52) / 0.48) };
            out.push(c.0.round() as u8);
            out.push(c.1.round() as u8);
            out.push(c.2.round() as u8);
            out.push(255);
        }
    }
    ColorImage::from_rgba_unmultiplied([bw, bh], &out)
}

fn decode_gif_bytes(bytes: &[u8]) -> Result<Vec<DecodedFrame>, String> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|e| format!("GIF open error: {e}"))?;
    let raw_frames = decoder.into_frames();
    let mut out = Vec::new();
    for res in raw_frames {
        let f = res.map_err(|e| format!("GIF frame error: {e}"))?;
        let (num, den) = f.delay().numer_denom_ms();
        let ms = if den == 0 {
            120
        } else {
            (num / den).clamp(40, 2000)
        };
        let buf: RgbaImage = f.into_buffer();
        let size = [buf.width() as usize, buf.height() as usize];
        out.push(DecodedFrame {
            pixels: buf.into_raw(),
            size,
            delay: Duration::from_millis(ms as u64),
        });
        if out.len() >= 120 {
            break; // guard memory on huge user GIFs
        }
    }
    if out.is_empty() {
        return Err("GIF contained no frames".to_owned());
    }
    Ok(out)
}

fn decode_custom_file(path: &Path) -> Result<Vec<DecodedFrame>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read wallpaper file: {e}"))?;
    let is_gif = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"))
        || bytes.starts_with(b"GIF8");
    if is_gif {
        return decode_gif_bytes(&bytes);
    }
    let img = image::load_from_memory(&bytes)
        .map_err(|e| format!("Unsupported image (use GIF, PNG, or JPEG): {e}"))?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(vec![DecodedFrame {
        pixels: rgba.into_raw(),
        size,
        delay: Duration::from_secs(3600),
    }])
}

impl WallpaperEngine {
    fn upload_pair(&mut self, ctx: &Context, img: ColorImage, bimg: ColorImage) {
        match &mut self.tex {
            Some(tex) => tex.set(img, TextureOptions::LINEAR),
            None => {
                self.tex = Some(ctx.load_texture(
                    "desktop_shell_wallpaper",
                    img,
                    TextureOptions::LINEAR,
                ));
            }
        }
        match &mut self.blurred_tex {
            Some(bt) => bt.set(bimg, TextureOptions::LINEAR),
            None => {
                self.blurred_tex = Some(ctx.load_texture(
                    "desktop_shell_wallpaper_blur",
                    bimg,
                    TextureOptions::LINEAR,
                ));
            }
        }
        self.blurred_gradient_ready = false;
    }

    fn spawn_prefetch(&mut self, target_idx: usize, path: PathBuf, is_hero: bool) {
        if self.prefetch_in_flight == Some(target_idx) {
            return;
        }
        let gen = self.generation;
        let slot = self.prefetch_slot.clone();
        self.prefetch_in_flight = Some(target_idx);
        std::thread::spawn(move || {
            if let Ok((image, blurred)) = decode_truecolor_image(&path) {
                let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
                *g = Some(PrefetchedFrame {
                    generation: gen,
                    index: target_idx,
                    is_hero,
                    image,
                    blurred,
                });
            }
        });
    }

    fn ensure_source(&mut self, ctx: &Context, mode: WallpaperMode, custom_path: &str, reduced_motion: bool) {
        if self.mode == Some(mode) && self.loaded_path == custom_path {
            return;
        }
        self.mode = Some(mode);
        self.loaded_path = custom_path.to_owned();
        self.generation = self.generation.wrapping_add(1);
        self.prefetch_in_flight = None;
        if let Ok(mut g) = self.prefetch_slot.lock() {
            *g = None;
        }
        self.frame_idx = 0;
        self.next_swap = None;
        self.finished_once = false;
        self.last_error = None;
        self.frames.clear();
        self.stream_paths.clear();
        self.hero_path = None;

        // Preferred path for AnimatedDefault: truecolor 2560x1440 QHD frames -> 3840x2160 4K studio hero!
        if mode == WallpaperMode::AnimatedDefault {
            if let Some(qhd_dir) = find_qhd_bundle_dir() {
                let hero = qhd_dir.join("hero_4k.jpg");
                let hero_exists = hero.is_file();
                let mut paths = Vec::new();
                for i in 0..240usize {
                    let p = qhd_dir.join(format!("frame_{i:03}.jpg"));
                    if p.is_file() {
                        paths.push(p);
                    } else {
                        break;
                    }
                }
                let force_hero = std::env::var("BHOJANTRA_WALLPAPER").as_deref() == Ok("hero4k");
                if (reduced_motion || force_hero) && hero_exists {
                    if let Ok((img, bimg)) = decode_truecolor_image(&hero) {
                        self.stream_paths = paths;
                        self.hero_path = Some(hero);
                        self.upload_pair(ctx, img, bimg);
                        self.finished_once = true;
                        self.next_swap = None;
                        return;
                    }
                }
                if !paths.is_empty() {
                    if let Ok((img, bimg)) = decode_truecolor_image(&paths[0]) {
                        self.upload_pair(ctx, img, bimg);
                        self.hero_path = hero_exists.then_some(hero);
                        self.stream_paths = paths;
                        if self.stream_paths.len() > 1 {
                            let next_p = self.stream_paths[1].clone();
                            self.spawn_prefetch(1, next_p, false);
                            self.next_swap = Some(Instant::now() + QHD_FRAME_DELAY);
                        } else {
                            self.finished_once = true;
                        }
                        return;
                    }
                }
            }
        }

        let loaded = match mode {
            WallpaperMode::StaticGradient => Ok(Vec::new()),
            WallpaperMode::AnimatedDefault => decode_gif_bytes(DEFAULT_GIF_BYTES),
            WallpaperMode::CustomFile => {
                if custom_path.trim().is_empty() {
                    Err("Choose a GIF, PNG, or JPEG file.".to_owned())
                } else {
                    decode_custom_file(Path::new(custom_path.trim()))
                }
            }
        };

        match loaded {
            Ok(frames) => {
                self.frames = frames;
                if let Some(first) = self.frames.first() {
                    let delay = first.delay;
                    let img = ColorImage::from_rgba_unmultiplied(first.size, &first.pixels);
                    let bimg = build_blurred_image(&first.pixels, first.size[0], first.size[1]);
                    self.upload_pair(ctx, img, bimg);
                    self.next_swap = Some(Instant::now() + delay);
                } else {
                    let gb = build_gradient_blurred();
                    match &mut self.blurred_tex {
                        Some(bt) => bt.set(gb, TextureOptions::LINEAR),
                        None => {
                            self.blurred_tex = Some(ctx.load_texture(
                                "desktop_shell_wallpaper_blur",
                                gb,
                                TextureOptions::LINEAR,
                            ));
                        }
                    }
                    self.blurred_gradient_ready = true;
                }
            }
            Err(err) => {
                self.last_error = Some(err);
            }
        }
    }

    /// Returns a live blurred `GlassBackdrop` reference for Dock & App Drawer Liquid Glass.
    pub fn backdrop(&self, screen: Rect) -> Option<GlassBackdrop<'_>> {
        let bt = self.blurred_tex.as_ref()?;
        let uv_cover = if self.blurred_gradient_ready || self.tex.is_none() {
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
        } else {
            let tex_sz = self.tex.as_ref()?.resolution_vec2();
            let tex_aspect = (tex_sz.x / tex_sz.y.max(1.0)).max(0.01);
            let dst_aspect = (screen.width() / screen.height().max(1.0)).max(0.01);
            if dst_aspect > tex_aspect {
                let h = (tex_aspect / dst_aspect).clamp(0.0, 1.0);
                let pad = (1.0 - h) * 0.5;
                Rect::from_min_max(pos2(0.0, pad), pos2(1.0, 1.0 - pad))
            } else {
                let w = (dst_aspect / tex_aspect).clamp(0.0, 1.0);
                let pad = (1.0 - w) * 0.5;
                Rect::from_min_max(pos2(pad, 0.0), pos2(1.0 - pad, 1.0))
            }
        };
        Some(GlassBackdrop {
            blurred_tex: bt,
            screen,
            uv_cover,
        })
    }

    /// Plays the loaded animated wallpaper from frame 0 once and holds the final frame (or 4K hero).
    pub fn replay(&mut self, ctx: &Context) {
        self.paused = false;
        self.finished_once = false;
        self.frame_idx = 0;
        self.generation = self.generation.wrapping_add(1);
        self.prefetch_in_flight = None;
        if let Ok(mut g) = self.prefetch_slot.lock() {
            *g = None;
        }
        if !self.stream_paths.is_empty() {
            let p0 = self.stream_paths[0].clone();
            if let Ok((img, bimg)) = decode_truecolor_image(&p0) {
                self.upload_pair(ctx, img, bimg);
                if self.stream_paths.len() > 1 {
                    let p1 = self.stream_paths[1].clone();
                    self.spawn_prefetch(1, p1, false);
                    self.next_swap = Some(Instant::now() + QHD_FRAME_DELAY);
                    ctx.request_repaint_after(QHD_FRAME_DELAY);
                } else {
                    self.finished_once = true;
                    self.next_swap = None;
                }
            }
            return;
        }
        if let Some(first) = self.frames.first() {
            let delay = first.delay;
            let img = ColorImage::from_rgba_unmultiplied(first.size, &first.pixels);
            let bimg = build_blurred_image(&first.pixels, first.size[0], first.size[1]);
            self.upload_pair(ctx, img, bimg);
            if self.frames.len() > 1 {
                self.next_swap = Some(Instant::now() + delay);
                ctx.request_repaint_after(delay);
            } else {
                self.finished_once = true;
                self.next_swap = None;
            }
        }
    }

    /// Draws the active wallpaper (cover-fit preserving aspect ratio), playing animated
    /// sequences once and holding cleanly on the 4K studio hero frame (zero idle CPU afterwards).
    pub fn paint(
        &mut self,
        ctx: &Context,
        painter: &Painter,
        rect: Rect,
        mode: WallpaperMode,
        custom_path: &str,
        reduced_motion: bool,
    ) {
        self.ensure_source(ctx, mode, custom_path, reduced_motion);

        if mode == WallpaperMode::StaticGradient || (self.stream_paths.is_empty() && self.frames.is_empty()) {
            paint_static_gradient(painter, rect);
            return;
        }

        // Preferred path: truecolor 2560x1440 QHD streamed sequence -> 3840x2160 4K studio hero!
        if !self.stream_paths.is_empty() {
            if !self.paused && !self.finished_once && !reduced_motion {
                let now = Instant::now();
                let due = self.next_swap.unwrap_or(now);
                let total = self.stream_paths.len();
                let next_idx = self.frame_idx + 1;
                if now >= due {
                    let ready = {
                        let mut g = self.prefetch_slot.lock().unwrap_or_else(|e| e.into_inner());
                        if g.as_ref().is_some_and(|pf| pf.generation == self.generation && pf.index == next_idx) {
                            g.take()
                        } else {
                            None
                        }
                    };
                    if let Some(pf) = ready {
                        self.prefetch_in_flight = None;
                        self.upload_pair(ctx, pf.image, pf.blurred);
                        if pf.is_hero {
                            self.finished_once = true;
                            self.next_swap = None;
                        } else {
                            self.frame_idx = pf.index;
                            if self.frame_idx + 1 < total {
                                let p_after = self.stream_paths[self.frame_idx + 1].clone();
                                self.spawn_prefetch(self.frame_idx + 1, p_after, false);
                                self.next_swap = Some(now + QHD_FRAME_DELAY);
                                ctx.request_repaint_after(QHD_FRAME_DELAY);
                            } else if let Some(hero) = self.hero_path.clone() {
                                self.spawn_prefetch(total, hero, true);
                                self.next_swap = Some(now + QHD_FRAME_DELAY);
                                ctx.request_repaint_after(QHD_FRAME_DELAY);
                            } else {
                                self.finished_once = true;
                                self.next_swap = None;
                            }
                        }
                    } else {
                        // Prefetch still decoding; wake shortly without stalling the UI thread.
                        if next_idx < total {
                            let np = self.stream_paths[next_idx].clone();
                            self.spawn_prefetch(next_idx, np, false);
                        } else if let Some(hero) = self.hero_path.clone() {
                            self.spawn_prefetch(total, hero, true);
                        }
                        ctx.request_repaint_after(Duration::from_millis(16));
                    }
                } else {
                    ctx.request_repaint_after(due.saturating_duration_since(now).max(Duration::from_millis(16)));
                }
            }
        } else if self.frames.len() > 1 && !self.paused && !self.finished_once && !reduced_motion {
            // Fallback GIF path (raw cargo run or custom animated GIF wallpaper)
            let now = Instant::now();
            let due = self.next_swap.unwrap_or(now);
            if now >= due {
                if self.frame_idx + 1 < self.frames.len() {
                    self.frame_idx += 1;
                    let frame = &self.frames[self.frame_idx];
                    let delay = frame.delay;
                    let img = ColorImage::from_rgba_unmultiplied(frame.size, &frame.pixels);
                    let bimg = build_blurred_image(&frame.pixels, frame.size[0], frame.size[1]);
                    self.upload_pair(ctx, img, bimg);
                    if self.frame_idx + 1 < self.frames.len() {
                        self.next_swap = Some(now + delay);
                        ctx.request_repaint_after(delay);
                    } else {
                        self.finished_once = true;
                        self.next_swap = None;
                    }
                } else {
                    self.finished_once = true;
                    self.next_swap = None;
                }
            } else {
                ctx.request_repaint_after(due.saturating_duration_since(now).max(Duration::from_millis(16)));
            }
        }

        let Some(tex) = &self.tex else {
            paint_static_gradient(painter, rect);
            return;
        };

        // Cover-fit UV projection so 16:9 wallpaper fills any monitor ratio with zero distortion.
        let tex_sz = tex.resolution_vec2();
        let tex_aspect = (tex_sz.x / tex_sz.y.max(1.0)).max(0.01);
        let dst_aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        let uv = if dst_aspect > tex_aspect {
            let h = (tex_aspect / dst_aspect).clamp(0.0, 1.0);
            let pad = (1.0 - h) * 0.5;
            Rect::from_min_max(pos2(0.0, pad), pos2(1.0, 1.0 - pad))
        } else {
            let w = (dst_aspect / tex_aspect).clamp(0.0, 1.0);
            let pad = (1.0 - w) * 0.5;
            Rect::from_min_max(pos2(pad, 0.0), pos2(1.0 - pad, 1.0))
        };

        painter.rect_filled(rect, 0.0, Color32::from_rgb(0x09, 0x0E, 0x0C));
        painter.image(tex.id(), rect, uv, Color32::WHITE);
    }
}

/// Original Bhojanantra static gradient blend: deep blue `#1F3B4D`, coffee `#6B4A3A`, amber `#D9954F`.
pub fn paint_static_gradient(painter: &Painter, rect: Rect) {
    let tl = Color32::from_rgb(0x1F, 0x3B, 0x4D);
    let tr = Color32::from_rgb(0x31, 0x4A, 0x54);
    let ml = Color32::from_rgb(0x3D, 0x3F, 0x42);
    let mr = Color32::from_rgb(0x6B, 0x4A, 0x3A);
    let bl = Color32::from_rgb(0x6B, 0x4A, 0x3A);
    let br = Color32::from_rgb(0xD9, 0x95, 0x4F);
    let center = Color32::from_rgb(0x5E, 0x49, 0x41);

    let cols = 12usize;
    let rows = 8usize;
    let mut mesh = Mesh::default();

    let lerp = |a: Color32, b: Color32, t: f32| -> Color32 {
        Color32::from_rgb(
            (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8,
            (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8,
            (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8,
        )
    };
    let sample = |u: f32, v: f32| -> Color32 {
        let top = lerp(tl, tr, u);
        let mid = lerp(ml, mr, u);
        let bot = lerp(bl, br, u);
        let base = if v < 0.52 {
            lerp(top, mid, v / 0.52)
        } else {
            lerp(mid, bot, (v - 0.52) / 0.48)
        };
        let dx = u - 0.62;
        let dy = v - 0.56;
        let g = (1.0 - (dx * dx * 2.1 + dy * dy * 2.4).sqrt()).clamp(0.0, 1.0);
        lerp(base, lerp(center, br, 0.25), g * 0.24)
    };

    for r in 0..=rows {
        let v = r as f32 / rows as f32;
        let y = rect.top() + rect.height() * v;
        for c in 0..=cols {
            let u = c as f32 / cols as f32;
            let x = rect.left() + rect.width() * u;
            mesh.colored_vertex(pos2(x, y), sample(u, v));
        }
    }
    let stride = (cols + 1) as u32;
    for r in 0..rows as u32 {
        for c in 0..cols as u32 {
            let i0 = r * stride + c;
            let i1 = i0 + 1;
            let i2 = i0 + stride;
            let i3 = i2 + 1;
            mesh.add_triangle(i0, i1, i3);
            mesh.add_triangle(i0, i3, i2);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Native OS file picker using zero extra crates (macOS `osascript` / Windows PowerShell).
pub fn pick_wallpaper_file_native() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "POSIX path of (choose file of type {\"com.compuserve.gif\", \"public.png\", \"public.jpeg\"} with prompt \"Choose Bhojanantra Wallpaper\")",
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then_some(s)
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = "Add-Type -AssemblyName System.Windows.Forms; $f=New-Object System.Windows.Forms.OpenFileDialog; $f.Filter='Images (*.gif;*.png;*.jpg;*.jpeg)|*.gif;*.png;*.jpg;*.jpeg'; if($f.ShowDialog() -eq 'OK'){ $f.FileName }";
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then_some(s)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}
