//! Halo bitmaps → Bevy images.

use bevy::{
    asset::RenderAssetUsages,
    image::{CompressedImageFormats, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor, ImageType},
    platform::collections::HashMap,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    tasks::{futures_lite::future, AsyncComputeTaskPool, Task},
};
use std::sync::Arc;
use halo_map::{bitmap, CacheFile};

/// Converted bitmaps, by (bitmap tag datum, bitmap index), so shaders that
/// share a bitmap share its image.
#[derive(Default)]
pub struct TextureCache {
    images: HashMap<(u32, usize, bool), Option<Handle<Image>>>,
    baked: HashMap<(Bake, u16), Option<Handle<Image>>>,
    /// Normal maps drawn in place of shaders' own bump maps, by shader (see
    /// [`TextureCache::normal_override`]); None for one that would not load.
    normal_overrides: HashMap<String, Option<Handle<Image>>>,
    /// Bakes under way on worker threads (the gunmetal ones, half a second
    /// each on the main thread: the game froze at the first rocket), each
    /// with the handle its placeholder holds, replaced when it lands
    /// ([`TextureCache::poll_bakes`]). Only where someone polls
    /// ([`TextureCache::set_async_bakes`]: the bridge; the viewer bakes
    /// at load, in line).
    pending: Vec<PendingBake>,
    async_bakes: bool,
    /// Each bitmap tag's image count, for [`TextureCache::permuted`].
    counts: HashMap<u32, usize>,
    /// 3D bitmaps (plasma's noise), by tag.
    volumes: HashMap<u32, Option<Handle<Image>>>,
    /// Bitmaps decoded for `footprint_mean`.
    decoded: HashMap<(u32, u16), Option<bitmap::Decoded>>,
    /// Those bitmaps' texels as linear luminance, for an emitter's pieces
    /// (see [`TextureCache::luminance`]).
    luminance: HashMap<(u32, u16), Option<Arc<LuminanceGrid>>>,
    /// Bitmaps' mean linear colours (each texel's times its alpha, for an
    /// additive shader's light), by tag and image.
    means: HashMap<(u32, u16), Option<[f32; 3]>>,
    /// Bitmap images' linear colours summed (a summed-area table), for a
    /// sprite's share of its sheet, by tag and image.
    sums: HashMap<(u32, u16), Option<SummedArea>>,
    /// Whether the GPU takes BC (DXT) textures as they are.
    pub bc_supported: bool,
    pub failures: usize,
}

/// A bitmap image's linear luminance per texel (see
/// [`TextureCache::luminance`]).
pub struct LuminanceGrid {
    pub width: usize,
    pub height: usize,
    /// Row by row.
    pub texels: Vec<f32>,
    /// The brightest texel's.
    pub peak: f32,
}

impl LuminanceGrid {
    /// The luminance at a uv as the rays' light sampling reads the card:
    /// filtered between its four nearest texels at the top mip, repeating
    /// (the cards' sampler), so a bright texel shows in its neighbours'
    /// halves too.
    pub fn bilinear(&self, u: f32, v: f32) -> f32 {
        if !u.is_finite() || !v.is_finite() {
            return 0.0;
        }
        let (w, h) = (self.width as i64, self.height as i64);
        let x = u.rem_euclid(1.0) * w as f32 - 0.5;
        let y = v.rem_euclid(1.0) * h as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |i: i64, j: i64| self.texels[(j.rem_euclid(h) * w + i.rem_euclid(w)) as usize];
        let (i, j) = (x0 as i64, y0 as i64);
        let top = at(i, j) * (1.0 - fx) + at(i + 1, j) * fx;
        let bottom = at(i, j + 1) * (1.0 - fx) + at(i + 1, j + 1) * fx;
        top * (1.0 - fy) + bottom * fy
    }
}

/// A bake's texels as three grids of linear colour (red, green, blue; gamma
/// 2.2, as [`TextureCache::luminance`]), for measuring what an emitter shows
/// under each of its triangles (`crate::level`'s panel lights). None where
/// the bake fails.
pub fn baked_color_grids(cache: &CacheFile, bake: Bake, permutation: u16) -> Option<[LuminanceGrid; 3]> {
    let (width, height, data, srgb) = bake_rgba(cache, bake, permutation).ok()?;
    let (width, height) = (width as usize, height as usize);
    if width == 0 || height == 0 || data.len() < width * height * 4 {
        return None;
    }
    let linear = |c: u8| if srgb { (c as f32 / 255.0).powf(2.2) } else { c as f32 / 255.0 };
    Some(std::array::from_fn(|channel| {
        let texels: Vec<f32> = data.chunks_exact(4).take(width * height).map(|t| linear(t[channel])).collect();
        let peak = texels.iter().copied().fold(0.0f32, f32::max);
        LuminanceGrid { width, height, texels, peak }
    }))
}

/// A bake under way on a worker: the placeholder's handle and the task.
struct PendingBake {
    handle: Handle<Image>,
    task: Task<halo_map::Result<(u32, u32, Vec<u8>, bool)>>,
}

/// A baked RGBA8 image with its mips (as the maps they replace have:
/// without, they shimmered at a distance) and a repeating sampler.
fn baked_image(width: u32, height: u32, data: Vec<u8>, srgb: bool) -> Image {
    let format = if srgb { TextureFormat::Rgba8UnormSrgb } else { TextureFormat::Rgba8Unorm };
    let (data, levels) = with_mips(width, height, data);
    let size = Extent3d { width, height, depth_or_array_layers: 1 };
    let mut image = Image::new_uninit(size, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
    image.texture_descriptor.mip_level_count = levels;
    image.data = Some(data);
    image.sampler = repeat_sampler();
    image
}

/// An emissive texture made on the CPU from Halo maps.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bake {
    /// Base map times the multipurpose map's green (self-illumination) channel.
    ModelSelfIllumination { base: Option<u32>, multipurpose: u32 },
    /// Base map times (R*primary + G*secondary + B*plasma) of an environment
    /// shader's self-illumination map: Halo adds self-illumination to the
    /// lightmap, so it lights the base map (colours as f32 bits).
    EnvironmentSelfIllumination { base: Option<u32>, map: u32, colors: [[u32; 3]; 3] },
    /// A StandardMaterial metallic/roughness texture (G roughness, B metallic)
    /// from a specular mask: `channel` (0..=3) of `mask`'s first bitmap mixes
    /// from a dielectric of roughness `unmasked` (mask 0) to
    /// `roughness`/`metallic` (mask 1), as f32 bits. With `cloth` (a
    /// channel of the same map and a roughness's bits), that channel keeps
    /// the result and its zero is a matte dielectric of that roughness
    /// (Chief's plates, the change colour's mask, over his cloth suit).
    /// `curve` (a power's and a gain's bits, or None) reshapes the mask
    /// first: `min(mask^power * gain, 1)`. With `mirror` (a channel of the
    /// same map and a roughness's bits), that channel turns the result into
    /// a bare metal of that roughness (a gold Elite's plates, the change
    /// colour's mask: crate::level's `gold_elite_mirror`), and the coat's
    /// mask (red) out with it.
    MetallicRoughness { mask: u32, channel: u8, unmasked: u32, roughness: u32, metallic: u32, cloth: Option<(u8, u32)>, curve: Option<[u32; 2]>, mirror: Option<(u8, u32)> },
    /// A model base map tinted by an object's change colour where the
    /// multipurpose map's alpha says, as the Xbox model shader does:
    /// `base * lerp(1, color, multipurpose.a)` (8-bit, display-encoded).
    ChangeColor { base: Option<u32>, multipurpose: u32, color: [u8; 3] },
    /// A metal's colour where the multipurpose map's change-colour mask (its
    /// blue, as [`Bake::ChangeColor`] reads it) says, the base map as it is
    /// elsewhere: the base map's grey over the mask, divided by its mean
    /// there, times `color` (sRGB), so the plates average `color` and keep
    /// their texture's grime and edges (a gold Elite's mirror plates, whose
    /// base map is a silver grey: crate::level's `gold_elite_mirror`).
    /// Display-encoded, the base map's alpha kept.
    MirrorColor { base: u32, multipurpose: u32, color: [u8; 3] },
    /// A Hunter's armour as a bare metal (crate::level's `hunter_metal`),
    /// at the finer of the base map's and the multipurpose map's sizes: its
    /// colour (`color`, display-encoded, the base map's alpha kept) or its
    /// metallic/roughness texture (R the flesh's coat mask, G roughness, B
    /// metallic). See [`HunterMetalParams`]'s fields, in its order.
    HunterMetal { base: u32, multipurpose: Option<u32>, color: bool, params: HunterMetalParams },
    /// A human weapon's metal finish from its base map and its reflection
    /// mask (the multipurpose map's red), at the base map's resolution: its
    /// colour (`color`, sRGB, the base map's alpha kept) or its
    /// metallic/roughness texture (G roughness, B metallic). See
    /// [`GunmetalFinish`]'s fields, as f32 bits in its order.
    Gunmetal { base: u32, mask: u32, color: bool, finish: [u32; 9] },
    /// An alpha-tested `shader_environment`'s base map (sRGB) with its
    /// cut-out for alpha: its bump map's alpha, which repeats `scale` times
    /// (f32 bits) over the base map, as the camera's material samples it.
    /// At the finer of the two's sizes (at most 2048 a side).
    CutOut { base: u32, bump: u32, scale: [u32; 2] },
    /// A model shader's alpha test (the game's, reference 0x7f, on its base
    /// map's alpha) as a texture: white, opaque where a texel passes and
    /// clear where it is cut out, at the base map's size (an actively
    /// camouflaged first-person surface's glass, cut out as the camera sees
    /// the surface: crate::level's `camouflage_glass_for`).
    AlphaTest { base: u32 },
    /// A map's alpha turned over as grey (`1 - a` in each colour channel,
    /// opaque; display-encoded): where a transparent shader's combiner
    /// weighs its colour by one less a mask's alpha, the picture it draws
    /// (the Jackal's shield mask: its rim bright, its body half, clear
    /// outside; crate::level's `REFLECTED_GLOWS`).
    InverseAlphaGrey { map: u32 },
}

