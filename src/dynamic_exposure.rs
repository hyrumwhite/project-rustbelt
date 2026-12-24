//! Dynamic exposure, F10's row (the user on 23 December 2026: "The idea being
//! to make interiors brighter with aces/agx punchy while keeping exteriors
//! from getting washed out"): the picture is metered and brightened where it
//! is dark, darkened a little where it is bright.
//!
//! It is done after the upscaler and before the tone mapping
//! (`shaders/dynamic_exposure.wesl`), on the picture itself, and not with the
//! camera's `Exposure`: that one is in the lighting's reservoirs, the world
//! cache's query and DLSS's history, which would all have to follow it, and
//! the effects and the fog, given in the display's terms, don't take it. Nor
//! with `ColorGrading`'s exposure (as Bevy's own auto exposure has it): with
//! sections, as "AgX punchy" has, Bevy applies that after their power law,
//! which would lift the look's crushed shadows by another curve. F10's
//! exposure stays the base it works from. The HUD, the menus and the screen
//! effects are drawn after the tone mapping and aren't touched.
//!
//! The levels are from the user's own captures to 19 December (400 of them,
//! TonyMcMapface taken back out): outdoors they meter -1 to -4 (stops from
//! linear 1), rooms -5 to -9, so [`NEUTRAL`] lies between. Only a part of the
//! difference is made up, so a dark room stays darker than a lit one, and
//! night levels are lifted as rooms are.
//!
//! `HALO_RT_DYNAMIC_EXPOSURE` for a run: see [`dynamic_exposure_override`].

use bevy::render::diagnostic::RecordDiagnostics;
use bevy::{
    asset::{embedded_asset, load_embedded_asset},
    core_pipeline::{schedule::Core3d, tonemapping::tonemapping, Core3dSystems},
    ecs::entity::EntityHashMap,
    prelude::*,
    render::{
        extract_component::{ExtractComponent, ExtractComponentPlugin},
        render_resource::{
            binding_types::{storage_buffer_sized, texture_storage_2d, uniform_buffer},
            BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, Buffer, BufferDescriptor, BufferUsages,
            CachedComputePipelineId, ComputePassDescriptor, ComputePipelineDescriptor, MapMode, PipelineCache, ShaderStages,
            ShaderType, StorageTextureAccess, TextureFormat, UniformBuffer,
        },
        renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
        view::ViewTarget,
        Render, RenderApp, RenderStartup, RenderSystems,
    },
};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub struct DynamicExposurePlugin;

impl Plugin for DynamicExposurePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/dynamic_exposure.wesl");
        app.add_plugins(ExtractComponentPlugin::<DynamicExposure>::default());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<ExposureViews>()
            .add_systems(RenderStartup, init_pipelines)
            .add_systems(Core3d, draw_dynamic_exposure.in_set(Core3dSystems::PostProcess).before(tonemapping))
            .add_systems(Render, read_back.in_set(RenderSystems::Cleanup));
    }
}

/// The metered level (log2 of linear light, 0 the display's white before the
/// tone mapping) that is left as it is: between the user's captures' rooms
/// and their outdoors.
const NEUTRAL: f32 = -3.5;

/// The seconds in which it goes 63% of the way: into the dark slower than
/// into the light, as the eye does.
const BRIGHTEN_SECONDS: f32 = 1.2;
const DARKEN_SECONDS: f32 = 0.5;

/// The frames after a camera cut in which it is at its target at once: the
/// lighting starts its history over there, and settles over a few.
const SNAP_FRAMES: u32 = 4;

/// The seconds between two readings brought back for F10's row and F9's note.
const READ_BACK_SECONDS: f32 = 0.2;

/// F10's choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExposureLevel {
    #[default]
    Off,
    Gentle,
    Medium,
    Strong,
}

impl ExposureLevel {
    pub const ALL: [ExposureLevel; 4] = [ExposureLevel::Off, ExposureLevel::Gentle, ExposureLevel::Medium, ExposureLevel::Strong];

