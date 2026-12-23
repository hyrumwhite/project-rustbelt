//! Halo shaders that `StandardMaterial` cannot express, as material
//! extensions drawn by the rasterizer.
//!
//! Solari takes a pixel's material from the G-buffer the rasterizer writes,
//! and only `StandardMaterial` for the rays it traces. So a surface with a
//! Halo material is two entities: a raster-only one with the extended
//! material (what the camera sees, detail maps and all), and a ray-traced-only
//! one with the plain `StandardMaterial` (what bounces and shadows see).

use bevy::{
    asset::{embedded_asset, RenderAssetUsages},
    pbr::{ExtendedMaterial, MaterialExtension},
    prelude::*,
    render::render_resource::{AsBindGroup, Extent3d, ShaderType, TextureDimension, TextureFormat},
    shader::ShaderRef,
};

pub type HaloEnvironmentMaterial = ExtendedMaterial<StandardMaterial, HaloEnvironment>;

pub struct HaloMaterialsPlugin;

impl Plugin for HaloMaterialsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/halo_environment.wesl");
        embedded_asset!(app, "shaders/halo_transparent.wesl");
        embedded_asset!(app, "shaders/glass_sky_mask.wesl");
        embedded_asset!(app, "shaders/sky_water.wesl");
        app.add_plugins((
            MaterialPlugin::<HaloEnvironmentMaterial>::default(),
            MaterialPlugin::<HaloTransparentMaterial>::default(),
            MaterialPlugin::<GlassSkyMask>::default(),
            MaterialPlugin::<SkyWaterMaterial>::default(),
            crate::combiners::CombinersPlugin,
        ));
        let mut masks = app.world_mut().resource_mut::<Assets<GlassSkyMask>>();
        let far = masks.add(GlassSkyMask { distance: GLASS_SKY_MASK_DISTANCE, ..default() });
        // (the first-person panes' depth in the transmissive phase, after
        // the sky's layers, for the fog laid before the transparent pass: see
        // GlassSkyMask::transmissive)
        let near = masks.add(GlassSkyMask { distance: 0.0, sort_bias: Some(0.0), transmissive: true });
        let self_occlusion =
            masks.add(GlassSkyMask { distance: 0.0, sort_bias: Some(-SELF_OCCLUSION_LEAD), transmissive: false });
        app.insert_resource(GlassSkyMaskMaterial { far, near, self_occlusion });
        let grey = app.world_mut().resource_mut::<Assets<Image>>().add(neutral_detail_image());
        app.insert_resource(NeutralDetail(grey));
        let tables = app.world_mut().resource_mut::<Assets<Image>>().add(periodic_tables_image());
        let _ = PERIODIC_TABLES.set(tables);
        let volume = Image::new(
            bevy::render::render_resource::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            bevy::render::render_resource::TextureDimension::D3,
            vec![255; 4],
            bevy::render::render_resource::TextureFormat::Rgba8Unorm,
            bevy::asset::RenderAssetUsages::RENDER_WORLD,
        );
        let volume = app.world_mut().resource_mut::<Assets<Image>>().add(volume);
        let _ = NEUTRAL_VOLUME.set(volume);
        let mut cube = Image::new(
            bevy::render::render_resource::Extent3d { width: 1, height: 1, depth_or_array_layers: 6 },
            bevy::render::render_resource::TextureDimension::D2,
            vec![0; 4 * 6],
            bevy::render::render_resource::TextureFormat::Rgba8Unorm,
            bevy::asset::RenderAssetUsages::RENDER_WORLD,
        );
        cube.texture_view_descriptor = Some(bevy::render::render_resource::TextureViewDescriptor {
            dimension: Some(bevy::render::render_resource::TextureViewDimension::Cube),
            ..default()
        });
        let cube = app.world_mut().resource_mut::<Assets<Image>>().add(cube);
        let _ = NEUTRAL_CUBE.set(cube);
        let fog = bevy::render::storage::ShaderBuffer::new(vec![Vec4::ZERO; 5], RenderAssetUsages::default());
        let fog = app.world_mut().resource_mut::<Assets<bevy::render::storage::ShaderBuffer>>().add(fog);
        let _ = crate::fog::FOG_LAYERS.set(fog);
        let none = bevy::render::storage::ShaderBuffer::new(vec![Vec4::ZERO; 5], RenderAssetUsages::default());
        let none = app.world_mut().resource_mut::<Assets<bevy::render::storage::ShaderBuffer>>().add(none);
        let _ = crate::fog::NO_FOG_LAYERS.set(none);
    }
}

/// The sky mask materials every pane shares: the level's, far beyond it,
/// and the first-person weapon's, at its own depth.
#[derive(Resource, Clone)]
pub struct GlassSkyMaskMaterial {
    pub far: Handle<GlassSkyMask>,
    pub near: Handle<GlassSkyMask>,
    /// A self-occluding object's transparent parts' depth, drawn just before
    /// them (`LevelBuilder::self_occluding`).
    pub self_occlusion: Handle<GlassSkyMask>,
}

/// How much sooner (metres of the transparent pass's sort) a self-occluding
/// object's depth is drawn than its parts, which share its position: then
/// each part shows only where it is nearest, as the game draws Cortana (her
/// eyelids over her eyes), while what is behind her, drawn before, shows
/// through.
const SELF_OCCLUSION_LEAD: f32 = 0.01;