/// A human weapon's finish (see [`Bake::Gunmetal`]). The base map's light
/// greys are bare metal, its near-blacks and colours paint; where the mask
/// is bright, worn edges and scratches show bare steel through either.
#[derive(Clone, Copy, Debug)]
pub struct GunmetalFinish {
    /// The finish's roughness where the mask is dark.
    pub roughness: f32,
    /// Roughness where the mask is full (worn, polished metal).
    pub worn_roughness: f32,
    /// The black paint's least albedo (linear): the base map's near-black,
    /// painted for Halo's diffuse light only, is darker than any paint and
    /// showed no shape in the sun.
    pub paint_floor: f32,
    /// The base map's luminance (linear) from which a texel turns from paint
    /// to bare metal, and to which it is all metal.
    pub metal_from: f32,
    pub metal_to: f32,
    /// A metal's reflectance: the base map's colour (linear) times this, at
    /// most `metal_cap` (bare steel's).
    pub metal_scale: f32,
    pub metal_cap: f32,
    /// A full mask's bare steel reflectance at the least (worn edges on
    /// black paint).
    pub worn_metal: f32,
    /// The mask's gain: its wear, dim in most of these maps, stronger.
    pub worn_gain: f32,
}

impl GunmetalFinish {
    pub fn bits(&self) -> [u32; 9] {
        [
            self.roughness,
            self.worn_roughness,
            self.paint_floor,
            self.metal_from,
            self.metal_to,
            self.metal_scale,
            self.metal_cap,
            self.worn_metal,
            self.worn_gain,
        ]
        .map(f32::to_bits)
    }

    pub fn from_bits(bits: [u32; 9]) -> Self {
        let [roughness, worn_roughness, paint_floor, metal_from, metal_to, metal_scale, metal_cap, worn_metal, worn_gain] =
            bits.map(f32::from_bits);
        GunmetalFinish { roughness, worn_roughness, paint_floor, metal_from, metal_to, metal_scale, metal_cap, worn_metal, worn_gain }
    }
}

/// Roughness where a surface's specular mask is zero.
pub const MATTE_ROUGHNESS: f32 = 0.9;

/// An image's linear colours summed from its corner: entry (x, y) is the
/// sum of the texels left of x and above y.
pub struct SummedArea {
    width: u32,
    height: u32,
    sums: Vec<[f32; 3]>,
}

impl SummedArea {
    fn new(image: &bitmap::Decoded) -> Self {
        let (width, height) = (image.width, image.height);
        let stride = width as usize + 1;
        let mut sums = vec![[0.0f32; 3]; stride * (height as usize + 1)];
        for y in 0..height as usize {
            let mut row = [0.0f32; 3];
            for x in 0..width as usize {
                let texel = &image.data[(y * width as usize + x) * 4..][..3];
                for c in 0..3 {
                    row[c] += (texel[c] as f32 / 255.0).powf(2.2);
                    sums[(y + 1) * stride + x + 1][c] = sums[y * stride + x + 1][c] + row[c];
                }
            }
        }
        SummedArea { width, height, sums }
    }

    /// The mean linear colour within texture coordinates `min` to `max`
    /// (a span of a whole image or more: the image's).
    pub fn mean(&self, min: [f32; 2], max: [f32; 2]) -> [f32; 3] {
        let span = |lo: f32, hi: f32, size: u32| -> (usize, usize) {
            if hi - lo >= 1.0 {
                return (0, size as usize);
            }
            // (wrapped into the image, its span cut at its edge)
            let width = hi - lo;
            let lo = lo - lo.floor();
            let hi = (lo + width).min(1.0);
            let a = ((lo * size as f32).floor() as usize).min(size as usize - 1);
            let b = ((hi * size as f32).ceil() as usize).clamp(a + 1, size as usize);
            (a, b)
        };
        let (x0, x1) = span(min[0], max[0], self.width);
        let (y0, y1) = span(min[1], max[1], self.height);
        let stride = self.width as usize + 1;
        let at = |x: usize, y: usize| self.sums[y * stride + x];
        let count = ((x1 - x0) * (y1 - y0)) as f32;
        let mut mean = [0.0; 3];
        for (c, m) in mean.iter_mut().enumerate() {
            *m = (at(x1, y1)[c] - at(x0, y1)[c] - at(x1, y0)[c] + at(x0, y0)[c]) / count;
        }
        mean
    }
}

impl TextureCache {
    /// A bitmap image's summed linear colours (see [`SummedArea`]).
    pub fn summed_area(&mut self, cache: &CacheFile, datum: u32, index: u16) -> Option<&SummedArea> {
        self.sums
            .entry((datum, index))
            .or_insert_with(|| {
                let _profile = bevy::render::diagnostic::profile_scope("main.summed_area");
                rgba8(cache, datum, index).ok().filter(|image| image.width > 0 && image.height > 0).map(|image| SummedArea::new(&image))
            })
            .as_ref()
    }

    /// A bitmap image's mean linear colour, each texel's weighted by its
    /// alpha where `alpha` (an alpha-multiplied additive blend), at the base
    /// level (the image for a shader permutation, as [`TextureCache::permuted`]).
    pub fn mean_linear(&mut self, cache: &CacheFile, datum: u32, permutation: u16, alpha: bool) -> Option<[f32; 3]> {
        *self.means.entry((datum, permutation | if alpha { 0x8000 } else { 0 })).or_insert_with(|| {
            let image = rgba8(cache, datum, permutation).ok()?;
            let mut sum = [0.0f64; 3];
            let mut count = 0usize;
            for texel in image.data.chunks_exact(4).take((image.width * image.height) as usize) {
                let a = if alpha { texel[3] as f64 / 255.0 } else { 1.0 };
                for c in 0..3 {
                    sum[c] += (texel[c] as f64 / 255.0).powf(2.2) * a;
                }
                count += 1;
            }
            (count > 0).then(|| sum.map(|s| (s / count as f64) as f32))
        })
    }

    /// The mean linear luminance of a bitmap's texels at these uvs (tiling),
    /// for an emitter's light card over the mesh that carries it (see
    /// `LevelBuilder::emitter_map`): the share of the card's light the mesh
    /// shows. The decoded image is kept for the level's other meshes.
    pub fn footprint_mean(&mut self, cache: &CacheFile, datum: u32, permutation: u16, uvs: impl Iterator<Item = [f32; 2]>) -> Option<f32> {
        let image = self.decoded.entry((datum, permutation)).or_insert_with(|| rgba8(cache, datum, permutation).ok()).as_ref()?;
        let (w, h) = (image.width as usize, image.height as usize);
        if w == 0 || h == 0 {
            return None;
        }
        let (mut sum, mut count) = (0.0f64, 0usize);
        for [u, v] in uvs {
            if !u.is_finite() || !v.is_finite() {
                continue;
            }
            let x = ((u.rem_euclid(1.0) * w as f32) as usize).min(w - 1);
            let y = ((v.rem_euclid(1.0) * h as f32) as usize).min(h - 1);
            let texel = &image.data[(y * w + x) * 4..(y * w + x) * 4 + 3];
            let linear = |c: u8| (c as f64 / 255.0).powf(2.2);
            sum += 0.2126 * linear(texel[0]) + 0.7152 * linear(texel[1]) + 0.0722 * linear(texel[2]);
            count += 1;
        }
        (count > 0).then(|| (sum / count as f64) as f32)
    }

