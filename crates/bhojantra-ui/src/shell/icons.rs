//! Embedded desktop shell icon texture cache covering ALL 111 BHOJANTRA icons
//! (12 core desktop apps + 99 tool/sub-tab icons) in BOTH Light and Dark Glass variants.
//! Strictly desktop-only (`#[cfg(not(target_os = "android"))]`); zero runtime disk reads.

use crate::shell::icon_catalog::{CORE_ICONS, TOOL_ICONS};
use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::HashMap;

#[derive(Default)]
pub struct IconCache {
    light: HashMap<&'static str, TextureHandle>,
    dark: HashMap<&'static str, TextureHandle>,
}

fn upload(ctx: &Context, key: &str, bytes: &[u8]) -> Option<TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color_img = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Some(ctx.load_texture(key, color_img, TextureOptions::LINEAR))
}

impl IconCache {
    /// Preloads the 12 core dock/sidebar icons (light + dark glass).
    pub fn ensure_loaded(&mut self, ctx: &Context) {
        if self.light.len() >= CORE_ICONS.len() && self.dark.len() >= CORE_ICONS.len() {
            return;
        }
        for &(name, lbytes, dbytes) in CORE_ICONS {
            if !self.light.contains_key(name) {
                if let Some(t) = upload(ctx, &format!("shell_icon_l_{name}"), lbytes) {
                    self.light.insert(name, t);
                }
            }
            if !self.dark.contains_key(name) {
                if let Some(t) = upload(ctx, &format!("shell_icon_d_{name}"), dbytes) {
                    self.dark.insert(name, t);
                }
            }
        }
    }

    /// Lazily decodes & caches any of the 99 tool icons on demand when App Drawer opens.
    pub fn ensure_tool_loaded(&mut self, ctx: &Context, id: &'static str, want_dark: bool) {
        let map = if want_dark { &mut self.dark } else { &mut self.light };
        if map.contains_key(id) {
            return;
        }
        if let Some(meta) = TOOL_ICONS.iter().find(|t| t.id == id) {
            let bytes = if want_dark { meta.dark } else { meta.light };
            let key = if want_dark {
                format!("shell_tool_d_{id}")
            } else {
                format!("shell_tool_l_{id}")
            };
            if let Some(t) = upload(ctx, &key, bytes) {
                map.insert(id, t);
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<&TextureHandle> {
        self.light.get(name)
    }

    pub fn get_themed(&self, name: &str, dark_variant: bool) -> Option<&TextureHandle> {
        if dark_variant {
            self.dark.get(name).or_else(|| self.light.get(name))
        } else {
            self.light.get(name).or_else(|| self.dark.get(name))
        }
    }
}