/// A flat normal map, for environment materials without a bump map.
pub fn flat_normal_image() -> Image {
    Image::new(
        Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        TextureDimension::D2,
        vec![128, 128, 255, 255],
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// The texture the game draws with when a detail map is missing (its
/// default detail bitmap): 50% grey, which the double biased functions leave
/// the base alone with.
#[derive(Resource, Clone)]
pub struct NeutralDetail(pub Handle<Image>);

fn neutral_detail_image() -> Image {
    Image::new(
        Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        TextureDimension::D2,
        // sRGB 128 samples as linear ~0.5^2.2, which the shader's gamma step
        // takes back to 0.5
        vec![128, 128, 128, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// The game's periodic functions' tables (`halo_map::object_functions::
/// periodic_function_tables`), a row of 1024 samples per function, for the
/// environment shaders' animations (`halo_environment.wesl`).
pub static PERIODIC_TABLES: std::sync::OnceLock<Handle<Image>> = std::sync::OnceLock::new();

fn periodic_tables_image() -> Image {
    let tables = halo_map::object_functions::periodic_function_tables();
    let mut image = Image::new(
        Extent3d { width: tables[0].len() as u32, height: tables.len() as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        tables.concat(),
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = bevy::image::ImageSampler::nearest();
    image
}

/// How many samples of the plasma's band (`halo_map::combiner::
/// environment_plasma_band`) the environment material carries.
pub const PLASMA_BAND_SAMPLES: usize = 64;

#[derive(ShaderType, Debug, Clone, Default, Reflect)]
pub struct HaloEnvironmentParams {
    /// Primary detail scale (xy), secondary detail scale (zw).
    pub detail_scales: Vec4,
    /// Micro detail scale (xy), bump map scale (zw).
    pub micro_scale: Vec4,
    /// x: detail mixed by base alpha (blended types), y: detail function,
    /// z: micro detail function, w: flags (see `halo_environment.wesl`).
    pub modes: UVec4,
    /// The self-illumination's animation: the primary, secondary and plasma
    /// "on" and "off" colours, their periodic functions (xyz), periods and
    /// phases (seconds).
    pub illumination_on: [Vec4; 3],
    pub illumination_off: [Vec4; 3],
    pub illumination_functions: UVec4,
    pub illumination_periods: Vec4,
    pub illumination_phases: Vec4,
    /// The texture animation: u and v's periodic functions (xy); their
    /// periods (xy) and scales (zw).
    pub texture_functions: UVec4,
    pub texture_animation: Vec4,
    /// The plasma's band, `PLASMA_BAND_SAMPLES` of it, 4 to a vector.
    pub plasma_band: [Vec4; PLASMA_BAND_SAMPLES / 4],
    /// The reflection pass's sheen (`ENVIRONMENT_SHEEN`, see
    /// `crate::level::sheen`): the view-perpendicular colour (rgb) and
    /// brightness (a), the view-parallel's, and x the emissive's units (a
    /// self-illumination of 1: `level::SELF_ILLUMINATION_RADIANCE` times the
    /// emissive scale, kept by `level::update_sheen_units`), y the gain, z 1
    /// for the term alone in linear light (`HALO_RT_SHEEN_LINEAR=1`), w the
    /// reflection's lightmap brightness scale (with `SHEEN_LIGHTMAP`).
    pub sheen_perpendicular: Vec4,
    pub sheen_parallel: Vec4,
    pub sheen: Vec4,
    /// The gloss (`ENVIRONMENT_GLOSS`, see `crate::level::gloss`): x the
    /// strength times the shader's weight (the mask's scale), y the
    /// perceptual roughness and z the metallic a full mask reaches, w how far
    /// the tint filters the base colour there.
    pub gloss: Vec4,
    /// The gloss's tint: the specular view-perpendicular colour in linear
    /// light, at a luminance of 1 (rgb); a the power the saturated mask is
    /// raised to (under 1 lifts a faint mask).
    pub gloss_tint: Vec4,
}

/// `shader_environment`'s diffuse layers (see `halo_environment.wesl`).
///
/// (The params are a `data` binding, not a `uniform`: the same uniform
/// buffer in the shader, but its bytes stay on the CPU until the bind group
/// is made, so a material changed in place, its self-illumination animated
/// every frame, writes over the buffer it has rather than making a buffer
/// and a bind group a frame; see `try_update_data` in the vendored
/// `bevy_render::material_bind_groups`.)
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
#[data(100, HaloEnvironmentParams)]
pub struct HaloEnvironment {
    pub params: HaloEnvironmentParams,
    #[texture(101)]
    #[sampler(102)]
    pub base_map: Handle<Image>,
    #[texture(103)]
    #[sampler(104)]
    pub primary_detail_map: Handle<Image>,
    #[texture(105)]
    #[sampler(106)]
    pub secondary_detail_map: Handle<Image>,
    #[texture(107)]
    #[sampler(108)]
    pub micro_detail_map: Handle<Image>,
    /// A tangent-space normal map (linear), or the flat default.
    #[texture(109)]
    #[sampler(110)]
    pub bump_map: Handle<Image>,
    /// The self-illumination map (linear), with
    /// `ENVIRONMENT_ANIMATED_ILLUMINATION`.
    #[texture(111)]
    #[sampler(112)]
    pub self_illumination_map: Handle<Image>,
    /// [`PERIODIC_TABLES`].
    #[texture(113)]
    pub periodic_tables: Handle<Image>,
    /// The shader's reflection cube map, with `ENVIRONMENT_SHEEN` (sRGB, as
    /// [`cube_map_image`] makes it); [`neutral_cube`] otherwise.
    #[texture(114, dimension = "cube")]
    #[sampler(115)]
    pub sheen_cube: Handle<Image>,
    /// The BSP's lightmap page under the surface (stored values, linear
    /// filtered, clamped), with `SHEEN_LIGHTMAP`, read at the mesh's second
    /// texture coordinates; a stand-in otherwise (never read).
    #[texture(116)]
    #[sampler(117)]
    pub lightmap: Handle<Image>,
}

/// `HaloEnvironmentParams::modes.w` bits.
pub const ENVIRONMENT_HAS_BUMP_MAP: u32 = 1 << 0;
/// The bump map's alpha cuts the surface out.
pub const ENVIRONMENT_ALPHA_TESTED: u32 = 1 << 1;
/// The self-illumination animates (`HaloEnvironmentParams::illumination_*`).
pub const ENVIRONMENT_ANIMATED_ILLUMINATION: u32 = 1 << 2;
/// The textures move (`HaloEnvironmentParams::texture_*`).
pub const ENVIRONMENT_TEXTURE_ANIMATION: u32 = 1 << 3;
/// A `shader_model`'s detail map instead of the environment's layers: the
/// primary detail map is its detail map, the secondary its multipurpose map
/// (the mask: `modes.x`), `modes.y` its function.
pub const MODEL_DETAIL: u32 = 1 << 4;
/// A pearl coat (Solarik's second thin film): the G-buffer's flag bit 30.
pub const PEARL_COAT: u32 = 1 << 5;
/// A plain coat (no thin film): the G-buffer's flag bit 31.
pub const PLAIN_COAT: u32 = 1 << 6;
/// A thin-film coat whose lobe takes Solarik's sharp rule (the Elites'
/// armour): the G-buffer's flag bits 30 and 31 both.
pub const SHARP_COAT: u32 = 1 << 7;
/// The game's reflection pass added to the camera's emissive (the sheen:
/// `crate::level::sheen`), from `sheen_cube` and the `sheen*` params.
pub const ENVIRONMENT_SHEEN: u32 = 1 << 8;
/// The sheen's cube map looked up about the bumped normal (the game's bumped
/// cube map and bumped radiosity types, with a bump map); the flat type's
/// about the surface's own.
pub const SHEEN_BUMPED: u32 = 1 << 9;
/// The sheen's view term from the camera's forward direction (the game's
/// constant `C0`: the bumped types, or a shader without a bump map); from the
/// pixel's own view direction otherwise (a flat type over a bump map).
pub const SHEEN_FORWARD: u32 = 1 << 10;
/// The bump map is the shader's specular mask (its colour multiplies the
/// sheen; it is no bump map).
pub const SHEEN_BUMP_MASK: u32 = 1 << 11;
/// The animated self-illumination's ratio (animated over baked) saturated as
/// the game's combiners saturate it and taken to linear light (see
/// `crate::level::glow_ratio_old`).
pub const ENVIRONMENT_GLOW_GAMMA: u32 = 1 << 12;
/// The sheen masked by the lightmap as the game's
/// `reflection_lightmap_mask` pass masks it, and laid over the frame the
/// game's lightmap made (`lightmap`, the mesh's `ATTRIBUTE_UV_1`; see
/// `crate::level::sheen_lightmap`).
pub const SHEEN_LIGHTMAP: u32 = 1 << 13;
/// The gloss: the camera's roughness, metallic and base colour moved by the
/// game's specular mask toward a satin, tinted metal (`gloss` and
/// `gloss_tint`; see `crate::level::gloss`).
pub const ENVIRONMENT_GLOSS: u32 = 1 << 14;
/// The gloss shown in place of the surface (`HALO_RT_GLOSS_VIEW=1`).
pub const GLOSS_VIEW: u32 = 1 << 15;

const SHADER: &str = "embedded://halo_rt/shaders/halo_environment.wesl";

impl MaterialExtension for HaloEnvironment {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn deferred_fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn specialize(
        _pipeline: &bevy::pbr::MaterialExtensionPipeline,
        descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor,
        _layout: &bevy::mesh::MeshVertexBufferLayoutRef,
        _key: bevy::pbr::MaterialExtensionKey<Self>,
    ) -> Result<(), bevy::render::render_resource::SpecializedMeshPipelineError> {
        push_mip_bias_defs(descriptor);
        Ok(())
    }
}

/// How the project's camera shaders bias their maps' mip level (see
/// [`mip_bias`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MipBias {
    /// The camera's own (`view.mip_bias`: an upscaler's, as Bevy's PBR maps
    /// take it).
    Camera,
    /// None (the old).
    Off,
    /// The camera's plus this many levels.
    Offset(f32),
}

/// The mip bias of the maps the project's camera shaders read for a surface
/// (`halo_environment.wesl`'s base, detail, bump and self-illumination
/// maps, `halo_transparent.wesl`'s 2D maps, `halo_decal.wesl`'s map; not
/// the lightmap, the cube maps, the plasma's noise volumes, nor
/// `sky_water.wesl`'s ripples, whose fade follows its own mip level from
/// the pixel's derivatives). DLSS below DLAA renders at a fraction of
/// the window and puts a negative `MipBias` on the camera (DLSS's suggested
/// bias, log2 of the render's width over the window's) so the textures are
/// read at the window's detail; Bevy's own PBR maps take it
/// (`view.mip_bias`), but these shaders sampled without it, a mip too
/// coarse at Performance (a30's cliffs, crisp at DLAA, smeared at
/// Performance at 2560x1440, December 2026). Now they take the camera's.
/// `HALO_RT_MIP_BIAS=0` the old (no bias); `HALO_RT_MIP_BIAS=<n>` adds n
/// levels to the camera's (-0.5 sharper, 0.5 softer; hundredths); an
/// unparsable value warns and is the camera's. Read once, as shader defs
/// (one pipeline for every material: [`push_mip_bias_defs`]).
pub fn mip_bias() -> MipBias {
    static BIAS: std::sync::LazyLock<MipBias> = std::sync::LazyLock::new(|| {
        let text = std::env::var("HALO_RT_MIP_BIAS").ok();
        let bias = parse_mip_bias(text.as_deref());
        if let Some(text) = text.filter(|t| bias == MipBias::Camera && !t.trim().is_empty()) {
            warn!("HALO_RT_MIP_BIAS={text}: expected 0 or a number of mip levels; the camera's bias");
        }
        if bias != MipBias::Camera {
            info!("mip bias in the camera's Halo shaders: {bias:?}");
        }
        bias
    });
    *BIAS
}

/// [`mip_bias`]'s variable: unset (or unparsable) the camera's, `0` none, a
/// number of levels (clamped to -4 to 4, to hundredths) added to it.
fn parse_mip_bias(text: Option<&str>) -> MipBias {
    match text.and_then(|t| t.trim().parse::<f32>().ok()).filter(|n| n.is_finite()) {
        None => MipBias::Camera,
        Some(n) if n == 0.0 => MipBias::Off,
        Some(n) => {
            let n = (n.clamp(-4.0, 4.0) * 100.0).round() / 100.0;
            if n == 0.0 { MipBias::Camera } else { MipBias::Offset(n) }
        }
    }
}

/// [`mip_bias`] as shader defs: `HALO_MIP_BIAS_OFF`, or
/// `HALO_MIP_BIAS_CENTI` (the offset in hundredths of a level); none for the
/// camera's own.
fn mip_bias_defs(bias: MipBias) -> Vec<bevy::shader::ShaderDefVal> {
    use bevy::shader::ShaderDefVal;
    match bias {
        MipBias::Camera => Vec::new(),
        MipBias::Off => vec![ShaderDefVal::Bool("HALO_MIP_BIAS_OFF".into(), true)],
        MipBias::Offset(n) => vec![ShaderDefVal::Int("HALO_MIP_BIAS_CENTI".into(), (n * 100.0).round() as i32)],
    }
}

/// Adds [`mip_bias`]'s shader defs to a pipeline's fragment shader (the
/// same for every material of a kind, so no pipeline of its own).
pub fn push_mip_bias_defs(descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor) {
    if let Some(fragment) = descriptor.fragment.as_mut() {
        fragment.shader_defs.extend(mip_bias_defs(mip_bias()));
    }
}

/// `HaloCombiner` in `halo_transparent.wesl`: a slot of the
/// [`crate::combiners::CombinerTable`].
#[derive(ShaderType, Debug, Clone, Reflect, PartialEq)]
pub struct HaloCombinerParams {
    pub rgb_inputs: [UVec4; 2],
    pub rgb_outputs: [UVec4; 2],
    pub alpha_inputs: [UVec4; 2],
    pub alpha_outputs: [UVec4; 2],
    pub constant0: [Vec4; 8],
    pub constant1: [Vec4; 8],
    /// Per map, its texture coordinate transform's two rows (u, then v):
    /// u' = row . (u, v, 0, 1), as `shader_texture_animation_evaluate`
    /// gives them.
    pub map_rows: [Vec4; 8],
    /// Stage count, combiner flags, final ABCD, final EFG.
    pub program: UVec4,
    /// The framebuffer blend function (`BlendFunction` as the tag's, or 11
    /// a backed hologram's add), maps present (a bit per stage),
    /// `TransparentInfo::flags`, the fade mode.
    pub modes: UVec4,
    /// x: the fade's scale (its source and the camouflage), y: 1 to show
    /// the surface in magenta (debugging)
    pub fade: Vec4,
    /// A backed hologram's (blend 11, `crate::level`'s BACKED_HOLOGRAMS):
    /// x the share of what is behind it taken away, y the gain on its
    /// picture, z and w the low and high of its pattern's weight (its
    /// picture's brightest channel, display space; the weight 1 everywhere
    /// when w is not over z); (0, 1, 0, 0) for every other.
    pub hologram: Vec4,
}

/// (By hand for the hologram's gain, 1: see [`HaloCombinerParams::hologram`].)
impl Default for HaloCombinerParams {
    fn default() -> Self {
        HaloCombinerParams {
            rgb_inputs: Default::default(),
            rgb_outputs: Default::default(),
            alpha_inputs: Default::default(),
            alpha_outputs: Default::default(),
            constant0: Default::default(),
            constant1: Default::default(),
            map_rows: Default::default(),
            program: UVec4::ZERO,
            modes: UVec4::ZERO,
            fade: Vec4::ZERO,
            hologram: Vec4::new(0.0, 1.0, 0.0, 0.0),
        }
    }
}

impl HaloCombinerParams {
    pub fn from_program(program: &halo_map::combiner::CombinerProgram) -> Self {
        let words = |w: &[u32; 8]| [UVec4::new(w[0], w[1], w[2], w[3]), UVec4::new(w[4], w[5], w[6], w[7])];
        HaloCombinerParams {
            rgb_inputs: words(&program.rgb_inputs),
            rgb_outputs: words(&program.rgb_outputs),
            alpha_inputs: words(&program.alpha_inputs),
            alpha_outputs: words(&program.alpha_outputs),
            constant0: program.constant0.map(Vec4::from),
            constant1: program.constant1.map(Vec4::from),
            map_rows: std::array::from_fn(|i| if i % 2 == 0 { Vec4::new(1.0, 0.0, 0.0, 0.0) } else { Vec4::new(0.0, 1.0, 0.0, 0.0) }),
            program: UVec4::new(program.stage_count as u32, program.flags, program.final_abcd, program.final_efg),
            modes: UVec4::ZERO,
            fade: Vec4::new(1.0, 0.0, 0.0, 0.0),
            hologram: Vec4::new(0.0, 1.0, 0.0, 0.0),
        }
    }
}

/// A transparent chicago or generic shader, evaluated as its Xbox combiner
/// program (see `halo_transparent.wesl`). Raster only: Solari does not trace
/// transparent surfaces.
/// A transparent material's data binding: its slot in the combiner table.
#[derive(ShaderType, Debug, Clone, Default, Reflect)]
pub struct HaloCombinerSlot {
    pub index: UVec4,
}

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
#[bind_group_data(HaloTransparentKey)]
#[data(0, HaloCombinerSlot)]
pub struct HaloTransparentMaterial {
    /// Its combiner's params as made (the animation's base): what the
    /// shader reads is the table's slot, written from these when the
    /// material is registered and by `animate_transparent` as it changes.
    /// (As the material's own uniform, then its data binding, the hundreds
    /// animated every frame cost the asset pipeline a frame each.)
    pub params: HaloCombinerParams,
    /// Its slot in the combiner table ([`crate::combiners::register_slots`]
    /// gives it; a copy of a material is given its own).
    pub slot: u32,
    /// The combiner table's buffer ([`crate::combiners::combiners`], shared).
    #[storage(16, read_only)]
    pub combiners: Handle<bevy::render::storage::ShaderBuffer>,
    #[texture(1)]
    #[sampler(2)]
    pub map0: Handle<Image>,
    #[texture(3)]
    #[sampler(4)]
    pub map1: Handle<Image>,
    #[texture(5)]
    #[sampler(6)]
    pub map2: Handle<Image>,
    #[texture(7)]
    #[sampler(8)]
    pub map3: Handle<Image>,
    /// plasma's two noise maps (3D; [`neutral_volume`] otherwise)
    #[texture(9, dimension = "3d")]
    #[sampler(10)]
    pub noise0: Handle<Image>,
    #[texture(11, dimension = "3d")]
    #[sampler(12)]
    pub noise1: Handle<Image>,
    /// The game's environment fog ([`crate::fog::fog_layers`], shared): the
    /// surface is fogged by its own depth, as the game's are.
    #[storage(13, read_only)]
    pub fog: Handle<bevy::render::storage::ShaderBuffer>,
    /// A cube map first stage (its type in `params.fade.z`: 1 reflection,
    /// 2 object centred, 3 viewer centred; [`neutral_cube`] otherwise)
    #[texture(14, dimension = "cube")]
    #[sampler(15)]
    pub cube0: Handle<Image>,
    pub alpha_mode: AlphaMode,
    /// Draws later (over) other transparent surfaces at the same distance.
    pub depth_bias: f32,
    /// The framebuffer blend function (the tag's), as its pipeline's blend.
    pub blend: u16,
    /// Culled from behind (not two-sided).
    pub one_sided: bool,
    /// A decal (the shader's flag): drawn with a depth bias toward the
    /// camera, as the game draws one (its z bias), over the surface it lies
    /// on (a30's wall lights, which fought with their walls).
    pub decal: bool,
    /// The level structure's own (a BSP's surface, not an object's): drawn
    /// with a depth bias toward the camera ([`STRUCTURE_DEPTH_BIAS`]), over
    /// the structure's face it may lie in (b40's green light strips, in the
    /// plane of their walls, fought with them). Objects' are left unbiased:
    /// a weapon's or an effect's glow would be pulled through what is just
    /// in front of it.
    pub structure: bool,
    /// A sky layer: drawn in the transmissive phase (see
    /// `crate::level::LevelBuilder::spawn_sky`).
    pub sky: bool,
    /// What changes it over time (its maps' animation, its stages' colours),
    /// for [`crate::level::animate_transparent`]; none when nothing does.
    #[reflect(ignore)]
    pub animation: Option<std::sync::Arc<halo_map::shader::TransparentInfo>>,
    /// The object whose functions and colours drive it (a copy of the
    /// material for that object); none for the level's and for shaders
    /// that take nothing from their object.
    pub object: Option<Entity>,
    /// A numeric counter's digit (an ammo counter's): its first map's frames.
    #[reflect(ignore)]
    pub numeric: Option<std::sync::Arc<NumericCounter>>,
    /// A meter (`shader_transparent_meter`): its combiner constants follow
    /// its object's functions.
    #[reflect(ignore)]
    pub meter: Option<std::sync::Arc<halo_map::shader::MeterInfo>>,
    /// Plasma (`shader_transparent_plasma`, a shield's): its noise moves and
    /// its colours follow its object's functions.
    #[reflect(ignore)]
    pub plasma: Option<std::sync::Arc<halo_map::shader::PlasmaInfo>>,
}

impl bevy::render::render_resource::AsBindGroupShaderType<HaloCombinerSlot> for HaloTransparentMaterial {
    fn as_bind_group_shader_type(&self, _images: &bevy::render::render_asset::RenderAssets<bevy::render::texture::GpuImage>) -> HaloCombinerSlot {
        HaloCombinerSlot { index: UVec4::new(self.slot, 0, 0, 0) }
    }
}

impl bevy::render::render_resource::AsBindGroupShaderType<HaloEnvironmentParams> for HaloEnvironment {
    fn as_bind_group_shader_type(&self, _images: &bevy::render::render_asset::RenderAssets<bevy::render::texture::GpuImage>) -> HaloEnvironmentParams {
        self.params.clone()
    }
}

static NEUTRAL_VOLUME: std::sync::OnceLock<Handle<Image>> = std::sync::OnceLock::new();
static NEUTRAL_CUBE: std::sync::OnceLock<Handle<Image>> = std::sync::OnceLock::new();

/// A 1-texel black cube map, for transparent materials without a cube map
/// first stage.
pub fn neutral_cube() -> Handle<Image> {
    NEUTRAL_CUBE.get().cloned().unwrap_or_default()
}

/// A 1x1x1 white 3D texture, for the plasma noise bindings of the
/// transparent surfaces that aren't plasma.
pub fn neutral_volume() -> Handle<Image> {
    NEUTRAL_VOLUME.get().cloned().unwrap_or_default()
}

/// A numeric shader's digit (`_shader_transparent_flag_numeric_bit`): the
/// first map's frame is one digit, in base its frame count, of its object's
/// function (D for eight frames, else A) times its counter limit.
#[derive(Debug)]
pub struct NumericCounter {
    pub frames: Vec<Handle<Image>>,
    /// which digit (the shader's permutation: 0 the units)
    pub digit: u16,
    pub limit: u8,
}

impl NumericCounter {
    /// The frame showing this digit for the object's function values.
    pub fn frame(&self, values: &[f32; 4]) -> Option<&Handle<Image>> {
        let count = self.frames.len() as i64;
        if count == 0 {
            return None;
        }
        let function = if count == 8 { 3 } else { 0 };
        let limit = self.limit as i64;
        let mut value = ((limit as f32 * values[function] + 0.5).floor() as i64).clamp(0, limit);
        for _ in 0..self.digit {
            value /= count;
        }
        self.frames.get((value % count) as usize)
    }
}

impl HaloTransparentMaterial {
    /// Its maps' transforms and stages' colours at `time` (seconds), with
    /// the object's function values and change colours.
    pub fn animate(
        &self,
        values: Option<&[f32; 4]>,
        colors: Option<&[[f32; 3]; 4]>,
        time: f32,
        periodic: &impl Fn(i16, f32) -> f32,
    ) -> Option<HaloCombinerParams> {
        if let Some(plasma) = &self.plasma {
            let mut params = self.params.clone();
            for (index, noise) in plasma.noise.iter().enumerate() {
                let period = if noise.period == 0.0 { 1.0 } else { noise.period };
                let t = time / period;
                params.map_rows[index] =
                    Vec4::new(noise.scale, t * noise.direction[0], t * noise.direction[1], t * noise.direction[2]);
            }
            let (parallel, delta) = plasma.colors(values, colors);
            params.constant0[0] = Vec4::from(parallel);
            params.constant1[0] = Vec4::from(delta);
            return Some(params);
        }
        if let Some(meter) = &self.meter {
            let mut params = self.params.clone();
            let (c0, c1) = meter.constants(values);
            for stage in 0..4 {
                params.constant0[stage] = Vec4::from(c0[stage]);
                params.constant1[stage] = Vec4::from(c1[stage]);
            }
            return Some(params);
        }
        let info = self.animation.as_ref()?;
        let mut params = self.params.clone();
        for (stage, map) in info.maps.iter().enumerate().take(4) {
            let Some(map) = map else { continue };
            let (u, v) = map.animation.evaluate(values, map.uv_scale, map.uv_offset, map.rotation, time, periodic);
            params.map_rows[stage * 2] = Vec4::from(u);
            params.map_rows[stage * 2 + 1] = Vec4::from(v);
        }
        for (stage, color) in info.stage_colors.iter().enumerate().take(8) {
            params.constant0[stage] = Vec4::from(color.evaluate(values, colors, time, periodic));
        }
        if info.fade_source > 0
            && let Some(values) = values
        {
            params.fade.x = values.get(info.fade_source as usize - 1).copied().unwrap_or(1.0).clamp(0.0, 1.0);
        }
        Some(params)
    }

    /// Faded by its object's camouflage, as the game fades it (but chicago's
    /// flagged not to).
    pub fn camouflage_fade(&self, params: &mut HaloCombinerParams, camouflage: f32) {
        let keep = self.animation.as_ref().is_some_and(|a| a.extra_flags & 1 != 0);
        if !keep {
            params.fade.x *= (1.0 - camouflage).clamp(0.0, 1.0);
        }
    }
}

/// A transparent surface's pipeline: its blend and culling.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct HaloTransparentKey {
    blend: u16,
    one_sided: bool,
    decal: bool,
    /// The structure's, biased ([`STRUCTURE_DEPTH_BIAS`]; never with
    /// `HALO_RT_NO_STRUCTURE_DEPTH_BIAS=1`).
    structure: bool,
}

impl From<&HaloTransparentMaterial> for HaloTransparentKey {
    fn from(material: &HaloTransparentMaterial) -> Self {
        HaloTransparentKey {
            blend: material.blend,
            one_sided: material.one_sided,
            decal: material.decal,
            structure: material.structure && structure_depth_bias(),
        }
    }
}

/// A decal's depth bias (Bevy's reversed depth: toward the camera): the
/// game's z bias of 8 is 8 depth units plus 2 times the polygon's slope,
/// the whole held to [`depth_bias_clamp`].
const DECAL_DEPTH_BIAS: bevy::render::render_resource::DepthBiasState =
    bevy::render::render_resource::DepthBiasState { constant: 8, slope_scale: 2.0, clamp: 0.0 };

/// The most the decals' and the structure's transparent surfaces' depth
/// bias moves a fragment toward the camera, in depth units (Bevy's reversed
/// depth, `near / distance`, the near plane 0.1 m: about 1 mm at 1 m, 2.5 cm
/// at 5 m, 10 cm at 10 m). The user's report of 7 December 2026: thin white
/// horizontal lines above, beside and across c10's walls and in a floor's
/// corner on c40 (c10_1796699527563.png, c10_1796699528484.png,
/// c10_1796699543754.png, c40_1796702327799.png) were the structure's hidden
/// light strips (`c10light dim white`, `dim blue`, `b40_light_25green`) half
/// a metre to a metre behind the walls, at the camera's height and so seen
/// edge-on, where the slope-scaled bias, unclamped, has no bound and drew
/// them through the wall. A coplanar surface (the b40 strip in its wall's
/// plane) needs far less than this.
/// The decals' clamp; the structure's is [`STRUCTURE_DEPTH_BIAS_CLAMP`].
/// `HALO_RT_STRUCTURE_DEPTH_BIAS_CLAMP=<depth units>` sets both, `0`
/// unclamped, as before.
const DEPTH_BIAS_CLAMP: f32 = 1e-4;

/// The structure's transparent surfaces' clamp: [`DEPTH_BIAS_CLAMP`]'s
/// tenth (about 1 mm at 3 m, 2.5 cm at 15 m, 25 cm at 50 m). The playtest
/// of 8 December 2026 (c10_1796785253347.png, camera -18.20,-33.00,2.52
/// in BSP 2): a thin pale horizontal line on c10 left of the cyan console
/// was `c10light dim blue`'s top strip (z 2.79, y -16.31), a hidden light
/// strip 0.6 world units (1.8 m) behind the wall the camera saw through the
/// window (`c10_glass floor dark`) at about 52 m, edge-on at the camera's
/// height, where [`DEPTH_BIAS_CLAMP`] still moves a fragment 2.7 m toward
/// the camera. The b40 strip in its wall's plane needs no more than a hair
/// of depth (Bevy's 32-bit float depth, a few ulps of `near / distance`).
/// `HALO_RT_STRUCTURE_DEPTH_BIAS_CLAMP=1e-4` as it was (the decals as
/// they are).
const STRUCTURE_DEPTH_BIAS_CLAMP: f32 = 1e-5;

/// The switch's clamp, if it is set to one; read once.
fn depth_bias_clamp_switch() -> Option<f32> {
    static CLAMP: std::sync::LazyLock<Option<f32>> = std::sync::LazyLock::new(|| {
        depth_bias_clamp_from(std::env::var("HALO_RT_STRUCTURE_DEPTH_BIAS_CLAMP").ok().as_deref())
    });
    *CLAMP
}

/// The decals' clamp: [`DEPTH_BIAS_CLAMP`], or the switch's value.
pub fn depth_bias_clamp() -> f32 {
    depth_bias_clamp_switch().unwrap_or(DEPTH_BIAS_CLAMP)
}

/// The structure's transparent surfaces' clamp:
/// [`STRUCTURE_DEPTH_BIAS_CLAMP`], or the switch's value.
pub fn structure_depth_bias_clamp() -> f32 {
    depth_bias_clamp_switch().unwrap_or(STRUCTURE_DEPTH_BIAS_CLAMP)
}

/// The clamp a switch's text asks for: a finite number not below 0 (0 no
/// clamp), else none (the defaults).
fn depth_bias_clamp_from(text: Option<&str>) -> Option<f32> {
    text.and_then(|text| text.trim().parse::<f32>().ok())
        .filter(|clamp| clamp.is_finite() && *clamp >= 0.0)
}

/// The decals' depth bias: [`DECAL_DEPTH_BIAS`] held to
/// [`depth_bias_clamp`].
pub fn decal_depth_bias() -> bevy::render::render_resource::DepthBiasState {
    bevy::render::render_resource::DepthBiasState { clamp: depth_bias_clamp(), ..DECAL_DEPTH_BIAS }
}

/// The level structure's transparent surfaces' depth bias, toward the
/// camera as a decal's (reversed depth, the same sign): a surface in the
/// plane of an opaque face of the structure (b40's `b40_light_25green`, an
/// additive strip, not a decal, on its `metal strips wide a` wall) tested
/// equal to the face's depth, which the face's own triangles reach a hair
/// apart, and flickered in and out of it. The decal's own: no more than a
/// decal's, which then draws over such a surface as before (blended
/// surfaces write no depth, so the two order by their sort, not this).
/// `HALO_RT_NO_STRUCTURE_DEPTH_BIAS=1`: none, as before.
const STRUCTURE_DEPTH_BIAS: bevy::render::render_resource::DepthBiasState = DECAL_DEPTH_BIAS;

/// Whether the structure's transparent surfaces are biased (see
/// [`STRUCTURE_DEPTH_BIAS`]); read once.
pub fn structure_depth_bias() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("HALO_RT_NO_STRUCTURE_DEPTH_BIAS").is_none());
    *ON
}

impl Material for HaloTransparentMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://halo_rt/shaders/halo_transparent.wesl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        self.alpha_mode
    }

    fn depth_bias(&self) -> f32 {
        self.depth_bias
    }

    fn reads_view_transmission_texture(&self) -> bool {
        self.sky
    }

    /// Two-sided ones (and skies, seen from inside) are drawn from both
    /// sides; each blend function is its own blend state, as the game's
    /// framebuffer blends (the shader writes what each one takes).
    fn specialize(
        _pipeline: &bevy::pbr::MaterialPipeline,
        descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor,
        _layout: &bevy::mesh::MeshVertexBufferLayoutRef,
        key: bevy::pbr::MaterialPipelineKey<Self>,
    ) -> Result<(), bevy::render::render_resource::SpecializedMeshPipelineError> {
        use bevy::render::render_resource::{BlendComponent, BlendFactor, BlendOperation, BlendState, Face};
        push_mip_bias_defs(descriptor);
        descriptor.primitive.cull_mode = if key.bind_group_data.one_sided { Some(Face::Back) } else { None };
        if key.bind_group_data.decal
            && let Some(depth_stencil) = descriptor.depth_stencil.as_mut()
        {
            depth_stencil.bias = decal_depth_bias();
        } else if key.bind_group_data.structure
            && let Some(depth_stencil) = descriptor.depth_stencil.as_mut()
        {
            depth_stencil.bias = STRUCTURE_DEPTH_BIAS;
            depth_stencil.bias.clamp = structure_depth_bias_clamp();
        }
        // (a meter's blend takes a constant colour, its tint, which the
        // shader applies: tint mode 1, src times the tint's alpha plus what's
        // there times its colour, taken as its mean in the alpha; tint mode 2,
        // src times the tint's colour plus what's there times src's alpha)
        let component = |src_factor, dst_factor, operation| BlendComponent { src_factor, dst_factor, operation };
        let keep_alpha = component(BlendFactor::Zero, BlendFactor::One, BlendOperation::Add);
        let color = match key.bind_group_data.blend {
            // alpha blend
            0 => component(BlendFactor::SrcAlpha, BlendFactor::OneMinusSrcAlpha, BlendOperation::Add),
            // multiply, double multiply (the shader doubles)
            1 | 2 => component(BlendFactor::Dst, BlendFactor::Zero, BlendOperation::Add),
            // add
            3 => component(BlendFactor::One, BlendFactor::One, BlendOperation::Add),
            // subtract: what's there less the colour
            4 => component(BlendFactor::One, BlendFactor::One, BlendOperation::ReverseSubtract),
            5 => component(BlendFactor::One, BlendFactor::One, BlendOperation::Min),
            6 => component(BlendFactor::One, BlendFactor::One, BlendOperation::Max),
            // meter, tint mode 2
            9 => component(BlendFactor::One, BlendFactor::SrcAlpha, BlendOperation::Add),
            // plasma: added by its alpha
            10 => component(BlendFactor::SrcAlpha, BlendFactor::One, BlendOperation::Add),
            // alpha multiply add: premultiplied; meter, tint mode 1; a backed
            // hologram's add (11: what is there less its share where its
            // pattern is, its picture added, crate::level's BACKED_HOLOGRAMS)
            _ => component(BlendFactor::One, BlendFactor::OneMinusSrcAlpha, BlendOperation::Add),
        };
        if let Some(fragment) = descriptor.fragment.as_mut() {
            for target in fragment.targets.iter_mut().flatten() {
                target.blend = Some(BlendState { color, alpha: keep_alpha });
            }
        }
        Ok(())
    }
}

/// A glass or water pane's sky mask (see `glass_sky_mask.wesl`): its depth,
/// far beyond the level but in front of the sky, and no colour. Solarik
/// composites the camera's panes over what is behind them before the
/// transparent pass; the sky's layers were drawn in it then, and without
/// the mask drew over every pane with only the sky behind it (the needler's
/// needles above the horizon). They are drawn before the composite now
/// (`crate::level::LevelBuilder::spawn_sky`), behind the panes; the mask,
/// drawn first in the transparent pass, gives a pane over the sky a depth
/// (in the opaque pass it kept the skybox from behind the panes too, and
/// they were composited over black). The first-person weapon's panes
/// (the needler's needles) write their own depth instead, as the game draws
/// the weapon over everything: so the fog, which reads it, leaves them clear,
/// and the level's transparent surfaces (the sea) don't draw over them.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct GlassSkyMask {
    /// The depth written (metres), or 0 for the pane's own.
    #[uniform(0)]
    pub distance: f32,
    /// Its sort bias, if not the sky masks' (before the sky's layers).
    pub sort_bias: Option<f32>,
    /// Drawn in the transmissive phase (after the opaque pass, before
    /// Solarik's lighting; its sort bias then 0, after the sky's layers) in
    /// place of first in the transparent pass: the first-person panes'
    /// mask, so that the environment fog, laid before the transparent pass
    /// (`crate::fog::draw_fog_before`), fogs a needle at its own depth and
    /// not by the far side behind it. The transparent pass sees the same
    /// depth either way, and Solarik reads the prepass's.
    pub transmissive: bool,
}