    /// Its name, in the row and in the settings file.
    pub fn name(self) -> &'static str {
        match self {
            ExposureLevel::Off => "off",
            ExposureLevel::Gentle => "gentle",
            ExposureLevel::Medium => "medium",
            ExposureLevel::Strong => "strong",
        }
    }

    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.name().eq_ignore_ascii_case(name.trim()))
    }

    /// The row's next choice, after the last the first.
    pub fn next(self) -> Self {
        let index = Self::ALL.iter().position(|level| *level == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    pub fn tuning(self) -> ExposureTuning {
        let (strength, brighten, darken) = match self {
            ExposureLevel::Off => (0.0, 0.0, 0.0),
            ExposureLevel::Gentle => (0.25, 1.0, 0.5),
            ExposureLevel::Medium => (0.45, 1.75, 1.0),
            ExposureLevel::Strong => (0.65, 2.5, 1.25),
        };
        ExposureTuning { strength, neutral: NEUTRAL, brighten, darken }
    }
}

/// How the exposure follows the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExposureTuning {
    /// The share of the difference from [`neutral`](Self::neutral) made up,
    /// 0 (off) to 1 (every picture as bright).
    pub strength: f32,
    /// The metered level left as it is ([`NEUTRAL`]).
    pub neutral: f32,
    /// The most stops it brightens and darkens by.
    pub brighten: f32,
    pub darken: f32,
}

impl ExposureTuning {
    fn on(&self) -> bool {
        self.strength > 0.0
    }

    /// `HALO_RT_DYNAMIC_EXPOSURE`'s text: a level's name (or `0`, off), or
    /// `<strength>[,<neutral>[,<brighten>[,<darken>]]]`, medium's numbers for
    /// those left out. `None` for anything else.
    fn parse(text: &str) -> Option<Self> {
        if let Some(level) = ExposureLevel::by_name(text) {
            return Some(level.tuning());
        }
        let numbers: Vec<f32> = text.split(',').map(|n| n.trim().parse().ok().filter(|n: &f32| n.is_finite())).collect::<Option<_>>()?;
        let mut tuning = ExposureLevel::Medium.tuning();
        let mut fields = [&mut tuning.strength, &mut tuning.neutral, &mut tuning.brighten, &mut tuning.darken];
        if numbers.len() > fields.len() {
            return None;
        }
        for (field, number) in fields.iter_mut().zip(&numbers) {
            **field = *number;
        }
        ((0.0..=1.0).contains(&tuning.strength) && tuning.brighten >= 0.0 && tuning.darken >= 0.0).then_some(tuning)
    }
}

/// This run's dynamic exposure whatever F10's row says (the row is shown and
/// saved, not applied): `HALO_RT_DYNAMIC_EXPOSURE=0` off, a level's name, or
/// numbers ([`ExposureTuning::parse`]). Without it, off too in a run that is
/// measured at one exposure (`HALO_RT_EXPOSURE`) or without tone mapping
/// (`HALO_RT_TONEMAP=none`). `None`: the row's. Read once.
pub fn dynamic_exposure_override() -> Option<ExposureTuning> {
    static OVERRIDE: std::sync::OnceLock<Option<ExposureTuning>> = std::sync::OnceLock::new();
    *OVERRIDE.get_or_init(|| {
        if let Ok(text) = std::env::var("HALO_RT_DYNAMIC_EXPOSURE") {
            match ExposureTuning::parse(&text) {
                Some(tuning) => {
                    info!("HALO_RT_DYNAMIC_EXPOSURE: {tuning:?} for this run");
                    return Some(tuning);
                }
                None => warn!(
                    "HALO_RT_DYNAMIC_EXPOSURE={text}: not 0, off, gentle, medium, strong or <strength 0 to 1>[,<neutral>[,<brighten>[,<darken>]]]; left out"
                ),
            }
        }
        let unmapped = crate::options::tonemap_override() == Some(bevy::core_pipeline::tonemapping::Tonemapping::None);
        (crate::options::exposure_override().is_some() || unmapped).then(|| ExposureLevel::Off.tuning())
    })
}