    /// A bake from its bitmaps' images for a shader permutation (see
    /// [`TextureCache::permuted`]).
    /// Bakes on worker threads where they are slow (the bridge polls them).
    pub fn set_async_bakes(&mut self, on: bool) {
        self.async_bakes = on;
    }

    pub fn baked(&mut self, cache: &Arc<CacheFile>, bake: Bake, permutation: u16, images: &mut Assets<Image>) -> Option<Handle<Image>> {
        if let Some(cached) = self.baked.get(&(bake, permutation)) {
            return cached.clone();
        }
        // (a gunmetal bake: half a second of the main thread for a weapon
        // first seen, the game frozen meanwhile; on a worker instead, its
        // place held by the base map, or a plain finish, until it lands)
        if self.async_bakes && let Bake::Gunmetal { base, color, .. } = bake {
            let placeholder = if color {
                rgba8(cache, base, permutation).ok().map(|decoded| baked_image(decoded.width, decoded.height, decoded.data, true))
            } else {
                Some(baked_image(1, 1, vec![0, 128, 0, 255], false))
            };
            let handle = placeholder.map(|image| images.add(image));
            if let Some(handle) = &handle {
                let cache = cache.clone();
                let task = AsyncComputeTaskPool::get().spawn(async move { bake_rgba(&cache, bake, permutation) });
                self.pending.push(PendingBake { handle: handle.clone(), task });
            }
            self.baked.insert((bake, permutation), handle.clone());
            return handle;
        }
        let result = match bake_rgba(cache, bake, permutation) {
            Ok((width, height, data, srgb)) => Some(images.add(baked_image(width, height, data, srgb))),
            Err(e) => {
                warn!("emissive bake: {e}");
                self.failures += 1;
                None
            }
        };
        self.baked.insert((bake, permutation), result.clone());
        result
    }

    /// The bakes that landed since: their images put in place of their
    /// placeholders (the same handle, so the materials follow). How many.
    pub fn poll_bakes(&mut self, images: &mut Assets<Image>) -> usize {
        let mut landed = 0;
        self.pending.retain_mut(|pending| match future::block_on(future::poll_once(&mut pending.task)) {
            None => true,
            Some(Ok((width, height, data, srgb))) => {
                let _ = images.insert(pending.handle.id(), baked_image(width, height, data, srgb));
                landed += 1;
                false
            }
            Some(Err(e)) => {
                warn!("gunmetal bake: {e}");
                false
            }
        });
        landed
    }

    /// A bitmap image's texels as linear luminance (gamma 2.2, as
    /// [`TextureCache::footprint_mean`]), for measuring what a light card
    /// shows under each piece of the emitter that carries it (see
    /// `LevelBuilder::refined_emitter`). Shared, so the caller can measure
    /// while it holds the level builder.
    pub fn luminance(&mut self, cache: &CacheFile, datum: u32, permutation: u16) -> Option<Arc<LuminanceGrid>> {
        if let Some(grid) = self.luminance.get(&(datum, permutation)) {
            return grid.clone();
        }
        let image = self.decoded.entry((datum, permutation)).or_insert_with(|| rgba8(cache, datum, permutation).ok()).as_ref();
        let size = |image: &&bitmap::Decoded| image.width as usize * image.height as usize;
        let grid = image.filter(|image| size(image) > 0 && image.data.len() >= size(image) * 4).map(|image| {
            let linear = |c: u8| (c as f32 / 255.0).powf(2.2);
            let texels: Vec<f32> = image
                .data
                .chunks_exact(4)
                .take(image.width as usize * image.height as usize)
                .map(|t| 0.2126 * linear(t[0]) + 0.7152 * linear(t[1]) + 0.0722 * linear(t[2]))
                .collect();
            let peak = texels.iter().copied().fold(0.0f32, f32::max);
            Arc::new(LuminanceGrid { width: image.width as usize, height: image.height as usize, texels, peak })
        });
        self.luminance.insert((datum, permutation), grid.clone());
        grid
    }

    /// A bitmap's image for a shader permutation: image `permutation % count`,
    /// as the game's `rasterizer_set_texture` picks it.
    pub fn permuted(
        &mut self,
        cache: &CacheFile,
        datum: u32,
        permutation: u16,
        srgb: bool,
        images: &mut Assets<Image>,
    ) -> Option<Handle<Image>> {
        let count = *self.counts.entry(datum).or_insert_with(|| bitmap::bitmaps(cache, datum).map_or(1, |b| b.len().max(1)));
        self.get(cache, datum, permutation as usize % count, srgb, images)
    }

    /// A normal map from an image file (`bytes`, of the format `extension`
    /// names) in place of `shader`'s own bump map (crate::level's
    /// `BUMP_OVERRIDES`), made ready by [`shaped_normal_map`]: made once a
    /// shader, and logged then. None (warned) if it won't decode.
    pub fn normal_override(
        &mut self,
        shader: &str,
        source: &str,
        extension: &str,
        bytes: impl FnOnce() -> std::io::Result<std::borrow::Cow<'static, [u8]>>,
        (scale, strength, flip_green): ([f32; 2], f32, bool),
        images: &mut Assets<Image>,
    ) -> Option<Handle<Image>> {
        if let Some(cached) = self.normal_overrides.get(shader) {
            return cached.clone();
        }
        let made = bytes().map_err(|e| e.to_string()).and_then(|bytes| decode_normals(&bytes, extension)).map(|(width, height, normals)| {
            let before = mean_tilt(&normals);
            let (repaired, normals) = shaped_normal_map(width, height, normals, strength, flip_green);
            info!(
                "bump override: {shader} takes {source} ({width}x{height}, {} x {} over the base map, strength {strength}, green {}, mean tilt {before:.1} to {:.1} degrees, {repaired} edge rows repaired); HALO_RT_BUMP_OVERRIDE=0 for the game's own",
                scale[0],
                scale[1],
                if flip_green { "flipped" } else { "as it is" },
                mean_tilt(&normals)
            );
            let (data, levels) = normal_mips(width, height, normals);
            let size = Extent3d { width: width as u32, height: height as u32, depth_or_array_layers: 1 };
            let mut image = Image::new_uninit(size, TextureDimension::D2, TextureFormat::Rgba8Unorm, RenderAssetUsages::RENDER_WORLD);
            image.texture_descriptor.mip_level_count = levels;
            image.data = Some(data);
            image.sampler = repeat_sampler();
            images.add(image)
        });
        let handle = made.map_err(|e| warn!("bump override: {shader}: {source}: {e}; the game's own bump map kept")).ok();
        self.normal_overrides.insert(shader.to_string(), handle.clone());
        handle
    }

    /// A 3D bitmap's first level (plasma's noise), as data, repeating.
    pub fn volume(&mut self, cache: &CacheFile, datum: u32, images: &mut Assets<Image>) -> Option<Handle<Image>> {
        if let Some(volume) = self.volumes.get(&datum) {
            return volume.clone();
        }
        let _profile = bevy::render::diagnostic::profile_scope("main.volume_decode");
        let volume = bitmap::bitmaps(cache, datum)
            .ok()
            .and_then(|b| b.into_iter().next())
            .and_then(|info| info.decode_3d_rgba8(cache).ok())
            .map(|decoded| {
                let mut image = Image::new(
                    Extent3d { width: decoded.width, height: decoded.height, depth_or_array_layers: decoded.depth },
                    TextureDimension::D3,
                    decoded.data,
                    TextureFormat::Rgba8Unorm,
                    RenderAssetUsages::RENDER_WORLD,
                );
                image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                    address_mode_u: ImageAddressMode::Repeat,
                    address_mode_v: ImageAddressMode::Repeat,
                    address_mode_w: ImageAddressMode::Repeat,
                    mag_filter: ImageFilterMode::Linear,
                    min_filter: ImageFilterMode::Linear,
                    ..default()
                });
                images.add(image)
            });
        if volume.is_none() {
            let name = cache.tag(datum).map(|t| t.name.clone()).unwrap_or_default();
            warn!("bitmap {name}: no 3D texture");
        }
        self.volumes.insert(datum, volume.clone());
        volume
    }

    pub fn new(bc_supported: bool) -> Self {
        TextureCache { bc_supported, ..default() }
    }

    pub fn get(
        &mut self,
        cache: &CacheFile,
        datum: u32,
        index: usize,
        srgb: bool,
        images: &mut Assets<Image>,
    ) -> Option<Handle<Image>> {
        let bc_supported = self.bc_supported;
        let entry = self.images.entry((datum, index, srgb)).or_insert_with(|| {
            // (a bitmap decoded on first sight: the main thread's, timed for
            // the frame spike log of cpu_times)
            let _profile = bevy::render::diagnostic::profile_scope("main.texture_decode");
            let name = cache.tag(datum).map(|t| t.name.clone()).unwrap_or_default();
            match convert(cache, datum, index, srgb, bc_supported) {
                Ok(image) => Some(images.add(image)),
                Err(e) => {
                    warn!("bitmap {name}[{index}]: {e}");
                    None
                }
            }
        });
        if entry.is_none() {
            self.failures += 1;
        }
        entry.clone()
    }
}