/// A sky's water (`shaders/sky_water.wesl`): its reflection cube map along
/// the view's reflection, bent by its ripples, opaque, as the game draws a
/// water shader on a sky model. Drawn among the sky's layers, in their order.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
pub struct SkyWaterMaterial {
    #[texture(0, dimension = "cube")]
    #[sampler(1)]
    pub reflection: Handle<Image>,
    #[uniform(2)]
    pub params: SkyWaterParams,
    /// Each ripple's bump map (a flat normal for none).
    #[texture(3)]
    #[sampler(4)]
    pub ripple0: Handle<Image>,
    #[texture(5)]
    #[sampler(6)]
    pub ripple1: Handle<Image>,
    #[texture(7)]
    #[sampler(8)]
    pub ripple2: Handle<Image>,
    #[texture(9)]
    #[sampler(10)]
    pub ripple3: Handle<Image>,
    pub depth_bias: f32,
}

/// A sky water's ripples, as rasterizer_xbox_water.c moves them.
#[derive(ShaderType, Reflect, Debug, Clone, Copy, Default)]
pub struct SkyWaterParams {
    /// The ripples' sum: its tiling, its drift (texture units a second, u
    /// and v), and 1 if it has any.
    pub ripple: Vec4,
    /// Each ripple: its repeats, its offset (u, v) and its weight.
    pub ripples: [Vec4; 4],
    /// Each ripple's drift (texture units a second, u and v).
    pub drifts: [Vec4; 4],
    /// The sum's mip fade: its levels (at most four), its fade factor and
    /// its level-of-detail bias.
    pub mipmaps: Vec4,
}

