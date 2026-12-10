//! Brand metadata and 4K Dental Models assets for the About dialog and case setup footer.
//!
//! The SVG files under `assets/brand/` are proprietary trademarks of 4K Dental Models
//! (see `assets/brand/LICENSE.md`) and are kept verbatim on disk.

use std::collections::HashMap;

use eframe::egui::{self, ColorImage, Context, Id, TextureHandle, TextureOptions, Vec2, vec2};

/// DentCraft page on 4K Dental Models' website.
pub const SUPPORT_URL: &str = "https://4kdental.com/DentCraft";
/// Project source repository.
pub const REPO_URL: &str = "https://github.com/elnajar1/DentCraft";
/// Releases page used by "Check for updates".
pub const RELEASES_URL: &str = "https://github.com/elnajar1/DentCraft/releases";

/// Application version from Cargo.toml.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Licence expression from Cargo.toml.
pub const LICENCE: &str = env!("CARGO_PKG_LICENSE");
/// UTC build date (`YYYY-MM-DD`), emitted by `build.rs`.
pub const BUILD_DATE: &str = env!("DENTCRAFT_BUILD_DATE");
/// Short git commit hash (or `"unknown"`), emitted by `build.rs`.
pub const GIT_HASH: &str = env!("DENTCRAFT_GIT_HASH");

/// Brand SVG variants shipped under `assets/brand/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrandAsset {
    /// Horizontal 4K Dental Models lockup, used in the About dialog.
    Horizontal,
    /// Compact square 4K mark, used quietly in the case setup footer.
    Mark,
}

impl BrandAsset {
    fn raw_svg(self, dark: bool) -> &'static str {
        match (self, dark) {
            (Self::Horizontal, true) => {
                include_str!("../assets/brand/4K_horizontal_dark.svg")
            }
            (Self::Horizontal, false) => {
                include_str!("../assets/brand/4K_horizontal_light.svg")
            }
            (Self::Mark, true) => include_str!("../assets/brand/4K_mark_dark.svg"),
            (Self::Mark, false) => include_str!("../assets/brand/4K_mark_light.svg"),
        }
    }

    /// Returns the SVG source ready to render on DentCraft's panel surface: the dark kit files
    /// include a full-canvas `#1E2422` backdrop rect that is stripped at render time so the white
    /// and orange mark blends cleanly onto DentCraft's dark panel colour.
    fn render_svg(self, dark: bool) -> String {
        let raw = self.raw_svg(dark);
        if !dark {
            return raw.to_owned();
        }
        strip_backdrop_rect(raw)
    }
}

fn strip_backdrop_rect(svg: &str) -> String {
    let Some(start) = svg.find("<rect ") else {
        return svg.to_owned();
    };
    let rest = &svg[start..];
    let Some(end_rel) = rest.find("/>") else {
        return svg.to_owned();
    };
    let tag = &rest[..end_rel + 2];
    if !tag.contains("fill=\"#1E2422\"") {
        return svg.to_owned();
    }
    let mut out = String::with_capacity(svg.len() - tag.len());
    out.push_str(&svg[..start]);
    out.push_str(&rest[end_rel + 2..]);
    out
}

/// Rasterises `asset` at `height_px` pixels tall in the requested theme.
pub fn rasterise(asset: BrandAsset, height_px: u32, dark: bool) -> Result<ColorImage, String> {
    let svg = asset.render_svg(dark);
    egui_extras::image::load_svg_bytes_with_size(
        svg.as_bytes(),
        egui::SizeHint::Height(height_px.max(1)),
        &Default::default(),
    )
}

#[derive(Clone, Default)]
struct Cache(HashMap<(BrandAsset, u32, bool), TextureHandle>);

/// Cached GPU texture and logical point size for `asset` at `height_pt` points tall.
pub fn texture(
    ctx: &Context,
    asset: BrandAsset,
    height_pt: f32,
    dark: bool,
) -> Option<(TextureHandle, Vec2)> {
    let ppp = ctx.pixels_per_point();
    let height_px = (height_pt * ppp).round().max(1.0) as u32;
    let key = (asset, height_px, dark);
    let id = Id::unique("dentcraft-brand-textures");
    let handle = if let Some(cached) =
        ctx.data(|d| d.get_temp::<Cache>(id).and_then(|c| c.0.get(&key).cloned()))
    {
        cached
    } else {
        let image = rasterise(asset, height_px, dark)
            .inspect_err(|err| eprintln!("brand asset {asset:?} does not render: {err}"))
            .ok()?;
        let name = format!(
            "brand {asset:?} {height_px}{}",
            if dark { " dark" } else { " light" }
        );
        let handle = ctx.load_texture(name, image, TextureOptions::LINEAR);
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Cache>(id)
                .0
                .insert(key, handle.clone());
        });
        handle
    };
    let [w, h] = handle.size();
    let width_pt = if h > 0 {
        height_pt * (w as f32 / h as f32)
    } else {
        height_pt
    };
    Some((handle, vec2(width_pt, height_pt)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_brand_assets_rasterise_transparently_in_both_themes() {
        for asset in [BrandAsset::Horizontal, BrandAsset::Mark] {
            for dark in [false, true] {
                let image = rasterise(asset, 48, dark)
                    .unwrap_or_else(|err| panic!("{asset:?} dark={dark}: {err}"));
                assert_eq!(image.size[1], 48, "{asset:?} height");
                assert!(image.size[0] >= 48, "{asset:?} width {}", image.size[0]);
                let opaque = image.pixels.iter().filter(|c| c.a() > 0).count();
                let transparent = image.pixels.iter().filter(|c| c.a() == 0).count();
                assert!(
                    opaque > 0 && transparent > 0,
                    "{asset:?} dark={dark} should have both mark and transparent background"
                );
            }
        }
    }

    #[test]
    fn build_metadata_is_populated() {
        assert_eq!(
            BUILD_DATE.len(),
            10,
            "expected YYYY-MM-DD, got {BUILD_DATE}"
        );
        assert_eq!(&BUILD_DATE[4..5], "-");
        assert_eq!(&BUILD_DATE[7..8], "-");
        assert!(!GIT_HASH.is_empty());
        assert!(!VERSION.is_empty());
        assert_eq!(SUPPORT_URL, "https://4kdental.com/DentCraft");
    }
}