fn convert(cache: &CacheFile, datum: u32, index: usize, srgb: bool, bc_supported: bool) -> halo_map::Result<Image> {
    let bitmaps = bitmap::bitmaps(cache, datum)?;
    let info = bitmaps
        .get(index)
        .ok_or_else(|| halo_map::Error::BadTag(format!("no bitmap {index} of {}", bitmaps.len())))?;
    let decoded = if bc_supported { info.decode(cache, u32::MAX)? } else { info.decode_rgba8(cache)? };

    let format = match (decoded.format, srgb) {
        (bitmap::PixelFormat::Rgba8, true) => TextureFormat::Rgba8UnormSrgb,
        (bitmap::PixelFormat::Rgba8, false) => TextureFormat::Rgba8Unorm,
        (bitmap::PixelFormat::Bc1, true) => TextureFormat::Bc1RgbaUnormSrgb,
        (bitmap::PixelFormat::Bc1, false) => TextureFormat::Bc1RgbaUnorm,
        (bitmap::PixelFormat::Bc2, true) => TextureFormat::Bc2RgbaUnormSrgb,
        (bitmap::PixelFormat::Bc2, false) => TextureFormat::Bc2RgbaUnorm,
        (bitmap::PixelFormat::Bc3, true) => TextureFormat::Bc3RgbaUnormSrgb,
        (bitmap::PixelFormat::Bc3, false) => TextureFormat::Bc3RgbaUnorm,
    };
    let size = Extent3d { width: decoded.width, height: decoded.height, depth_or_array_layers: 1 };
    let mut image = Image::new_uninit(size, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
    image.texture_descriptor.mip_level_count = decoded.levels;
    image.data = Some(decoded.data);
    image.sampler = repeat_sampler();
    Ok(image)
}

fn repeat_sampler() -> ImageSampler {
    ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 16,
        ..default()
    })
}

/// The first bitmap of a group as RGBA8.
fn rgba8(cache: &CacheFile, datum: u32, permutation: u16) -> halo_map::Result<bitmap::Decoded> {
    let bitmaps = bitmap::bitmaps(cache, datum)?;
    if bitmaps.is_empty() {
        return Err(halo_map::Error::BadTag("bitmap group has no bitmaps".into()));
    }
    let first = &bitmaps[permutation as usize % bitmaps.len()];
    first.decode_rgba8(cache)
}

fn metallic_roughness(
    mask: &bitmap::Decoded,
    channel: usize,
    unmasked: f32,
    roughness: f32,
    metallic: f32,
    cloth: Option<(usize, f32)>,
    mirror: Option<(usize, f32)>,
) -> (u32, u32, Vec<u8>, bool) {
    let mut out = Vec::with_capacity(mask.data.len());
    for texel in mask.data.chunks_exact(4) {
        let mut m = texel[channel] as f32 / 255.0;
        let mut r = unmasked + (roughness - unmasked) * m;
        if let Some((keep, cloth)) = cloth {
            let k = texel[keep] as f32 / 255.0;
            r = cloth + (r - cloth) * k;
            m *= k;
        }
        let mut metal = metallic * m;
        if let Some((plate, mirror)) = mirror {
            let k = texel[plate] as f32 / 255.0;
            r += (mirror - r) * k;
            metal += (1.0 - metal) * k;
            m *= 1.0 - k;
        }
        // red: the mask itself (a clear coat's, where a shader has one)
        out.extend([(m * 255.0).round() as u8, (r * 255.0).round() as u8, (metal * 255.0).round() as u8, 255]);
    }
    (mask.width, mask.height, out, false)
}

/// See [`Bake::MirrorColor`]: at the base map's resolution.
fn mirror_color(mask: &bitmap::Decoded, base: &bitmap::Decoded, color: [u8; 3]) -> (u32, u32, Vec<u8>, bool) {
    let (w, h) = (base.width, base.height);
    let n = (w * h) as usize;
    let amount = |i: usize| {
        let (x, y) = (i as u32 % w, i as u32 / w);
        let (mx, my) = (x * mask.width / w, y * mask.height / h);
        mask.data[((my * mask.width + mx) * 4 + 2) as usize] as f32 / 255.0
    };
    let grey = |t: &[u8]| (t[0] as f32 + t[1] as f32 + t[2] as f32) / 3.0;
    // (the plates' mean grey, weighed by the mask)
    let (mut sum, mut weight) = (0.0f64, 0.0f64);
    for (i, texel) in base.data.chunks_exact(4).take(n).enumerate() {
        let a = amount(i) as f64;
        sum += a * grey(texel) as f64;
        weight += a;
    }
    let mean = if weight > 0.0 { (sum / weight).max(1.0) as f32 } else { 255.0 };
    let mut out = Vec::with_capacity(n * 4);
    for (i, texel) in base.data.chunks_exact(4).take(n).enumerate() {
        let a = amount(i);
        let g = grey(texel) / mean;
        for c in 0..3 {
            let metal = (g * color[c] as f32).min(255.0);
            out.push((texel[c] as f32 + (metal - texel[c] as f32) * a).round() as u8);
        }
        out.push(texel[3]);
    }
    (w, h, out, true)
}

/// See [`Bake::HunterMetal`]: its values, f32s as bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HunterMetalParams {
    /// Whether the multipurpose map's blue (the worms' clear coat mask) is
    /// flesh too: the torso's.
    pub worms: bool,
    /// The flesh's roughness where the reflection mask (the multipurpose
    /// map's red, after `curve`) is 0 and where it is 1: what
    /// [`Bake::MetallicRoughness`] gives it without this bake.
    pub flesh: [u32; 2],
    /// The reflection mask's reshaping, as [`Bake::MetallicRoughness`]'s.
    pub curve: Option<[u32; 2]>,
    /// The armour's roughness, the grey (sRGB, 0 to 255) its colour's mean
    /// is lifted to, and the share of its roughness where the reflection
    /// mask is full (its worn edges a little sharper).
    pub armour: [u32; 3],
    /// The armour's colour (sRGB) in place of its base map's hue, as
    /// [`Bake::MirrorColor`] makes a gold Elite's plates.
    pub tint: Option<[u8; 3]>,
    /// An object's change colour, as [`Bake::ChangeColor`] tints the base
    /// map by the multipurpose map's blue (after the lift).
    pub change: Option<[u8; 3]>,
}

/// A Hunter's base map's orange saturation (`(r - b) / max(r, g, b)`,
/// display-encoded) from which a texel turns from armour to the worms'
/// flesh, and to which it is all flesh (see [`hunter_armour_amount`]).
pub const HUNTER_FLESH_FROM: f32 = 0.25;
pub const HUNTER_FLESH_TO: f32 = 0.5;
/// The brightness (a texel's largest channel, display-encoded, 0 to 1) under
/// which a texel's hue is noise and it counts as armour, fading in to it.
pub const HUNTER_DARK_FROM: f32 = 4.0 / 255.0;
pub const HUNTER_DARK_TO: f32 = 16.0 / 255.0;

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How much of a Hunter's base map texel (sRGB) is armour, 0 to 1: no mask
/// channel separates the armour from the worms' flesh, but the flesh is a
/// saturated orange or brown and the armour blue, blue-grey or a warm grey
/// of little saturation (the shield's base map averages 59,52,48, so red
/// over blue alone is no test). Near-black texels are armour.
pub fn hunter_armour_amount(rgb: [u8; 3]) -> f32 {
    let [r, g, b] = rgb.map(|c| c as f32 / 255.0);
    let max = r.max(g).max(b);
    let saturation = if max > 0.0 { (r - b) / max } else { 0.0 };
    let saturation = saturation * smoothstep(HUNTER_DARK_FROM, HUNTER_DARK_TO, max);
    1.0 - smoothstep(HUNTER_FLESH_FROM, HUNTER_FLESH_TO, saturation)
}