/// A water shader's ripples as rasterizer_water_build_bumpmap sums them:
/// each one's repeats, offset (u, v) and weight in the sum, and its drift
/// (texture units a second); and whether there are any.
pub fn water_ripple_terms(water: &halo_map::shader::Water) -> ([Vec4; 4], [Vec2; 4], bool) {
    let mut ripples = water.ripples;
    for ripple in ripples.iter_mut().skip(water.ripple_count) {
        *ripple = halo_map::shader::WaterRipple { repeats: 1, ..default() };
    }
    // (the game's: a pair with no contribution takes its second whole)
    if ripples[0].contribution == 0.0 && ripples[1].contribution == 0.0 {
        ripples[1].contribution = 1.0;
    }
    if ripples[2].contribution == 0.0 && ripples[3].contribution == 0.0 {
        ripples[3].contribution = 1.0;
    }
    let total: f32 = ripples.iter().map(|r| r.contribution).sum();
    let present = water.ripple_count > 0 && water.ripple_maps.is_some() && total > 0.0;
    (
        ripples.map(|r| Vec4::new(r.repeats.max(1) as f32, r.offset[0], r.offset[1], if total > 0.0 { r.contribution / total } else { 0.0 })),
        ripples.map(|r| Vec2::new(r.angle.cos() * r.velocity, r.angle.sin() * r.velocity)),
        present,
    )
}