/// F10's choice (saved).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct DynamicExposureChoice(pub ExposureLevel);

/// What the GPU last found.
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct ExposureReading {
    /// The exposure in force, in stops (0 the picture as it was).
    pub stops: f32,
    /// The picture's level before it, log2 of linear light.
    pub metered: f32,
    /// The stops that level asks for.
    pub wanted: f32,
    /// The share of the picture that was metered (not black).
    pub lit: f32,
}

/// The camera's dynamic exposure (always on the camera; off at a strength of
/// 0, where its passes don't run).
#[derive(Component, Clone, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct DynamicExposure {
    pub tuning: ExposureTuning,
    /// Counts the camera's cuts: it is at its target at once after one. (Not
    /// the area's changes, which drop the lighting's history too: walking
    /// through a door, the picture would jump.)
    pub cuts: u32,
    reading: Arc<Mutex<Option<ExposureReading>>>,
}

impl Default for DynamicExposure {
    fn default() -> Self {
        DynamicExposure { tuning: ExposureLevel::Off.tuning(), cuts: 0, reading: default() }
    }
}

impl DynamicExposure {
    /// The last reading brought back, a few frames old; none while off.
    pub fn reading(&self) -> Option<ExposureReading> {
        self.tuning.on().then(|| self.reading.lock().ok().and_then(|reading| *reading)).flatten()
    }

    /// F9's note's line; none while off.
    pub fn note_line(&self) -> Option<String> {
        let tuning = self.tuning;
        self.tuning.on().then(|| match self.reading() {
            Some(r) => format!(
                "dynamic exposure: {:+.2} stops (asked {:+.2}, metered {:.2}, {:.0}% lit; strength {}, neutral {}, limits +{} -{})",
                r.stops,
                r.wanted,
                r.metered,
                r.lit * 100.0,
                tuning.strength,
                tuning.neutral,
                tuning.brighten,
                tuning.darken
            ),
            None => format!("dynamic exposure: no reading yet ({tuning:?})"),
        })
    }
}

/// The camera's dynamic exposure kept to F10's choice, or the run's.
pub fn apply_dynamic_exposure(choice: Res<DynamicExposureChoice>, mut cameras: Query<&mut DynamicExposure>) {
    let wanted = dynamic_exposure_override().unwrap_or_else(|| choice.0.tuning());
    for mut exposure in &mut cameras {
        if exposure.tuning != wanted {
            exposure.tuning = wanted;
            info!("dynamic exposure: {wanted:?}");
            // (a reading from before it was switched off isn't its)
            if let Ok(mut reading) = exposure.reading.lock() {
                *reading = None;
            }
        }
    }
}

/// `Settings` in the shader.
#[derive(Clone, Copy, Default, ShaderType)]
struct ExposureUniform {
    strength: f32,
    neutral: f32,
    brighten_limit: f32,
    darken_limit: f32,
    brighten_step: f32,
    darken_step: f32,
    snap: f32,
    unused: f32,
}

/// The share of the way to its target an exposure goes in `dt` seconds.
fn ease(dt: f32, seconds: f32) -> f32 {
    1.0 - (-dt.max(0.0) / seconds).exp()
}

impl ExposureUniform {
    fn new(tuning: ExposureTuning, dt: f32, snap: bool) -> Self {
        ExposureUniform {
            strength: tuning.strength,
            neutral: tuning.neutral,
            brighten_limit: tuning.brighten,
            darken_limit: tuning.darken,
            brighten_step: ease(dt, BRIGHTEN_SECONDS),
            darken_step: ease(dt, DARKEN_SECONDS),
            snap: f32::from(u8::from(snap)),
            unused: 0.0,
        }
    }
}

/// The histogram's bins and the grid of samples (the shader's `BINS`,
/// `GRID`).
const BINS: u64 = 128;
const GRID: UVec2 = UVec2::new(256, 144);
const STATE_SIZE: u64 = size_of::<ExposureReading>() as u64;