/// See [`Bake::HunterMetal`].
fn hunter_metal(base: &bitmap::Decoded, mask: Option<&bitmap::Decoded>, color: bool, params: HunterMetalParams) -> (u32, u32, Vec<u8>, bool) {
    let (w, h) = match mask {
        Some(m) if m.width * m.height > base.width * base.height => (m.width, m.height),
        _ => (base.width, base.height),
    };
    let n = (w * h) as usize;
    let nearest = |image: &bitmap::Decoded, i: usize| -> [u8; 4] {
        let (x, y) = (i as u32 % w, i as u32 / w);
        let (ix, iy) = (x * image.width / w, y * image.height / h);
        let o = ((iy * image.width + ix) * 4) as usize;
        [image.data[o], image.data[o + 1], image.data[o + 2], image.data[o + 3]]
    };
    let texel = |i: usize| nearest(base, i);
    // (no multipurpose map: no reflection mask, no worms' mask)
    let mask_texel = |i: usize| mask.map_or([0; 4], |m| nearest(m, i));
    let armour = |i: usize| {
        let t = texel(i);
        let a = hunter_armour_amount([t[0], t[1], t[2]]);
        if params.worms { a * (1.0 - mask_texel(i)[2] as f32 / 255.0) } else { a }
    };
    let [roughness, lift, polish] = params.armour.map(f32::from_bits);
    let mut out = Vec::with_capacity(n * 4);
    if color {
        let grey = |t: [u8; 4]| (t[0] as f32 + t[1] as f32 + t[2] as f32) / 3.0;
        // (the armour's mean grey, weighed by its amount)
        let (mut sum, mut weight) = (0.0f64, 0.0f64);
        for i in 0..n {
            let a = armour(i) as f64;
            sum += a * grey(texel(i)) as f64;
            weight += a;
        }
        let mean = if weight > 0.0 { (sum / weight).max(1.0) as f32 } else { 255.0 };
        let scale = lift / mean;
        for i in 0..n {
            let t = texel(i);
            let a = armour(i);
            let change = mask_texel(i)[2] as f32 / 255.0;
            for c in 0..3 {
                let metal = match params.tint {
                    Some(tint) => grey(t) * scale * tint[c] as f32 / 255.0,
                    None => t[c] as f32 * scale,
                }
                .min(255.0);
                let mut value = t[c] as f32 + (metal - t[c] as f32) * a;
                if let Some(color) = params.change {
                    value *= 1.0 + (color[c] as f32 / 255.0 - 1.0) * change;
                }
                out.push(value.round().clamp(0.0, 255.0) as u8);
            }
            out.push(t[3]);
        }
    } else {
        let [unmasked, masked] = params.flesh.map(f32::from_bits);
        let curve = params.curve.map(|c| c.map(f32::from_bits));
        for i in 0..n {
            let red = mask_texel(i)[0] as f32 / 255.0;
            let m = curve.map_or(red, |[power, gain]| (red.powf(power) * gain).min(1.0));
            let flesh = unmasked + (masked - unmasked) * m;
            let plate = roughness + (roughness * polish - roughness) * red;
            let a = armour(i);
            let r = flesh + (plate - flesh) * a;
            // red: the flesh's coat mask, as Bake::MetallicRoughness's; none on the armour
            out.extend([(m * (1.0 - a) * 255.0).round() as u8, (r.clamp(0.0, 1.0) * 255.0).round() as u8, (a * 255.0).round() as u8, 255]);
        }
    }
    (w, h, out, color)
}

/// At the mask's resolution: the base map's nearest texel (sRGB) times the
/// light `light(mask texel)` gives it, or the light alone without a base map.
fn modulate_base(
    mask: &bitmap::Decoded,
    base: Option<&bitmap::Decoded>,
    light: impl Fn(&[u8]) -> [f32; 3],
) -> (u32, u32, Vec<u8>, bool) {
    let (w, h) = (mask.width, mask.height);
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            let l = light(&mask.data[o..o + 4]);
            let rgb = match base {
                Some(b) => {
                    let (bx, by) = (x * b.width / w, y * b.height / h);
                    let bo = ((by * b.width + bx) * 4) as usize;
                    [b.data[bo], b.data[bo + 1], b.data[bo + 2]]
                }
                None => [255, 255, 255],
            };
            for c in 0..3 {
                out.push((rgb[c] as f32 * l[c].clamp(0.0, 1.0)).round() as u8);
            }
            out.push(255);
        }
    }
    (w, h, out, true)
}

/// The base map (at its own size; white without one) times `lerp(1, color,
/// mask.b)`, its alpha kept: the multipurpose map's blue channel is its
/// colour change mask in the Xbox order (its alpha, in the PC's, is opaque
/// in the Xbox maps' DXT1, which tinted whole surfaces).
fn change_color(mask: &bitmap::Decoded, base: Option<&bitmap::Decoded>, color: [u8; 3]) -> (u32, u32, Vec<u8>, bool) {
    let (w, h) = base.map_or((mask.width, mask.height), |b| (b.width, b.height));
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (mx, my) = (x * mask.width / w, y * mask.height / h);
            let amount = mask.data[((my * mask.width + mx) * 4 + 2) as usize] as f32 / 255.0;
            let texel = match base {
                Some(b) => {
                    let o = ((y * w + x) * 4) as usize;
                    [b.data[o], b.data[o + 1], b.data[o + 2], b.data[o + 3]]
                }
                None => [255; 4],
            };
            for c in 0..3 {
                let tint = 1.0 + (color[c] as f32 / 255.0 - 1.0) * amount;
                out.push((texel[c] as f32 * tint).round() as u8);
            }
            out.push(texel[3]);
        }
    }
    (w, h, out, true)
}

/// See [`Bake::InverseAlphaGrey`]: sRGB, as the game's combiner adds it in
/// display space.
fn inverse_alpha_grey(map: &bitmap::Decoded) -> (u32, u32, Vec<u8>, bool) {
    let data = map.data.chunks_exact(4).take((map.width * map.height) as usize).flat_map(|texel| [255 - texel[3], 255 - texel[3], 255 - texel[3], 255]).collect();
    (map.width, map.height, data, true)
}

/// See [`Bake::CutOut`].
fn cut_out(base: &bitmap::Decoded, bump: &bitmap::Decoded, scale: [f32; 2]) -> (u32, u32, Vec<u8>, bool) {
    let finer = |base: u32, bump: u32, scale: f32| (base as f32).max(bump as f32 * scale.abs()).clamp(1.0, 2048.0) as u32;
    let (w, h) = (finer(base.width, bump.width, scale[0]), finer(base.height, bump.height, scale[1]));
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = ((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
            let (bx, by) = ((u * base.width as f32) as u32 % base.width, (v * base.height as f32) as u32 % base.height);
            let texel = &base.data[((by * base.width + bx) * 4) as usize..][..3];
            let at = |t: f32, size: u32| ((t.rem_euclid(1.0) * size as f32) as u32).min(size - 1);
            let (mx, my) = (at(u * scale[0], bump.width), at(v * scale[1], bump.height));
            out.extend_from_slice(texel);
            out.push(bump.data[((my * bump.width + mx) * 4 + 3) as usize]);
        }
    }
    (w, h, out, true)
}