/// The sum's own drift (texture units a second).
pub fn water_ripple_drift(water: &halo_map::shader::Water) -> Vec2 {
    Vec2::new(water.ripple_angle.cos() * water.ripple_velocity, water.ripple_angle.sin() * water.ripple_velocity)
}

/// The game's ripple bump map's size (WATER_BUMPMAP_RESOLUTION): its levels
/// of detail are measured as this texture's.
pub const WATER_BUMPMAP_SIZE: f32 = 128.0;

impl SkyWaterParams {
    pub fn new(water: &halo_map::shader::Water) -> Self {
        let (ripples, drifts, present) = water_ripple_terms(water);
        let drift = water_ripple_drift(water);
        SkyWaterParams {
            ripple: Vec4::new(water.ripple_scale, drift.x, drift.y, if present { 1.0 } else { 0.0 }),
            ripples,
            drifts: drifts.map(|d| d.extend(0.0).extend(0.0)),
            mipmaps: Vec4::new(
                water.ripple_mipmap_levels.clamp(1, 4) as f32,
                water.ripple_mipmap_fade_factor,
                water.ripple_mipmap_lod_bias,
                0.0,
            ),
        }
    }
}

impl Material for SkyWaterMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://halo_rt/shaders/sky_water.wesl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    fn depth_bias(&self) -> f32 {
        self.depth_bias
    }

    /// (a sky layer: drawn in the transmissive phase, see
    /// `crate::level::LevelBuilder::spawn_sky`)
    fn reads_view_transmission_texture(&self) -> bool {
        true
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &bevy::pbr::MaterialPipeline,
        descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor,
        _layout: &bevy::mesh::MeshVertexBufferLayoutRef,
        _key: bevy::pbr::MaterialPipelineKey<Self>,
    ) -> Result<(), bevy::render::render_resource::SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// A cube map bitmap's first bitmap as a cube texture (sRGB), its faces in