#[derive(Resource)]
struct ExposurePipelines {
    layout: BindGroupLayoutDescriptor,
    /// `meter`, `adapt`, `expose`
    passes: [CachedComputePipelineId; 3],
}

fn init_pipelines(mut commands: Commands, assets: Res<AssetServer>, cache: Res<PipelineCache>) {
    let layout = BindGroupLayoutDescriptor::new(
        "dynamic_exposure",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::ReadWrite),
                uniform_buffer::<ExposureUniform>(false),
                storage_buffer_sized(false, NonZeroU64::new(STATE_SIZE)),
                storage_buffer_sized(false, NonZeroU64::new(BINS * 4)),
            ),
        ),
    );
    let shader = load_embedded_asset!(assets.as_ref(), "shaders/dynamic_exposure.wesl");
    let passes = ["meter", "adapt", "expose"].map(|entry| {
        cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("dynamic_exposure_{entry}").into()),
            layout: vec![layout.clone()],
            shader: shader.clone(),
            entry_point: Some(entry.into()),
            ..default()
        })
    });
    commands.insert_resource(ExposurePipelines { layout, passes });
}

/// A view's buffers and where it is in time.
struct ExposureView {
    state: Buffer,
    histogram: Buffer,
    settings: UniformBuffer<ExposureUniform>,
    last: Instant,
    cuts: u32,
    /// the frames left at the target at once
    snap: u32,
    /// drawn this frame (so there is something to read back)
    drawn: bool,
    read_back: Instant,
    reading: Arc<AtomicBool>,
}

impl ExposureView {
    fn new(device: &RenderDevice, cuts: u32) -> Self {
        let buffer = |label, size, usage| {
            device.create_buffer(&BufferDescriptor { label: Some(label), size, usage: BufferUsages::STORAGE | usage, mapped_at_creation: false })
        };
        let now = Instant::now();
        ExposureView {
            state: buffer("dynamic_exposure_state", STATE_SIZE, BufferUsages::COPY_SRC),
            histogram: buffer("dynamic_exposure_histogram", BINS * 4, BufferUsages::empty()),
            settings: UniformBuffer::default(),
            last: now,
            cuts,
            snap: SNAP_FRAMES,
            drawn: false,
            read_back: now,
            reading: default(),
        }
    }

    /// Whether this frame is at its target at once: the frames after a cut
    /// (or after it was switched on, [`new`](Self::new)).
    fn snaps(&mut self, cuts: u32) -> bool {
        if self.cuts != cuts {
            self.cuts = cuts;
            self.snap = SNAP_FRAMES;
        }
        let snap = self.snap > 0;
        self.snap = self.snap.saturating_sub(1);
        snap
    }
}

#[derive(Resource, Default)]
struct ExposureViews(EntityHashMap<ExposureView>);

fn draw_dynamic_exposure(
    view: ViewQuery<(&ViewTarget, &DynamicExposure)>,
    pipelines: Res<ExposurePipelines>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut views: ResMut<ExposureViews>,
    mut ctx: RenderContext,
) {
    let entity = view.entity();
    let (target, exposure) = view.into_inner();
    if !exposure.tuning.on() {
        // (switched on again, it starts over)
        views.0.remove(&entity);
        return;
    }
    if target.main_texture_format() != TextureFormat::Rgba16Float {
        return;
    }
    let [Some(meter), Some(adapt), Some(expose)] = pipelines.passes.map(|id| cache.get_compute_pipeline(id)) else { return };
    let state = views.0.entry(entity).or_insert_with(|| ExposureView::new(&device, exposure.cuts));
    let now = Instant::now();
    let dt = now.duration_since(state.last).as_secs_f32();
    state.last = now;
    state.drawn = true;
    let snap = state.snaps(exposure.cuts);
    state.settings.set(ExposureUniform::new(exposure.tuning, dt, snap));
    state.settings.write_buffer(&device, &queue);
    let Some(settings) = state.settings.binding() else { return };
    let bind_group = device.create_bind_group(
        "dynamic_exposure",
        &cache.get_bind_group_layout(&pipelines.layout),
        &BindGroupEntries::sequential((
            target.main_texture_view(),
            settings,
            state.state.as_entire_buffer_binding(),
            state.histogram.as_entire_buffer_binding(),
        )),
    );
    let size = target.main_texture().size();
    let label = "dynamic_exposure";
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some(label), timestamp_writes: None });
    let span = diagnostics.time_span(&mut pass, label);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.set_pipeline(meter);
    pass.dispatch_workgroups(GRID.x.div_ceil(8), GRID.y.div_ceil(8), 1);
    pass.set_pipeline(adapt);
    pass.dispatch_workgroups(1, 1, 1);
    pass.set_pipeline(expose);
    pass.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
    span.end(&mut pass);
}