/// `image` at (u, v) (repeating), each channel by Catmull-Rom's cubic
/// through the four nearest texels each way (0 to 255).
fn bicubic(image: &bitmap::Decoded, u: f32, v: f32) -> [f32; 4] {
    let (w, h) = (image.width as i64, image.height as i64);
    let (x, y) = (u * w as f32 - 0.5, v * h as f32 - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (tx, ty) = (x - x0, y - y0);
    let weights = |t: f32| {
        let (t2, t3) = (t * t, t * t * t);
        [(-t3 + 2.0 * t2 - t) * 0.5, (3.0 * t3 - 5.0 * t2 + 2.0) * 0.5, (-3.0 * t3 + 4.0 * t2 + t) * 0.5, (t3 - t2) * 0.5]
    };
    let (wx, wy) = (weights(tx), weights(ty));
    let mut out = [0.0; 4];
    for (j, wy) in wy.iter().enumerate() {
        let row = (y0 as i64 - 1 + j as i64).rem_euclid(h);
        for (i, wx) in wx.iter().enumerate() {
            let column = (x0 as i64 - 1 + i as i64).rem_euclid(w);
            let o = ((row * w + column) * 4) as usize;
            for c in 0..4 {
                out[c] += image.data[o + c] as f32 * wx * wy;
            }
        }
    }
    out
}

/// RGBA8 texels followed by their mips, each the last's 2x2 average, to
/// 1x1 (an odd size's last row or column dropped): the data and its count
/// of levels.
fn with_mips(width: u32, height: u32, mut data: Vec<u8>) -> (Vec<u8>, u32) {
    let (mut w, mut h) = (width as usize, height as usize);
    let mut start = 0;
    let mut levels = 1;
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = Vec::with_capacity(nw * nh * 4);
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let mut sum = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let (sx, sy) = ((x * 2 + dx).min(w - 1), (y * 2 + dy).min(h - 1));
                        sum += data[start + (sy * w + sx) * 4 + c] as u32;
                    }
                    next.push(((sum + 2) / 4) as u8);
                }
            }
        }
        start = data.len();
        data.extend(next);
        (w, h) = (nw, nh);
        levels += 1;
    }
    (data, levels)
}

/// An image file's texels as tangent-space normals (unit, the alpha left
/// out), 8 or 16 bits a channel.
fn decode_normals(bytes: &[u8], extension: &str) -> Result<(usize, usize, Vec<Vec3>), String> {
    let image = Image::from_buffer(
        bytes,
        ImageType::Extension(extension),
        CompressedImageFormats::NONE,
        false,
        ImageSampler::Default,
        RenderAssetUsages::RENDER_WORLD,
    )
    .map_err(|e| e.to_string())?;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let data = image.data.as_deref().unwrap_or_default();
    let normal = |x: f32, y: f32, z: f32| (Vec3::new(x, y, z) * 2.0 - 1.0).normalize_or(Vec3::Z);
    let normals: Vec<Vec3> = match image.texture_descriptor.format {
        TextureFormat::Rgba8Unorm => {
            data.chunks_exact(4).map(|t| normal(t[0] as f32 / 255.0, t[1] as f32 / 255.0, t[2] as f32 / 255.0)).collect()
        }
        TextureFormat::Rgba16Unorm => data
            .chunks_exact(8)
            .map(|t| {
                let c = |i: usize| u16::from_le_bytes([t[i * 2], t[i * 2 + 1]]) as f32 / 65535.0;
                normal(c(0), c(1), c(2))
            })
            .collect(),
        other => return Err(format!("not a colour image of 8 or 16 bits a channel ({other:?})")),
    };
    if width == 0 || height == 0 || normals.len() != width * height {
        return Err(format!("{} texels for {width}x{height}", normals.len()));
    }
    Ok((width, height, normals))
}

/// The normals' mean angle from the surface's own, degrees.
fn mean_tilt(normals: &[Vec3]) -> f32 {
    (normals.iter().map(|n| n.z.clamp(-1.0, 1.0).acos() as f64).sum::<f64>() / normals.len().max(1) as f64).to_degrees() as f32
}

/// How many rows in from an image's top and bottom edges
/// [`repair_edge_rows`] looks for a generator's artefacts.
const EDGE_ARTEFACT_ROWS: usize = 8;

/// The rows at a normal map's top and bottom edges that a generator left as
/// steep lines (it does not know the texture wraps: rows whose mean tilt is
/// over three times the median row's, and 10 degrees over it, unbroken from
/// the edge) and one more each side, filled between the good rows on either
/// side of the wrap. The size stays. How many were filled.
fn repair_edge_rows(width: usize, height: usize, normals: &mut [Vec3]) -> usize {
    let tilts: Vec<f32> = normals.chunks_exact(width).map(mean_tilt).collect();
    let mut sorted = tilts.clone();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[height / 2];
    let bad = |row: &usize| tilts[*row] > (median * 3.0).max(median + 10.0);
    let most = EDGE_ARTEFACT_ROWS.min(height / 4);
    let margin = |found: usize| if found > 0 { found + 1 } else { 0 };
    let top = margin((0..most).take_while(bad).count());
    let bottom = margin((height - most..height).rev().take_while(bad).count());
    let count = top + bottom;
    for column in 0..width {
        let above = normals[(height - 1 - bottom) * width + column];
        let below = normals[top * width + column];
        for k in 0..count {
            let row = (height - bottom + k) % height;
            normals[row * width + column] = above.lerp(below, (k + 1) as f32 / (count + 1) as f32).normalize_or(Vec3::Z);
        }
    }
    count
}

/// A normal map made ready for the environment shader, which reads green as
/// the slope down the texture (the game's bump maps' convention): its edge
/// artefacts repaired ([`repair_edge_rows`]), green turned over with
/// `flip_green`, and the slopes times `strength` about their mean, which
/// goes: a relief that repeats has none, and a generator's lean, made
/// `strength` times steeper, would turn the whole surface. The rows
/// repaired and the normals.
fn shaped_normal_map(width: usize, height: usize, mut normals: Vec<Vec3>, strength: f32, flip_green: bool) -> (usize, Vec<Vec3>) {
    let repaired = repair_edge_rows(width, height, &mut normals);
    let slope = |n: &Vec3| {
        let s = n.truncate() / n.z.max(0.05);
        if flip_green { Vec2::new(s.x, -s.y) } else { s }
    };
    let mean = (normals.iter().map(|n| slope(n).as_dvec2()).sum::<bevy::math::DVec2>() / normals.len().max(1) as f64).as_vec2();
    let shaped = normals.iter().map(|n| ((slope(n) - mean) * strength).extend(1.0).normalize()).collect();
    (repaired, shaped)
}

/// Normals as RGBA8 texels (alpha 1) followed by their mips to 1x1, as
/// [`with_mips`]'s, but each level's normals made unit again (averaged
/// bytes are short, and read as a smaller tilt or a rougher surface); the
/// average itself is carried down unnormalised. The data and its count of
/// levels.
fn normal_mips(width: usize, height: usize, mut normals: Vec<Vec3>) -> (Vec<u8>, u32) {
    let (mut w, mut h) = (width, height);
    let mut data = Vec::with_capacity(width * height * 6);
    let mut levels = 1;
    loop {
        for n in &normals {
            let [x, y, z] = n.normalize_or(Vec3::Z).to_array().map(|c| ((c * 0.5 + 0.5) * 255.0).round() as u8);
            data.extend([x, y, z, 255]);
        }
        if w == 1 && h == 1 {
            return (data, levels);
        }
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut next = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            for x in 0..nw {
                let at = |dx: usize, dy: usize| normals[(y * 2 + dy).min(h - 1) * w + (x * 2 + dx).min(w - 1)];
                next.push((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1)) * 0.25);
            }
        }
        normals = next;
        (w, h) = (nw, nh);
        levels += 1;
    }
}

/// How far a weapon's base map is blurred to decide paint from bare metal
/// (a Gaussian's sigma, texels): its compression's 4x4 blocks, near the
/// threshold, flipped one by one into squares of metal and paint (the AR's
/// top cover).
const GUNMETAL_DECISION_BLUR: f32 = 2.0;