/// Direct3D's order, which is wgpu's.
pub fn cube_map_image(cache: &halo_map::CacheFile, datum: u32) -> Option<Image> {
    let bitmap = halo_map::bitmap::bitmaps(cache, datum).ok()?.into_iter().next()?;
    let faces = bitmap.decode_cube_faces_rgba8(cache).ok()?;
    let data: Vec<u8> = faces.into_iter().flat_map(|face| face.data).collect();
    let mut image = Image::new(
        Extent3d { width: bitmap.width as u32, height: bitmap.height as u32, depth_or_array_layers: 6 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_view_descriptor = Some(bevy::render::render_resource::TextureViewDescriptor {
        dimension: Some(bevy::render::render_resource::TextureViewDimension::Cube),
        ..default()
    });
    Some(image)
}

/// The level's panes' mask distance (metres): beyond any level, nearer than
/// any sky part (100 m per sky unit). The fog takes a depth at it for none.
pub const GLASS_SKY_MASK_DISTANCE: f32 = 50000.0;

/// The mask's sort bias: behind the sky's layers (see `level::SKY_BIAS`), so
/// drawn before them (at -10^9, once the sky's bias was -2*10^9, the needler's
/// needles were masked after the sky's first layers had drawn over them). (A
/// material's bias is the GPU's depth bias for StandardMaterial alone.)
const GLASS_SKY_MASK_BIAS: f32 = -2.1e9;

impl Material for GlassSkyMask {
    fn vertex_shader() -> ShaderRef {
        "embedded://halo_rt/shaders/glass_sky_mask.wesl".into()
    }

    fn fragment_shader() -> ShaderRef {
        "embedded://halo_rt/shaders/glass_sky_mask.wesl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    fn depth_bias(&self) -> f32 {
        self.sort_bias.unwrap_or(GLASS_SKY_MASK_BIAS)
    }

    fn reads_view_transmission_texture(&self) -> bool {
        self.transmissive
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &bevy::pbr::MaterialPipeline,
        descriptor: &mut bevy::render::render_resource::RenderPipelineDescriptor,
        _layout: &bevy::mesh::MeshVertexBufferLayoutRef,
        _key: bevy::pbr::MaterialPipelineKey<Self>,
    ) -> Result<(), bevy::render::render_resource::SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        // (blended materials write no depth; this writes only depth)
        if let Some(depth_stencil) = descriptor.depth_stencil.as_mut() {
            depth_stencil.depth_write_enabled = Some(true);
        }
        if let Some(fragment) = descriptor.fragment.as_mut() {
            for target in fragment.targets.iter_mut().flatten() {
                target.write_mask = bevy::render::render_resource::ColorWrites::empty();
                target.blend = None;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mip_bias_parses_its_variable() {
        assert_eq!(parse_mip_bias(None), MipBias::Camera);
        assert_eq!(parse_mip_bias(Some("0")), MipBias::Off);
        assert_eq!(parse_mip_bias(Some(" 0.0 ")), MipBias::Off);
        assert_eq!(parse_mip_bias(Some("-0.5")), MipBias::Offset(-0.5));
        assert_eq!(parse_mip_bias(Some("9")), MipBias::Offset(4.0));
        assert_eq!(parse_mip_bias(Some("0.001")), MipBias::Camera);
        assert_eq!(parse_mip_bias(Some("sharp")), MipBias::Camera);
        assert!(mip_bias_defs(MipBias::Camera).is_empty());
        assert_eq!(mip_bias_defs(MipBias::Offset(-0.5)), vec![bevy::shader::ShaderDefVal::Int("HALO_MIP_BIAS_CENTI".into(), -50)]);
    }

    /// `halo_transparent.wesl` and `halo_decal.wesl` composed with each of
    /// [`mip_bias`]'s def sets and validated by naga, as the pipeline cache
    /// would: Bevy's view from Solarik's fork of bevy_render; bevy_pbr's
    /// vertex output and view binding stood in for by stubs of the fields
    /// they read (`halo_environment.wesl` takes the same helper, but imports
    /// too much of bevy_pbr to compose here).
    #[test]
    fn mip_bias_shaders_validate() {
        use bevy::shader::{ShaderCache, ShaderCacheSource, ShaderDefVal};
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let forward_io = "struct VertexOutput {\n    @builtin(position) position: vec4<f32>,\n    @location(0) world_position: vec4<f32>,\n    @location(1) world_normal: vec3<f32>,\n    @location(2) uv: vec2<f32>,\n    @location(3) color: vec4<f32>,\n}\n";
        let bindings = "import bevy_render::view::View;\n@group(0) @binding(0) var<uniform> view: View;\n";
        let mut cache: ShaderCache<String, ()> = ShaderCache::new((), |_, source, _| match source {
            ShaderCacheSource::Wgsl(source) => Ok(source),
            _ => panic!("WESL must produce WGSL"),
        });
        let mut assets = Assets::<Shader>::default();
        let mut add = |source: String, path: &'static str| {
            let shader = Shader::from_wesl(source, path);
            let id = assets.add(shader.clone()).id();
            cache.set_shader(id, shader);
            id
        };
        add(std::fs::read_to_string(manifest.join("bevy_solarik/vendor/bevy_render/src/view.wesl")).unwrap(), "embedded://bevy_render/view.wesl");
        add(forward_io.to_string(), "embedded://bevy_pbr/render/forward_io.wesl");
        add(bindings.to_string(), "embedded://bevy_pbr/render/mesh_view_bindings.wesl");
        let shaders = [
            add(std::fs::read_to_string(manifest.join("src/shaders/halo_transparent.wesl")).unwrap(), "embedded://halo_rt/shaders/halo_transparent.wesl"),
            add(std::fs::read_to_string(manifest.join("src/shaders/halo_decal.wesl")).unwrap(), "embedded://halo_rt/shaders/halo_decal.wesl"),
        ];
        for id in shaders {
            for bias in [MipBias::Camera, MipBias::Off, MipBias::Offset(-0.5)] {
                let mut defs = mip_bias_defs(bias);
                defs.push(ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3));
                defs.push(ShaderDefVal::Bool("VERTEX_COLORS".into(), true));
                let source = cache.get(0, id, &defs).unwrap_or_else(|e| panic!("{defs:?}: {e}"));
                let module = wgpu::naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{defs:?}: {}", e.emit_to_string(&source)));
                wgpu::naga::valid::Validator::new(wgpu::naga::valid::ValidationFlags::all(), wgpu::naga::valid::Capabilities::all())
                    .validate(&module)
                    .unwrap_or_else(|e| panic!("{defs:?}: {}", e.emit_to_string(&source)));
                assert!(source.contains("textureSampleBias"), "{defs:?}");
                assert!(source.contains("mip_bias"), "{defs:?}");
            }
        }
    }

    #[test]
    fn depth_bias_clamp_text() {
        assert_eq!(depth_bias_clamp_from(None), None);
        assert_eq!(depth_bias_clamp_from(Some("0")), Some(0.0));
        assert_eq!(depth_bias_clamp_from(Some(" 2e-4 ")), Some(2e-4));
        assert_eq!(depth_bias_clamp_from(Some("-1")), None);
        assert_eq!(depth_bias_clamp_from(Some("inf")), None);
        assert_eq!(depth_bias_clamp_from(Some("yes")), None);
        assert!(STRUCTURE_DEPTH_BIAS_CLAMP < DEPTH_BIAS_CLAMP);
    }
}