/// The state brought back a few times a second, for F10's row and F9's note.
fn read_back(
    mut views: ResMut<ExposureViews>,
    cameras: Query<&DynamicExposure>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    views.0.retain(|entity, _| cameras.contains(*entity));
    for (entity, view) in &mut views.0 {
        let Ok(exposure) = cameras.get(*entity) else { continue };
        if !std::mem::take(&mut view.drawn)
            || view.read_back.elapsed().as_secs_f32() < READ_BACK_SECONDS
            || view.reading.swap(true, Ordering::AcqRel)
        {
            continue;
        }
        view.read_back = Instant::now();
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("dynamic_exposure_read_back"),
            size: STATE_SIZE,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&default());
        encoder.copy_buffer_to_buffer(&view.state, 0, &buffer, 0, STATE_SIZE);
        queue.submit([encoder.finish()]);
        let (to, busy, mapped) = (exposure.reading.clone(), view.reading.clone(), buffer.clone());
        buffer.slice(..).map_async(MapMode::Read, move |result| {
            if result.is_ok() {
                if let (Ok(bytes), Ok(mut to)) = (mapped.slice(..).get_mapped_range(), to.lock()) {
                    *to = Some(bytemuck::pod_read_unaligned(&bytes));
                }
                mapped.unmap();
            }
            busy.store(false, Ordering::Release);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shader's `adapt`: the level of a histogram, and the stops asked
    /// for there.
    fn metered(counts: &[f32]) -> f32 {
        let total: f32 = counts.iter().sum();
        let (low, high) = (total * 0.1, total * 0.9);
        let (mut before, mut sum, mut kept) = (0.0f32, 0.0, 0.0);
        for (i, count) in counts.iter().enumerate() {
            let after = before + count;
            let share = (after.min(high) - before.max(low)).max(0.0);
            sum += share * (i as f32 + 0.5);
            kept += share;
            before = after;
        }
        -12.0 + sum / kept.max(1.0) / BINS as f32 * 16.0
    }

    fn target_stops(tuning: ExposureTuning, metered: f32) -> f32 {
        (tuning.strength * (tuning.neutral - metered)).clamp(-tuning.darken, tuning.brighten)
    }

    /// Rooms brighter, outdoors never, each level more than the last, and a
    /// darker place still darker after it.
    #[test]
    fn dynamic_exposure_levels() {
        let levels = [ExposureLevel::Gentle, ExposureLevel::Medium, ExposureLevel::Strong].map(ExposureLevel::tuning);
        for pair in levels.windows(2) {
            assert!(target_stops(pair[1], -6.5) > target_stops(pair[0], -6.5));
            assert!(target_stops(pair[1], -1.0) < target_stops(pair[0], -1.0));
        }
        for tuning in levels {
            assert!(target_stops(tuning, -6.5) >= 0.7, "a room");
            assert!(target_stops(tuning, -2.0) < 0.0, "outdoors");
            let mut last = f32::MIN;
            for step in 0..=160 {
                let level = -12.0 + step as f32 * 0.1;
                let after = level + target_stops(tuning, level);
                assert!(after > last, "{tuning:?} at {level}");
                last = after;
            }
        }
        assert_eq!(target_stops(ExposureLevel::Off.tuning(), -8.0), 0.0);
        assert!(!ExposureLevel::Off.tuning().on());
    }

    /// A few lamps or a dark corner under a tenth of the picture don't move
    /// the meter.
    #[test]
    fn dynamic_exposure_meter_trims() {
        let bin = |level: f32| ((level + 12.0) / 16.0 * BINS as f32) as usize;
        let mut counts = vec![0.0; BINS as usize];
        counts[bin(-6.0)] = 900.0;
        let room = metered(&counts);
        assert!((room + 6.0).abs() < 0.13, "{room}");
        counts[bin(3.0)] = 90.0;
        assert!((metered(&counts) - room).abs() < 1e-3);
        counts[bin(-11.0)] = 90.0;
        assert!((metered(&counts) - room).abs() < 1e-3);
        counts[bin(0.0)] = 900.0;
        assert!(metered(&counts) > room + 1.0);
    }

    /// The same way in the same time at any frame rate.
    #[test]
    fn dynamic_exposure_eases_by_time() {
        let after = |frames: u32| {
            (0..frames).fold(0.0f32, |stops, _| stops + (1.0 - stops) * ease(1.0 / frames as f32, BRIGHTEN_SECONDS))
        };
        assert!((after(30) - after(240)).abs() < 1e-4);
        assert_eq!(ease(0.0, 1.0), 0.0);
        assert!(ease(1e6, 1.0) <= 1.0);
    }

    #[test]
    fn dynamic_exposure_parse() {
        assert_eq!(ExposureTuning::parse(" Strong "), Some(ExposureLevel::Strong.tuning()));
        assert!(!ExposureTuning::parse("0").unwrap().on());
        assert!(!ExposureTuning::parse("off").unwrap().on());
        let medium = ExposureLevel::Medium.tuning();
        assert_eq!(ExposureTuning::parse("0.3"), Some(ExposureTuning { strength: 0.3, ..medium }));
        assert_eq!(
            ExposureTuning::parse("0.5,-4,2,0"),
            Some(ExposureTuning { strength: 0.5, neutral: -4.0, brighten: 2.0, darken: 0.0 })
        );
        for bad in ["", "bright", "1.5", "-1", "nan", "0.5,-4,-1", "0.5,-4,1,1,1", "0.5,"] {
            assert_eq!(ExposureTuning::parse(bad), None, "{bad:?}");
        }
        for level in ExposureLevel::ALL {
            assert_eq!(ExposureLevel::by_name(level.name()), Some(level));
        }
        assert_eq!(ExposureLevel::ALL.into_iter().fold(ExposureLevel::Off, |level, _| level.next()), ExposureLevel::Off);
    }

    /// The shader composed and validated as the pipeline cache would, its
    /// bins and grid the Rust's.
    #[test]
    fn dynamic_exposure_shader_validates() {
        use bevy::shader::{ShaderCache, ShaderCacheSource};
        let mut cache: ShaderCache<String, ()> = ShaderCache::new((), |_, source, _| match source {
            ShaderCacheSource::Wgsl(source) => Ok(source),
            _ => panic!("WESL must produce WGSL"),
        });
        let mut assets = Assets::<Shader>::default();
        let text = include_str!("shaders/dynamic_exposure.wesl");
        assert!(text.contains(&format!("vec2({}u, {}u)", GRID.x, GRID.y)));
        assert!(text.contains(&format!("BINS: u32 = {BINS}u")));
        let shader = Shader::from_wesl(text, "embedded://halo_rt/shaders/dynamic_exposure.wesl");
        let id = assets.add(shader.clone()).id();
        cache.set_shader(id, shader);
        let source = cache.get(0, id, &[]).unwrap_or_else(|e| panic!("{e}"));
        let module = wgpu::naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        wgpu::naga::valid::Validator::new(wgpu::naga::valid::ValidationFlags::all(), wgpu::naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        for entry in ["meter", "adapt", "expose"] {
            assert!(module.entry_points.iter().any(|e| e.name == entry), "{entry}");
        }
    }
}