/// `image`'s red channel blurred by a Gaussian of `sigma` texels (repeating).
fn blur_red(image: &mut bitmap::Decoded, sigma: f32) {
    if sigma <= 0.0 {
        return;
    }
    let radius = (sigma * 3.0).ceil() as i64;
    let kernel: Vec<f32> = (-radius..=radius).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let total: f32 = kernel.iter().sum();
    let (w, h) = (image.width as i64, image.height as i64);
    let red: Vec<f32> = (0..w * h).map(|i| image.data[(i * 4) as usize] as f32).collect();
    let mut rows = vec![0.0; red.len()];
    for y in 0..h {
        for x in 0..w {
            let sum: f32 = kernel.iter().enumerate().map(|(k, weight)| red[(y * w + (x + k as i64 - radius).rem_euclid(w)) as usize] * weight).sum();
            rows[(y * w + x) as usize] = sum / total;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let sum: f32 = kernel.iter().enumerate().map(|(k, weight)| rows[((y + k as i64 - radius).rem_euclid(h) * w + x) as usize] * weight).sum();
            image.data[((y * w + x) * 4) as usize] = (sum / total).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// A bicubic sample's four taps along one axis of an image of `size`:
/// the first texel and the four weights, for a coordinate in 0..1.
fn bicubic_taps(size: u32, t: f32) -> (i64, [f32; 4]) {
    let x = t * size as f32 - 0.5;
    let x0 = x.floor();
    let t = x - x0;
    let (t2, t3) = (t * t, t * t * t);
    (x0 as i64 - 1, [(-t3 + 2.0 * t2 - t) * 0.5, (3.0 * t3 - 5.0 * t2 + 2.0) * 0.5, (-3.0 * t3 + 4.0 * t2 + t) * 0.5, (t3 - t2) * 0.5])
}

/// The texel offsets (into RGBA8 data) and weights of a bicubic sample of a
/// `w` by `h` image, repeating, from taps along each axis.
fn bicubic_footprint(w: i64, h: i64, (x0, wx): &(i64, [f32; 4]), (y0, wy): &(i64, [f32; 4])) -> [(usize, f32); 16] {
    let mut out = [(0usize, 0.0f32); 16];
    for j in 0..4 {
        let row = (y0 + j as i64).rem_euclid(h);
        for i in 0..4 {
            let column = (x0 + i as i64).rem_euclid(w);
            out[j * 4 + i] = (((row * w + column) * 4) as usize, wx[i] * wy[j]);
        }
    }
    out
}

/// The sRGB transfer curve as tables: a byte to linear, and linear in
/// 1/8191 steps to a byte (the bake once took a `powf` nine times a texel
/// over a million texels).
fn srgb_tables() -> (&'static [f32; 256], &'static [u8; 8192]) {
    static TABLES: std::sync::OnceLock<([f32; 256], [u8; 8192])> = std::sync::OnceLock::new();
    let (linear, encoded) = TABLES.get_or_init(|| {
        let linear = std::array::from_fn(|i| {
            let c = i as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        let encoded = std::array::from_fn(|i| {
            let c = i as f32 / 8191.0;
            let c = if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
            (c * 255.0).round() as u8
        });
        (linear, encoded)
    });
    (linear, encoded)
}

/// See [`Bake::Gunmetal`].
fn gunmetal(base: &bitmap::Decoded, mask: &bitmap::Decoded, color: bool, finish: GunmetalFinish) -> (u32, u32, Vec<u8>, bool) {
    let (linear_of, encoded_of) = srgb_tables();
    let to_linear = |c: u8| linear_of[c as usize];
    let to_srgb = |c: f32| encoded_of[(c.clamp(0.0, 1.0) * 8191.0).round() as usize];
    let smoothstep = |from: f32, to: f32, x: f32| {
        let t = ((x - from) / (to - from).max(1e-6)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    // upsampled smoothly to about 1024 (up to 8 times): in first person a
    // texel of the AR's 512 spans several pixels, and a dropped AR's map is
    // 128 wide; the wear's steps between paint and metal showed
    let scale = (1024 / base.width.max(base.height).max(1)).clamp(1, 8).next_power_of_two().min(8);
    // the decision's base map: blurred, its colour kept in the red, green
    // and blue as the copies' red channels
    let blurred = [0, 1, 2].map(|c| {
        let mut channel = bitmap::Decoded { data: base.data.chunks_exact(4).flat_map(|t| [t[c], 0, 0, 0]).collect(), ..base.clone() };
        blur_red(&mut channel, GUNMETAL_DECISION_BLUR);
        channel
    });
    let (w, h) = (base.width * scale, base.height * scale);
    let (bw, bh) = (base.width as i64, base.height as i64);
    let (mw, mh) = (mask.width as i64, mask.height as i64);
    // (the taps along each axis once per column and row, not per texel)
    let base_columns: Vec<_> = (0..w).map(|x| bicubic_taps(base.width, (x as f32 + 0.5) / w as f32)).collect();
    let base_rows: Vec<_> = (0..h).map(|y| bicubic_taps(base.height, (y as f32 + 0.5) / h as f32)).collect();
    let mask_columns: Vec<_> = (0..w).map(|x| bicubic_taps(mask.width, (x as f32 + 0.5) / w as f32)).collect();
    let mask_rows: Vec<_> = (0..h).map(|y| bicubic_taps(mask.height, (y as f32 + 0.5) / h as f32)).collect();
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let base_taps = bicubic_footprint(bw, bh, &base_columns[x], &base_rows[y]);
            let mask_taps = bicubic_footprint(mw, mh, &mask_columns[x], &mask_rows[y]);
            let mut texel = [0.0f32; 4];
            let mut smooth_raw = [0.0f32; 3];
            for (offset, weight) in base_taps {
                for c in 0..4 {
                    texel[c] += base.data[offset + c] as f32 * weight;
                }
                for c in 0..3 {
                    smooth_raw[c] += blurred[c].data[offset] as f32 * weight;
                }
            }
            let mut mask_red = 0.0f32;
            for (offset, weight) in mask_taps {
                mask_red += mask.data[offset] as f32 * weight;
            }
            let worn = (mask_red / 255.0 * finish.worn_gain).clamp(0.0, 1.0);
            let texel = texel.map(|c| c.round().clamp(0.0, 255.0) as u8);
            let linear = [0, 1, 2].map(|c| to_linear(texel[c]));
            let luminance = 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
            // (decided on the blurred map; light greys only: a colour is
            // paint however light, and a near-black's hue is noise)
            let smooth = smooth_raw.map(|c| to_linear(c.round().clamp(0.0, 255.0) as u8));
            let smooth_luminance = 0.2126 * smooth[0] + 0.7152 * smooth[1] + 0.0722 * smooth[2];
            let (max, min) = (smooth.iter().copied().fold(0.0, f32::max), smooth.iter().copied().fold(1.0, f32::min));
            let saturation = (max - min) / (max + 0.05);
            let bare = smoothstep(finish.metal_from, finish.metal_to, smooth_luminance) * (1.0 - smoothstep(0.15, 0.35, saturation));
            let metal = bare.max(worn);
            if color {
                // paint: the base map's colour, lifted to the paint's floor;
                // bare metal: its reflectance, from the base map's colour;
                // worn through paint: grey steel
                let lift = (finish.paint_floor - luminance).max(0.0);
                let worn_through = worn * (1.0 - bare);
                let steel_grey = (luminance * finish.metal_scale).min(finish.metal_cap).max(finish.worn_metal);
                for c in 0..3 {
                    let paint = linear[c] + lift;
                    let tinted = (linear[c] * finish.metal_scale).min(finish.metal_cap);
                    let steel = tinted + (steel_grey - tinted) * worn_through;
                    out.push(to_srgb(paint + (steel - paint) * metal));
                }
                out.push(texel[3]);
            } else {
                let roughness = finish.roughness + (finish.worn_roughness - finish.roughness) * worn;
                out.extend([(worn * 255.0).round() as u8, (roughness * 255.0).round() as u8, (metal * 255.0).round() as u8, 255]);
            }
        }
    }
    (w, h, out, color)
}

/// (width, height, RGBA8 texels, sRGB-encoded)
fn bake_rgba(cache: &CacheFile, bake: Bake, permutation: u16) -> halo_map::Result<(u32, u32, Vec<u8>, bool)> {
    match bake {
        Bake::ModelSelfIllumination { base, multipurpose } => {
            let mask = rgba8(cache, multipurpose, permutation)?;
            let base = base.map(|b| rgba8(cache, b, permutation)).transpose()?;
            Ok(modulate_base(&mask, base.as_ref(), |texel| [texel[1] as f32 / 255.0; 3]))
        }
        Bake::AlphaTest { base } => {
            let base = rgba8(cache, base, permutation)?;
            let data = base.data.chunks_exact(4).flat_map(|texel| [255, 255, 255, if texel[3] > 0x7f { 255 } else { 0 }]).collect();
            Ok((base.width, base.height, data, false))
        }
        Bake::InverseAlphaGrey { map } => {
            let map = rgba8(cache, map, permutation)?;
            Ok(inverse_alpha_grey(&map))
        }
        Bake::CutOut { base, bump, scale } => {
            let base = rgba8(cache, base, permutation)?;
            let bump = rgba8(cache, bump, permutation)?;
            Ok(cut_out(&base, &bump, scale.map(f32::from_bits)))
        }
        Bake::ChangeColor { base, multipurpose, color } => {
            let mask = rgba8(cache, multipurpose, permutation)?;
            let base = base.map(|b| rgba8(cache, b, permutation)).transpose()?;
            Ok(change_color(&mask, base.as_ref(), color))
        }
        Bake::Gunmetal { base, mask, color, finish } => {
            let base = rgba8(cache, base, permutation)?;
            let mask = rgba8(cache, mask, permutation)?;
            Ok(gunmetal(&base, &mask, color, GunmetalFinish::from_bits(finish)))
        }
        Bake::MirrorColor { base, multipurpose, color } => {
            let mask = rgba8(cache, multipurpose, permutation)?;
            let base = rgba8(cache, base, permutation)?;
            Ok(mirror_color(&mask, &base, color))
        }
        Bake::HunterMetal { base, multipurpose, color, params } => {
            let base = rgba8(cache, base, permutation)?;
            let mask = multipurpose.map(|m| rgba8(cache, m, permutation)).transpose()?;
            Ok(hunter_metal(&base, mask.as_ref(), color, params))
        }
        Bake::MetallicRoughness { mask, channel, unmasked, roughness, metallic, cloth, curve, mirror } => {
            let mut mask = rgba8(cache, mask, permutation)?;
            if let Some([power, gain]) = curve.map(|c| c.map(f32::from_bits)) {
                for texel in mask.data.chunks_exact_mut(4) {
                    let m = texel[channel as usize] as f32 / 255.0;
                    texel[channel as usize] = ((m.powf(power) * gain).min(1.0) * 255.0).round() as u8;
                }
            }
            let cloth = cloth.map(|(channel, roughness)| (channel as usize, f32::from_bits(roughness)));
            let mirror = mirror.map(|(channel, roughness)| (channel as usize, f32::from_bits(roughness)));
            Ok(metallic_roughness(&mask, channel as usize, f32::from_bits(unmasked), f32::from_bits(roughness), f32::from_bits(metallic), cloth, mirror))
        }
        Bake::EnvironmentSelfIllumination { base, map, colors } => {
            let map = rgba8(cache, map, permutation)?;
            let base = base.map(|b| rgba8(cache, b, permutation)).transpose()?;
            let colors = colors.map(|c| c.map(f32::from_bits));
            Ok(modulate_base(&map, base.as_ref(), |texel| {
                let weights = [texel[0], texel[1], texel[2]].map(|c| c as f32 / 255.0);
                std::array::from_fn(|channel| (0..3).map(|i| weights[i] * colors[i][channel]).sum::<f32>())
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, texels: &[[u8; 4]]) -> bitmap::Decoded {
        bitmap::Decoded { width, height, levels: 1, format: bitmap::PixelFormat::Rgba8, data: texels.concat() }
    }

    fn params() -> HunterMetalParams {
        HunterMetalParams {
            worms: false,
            flesh: [0.6f32.to_bits(), 0.4f32.to_bits()],
            curve: None,
            armour: [0.3f32.to_bits(), 140.0f32.to_bits(), 0.5f32.to_bits()],
            tint: None,
            change: None,
        }
    }

    /// An overriding normal map's mips: unit at every level (a mean of
    /// bytes is not), to 1x1, alpha 1.
    #[test]
    fn bump_override_mips_are_unit() {
        let (a, b) = (Vec3::new(0.8, 0.0, 0.6), Vec3::new(-0.6, 0.0, 0.8));
        let (data, levels) = normal_mips(4, 2, vec![a, b, a, b, a, b, a, b]);
        assert_eq!((levels, data.len()), (3, (8 + 2 + 1) * 4));
        for (i, texel) in data.chunks_exact(4).enumerate() {
            let n = Vec3::new(texel[0] as f32, texel[1] as f32, texel[2] as f32) / 127.5 - 1.0;
            assert!((n.length() - 1.0).abs() < 0.01, "{i}: {n}");
            assert_eq!(texel[3], 255);
        }
        let n = |o: usize| Vec3::new(data[o * 4] as f32, data[o * 4 + 1] as f32, data[o * 4 + 2] as f32) / 127.5 - 1.0;
        assert!(n(8).abs_diff_eq((a + b).normalize(), 0.01) && n(10).abs_diff_eq((a + b).normalize(), 0.01));
    }

    /// The strength on the slopes about their mean, and green turned over.
    #[test]
    fn bump_override_strength_and_green() {
        let normals = |lean: f32| vec![Vec3::new(0.1, 0.2 + lean, 1.0).normalize(), Vec3::new(-0.1, -0.2 + lean, 1.0).normalize()];
        let same = |got: Vec3, want: Vec3| got.abs_diff_eq(want.normalize(), 1e-4);
        let (_, kept) = shaped_normal_map(2, 1, normals(0.0), 1.0, false);
        assert!(same(kept[0], Vec3::new(0.1, 0.2, 1.0)) && same(kept[1], Vec3::new(-0.1, -0.2, 1.0)));
        let (_, shaped) = shaped_normal_map(2, 1, normals(0.05), 3.0, true);
        assert!(same(shaped[0], Vec3::new(0.3, -0.6, 1.0)) && same(shaped[1], Vec3::new(-0.3, 0.6, 1.0)), "{shaped:?}");
    }

    /// The steep lines at the edges go, with a row more each side, the rest
    /// untouched; a map without them is left alone.
    #[test]
    fn bump_override_edge_rows() {
        let (gentle, steep) = (Vec3::new(0.05, 0.0, 1.0).normalize(), Vec3::new(0.0, 2.0, 1.0).normalize());
        let mut rows = vec![gentle; 32];
        assert_eq!(repair_edge_rows(1, 32, &mut rows), 0);
        assert!(rows.iter().all(|n| *n == gentle));
        for row in [0, 30, 31, 16] {
            rows[row] = steep;
        }
        // (row 16 is relief, not an edge)
        assert_eq!(repair_edge_rows(1, 32, &mut rows), 5);
        assert!(rows.iter().enumerate().all(|(row, n)| n.abs_diff_eq(if row == 16 { steep } else { gentle }, 1e-5)));
    }

    #[test]
    fn hunter_armour_is_told_from_flesh_by_colour() {
        // (the worms' orange is flesh; blue plates, the shield's warm grey
        // and black are armour)
        assert!(hunter_armour_amount([180, 90, 30]) < 0.01);
        assert!(hunter_armour_amount([30, 45, 80]) > 0.99);
        assert!(hunter_armour_amount([59, 52, 48]) > 0.99);
        assert!(hunter_armour_amount([0, 0, 0]) > 0.99);
        // (a near-black orange's hue is noise)
        assert!(hunter_armour_amount([3, 1, 0]) > 0.99);
        // (a dark brown is flesh)
        assert!(hunter_armour_amount([60, 35, 15]) < 0.01);
    }

    #[test]
    fn hunter_metal_lifts_the_armour_to_its_mean() {
        // two armour greys (mean 40) and an orange of flesh
        let base = image(3, 1, &[[20, 20, 20, 255], [60, 60, 60, 0], [180, 90, 30, 255]]);
        let (w, h, out, srgb) = hunter_metal(&base, None, true, params());
        assert_eq!((w, h, srgb), (3, 1, true));
        // (the armour's mean 140, its pattern kept; the alpha kept)
        assert_eq!(&out[0..4], &[70, 70, 70, 255]);
        assert_eq!(&out[4..8], &[210, 210, 210, 0]);
        // (the flesh untouched)
        assert_eq!(&out[8..12], &[180, 90, 30, 255]);
        // tinted: the grey times the tint
        let tinted = HunterMetalParams { tint: Some([255, 0, 128]), ..params() };
        let (_, _, out, _) = hunter_metal(&base, None, true, tinted);
        assert_eq!(&out[0..3], &[70, 0, 35]);
    }

    #[test]
    fn hunter_metal_roughness_is_metal_on_armour_alone() {
        let base = image(2, 1, &[[30, 45, 80, 255], [180, 90, 30, 255]]);
        // (red full on both: the armour's edge polished, the flesh's mask full)
        let mask = image(2, 1, &[[255, 0, 0, 255], [255, 0, 0, 255]]);
        let (_, _, out, srgb) = hunter_metal(&base, Some(&mask), false, params());
        assert!(!srgb);
        // armour: roughness 0.3 * 0.5, metal, no coat mask
        assert_eq!(&out[0..4], &[0, 38, 255, 255]);
        // flesh: the masked flesh roughness, no metal
        assert_eq!(&out[4..8], &[255, 102, 0, 255]);
        // the torso's worms' blue takes a plate out of the armour
        let worms = image(2, 1, &[[0, 0, 255, 255], [0, 0, 0, 255]]);
        let (_, _, out, _) = hunter_metal(&base, Some(&worms), false, HunterMetalParams { worms: true, ..params() });
        assert_eq!(&out[0..4], &[0, 153, 0, 255]);
    }
}
