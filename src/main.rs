//! Halo: Combat Evolved levels rendered by Bevy Solari (real-time ray
//! tracing), with DLSS Ray Reconstruction when built with `--features dlss`.
//!
//! Phases 1-3 of ROADMAP.md: a retail Xbox map's structure BSPs, placed
//! objects and sky, with Halo's materials, lit by the level's sun and sky and
//! by its light-emitting surfaces. Phase 4: with `--bridge`, the objects and
//! camera of a running OpenCE game instead (see [`bridge`]).
//!
//! Built with `--features bundle` (`tools/package.py`), the executable
//! carries the game and the Rust simulation and, run, plays: it starts the
//! game hidden with every simulation system in Rust and draws it here (see
//! [`bundle`]).

#![allow(clippy::too_many_arguments, reason = "Bevy systems take their resources and queries as arguments")]

mod bridge;
mod bundle;
mod camera_cuts;
mod clusters;
mod cpu_times;
mod combiners;
mod decals;
mod display;
mod dynamic_exposure;
mod rt_skinning;
mod effects;
mod lens_flares;
mod fog;
mod hud;
mod level;
mod lights;
mod material;
mod options;
mod overlay;
mod play_trace;
mod reveal;
mod screen_effect;
mod sky;
mod sprite_lights;
#[cfg(feature = "dlss")]
mod sky_overlay;
mod textures;
mod weather;

use argh::FromArgs;
use bevy::{
    camera::{CameraMainTextureUsages, Exposure},
    camera_controller::free_camera::{FreeCamera, FreeCameraPlugin, FreeCameraState},
    core_pipeline::{
        tonemapping::{DebandDither, Tonemapping},
        Skybox,
    },
    diagnostic::{Diagnostic, DiagnosticPath, DiagnosticsStore},
    light::EnvironmentMapLight,
    prelude::*,
    render::{diagnostic::RenderDiagnosticsPlugin, render_resource::TextureUsages, renderer::RenderDevice, settings::WgpuFeatures},
};
use bevy_solarik::{
    pathtracer::{Pathtracer, PathtracingPlugin},
    prelude::{SolarikLighting, SolarikPlugins, SolarikSkyLight, SolarikStaticSky},
};
use halo_map::{
    math::{halo_to_bevy, METERS_PER_WORLD_UNIT},
    scenario, CacheFile,
};
use level::{EmissiveSurface, LevelAssets, LevelBuilder, LevelStats, LightSource};
use material::{HaloEnvironmentMaterial, HaloMaterialsPlugin, HaloTransparentMaterial, NeutralDetail};
use std::path::PathBuf;

#[cfg(feature = "dlss")]
use bevy::{
    anti_alias::dlss::{
        Dlss, DlssPerfQualityMode, DlssProjectId, DlssRayReconstructionFeature, DlssRayReconstructionSupported,
    },
    render::camera::{MipBias, TemporalJitter},
};

/// Halo: CE levels with Bevy Solari ray tracing.
#[derive(FromArgs, Resource, Clone)]
struct Args {
    /// map name (b30, bloodgulch, ...) or path to a .map file (default b30;
    /// a build carrying the game starts at its menus without one)
    #[argh(positional)]
    map: Option<String>,
    /// folder holding the Xbox maps (default: $HALO_MAPS, else ./maps)
    #[argh(option)]
    maps_dir: Option<PathBuf>,
    /// load only this structure BSP (default: all)
    #[argh(option)]
    bsp: Option<usize>,
    /// use the reference pathtracer instead of real-time lighting
    #[argh(switch)]
    pathtracer: bool,
    /// start the camera at x,y,z[,yaw,pitch]: Halo world units and degrees
    /// (press P in the viewer to print the current view in this form; with
    /// --bridge or --opence, the camera starts detached from the game there)
    #[argh(option, from_str_fn(parse_camera))]
    camera: Option<[f32; 5]>,
    /// don't turn light fixtures into light sources
    #[argh(switch)]
    no_fixture_lights: bool,
    /// draw the light fixtures' emissive proxy spheres
    #[argh(switch)]
    show_light_proxies: bool,
    /// ignore Halo's reflection settings (every surface rough and non-metal)
    #[argh(switch)]
    matte: bool,
    /// leave out the scenario's objects (BSP geometry only)
    #[argh(switch)]
    no_objects: bool,
    /// save a screenshot here once the lighting has settled, then exit
    #[argh(option)]
    screenshot: Option<PathBuf>,
    /// how many frames to render before the screenshot (default 300)
    #[argh(option, default = "300")]
    screenshot_after: u32,
    /// with --screenshot, also save one every this many frames until then
    /// (`<name>_<frame>.png` beside it)
    #[argh(option)]
    screenshot_every: Option<u32>,
    /// with --screenshot-every, the frame to start at
    #[argh(option, default = "0")]
    screenshot_from: u32,
    /// move the camera forward and back this far (metres) along its view,
    /// once every two seconds of frames: the lighting's history in motion
    #[argh(option)]
    dolly: Option<f32>,
    /// draw a running OpenCE game (its objects and camera) instead of the
    /// map's placements; the map is the game's (start OpenCE with
    /// HALO_BEVY_BRIDGE=1)
    #[argh(switch)]
    bridge: bool,
    /// start this OpenCE (halo.exe, built from its bevy-bridge branch) on
    /// the map, hidden, and play it here (implies --bridge)
    #[argh(option)]
    opence: Option<PathBuf>,
    /// with --opence, show the game's own window too
    #[argh(switch)]
    show_game: bool,
    /// with --bridge, the name of the game's bridge (its
    /// HALO_BEVY_BRIDGE_NAME; default HaloBevyBridge)
    #[argh(option)]
    bridge_name: Option<String>,
    /// with --opence, start at the game's menus instead of on the map (the
    /// viewer follows the game to whatever level it plays)
    #[argh(switch)]
    menu: bool,
    /// with --opence, leave out the game's overlay (its HUD, effects and
    /// transparent surfaces) and draw the transparent surfaces here
    #[argh(switch)]
    no_overlay: bool,
    /// with --opence, the simulation's systems that run in Rust (its
    /// game.rust_simulation: "all", "none", or names; default "all" in a
    /// build carrying the game, else the game's own setting)
    #[argh(option)]
    simulation: Option<String>,
    /// in a build carrying the game, only view the map (no game)
    #[argh(switch)]
    viewer: bool,
    /// with --opence, leave glass and water in the game's overlay instead of
    /// drawing them here, ray traced
    #[argh(switch)]
    game_glass: bool,
    /// with --opence, leave the fog in the game's overlay instead of drawing
    /// it here
    #[argh(switch)]
    game_fog: bool,
    /// with the viewer's fog, light it by the scene's lights (muzzle flashes,
    /// plasma, lamps), path traced: a strength (1 is physical), and ",sun" to
    /// let the sun light it too (",only" shows it alone); costly and noisy,
    /// so off by default; F10's panel turns it on and off, and this
    /// overrides the saved choice for the run (0 or off: off)
    /// (HALO_RT_LIT_FOG takes the same)
    #[argh(option)]
    lit_fog: Option<String>,
    /// with --opence, leave the decals in the game's overlay instead of
    /// drawing them here
    #[argh(switch)]
    game_decals: bool,
    /// with --opence, leave the sprites (particles, weather, glows) in the
    /// game's overlay instead of drawing them here
    #[argh(switch)]
    game_effects: bool,
    /// with --opence, leave the HUD, the menus and their text in the game's
    /// overlay instead of drawing them here
    #[argh(switch)]
    game_hud: bool,
    /// with --opence, leave the transparent chicago and generic surfaces in
    /// the game's overlay instead of drawing them here
    #[argh(switch)]
    game_transparent: bool,
}

impl Args {
    /// Whether this viewer draws glass and water itself while the game shares
    /// its overlay: the game it starts leaves them out of the overlay
    /// (game.bevy_bridge_viewer_glass).
    fn viewer_glass(&self) -> bool {
        self.opence.is_some() && !self.no_overlay && !self.game_glass
    }

    /// Whether this viewer fogs its world itself while the game shares its
    /// overlay: the game it starts leaves its fog out of the overlay and
    /// shares the fog instead (game.bevy_bridge_viewer_fog).
    fn viewer_fog(&self) -> bool {
        self.opence.is_some() && !self.no_overlay && !self.game_fog
    }

    /// Whether this viewer draws the decals itself while the game shares its
    /// overlay: the game it starts shares them instead of drawing them
    /// (game.bevy_bridge_viewer_decals).
    fn viewer_decals(&self) -> bool {
        self.opence.is_some() && !self.no_overlay && !self.game_decals
    }

    /// Whether this viewer draws the HUD's and menus' bitmaps itself while
    /// the game shares its overlay: the game it starts shares its screen
    /// quads instead of drawing them (game.bevy_bridge_viewer_hud).
    fn draws_hud(&self) -> bool {
        self.opence.is_some() && !self.no_overlay && !self.game_hud
    }

    /// Whether this viewer draws the sprites itself while the game shares
    /// its overlay: the game it starts shares them instead of drawing them
    /// (game.bevy_bridge_viewer_effects).
    fn viewer_effects(&self) -> bool {
        self.opence.is_some() && !self.no_overlay && !self.game_effects
    }

    /// Whether this viewer draws the transparent chicago and generic
    /// surfaces itself while the game shares its overlay: the game it starts
    /// leaves them out (game.bevy_bridge_viewer_transparent).
    fn viewer_transparent(&self) -> bool {
        self.opence.is_some() && !self.no_overlay && !self.game_transparent
    }
}

fn parse_camera(value: &str) -> Result<[f32; 5], String> {
    let numbers: Vec<f32> =
        value.split(',').map(|n| n.trim().parse::<f32>().map_err(|e| format!("{n}: {e}"))).collect::<Result<_, _>>()?;
    match numbers[..] {
        [x, y, z] => Ok([x, y, z, 0.0, 0.0]),
        [x, y, z, yaw] => Ok([x, y, z, yaw, 0.0]),
        [x, y, z, yaw, pitch] => Ok([x, y, z, yaw, pitch]),
        _ => Err("expected x,y,z[,yaw,pitch]".into()),
    }
}

/// A camera at a Halo position looking along a Halo yaw and pitch (radians).
fn halo_camera(position: [f32; 3], yaw: f32, pitch: f32) -> Transform {
    let eye = Vec3::from(halo_to_bevy(position, METERS_PER_WORLD_UNIT));
    let forward = Vec3::from(halo_to_bevy(
        [yaw.cos() * pitch.cos(), yaw.sin() * pitch.cos(), pitch.sin()],
        1.0,
    ));
    Transform::from_translation(eye).looking_to(forward, Vec3::Y)
}

impl Args {
    /// The map's name or path (b30 when none was given).
    fn map(&self) -> &str {
        self.map.as_deref().unwrap_or("b30")
    }

    /// The map file: the argument itself if it is a path, else `<name>.map`
    /// in the first maps folder that has it (see [`Args::map_dirs`]).
    fn map_path(&self) -> Result<PathBuf, String> {
        let direct = PathBuf::from(self.map());
        if direct.extension().is_some() || direct.is_file() {
            return Ok(direct);
        }
        let file = format!("{}.map", self.map());
        let dirs = self.map_dirs();
        dirs.iter().map(|dir| dir.join(&file)).find(|path| path.is_file()).ok_or_else(|| {
            let tried: Vec<String> = dirs.iter().map(|d| format!("  {}", d.display())).collect();
            format!("{file} not found in:\n{}", tried.join("\n"))
        })
    }

    /// `--maps-dir` alone when given; otherwise $HALO_MAPS, ./maps, a maps
    /// folder next to the executable, and where OpenCE's Windows build
    /// extracts the disc's maps (opence/build/windows/maps).
    fn map_dirs(&self) -> Vec<PathBuf> {
        if let Some(dir) = &self.maps_dir {
            return vec![dir.clone()];
        }
        let mut dirs: Vec<PathBuf> = std::env::var_os("HALO_MAPS").map(PathBuf::from).into_iter().collect();
        dirs.push(PathBuf::from("maps"));
        if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("maps"))) {
            dirs.push(exe_dir);
        }
        dirs.push(PathBuf::from("opence/build/windows/maps"));
        dirs
    }
}

/// Live-tunable light levels (Halo's radiosity powers have no physical unit).
#[derive(Resource, Clone, PartialEq)]
struct LightingSettings {
    /// Lux per unit of Halo sun power.
    sun_scale: f32,
    /// Environment light intensity per unit of Halo sky power.
    sky_scale: f32,
    /// Emissive luminance per unit of Halo radiosity power.
    emissive_scale: f32,
    exposure_ev100: f32,
}

impl Default for LightingSettings {
    fn default() -> Self {
        LightingSettings { sun_scale: 12_000.0, sky_scale: 2_500.0, emissive_scale: 400.0, exposure_ev100: 9.7 }
    }
}

#[derive(Resource, Clone)]
struct LevelSky(sky::SkyLighting);

/// Solarik's thin-film clear coat: thickness (nm), film IOR, surface IOR.
const THIN_FILM: &str = "320,1.5,2.2";
/// Solarik's pearl coat film's thickness (nm): soft pinks, greens and lilacs.
const PEARL_FILM: &str = "760";

fn main() -> AppExit {
    let mut args: Args = argh::from_env();
    let mut link = None;
    let mut game_process = None;
    let mut overlay = false;
    // (follow mode: the window takes the game's display settings, crate::display;
    // fixed, the old fixed 1280x720 window; decided once, before the game is
    // launched, as its launch differs)
    let mut follow_display = false;
    let mut initial_display = None;
    let mut bridge_name = args.bridge_name.clone().unwrap_or_else(|| halo_bridge::DEFAULT_NAME.to_string());
    // (a build carrying the game plays it: started hidden, every system in
    // Rust, at its menus unless a map was named)
    let mut simulation_dll = None;
    // (this build's unpacked folder: the other builds' are removed once the
    // environment is set, bundle::prune_runtimes_in_background)
    let mut runtime_dir = None;
    if bundle::EMBEDDED && args.opence.is_none() && !args.bridge && !args.viewer {
        match bundle::unpack() {
            Ok(Some(runtime)) => {
                eprintln!("the game and the Rust simulation: {}", runtime.dir.display());
                // (before the other builds' folders go: their settings may be copied)
                bundle::share_game_settings(&runtime.dir);
                runtime_dir = Some(runtime.dir);
                args.opence = Some(runtime.game);
                simulation_dll = Some(runtime.simulation);
                args.menu |= args.map.is_none();
                args.simulation.get_or_insert_with(|| "all".to_string());
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("could not unpack the game: {e}");
                return AppExit::error();
            }
        }
    } else if bundle::EMBEDDED && cfg!(feature = "dlss") {
        // (DLSS's libraries all the same, for the viewer and another game)
        match bundle::unpack() {
            Ok(runtime) => runtime_dir = runtime.map(|runtime| runtime.dir),
            Err(e) => eprintln!("could not unpack DLSS: {e}"),
        }
    }
    // (a build run in place: DLSS's libraries in the SDK it was built with)
    #[cfg(feature = "dlss")]
    if std::env::var_os("DLSS_SDK").is_none() {
        if let Some(sdk) = option_env!("DLSS_SDK") {
            // SAFETY: at start-up, before any other thread runs
            unsafe { std::env::set_var("DLSS_SDK", sdk) };
        }
    }
    // Solarik's clear coats as thin films (the Elites' and Chief's armour;
    // level.rs's `clear_coat`): a 320 nm film, teal head-on, violet toward
    // the edges, for the iridescence of Halo's painted cube maps.
    // `SOLARIK_THIN_FILM=thickness,ior,base_ior` overrides it, 0 none.
    if std::env::var_os("SOLARIK_THIN_FILM").is_none() {
        // SAFETY: at start-up, before any other thread runs
        unsafe { std::env::set_var("SOLARIK_THIN_FILM", THIN_FILM) };
    }
    // Chief's coat a thicker film's pastels, a pearl's (level.rs's
    // `pearl_coat`); `SOLARIK_PEARL_FILM=thickness in nm`, 0 the Elites' film.
    if std::env::var_os("SOLARIK_PEARL_FILM").is_none() {
        // SAFETY: at start-up, before any other thread runs
        unsafe { std::env::set_var("SOLARIK_PEARL_FILM", PEARL_FILM) };
    }
    // (`HALO_RT_PLAY_TRACE`: the frame traces of a play session, for a
    // report of jumps; before the game is launched, which inherits them)
    play_trace::set_up();
    // (a thread: after the last set_var above)
    if let Some(dir) = &runtime_dir {
        bundle::prune_runtimes_in_background(dir);
    }
    if let Some(exe) = args.opence.clone() {
        args.bridge = true;
        let map_path = match args.map_path() {
            Ok(path) => path,
            Err(e) => {
                eprintln!("{e}");
                eprintln!("pass --maps-dir <folder>, or set HALO_MAPS to the folder holding the Xbox maps, e.g.");
                eprintln!("  setx HALO_MAPS \"C:\\path\\to\\maps\"   (then open a new terminal)");
                return AppExit::error();
            }
        };
        // (absolute: the game runs from its own folder)
        let exe = match std::fs::canonicalize(&exe) {
            Ok(exe) => exe,
            Err(e) => {
                eprintln!("could not find OpenCE at {}: {e}", exe.display());
                return AppExit::error();
            }
        };
        // (`HALO_RT_DISPLAY=fixed|follow`: unset, follow in play and fixed for
        // a scripted run, crate::display::follows)
        follow_display = display::follows(true, !args.show_game, !args.no_overlay, args.screenshot.is_some(), display::display_setting().as_deref());
        if !follow_display && std::env::var_os("HALO_RT_TEST_DISPLAY").is_some() {
            eprintln!("HALO_RT_TEST_DISPLAY is followed only in follow mode (HALO_RT_DISPLAY=follow)");
        }
        match {
            bridge_name = bridge::own_bridge_name();
            let simulation = args.simulation.as_deref().map(|systems| bridge::Simulation { systems, dll: simulation_dll.as_deref() });
            bridge::launch_game(&exe, &map_path, !args.menu, &bridge_name, args.show_game, !args.no_overlay, args.viewer_glass(), args.viewer_fog(), args.viewer_decals(), args.viewer_effects(), args.viewer_transparent(), args.draws_hud(), follow_display, simulation)
        } {
            // (stops the game when the viewer exits, or gives up on it)
            Ok(child) => game_process = Some(bridge::GameProcess(child)),
            Err(e) => {
                eprintln!("could not start {}: {e}", exe.display());
                return AppExit::error();
            }
        }
    }
    if args.bridge {
        let Some((bridge, snapshot)) = bridge::wait_for_game(&bridge_name, std::time::Duration::from_secs(300)) else {
            eprintln!("no OpenCE game shared a frame; start it with HALO_BEVY_BRIDGE=1 and load a level");
            return AppExit::error();
        };
        eprintln!("bridged to OpenCE: {} ({} objects)", snapshot.scenario_name, snapshot.objects.len());
        args.map = Some(snapshot.map_name().to_string());
        overlay = bridge.overlay_enabled();
        // (followed only with the game's overlay)
        follow_display &= overlay;
        if follow_display {
            initial_display = bridge.display();
        }
        link = Some(bridge::BridgeLink::new(bridge, snapshot));
    }
    let path = match args.map_path() {
        Ok(path) => path,
        Err(e) => {
            eprintln!("{e}");
            eprintln!("pass --maps-dir <folder>, or set HALO_MAPS to the folder holding the Xbox maps, e.g.");
            eprintln!("  setx HALO_MAPS \"C:\\path\\to\\maps\"   (then open a new terminal)");
            return AppExit::error();
        }
    };
    let cache = match CacheFile::open(&path) {
        Ok(cache) => cache,
        Err(e) => {
            eprintln!("could not open {}: {e}", path.display());
            eprintln!("pass a map name and --maps-dir, or set HALO_MAPS to the folder holding the Xbox maps");
            return AppExit::error();
        }
    };
    // the options saved last time (F10)
    let saved = if args.pathtracer { None } else { options::SavedSettings::load() };

    let mut app = App::new();

    #[cfg(feature = "dlss")]
    app.insert_resource(DlssProjectId(bevy::asset::uuid::uuid!("3f1d6a2e-8a4b-4f5e-9c3d-1b2a7e6f0d91")));
    // NVIDIA's Neural Radiance Cache for the diffuse GI, switched by F10's
    // NRC row (saved, off by default; SOLARIK_NRC=1 on for the run, =0 not
    // initialized at all): its Vulkan extensions are registered before the
    // renderer creates its device; on at start, it is switched on at the
    // first level's reveal (options::sync_nrc), its pipelines then compiling
    // in the background rather than ahead of the start's under the cover
    // (HALO_RT_NRC_AT_START=1 the old: on from the first frame)
    let nrc = options::NrcToggle::starting(saved.as_ref().map(|s| s.nrc));
    #[cfg(feature = "nrc")]
    if options::nrc_override() != Some(false) {
        app.add_plugins(bevy_solarik::SolarikNrcInitPlugin)
            .insert_resource(bevy_solarik::SolarikNrcEnabled(nrc.on && options::nrc_at_start()));
    }
    app.insert_resource(nrc);

    // (unfocused too, at full speed: Bevy's default updates an unfocused
    // window 60 times a second, which held scripted captures, and perhaps a
    // window Windows doesn't count as focused, there)
    // (`HALO_RT_UNFOCUSED_60=1`: unfocused, 60 frames a second, as before:
    // scripted runs then show the same game tick at the same frame, for
    // comparing two builds frame by frame)
    let unfocused_mode = if std::env::var_os("HALO_RT_UNFOCUSED_60").is_some() {
        bevy::winit::UpdateMode::reactive_low_power(std::time::Duration::from_secs_f64(1.0 / 60.0))
    } else {
        bevy::winit::UpdateMode::Continuous
    };
    app.insert_resource(bevy::winit::WinitSettings { focused_mode: bevy::winit::UpdateMode::Continuous, unfocused_mode });
    app.add_plugins((default_plugins(&args, overlay, follow_display.then_some(initial_display.as_ref())), SolarikPlugins, FreeCameraPlugin, RenderDiagnosticsPlugin, HaloMaterialsPlugin, reveal::RevealPlugin, cpu_times::BufferFloodPlugin, rt_skinning::RtSkinningPlugin))
        .insert_resource(args.clone())
        .insert_resource(overlay::OverlayMode(overlay))
        .insert_resource({
            let mut lighting = saved.as_ref().map_or_else(LightingSettings::default, |s| s.lighting.clone());
            // (HALO_RT_EXPOSURE: this run's exposure, not saved)
            if let Some(ev100) = options::exposure_override() {
                lighting.exposure_ev100 = ev100;
            }
            lighting
        })
        .insert_resource(MapFile(Some(cache)))
        .add_systems(Startup, (setup_level, setup_camera, setup_ui).chain())
        .add_systems(Update, (start_camera, sync_sky_light))
        // (the sky's cubemaps are built on the CPU, uploaded once and never
        // drawn into, sky::cubemap: Solarik keeps their sampling distribution)
        .insert_resource(SolarikStaticSky)
        .init_resource::<ResetHistory>()
        .insert_resource(ActiveBsp(args.bsp))
        .init_resource::<level::PeriodicTables>()
        .add_systems(Update, level::animate_self_illumination.after(apply_lighting))
        .add_systems(PostUpdate, level::follow_camera.before(TransformSystems::Propagate))
        .add_systems(PostUpdate, reset_history_on_cuts.before(TransformSystems::Propagate))
        .add_systems(PostUpdate, level::sync_traced_visibility.after(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate))
        .add_systems(PostUpdate, level::update_shadow_panes);

    app.add_systems(Update, capture);
    app.init_resource::<CaptureFrames>().add_systems(First, count_capture_frames);
    if !test_resizes().is_empty() {
        app.add_systems(Update, test_resize);
    }
    if std::env::var_os("HALO_RT_CACHE_LOG").is_some() {
        app.add_systems(PostUpdate, log_world_cache);
    }
    // (the CPU's times always, for a capture's note; logged with the GPU's)
    app.add_plugins(cpu_times::CpuTimesPlugin);
    // (the lights in sight of the camera's cluster, for their share of the
    // rays' light samples)
    app.add_systems(Update, clusters::mark_seen_lights);
    if std::env::var_os("HALO_RT_GPU_LOG").is_some() {
        app.add_systems(Last, (log_gpu_times, trace_gpu_times));
    }
    if args.dolly.is_some() {
        app.add_systems(Update, dolly_camera);
    }
    if !test_cameras().is_empty() {
        app.add_systems(Update, test_camera.after(dolly_camera));
    }
    if test_bsp_on(&args) {
        // (the sky by ActiveBsp as follow_bsp_sky takes it bridged by the
        // game's BSP; ahead of apply_lighting so the level's lighting for
        // the new BSP is set in the same frame)
        app.add_systems(Update, (test_bsp, follow_bsp_sky).chain().before(apply_lighting).run_if(resource_exists::<TestBspRoots>));
    } else if !test_bsps().is_empty() {
        warn!("HALO_RT_TEST_BSP is for the level viewer with --bsp <start>; left out");
    }
    if args.screenshot.is_some() {
        app.add_systems(Update, screenshot_and_exit);
    }
    if let Some(mut link) = link {
        link.sync_to_overlay = overlay;
        app.insert_resource(link)
            .add_plugins((bridge::BridgePlugin, lights::DynamicLightsPlugin))
            .add_plugins(bevy::diagnostic::SystemInformationDiagnosticsPlugin)
            .add_systems(PreUpdate, follow_level)
            .add_systems(Update, ((follow_bsp_sky, hide_skyless_dome).chain(), follow_active_bsp))
            .add_systems(Last, log_heartbeat);
        if args.camera.is_some() {
            app.insert_resource(bridge::FollowGame(false));
        }
        if overlay {
            app.add_plugins(overlay::OverlayPlugin);
            if follow_display {
                app.add_plugins(display::DisplayPlugin { initial: initial_display });
            }
            if args.viewer_fog() {
                // (lit fog: the saved choice, F10's, unless given for the run)
                let lit_fog = args.lit_fog.clone().or_else(|| std::env::var("HALO_RT_LIT_FOG").ok());
                let given = fog::read_lit_fog_override(lit_fog.as_deref());
                app.add_plugins(fog::FogPlugin)
                    .insert_resource(fog::LitFog::starting(given, saved.as_ref().map(|s| (s.lit_fog, s.lit_fog_strength))));
                if args.viewer_glass() {
                    app.insert_resource(fog::ViewerWater);
                }
            }
            if args.viewer_decals() {
                app.add_plugins(decals::DecalsPlugin);
            }
            if args.draws_hud() {
                // (the game hands its screen effect over with its HUD)
                app.add_plugins((hud::HudPlugin, screen_effect::ScreenEffectPlugin));
            }
            if args.viewer_effects() {
                app.add_plugins((effects::EffectsPlugin, sprite_lights::SpriteLightsPlugin));
                // (the lens flares are added in the fog pass; without it the
                // game draws them; the weather is laid over the picture in
                // the fog pass too, after the fog as the game draws it, and
                // without the pass stays with the other sprites)
                if args.viewer_fog() {
                    app.add_plugins((lens_flares::LensFlaresPlugin, weather::WeatherPlugin));
                }
            }
        }
    } else if lights::TestLights::asked() || lights::static_lights_on() {
        // (the level viewer: the test lights and the placed objects' static
        // lights alone, as the game's would be)
        app.add_plugins(lights::DynamicLightsPlugin);
    }
    if let Some(game_process) = game_process {
        app.insert_resource(game_process);
    }

    if args.pathtracer {
        app.add_plugins(PathtracingPlugin);
        // (the same lighting as the real-time path, or the reference is of
        // another scene: without these the emitters kept their unscaled
        // emission, the sun and the sky theirs, and b40's shaft rendered near
        // black against the real-time picture)
        app.add_systems(Update, (apply_lighting, apply_level_exposure, follow_camera_sky).chain());
    } else {
        app.add_plugins((options::OptionsPlugin, dynamic_exposure::DynamicExposurePlugin));
        // (F10's tone mapper from the start, before the camera's first
        // frame; HALO_RT_TONEMAP still wins for a run: options::apply_tone_mapper)
        app.insert_resource(options::ToneMapperChoice(saved.as_ref().map(|s| s.tone_mapper).unwrap_or_default()));
        app.insert_resource(dynamic_exposure::DynamicExposureChoice(saved.as_ref().map(|s| s.dynamic_exposure).unwrap_or_default()));
        if let Some(saved) = saved {
            app.insert_resource(options::PendingSettings(saved));
        }
        app.add_systems(
            Update,
            (
                (adjust_lighting.run_if(bridge::not_forwarding), apply_lighting, apply_level_exposure, follow_camera_sky).chain(),
                print_camera.run_if(bridge::not_forwarding),
            ),
        )
            .init_resource::<StatusRates>()
            .add_systems(PostUpdate, (update_control_text, update_performance_text));
        #[cfg(feature = "dlss")]
        app.add_systems(Update, (toggle_dlss_rr, cycle_dlss_quality).run_if(bridge::not_forwarding));
        #[cfg(feature = "dlss")]
        {
            if std::env::var_os("HALO_RT_TEST_DLSS").is_some() {
                app.add_systems(Update, test_dlss_quality);
            }
        }
        #[cfg(feature = "dlss")]
        app.add_plugins(sky_overlay::SkyOverlayPlugin);
    }

    app.run()
}

/// Asks for the lighting's (and DLSS's) saved past frames to be dropped
/// this frame: the level or its active BSP changed, so they no longer show
/// what is there. Camera cuts ask for it themselves (`reset_history_on_cuts`).
#[derive(Resource, Default)]
pub struct ResetHistory(pub bool);

/// Drops the lighting's temporal history (Solarik's reservoirs, the
/// pathtracer's accumulation, DLSS's past frames) at a camera cut or when
/// `ResetHistory` asks: reprojected, they would ghost the old view into the
/// new for a moment. Solarik's world cache is in world space and holds
/// across a cut in the same place, so a cut keeps it (`reset_view`) and only
/// `ResetHistory`, a new level or BSP, drops it as well (`reset`); with
/// `HALO_RT_CUT_KEEPS_CACHE=0` a cut drops it too, as before (a cutscene in
/// one small room, a10's escape pod, came back blotchy for some frames after
/// every cut while the cache refilled). A cut is a jump out of line with the
/// camera's recent motion ([`camera_cuts`]), so a fast flight's steps (The
/// Maw's intro, 5 to 8 metres a game tick) keep the history; the fixed
/// distance alone as before with `HALO_RT_CUT_DISTANCE_ONLY=1`.
/// (`HALO_RT_CUT_LOG=1`: a line for every cut, and for every step past the
/// fixed distance that was let through)
/// (`HALO_RT_TEST_CUT=<from>,<every>[,<count>]`: a cut as the detector's at
/// frame `from` of [`CaptureFrames`] and every `every` frames after, `count`
/// times or without end, for the history's convergence on a frozen scene)
fn reset_history_on_cuts(
    mut reset: ResMut<ResetHistory>,
    mut detector: Local<Option<camera_cuts::CutDetector>>,
    time: Res<Time<Real>>,
    frames: Res<CaptureFrames>,
    camera: Single<(&Transform, Option<&mut SolarikLighting>, Option<&mut Pathtracer>, Option<&mut dynamic_exposure::DynamicExposure>), With<Camera3d>>,
    #[cfg(feature = "dlss")] mut dlss: Query<&mut Dlss<DlssRayReconstructionFeature>, With<Camera3d>>,
) {
    static CUT_LOG: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("HALO_RT_CUT_LOG").is_some());
    let (transform, lighting, pathtracer, exposure) = camera.into_inner();
    let detector = detector.get_or_insert_with(|| camera_cuts::CutDetector::new(std::env::var_os("HALO_RT_CUT_DISTANCE_ONLY").is_some()));
    let step = detector.step(transform.translation, *transform.forward(), time.delta_secs());
    static TEST_CUT: std::sync::LazyLock<Option<(u32, u32, Option<u32>)>> = std::sync::LazyLock::new(|| {
        let value = std::env::var("HALO_RT_TEST_CUT").ok()?;
        let fields: Option<Vec<u32>> = value.split(',').map(|f| f.trim().parse().ok()).collect();
        let parsed = match fields.as_deref() {
            Some(&[from, every]) => Some((from, every.max(1), None)),
            Some(&[from, every, count]) => Some((from, every.max(1), Some(count))),
            _ => None,
        };
        if parsed.is_none() {
            warn!("HALO_RT_TEST_CUT={value:?} isn't <from>,<every>[,<count>]; no test cuts");
        }
        parsed
    });
    let test_cut = TEST_CUT.is_some_and(|(from, every, count)| {
        let frame = frames.0;
        frame >= from && (frame - from) % every == 0 && count.is_none_or(|count| (frame - from) / every < count)
    });
    if *CUT_LOG && test_cut {
        info!("camera cut (test) at frame {}", frames.0);
    }
    let cut = test_cut || step.is_some_and(|step| step.cut.is_some());
    // (which allowance stood)
    let allowance = |step: &camera_cuts::Step| {
        if step.allowed <= camera_cuts::CUT_DISTANCE {
            "the fixed distance"
        } else if step.by_step >= step.by_speed {
            "the longest recent step"
        } else {
            "the recent speed"
        }
    };
    if *CUT_LOG && let Some(step) = step {
        if let Some(rule) = step.cut {
            info!(
                "camera cut ({rule:?}): stepped {:.2} m (allowed {:.2} by {}; recent speed {:.1} m/s allowing {:.2}, longest recent step {:.2} m allowing {:.2}), turned {:.1} degrees",
                step.distance,
                step.allowed,
                allowance(&step),
                step.speed,
                step.by_speed,
                step.longest,
                step.by_step,
                step.angle.to_degrees()
            );
        } else if step.distance > camera_cuts::CUT_DISTANCE {
            info!(
                "camera step let through: stepped {:.2} m past the fixed {:.1} (allowed {:.2} by {}; recent speed {:.1} m/s allowing {:.2}, longest recent step {:.2} m allowing {:.2}{}), turned {:.1} degrees",
                step.distance,
                camera_cuts::CUT_DISTANCE,
                step.allowed,
                allowance(&step),
                step.speed,
                step.by_speed,
                step.longest,
                step.by_step,
                if step.carried_on { ", going on as the last cut's step" } else { "" },
                step.angle.to_degrees()
            );
        }
    }
    if !cut && !reset.0 {
        return;
    }
    // (the next shot at its own exposure at once; not at a change of area
    // alone, where the view goes on)
    if cut && let Some(mut exposure) = exposure {
        exposure.cuts = exposure.cuts.wrapping_add(1);
    }
    static CUT_KEEPS_CACHE: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var("HALO_RT_CUT_KEEPS_CACHE").map_or(true, |v| v != "0"));
    debug!("the lighting's history dropped: {}", if cut { "a camera cut" } else { "the level changed" });
    let full = reset.0 || !*CUT_KEEPS_CACHE;
    reset.0 = false;
    if let Some(mut lighting) = lighting {
        if full {
            lighting.reset = true;
        } else {
            lighting.reset_view = true;
        }
    }
    if let Some(mut pathtracer) = pathtracer {
        pathtracer.reset = true;
    }
    #[cfg(feature = "dlss")]
    for mut dlss in &mut dlss {
        dlss.reset = true;
    }
}

/// The open cache file, consumed by `setup_level`.
#[derive(Resource)]
struct MapFile(Option<CacheFile>);

/// `follow`: in follow mode, the game's display settings as shared before
/// the window is made (`Some(None)`: none yet), [`display::initial_window`].
fn default_plugins(args: &Args, overlay: bool, follow: Option<Option<&halo_bridge::Display>>) -> impl PluginGroup {
    use bevy::render::{
        settings::{Backends, WgpuSettings},
        RenderPlugin,
    };
    let title = format!("Halo RT - {}", args.map());
    // (a scripted capture opens behind the window in use, without taking
    // the keyboard; `HALO_RT_TEST_FOCUS=1`: in front all the same, for a
    // check of what only the window in front shows)
    let focused = args.screenshot.is_none() || std::env::var_os("HALO_RT_TEST_FOCUS").is_some();
    let mut window = Window { title, focused, ..default() };
    // (`HALO_RT_FRAME_LATENCY=n`: the swap chain's frames in flight, wgpu's
    // 2 by default; an A/B for the GPU's idle between frames)
    if let Some(latency) = std::env::var("HALO_RT_FRAME_LATENCY").ok().and_then(|v| v.parse::<u32>().ok()).and_then(std::num::NonZero::new) {
        window.desired_maximum_frame_latency = Some(latency);
    }
    // (`HALO_RT_NO_VSYNC=1`: frames as fast as they come, for timing)
    if std::env::var_os("HALO_RT_NO_VSYNC").is_some() {
        window.present_mode = bevy::window::PresentMode::AutoNoVsync;
    }
    if let Some(settings) = follow {
        // (the game draws at the size the viewer writes, crate::display)
        display::initial_window(&mut window, settings);
    } else if overlay {
        // the game's overlay is drawn at this shape (overlay::WINDOW_SIZE)
        window.resolution = overlay::WINDOW_SIZE.into();
        window.resizable = false;
    }
    DefaultPlugins
        .set(WindowPlugin { primary_window: Some(window), ..default() })
        .set(RenderPlugin {
            render_creation: WgpuSettings {
                // DLSS only works on Vulkan; Solari's ray queries are best
                // supported there too
                backends: Some(Backends::VULKAN),
                ..default()
            }
            .into(),
            ..default()
        })
}

/// The assets a level's meshes and materials go into.
#[derive(bevy::ecs::system::SystemParam)]
struct LevelAssetParams<'w> {
    render_device: Res<'w, RenderDevice>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<StandardMaterial>>,
    environment_materials: ResMut<'w, Assets<HaloEnvironmentMaterial>>,
    transparent_materials: ResMut<'w, Assets<HaloTransparentMaterial>>,
    sky_water: ResMut<'w, Assets<material::SkyWaterMaterial>>,
    water_ripples: ResMut<'w, bevy_solarik::water_ripples::WaterRippleMaterials>,
    pearl_coats: ResMut<'w, bevy_solarik::lommel::PearlCoatMaterials>,
    plain_coats: ResMut<'w, bevy_solarik::lommel::PlainCoatMaterials>,
    glass_grime: ResMut<'w, bevy_solarik::glass_grime::GlassGrimeMaterials>,
    images: ResMut<'w, Assets<Image>>,
    inverse_bindposes: ResMut<'w, Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    neutral_detail: Res<'w, NeutralDetail>,
    glass_sky_mask: Res<'w, material::GlassSkyMaskMaterial>,
    ray_marks: Option<ResMut<'w, bevy_solarik::material_marks::RayMaterialMarks>>,
}

/// The parent of the loaded level's entities.
#[derive(Resource)]
struct LevelRoot(Entity);

fn setup_level(
    mut commands: Commands,
    mut map: ResMut<MapFile>,
    args: Res<Args>,
    overlay: Res<overlay::OverlayMode>,
    settings: Res<LightingSettings>,
    mut params: LevelAssetParams,
) {
    let cache = map.0.take().expect("level loads once");
    let root = commands.spawn((Name::new("level"), Transform::default(), Visibility::default())).id();
    commands.insert_resource(LevelRoot(root));
    load_level(cache, root, &args, overlay.0, &settings, &mut commands, &mut params);
}

/// Loads `cache`'s level under `root`: its BSPs, the lights of its objects
/// (or all its objects, unbridged), its sky and sun; and the resources that
/// describe it (`LevelStats`, `LevelSky`, `SkyCubemap`, `CameraStart`, and
/// bridged, `BridgeLevel`).
fn load_level(
    cache: CacheFile,
    root: Entity,
    args: &Args,
    overlay: bool,
    settings: &LightingSettings,
    commands: &mut Commands,
    params: &mut LevelAssetParams,
) {
    let level_sky = sky::SkyLighting::from_map(&cache, &cache.header.name);
    // (HALO_RT_TEST_LIGHT: lights as if the game had sent them, their tags
    // looked up in this map)
    commands.insert_resource(lights::TestLights::from_env(&cache));
    let cache = std::sync::Arc::new(cache);
    // (covered until it is in place)
    commands.queue(|world: &mut World| {
        if let Some(mut reveal) = world.get_resource_mut::<reveal::LevelReveal>() {
            reveal.restart();
        }
    });
    // (the last level's water panes' ripples)
    params.water_ripples.0.clear();
    let mut assets = LevelAssets {
        meshes: &mut params.meshes,
        materials: &mut params.materials,
        environment_materials: &mut params.environment_materials,
        transparent_materials: &mut params.transparent_materials,
        sky_water: Some(&mut params.sky_water),
        water_ripples: Some(&mut params.water_ripples),
        pearl_coats: Some(&mut params.pearl_coats),
        plain_coats: Some(&mut params.plain_coats),
        glass_grime: Some(&mut params.glass_grime),
        images: &mut params.images,
        inverse_bindposes: &mut params.inverse_bindposes,
        neutral_detail: params.neutral_detail.0.clone(),
        flat_normal: Handle::default(),
    };
    let mut commands = commands;
    assets.flat_normal = assets.images.add(material::flat_normal_image());
    let bc_supported = params.render_device.features().contains(WgpuFeatures::TEXTURE_COMPRESSION_BC);
    let start = std::time::Instant::now();
    let mut builder = LevelBuilder::new(cache.clone(), bc_supported);
    // (HALO_RT_ASYNC_BAKES_ALWAYS: the level's own gunmetal bakes on workers
    // too, to see the placeholders replaced; the bridge sets it for the
    // objects that come later, the viewer never)
    builder.textures.set_async_bakes(std::env::var_os("HALO_RT_ASYNC_BAKES_ALWAYS").is_some());
    builder.root = Some(root);
    builder.glass_sky_mask = Some(params.glass_sky_mask.clone());
    builder.fixture_lights = !args.no_fixture_lights;
    builder.show_light_proxies = args.show_light_proxies;
    builder.matte = args.matte;
    // (the game's overlay has them; but glass and water, when this viewer
    // draws them)
    builder.skip_transparent = overlay && !args.viewer_transparent();
    builder.draw_blended = !overlay || args.viewer_glass();
    // (HALO_RT_TEST_BSP: every BSP, as bridged, the others hidden by
    // test_bsp until their frame)
    let only_bsp = if test_bsp_on(&args) { None } else { args.bsp };
    if let Err(e) = builder.spawn_bsps(only_bsp, !args.pathtracer, &mut commands, &mut assets) {
        error!("loading {}: {e}", cache.header.name);
    }
    // (its terrain's materials for Solarik's soft sun, the last level's
    // let go; inert without SOLARIK_SUN_BLUR or SOLARIK_SUN_TERMINATOR)
    if let Some(marks) = params.ray_marks.as_deref_mut() {
        marks.soft_sun = builder.soft_sun_materials.drain(..).collect();
    }
    // a bridged game places the objects itself; the map still gives the
    // light fixtures' lights
    if (!args.no_objects || args.bridge)
        && let Err(e) = builder.spawn_objects(!args.pathtracer, args.bridge, &mut commands, &mut assets)
    {
        error!("placing objects: {e}");
    }
    // (the static lights of its objects, lights::STATIC_OBJECT_LIGHTS: in the
    // level viewer on the objects it placed, as spawn_objects chose them;
    // bridged on the game's objects, each frame)
    let placements = (!args.bridge && !args.no_objects).then(|| {
        halo_map::objects::placements(&cache)
            .unwrap_or_default()
            .into_iter()
            // (with HALO_RT_TEST_BSP the starting BSP's alone: these don't
            // follow the switch)
            .filter(|p| !p.not_automatic && (p.on_bsp_flags == 0 || builder.loaded_bsps.iter().filter(|&&b| only_bsp.is_some() || args.bsp.is_none_or(|start| start == b)).any(|&b| p.in_bsp(b))))
            .collect::<Vec<_>>()
    });
    commands.insert_resource(lights::StaticLights::from_map(&cache, placements.as_deref()));
    // Each sky with a model, and its cubemaps; the one drawn is the BSP's
    // (its clusters'), the first sky with a model where none says
    let skies = halo_map::sky::skies(&cache).unwrap_or_default();
    let bsp_skies = bsp_sky_indices(&cache);
    let first = skies.iter().position(|s| s.model.and_then(|m| m.datum).is_some());
    let shown = args
        .bsp
        .and_then(|b| bsp_skies.get(b).copied().flatten())
        .filter(|&i| skies.get(i).is_some_and(|s| s.model.and_then(|m| m.datum).is_some()))
        .or(first);
    let mut cubemaps = Vec::new();
    for (index, sky) in skies.iter().enumerate() {
        let Some(model) = sky.model.and_then(|m| m.datum) else {
            cubemaps.push(None);
            continue;
        };
        let visibility = if Some(index) == shown { Visibility::Inherited } else { Visibility::Hidden };
        if let Err(e) = builder.spawn_sky(model, index, visibility, &mut commands, &mut assets) {
            error!("sky: {e}");
        }
        cubemaps.push(match sky::sky_model_cubemap(&cache, model, assets.images) {
            Ok(Some(cubemaps)) => Some(SkyCubemap(cubemaps.lighting, cubemaps.background)),
            Ok(None) => None,
            Err(e) => {
                error!("sky environment map: {e}");
                None
            }
        });
    }
    match shown.and_then(|i| cubemaps.get(i).cloned().flatten()) {
        Some(cubemap) => commands.insert_resource(cubemap),
        None => commands.remove_resource::<SkyCubemap>(),
    }
    commands.insert_resource(SkySelection { bsp_skies, cubemaps, shown });
    if let Some((direction, color, power)) = level_sky.sun {
        commands.spawn((
            Name::new("sun"),
            DirectionalLight {
                color,
                illuminance: power * settings.sun_scale,
                // Solari replaces shadow maps
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::default().looking_to(-direction, Vec3::Y),
            ChildOf(root),
        ));
    }
    commands.insert_resource(LevelSky(level_sky));
    let stats = builder.stats.clone();
    info!(
        "{}: {} bsps ({} triangles), {} objects ({} triangles, {} failed), {} fixture lights, {} meshes, {} emissive, {} transparent ({} not drawn), {} texture failures ({:.2?})",
        stats.map_name,
        stats.bsps,
        stats.triangles,
        stats.objects,
        stats.object_triangles,
        stats.object_failures,
        stats.lights,
        stats.meshes,
        stats.emissive_meshes,
        stats.transparent_meshes,
        stats.skipped_transparent,
        stats.texture_failures,
        start.elapsed()
    );

    // Where the first player starts, facing as they do.
    let start = scenario::player_starts(&cache).ok().and_then(|s| s.into_iter().find(|s| args.bsp.is_none_or(|b| s.bsp_index < 0 || s.bsp_index as usize == b)));
    let transform = match (args.camera, start) {
        (Some([x, y, z, yaw, pitch]), _) => halo_camera([x, y, z], yaw.to_radians(), pitch.to_radians()),
        (None, Some(start)) => {
            let [x, y, z] = start.position;
            info!("player start {x},{y},{z} facing {}", start.facing.to_degrees());
            halo_camera([x, y, z + 0.62], start.facing, 0.0)
        }
        // no start in this BSP: look across it from above its centre
        (None, None) => bsp_overview(&cache, args.bsp.unwrap_or(0)).unwrap_or_else(|| Transform::from_xyz(0.0, 10.0, 0.0)),
    };
    commands.insert_resource(CameraStart(transform));
    commands.insert_resource(stats);
    commands.insert_resource(clusters::LevelClusters(builder.clusters.clone()));
    if test_bsp_on(&args) {
        commands.insert_resource(TestBspRoots(builder.bsp_roots.clone()));
    }

    if args.bridge {
        builder.textures.set_async_bakes(true);
        commands.insert_resource(bridge::BridgeLevel { builder, raster: !args.pathtracer });
    }
}

#[derive(Resource)]
struct CameraStart(Transform);

/// The sky model rendered into cubemaps: the environment light's and the
/// skybox's (see [`sky::SkyModelCubemaps`]).
#[derive(Resource, Clone)]
struct SkyCubemap(Handle<Image>, Handle<Image>);

/// The level's skies: the one each BSP's clusters name (by BSP index), each
/// sky's cubemaps (by sky index, None without a model), and the sky drawn.
#[derive(Resource)]
struct SkySelection {
    bsp_skies: Vec<Option<usize>>,
    cubemaps: Vec<Option<SkyCubemap>>,
    shown: Option<usize>,
}

/// The sky each BSP's clusters name, by BSP index: the one most of them do
/// (a cluster with none is indoors). Halo draws the sky of the camera's
/// cluster; a level's BSPs each name one (a30's two).
fn bsp_sky_indices(cache: &CacheFile) -> Vec<Option<usize>> {
    use halo_map::layout::{structure_bsp, structure_cluster};
    let Ok(references) = halo_map::bsp::references(cache) else { return Vec::new() };
    let count = references.iter().map(|r| r.index as usize + 1).max().unwrap_or(0);
    let mut skies = vec![None; count];
    for reference in &references {
        let Ok(bsp) = halo_map::bsp::Bsp::load(cache, reference) else { continue };
        let Ok(clusters) = bsp.root.block(structure_bsp::CLUSTERS, structure_cluster::SIZEOF) else { continue };
        let mut counts = std::collections::BTreeMap::<usize, usize>::new();
        for cluster in clusters.iter() {
            if let Ok(sky) = usize::try_from(cluster.i16(structure_cluster::SKY_INDEX).unwrap_or(-1)) {
                *counts.entry(sky).or_default() += 1;
            }
        }
        skies[reference.index as usize] = counts.into_iter().max_by_key(|&(_, n)| n).map(|(sky, _)| sky);
    }
    skies
}

/// Bridged: the sky of the BSP the game is in, its model drawn and its
/// cubemaps the camera's environment light and skybox (a30's second half,
/// under its own sky: the first's land and sea, laid out about the first
/// BSP, showed there cut off and out of place).
fn follow_bsp_sky(
    link: Option<Res<bridge::BridgeLink>>,
    active: Res<ActiveBsp>,
    stats: Res<LevelStats>,
    selection: Option<ResMut<SkySelection>>,
    mut commands: Commands,
    mut domes: Query<(&level::SkyIndex, &mut Visibility)>,
    mut cameras: Query<(&mut EnvironmentMapLight, &mut Skybox), With<Camera3d>>,
) {
    let Some(mut selection) = selection else { return };
    // (bridged the game's BSP; in the level viewer, with HALO_RT_TEST_BSP,
    // the active one test_bsp switched to)
    let bsp = match &link {
        Some(link) => {
            let Some(snapshot) = &link.latest else { return };
            if !snapshot.map_name().eq_ignore_ascii_case(&stats.map_name) {
                return;
            }
            usize::try_from(snapshot.structure_bsp_index).ok()
        }
        None => active.0,
    };
    let Some(wanted) = bsp
        .and_then(|b| selection.bsp_skies.get(b).copied().flatten())
        .filter(|&i| selection.cubemaps.get(i).is_some_and(Option::is_some))
    else {
        return;
    };
    if selection.shown == Some(wanted) {
        return;
    }
    info!("the game's BSP {} is under sky {wanted}", bsp.map_or(-1, |b| b as i64));
    selection.shown = Some(wanted);
    for (index, mut visibility) in &mut domes {
        let shown = if index.0 == wanted { Visibility::Inherited } else { Visibility::Hidden };
        if *visibility != shown {
            *visibility = shown;
        }
    }
    let Some(cubemap) = selection.cubemaps[wanted].clone() else { return };
    for (mut environment, mut skybox) in &mut cameras {
        environment.diffuse_map = cubemap.0.clone();
        environment.specular_map = cubemap.0.clone();
        skybox.image = Some(cubemap.1.clone());
    }
    commands.insert_resource(cubemap);
}

/// Bridged: the sky model hidden while the game's camera is in a cluster
/// with no sky ([`bridge::CameraSky::skyless`]), as the game draws none there
/// (structure_visibility.c: `visible_sky_model` only from the camera
/// cluster's sky; its picture is the clear). It was drawn on from the BSP
/// before, and showed through any hole in what is opaque: d40's blast door
/// (`levels\a10\devices\doors\door blast closed`) has a wedge 6 mm wide
/// between its halves at one diagonal of their middle seam, hollow behind,
/// and from BSP 3's corridor, which names no sky, the user saw a short pale
/// line of the Maw's sky model along it (10 December 2026). Now the skybox,
/// dark there already (`follow_camera_sky`), is all that is behind: black,
/// as an interior's windows onto nothing were. Only a hidden or restored
/// dome is written; the sky's light and the rays' sky are not changed.
/// `HALO_RT_SKYLESS_DOME=1` keeps the dome drawn there, the old.
fn hide_skyless_dome(
    selection: Option<Res<SkySelection>>,
    camera_sky: Option<Res<bridge::CameraSky>>,
    mut domes: Query<(&level::SkyIndex, &mut Visibility)>,
) {
    static OLD: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var("HALO_RT_SKYLESS_DOME").is_ok_and(|v| v.trim() == "1"));
    let Some(shown) = selection.and_then(|s| s.shown) else { return };
    let skyless = !*OLD && camera_sky.is_some_and(|sky| sky.skyless);
    for (index, mut visibility) in &mut domes {
        let wanted = if index.0 == shown && !skyless { Visibility::Inherited } else { Visibility::Hidden };
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

fn bsp_overview(cache: &CacheFile, index: usize) -> Option<Transform> {
    let reference = halo_map::bsp::references(cache).ok()?.into_iter().find(|r| r.index == index)?;
    let [x, y, z] = halo_map::bsp::Bsp::load(cache, &reference).ok()?.world_bounds().ok()?;
    let centre = [(x[0] + x[1]) / 2.0, (y[0] + y[1]) / 2.0, (z[0] + z[1]) / 2.0];
    Some(Transform::from_translation(Vec3::from(halo_to_bevy(centre, METERS_PER_WORLD_UNIT))))
}

/// Every 10 seconds, a line in the log: the frames drawn, the game's tick,
/// and how many entities and assets there are, with the process's memory. A
/// freeze shows where they stop; a leak, what grows.
/// (`HALO_RT_GPU_LOG=1`) Every 5 seconds, the GPU time of each render pass
/// Bevy's render diagnostics time (milliseconds, averaged), and their sum.
fn log_gpu_times(store: Res<bevy::diagnostic::DiagnosticsStore>, mut last: Local<Option<std::time::Instant>>) {
    if last.is_some_and(|last| last.elapsed().as_secs_f32() < 5.0) {
        return;
    }
    *last = Some(std::time::Instant::now());
    info!("{}", gpu_times(&store));
    info!("{}", node_cpu_times(&store));
}

/// (`HALO_RT_FRAME_TRACE=<path>` with `HALO_RT_GPU_LOG=1`) A line in
/// `<path>.gpu` for every frame whose GPU pass times came in: the time it
/// was read (the bridge's clock, microseconds), the passes' sum and every
/// pass of a millisecond or more (milliseconds, that frame's own and not
/// the average), to see which pass a stalled frame's time went to.
fn trace_gpu_times(
    store: Res<bevy::diagnostic::DiagnosticsStore>,
    mut file: Local<Option<Option<std::io::BufWriter<std::fs::File>>>>,
    mut last: Local<Option<std::time::Instant>>,
) {
    use std::io::Write;
    let file = file.get_or_insert_with(|| {
        let mut path = std::env::var_os("HALO_RT_FRAME_TRACE")?;
        path.push(".gpu");
        Some(std::io::BufWriter::new(std::fs::File::create(path).ok()?))
    });
    let (Some(file), Some(now)) = (file.as_mut(), halo_bridge::performance_microseconds()) else { return };
    let field = "/elapsed_gpu";
    let times: Vec<(&str, f64, std::time::Instant)> = store
        .iter()
        .filter(|d| d.path().as_str().ends_with(field))
        .filter_map(|d| {
            let m = d.measurement()?;
            Some((d.path().as_str().trim_end_matches(field), m.value, m.time))
        })
        .collect();
    let Some(newest) = times.iter().map(|t| t.2).max() else { return };
    if last.is_some_and(|last| newest <= last) {
        return;
    }
    *last = Some(newest);
    let fresh: Vec<&(&str, f64, std::time::Instant)> = times.iter().filter(|t| newest.duration_since(t.2).as_micros() < 500).collect();
    let is_parent = |name: &str| fresh.iter().any(|(other, _, _)| other.len() > name.len() && other.starts_with(name) && other.as_bytes()[name.len()] == b'/');
    let total: f64 = fresh.iter().filter(|t| !t.0.starts_with("render/frame_gpu") && !is_parent(t.0)).map(|t| t.1).sum();
    let list: Vec<String> = fresh.iter().filter(|t| t.1 >= 1.0).map(|(name, ms, _)| format!("{}={ms:.2}", name.replace(' ', "_"))).collect();
    let _ = writeln!(file, "P {now} {total:.2} {}", list.join(" "));
}

/// The GPU time of each render pass Bevy's render diagnostics time
/// (milliseconds, averaged), and their sum, as a line.
fn gpu_times(store: &bevy::diagnostic::DiagnosticsStore) -> String {
    node_times(store, "/elapsed_gpu", "gpu")
}

/// The same passes' time on the CPU, encoding their commands (the render
/// graph's thread time, the `graph` stretch of the `cpu:` line, split by
/// node as far as the nodes time themselves; submit and present are not in
/// it).
fn node_cpu_times(store: &bevy::diagnostic::DiagnosticsStore) -> String {
    node_times(store, "/elapsed_cpu", "nodes cpu")
}

fn node_times(store: &bevy::diagnostic::DiagnosticsStore, field: &str, label: &str) -> String {
    let mut times: Vec<(String, f64)> = store
        .iter()
        .filter(|d| d.path().as_str().ends_with(field))
        // (not those left from frames long gone: a span timed only on the
        // frames it runs keeps its last average, BLAS builds at load)
        .filter(|d| d.measurement().is_some_and(|m| m.time.elapsed().as_secs_f32() < 1.0))
        .filter_map(|d| Some((d.path().as_str().trim_end_matches(field).to_string(), d.average()?)))
        .collect();
    times.sort_by(|a, b| b.1.total_cmp(&a.1));
    // (the frame's envelope spans are the whole frame, not a part of it; and
    // a span with spans inside it, as the direct lighting pass has its two
    // halves, counts by its parts, not twice)
    let is_parent = |name: &str| times.iter().any(|(other, _)| other.len() > name.len() && other.starts_with(name) && other.as_bytes()[name.len()] == b'/');
    let total: f64 = times.iter().filter(|t| !t.0.starts_with("render/frame_gpu") && !is_parent(&t.0)).map(|t| t.1).sum();
    let list: Vec<String> = times.iter().filter(|t| t.1 >= 0.02).map(|(name, ms)| format!("{name} {ms:.2}")).collect();
    format!("{label} {total:.2} ms: {}", list.join(", "))
}

fn log_heartbeat(world: &World, mut last: Local<Option<std::time::Instant>>) {
    if last.is_some_and(|last| last.elapsed().as_secs_f32() < 10.0) {
        return;
    }
    *last = Some(std::time::Instant::now());
    let frames = world.get_resource::<bevy::diagnostic::FrameCount>().map_or(0, |f| f.0);
    let tick = world.get_resource::<bridge::BridgeLink>().and_then(|l| l.latest.as_ref()).map_or(0, |s| s.game_tick);
    let count = |n: Option<usize>| n.unwrap_or(0);
    let meshes = count(world.get_resource::<Assets<Mesh>>().map(|a| a.len()));
    let images = count(world.get_resource::<Assets<Image>>().map(|a| a.len()));
    let standard = count(world.get_resource::<Assets<StandardMaterial>>().map(|a| a.len()));
    let memory = world
        .get_resource::<bevy::diagnostic::DiagnosticsStore>()
        .and_then(|d| d.get(&bevy::diagnostic::SystemInformationDiagnosticsPlugin::PROCESS_MEM_USAGE))
        .and_then(|d| d.value());
    info!(
        "heartbeat: frame {frames}, tick {tick}, {} entities, {meshes} meshes, {images} images, {standard} materials, memory {:.2} GiB",
        world.entities().count_spawned(),
        memory.unwrap_or(0.0)
    );
}

fn setup_camera(
    mut commands: Commands,
    args: Res<Args>,
    start: Res<CameraStart>,
    level_sky: Res<LevelSky>,
    settings: Res<LightingSettings>,
    sky_cubemap: Option<Res<SkyCubemap>>,
    mut images: ResMut<Assets<Image>>,
    #[cfg(feature = "dlss")] dlss_rr_supported: Option<Res<DlssRayReconstructionSupported>>,
) {
    let mut camera = commands.spawn((
        // (the fog reads the main pass's depth)
        Camera3d { depth_texture_usages: (TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING).into(), ..default() },
        // (inactive for its first frames: start_camera)
        Camera { clear_color: ClearColorConfig::Custom(Color::BLACK), is_active: args.pathtracer, ..default() },
        start.0,
        // Msaa::Off and STORAGE_BINDING main textures are required by Solari
        CameraMainTextureUsages::default().with(TextureUsages::STORAGE_BINDING),
        Msaa::Off,
        Exposure { ev100: settings.exposure_ev100 },
        // (F10's dynamic exposure, off until options says)
        dynamic_exposure::DynamicExposure::default(),
        // (the sky's layers' phase, before Solarik's lighting: no steps, no
        // copies; LevelBuilder::spawn_sky)
        bevy::pbr::ScreenSpaceTransmission { steps: 0, ..default() },
    ));
    if args.pathtracer {
        camera.insert(Pathtracer::default());
    } else {
        // a game's scene never stops changing (lights culled with the view,
        // flashing and moving, its objects in motion): the lighting's history
        // follows it instead of starting over at each change, which left
        // the indirect light in dim rooms smoky (HALO_RT_SCENE_RESETS=1 for
        // Solarik's own, for comparison)
        let dynamic_scene = std::env::var_os("HALO_RT_SCENE_RESETS").is_none();
        camera.insert(SolarikLighting { dynamic_scene, ..default() });
    }
    // a bridged camera follows the game's until F8 detaches it (or, with
    // --camera, starts detached there)
    // (not for a scripted capture, which nothing should move)
    if (!args.bridge || args.camera.is_some()) && args.screenshot.is_none() {
        camera.insert(FreeCamera { walk_speed: 6.0, run_speed: 25.0, ..default() });
    }

    if let Some(sky) = sky_environment(&level_sky, sky_cubemap.as_deref(), &settings, &mut images) {
        camera.insert(sky);
    }

    #[cfg(feature = "dlss")]
    if dlss_rr_supported.is_some() && std::env::var_os("HALO_RT_NO_DLSS").is_none() {
        camera.insert(Dlss::<DlssRayReconstructionFeature>::default());
    }

    // (`HALO_RT_TONEMAP=none`, for measuring: no tone mapping, so a
    // capture's values are the exposed linear light, clipped at 1 and
    // sRGB-encoded by the window's surface, comparable between the realtime
    // view and the path tracer's; Bevy's tonemapping pass then does nothing
    // and the HDR picture goes on to the passes after it. Its dithering is
    // done in that pass, so it goes too. The fog and the screen effects,
    // drawn after it in the display's encoding, then blend over linear
    // values.)
    // (`HALO_RT_TONEMAP=<name>`, for trying the others for a run: Bevy's
    // tone mappers by name, see tonemapping_by_name; the dithering left on.
    // Unset, the camera starts with Camera3d's required default,
    // TonyMcMapface, and options::apply_tone_mapper sets F10's tone mapper
    // row on it (TonyMcMapface unless the user chose ACES, AgX or AgX
    // punchy, the last with a ColorGrading on top); given, it
    // wins over that row for the run, options::tonemap_override.)
    if let Ok(text) = std::env::var("HALO_RT_TONEMAP") {
        match tonemapping_by_name(&text) {
            Some(Tonemapping::None) => {
                camera.insert((Tonemapping::None, DebandDither::Disabled));
                info!("HALO_RT_TONEMAP=none: no tone mapping, the picture linear in light, clipped at 1");
            }
            Some(tonemapping) => {
                camera.insert(tonemapping);
                info!(
                    "HALO_RT_TONEMAP={}: tone mapping {tonemapping:?}{} for this run",
                    text.trim(),
                    if tonemap_name_is_agx_punchy(&text) { " with the punchy grading (options::apply_tone_mapper)" } else { "" }
                );
            }
            None => warn!(
                "HALO_RT_TONEMAP={text}: unknown (none, tony, agx, agx_punchy, aces, blender_filmic, reinhard, reinhard_luminance, somewhat_boring); F10's tone mapper (or the default) kept"
            ),
        }
    }
    if let Some(ev100) = options::exposure_override() {
        info!("HALO_RT_EXPOSURE: exposure EV100 {ev100} for this run (the saved {} kept in the options file)",
            options::SavedSettings::load().map_or_else(|| "default".to_string(), |s| s.lighting.exposure_ev100.to_string()));
    }
}
/// `HALO_RT_TONEMAP`'s tone mapper by name (any case): `none` (for
/// measuring), `tony` (TonyMcMapface, Bevy's default and the camera's
/// without the variable), `agx`, `agx_punchy` (AgX, and
/// options::apply_tone_mapper puts F10's "AgX punchy" grading on the
/// camera: tonemap_name_is_agx_punchy), `aces` (AcesFitted),
/// `blender_filmic`, `reinhard`, `reinhard_luminance`, `somewhat_boring`
/// (SomewhatBoringDisplayTransform). Tony, AgX and Blender's filmic read
/// Bevy's look-up tables (its `tonemapping_luts` feature, on through its
/// default `3d` features). None for any other name.
fn tonemapping_by_name(name: &str) -> Option<Tonemapping> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "none" => Tonemapping::None,
        "tony" => Tonemapping::TonyMcMapface,
        "agx" | "agx_punchy" => Tonemapping::AgX,
        "aces" => Tonemapping::AcesFitted,
        "blender_filmic" => Tonemapping::BlenderFilmic,
        "reinhard" => Tonemapping::Reinhard,
        "reinhard_luminance" => Tonemapping::ReinhardLuminance,
        "somewhat_boring" => Tonemapping::SomewhatBoringDisplayTransform,
        _ => return None,
    })
}

/// Whether a `HALO_RT_TONEMAP` name is `agx_punchy` (any case), AgX with
/// the punchy grading (options::AgxPunch).
fn tonemap_name_is_agx_punchy(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("agx_punchy")
}

/// The camera's environment light and skybox for the level's sky.
fn sky_environment(
    level_sky: &LevelSky,
    sky_cubemap: Option<&SkyCubemap>,
    settings: &LightingSettings,
    images: &mut Assets<Image>,
) -> Option<(EnvironmentMapLight, Skybox)> {
    let (color, power) = level_sky.0.sky?;
    let (cubemap, background) = match sky_cubemap {
        Some(sky) => (sky.0.clone(), sky.1.clone()),
        None => {
            let gradient = sky::gradient_cubemap(color, images);
            (gradient.clone(), gradient)
        }
    };
    Some((
        EnvironmentMapLight {
            diffuse_map: cubemap.clone(),
            specular_map: cubemap.clone(),
            intensity: power * settings.sky_scale,
            ..default()
        },
        Skybox { image: Some(background), brightness: power * settings.sky_scale, ..default() },
    ))
}

/// Bridged: when the game changes level (a new map, the menus, the next
/// game of a multiplayer session), unloads this one and loads the game's.
fn follow_level(
    mut commands: Commands,
    link: Res<bridge::BridgeLink>,
    args: Res<Args>,
    overlay: Res<overlay::OverlayMode>,
    mut settings: ResMut<LightingSettings>,
    mut root: ResMut<LevelRoot>,
    stats: Res<LevelStats>,
    mut objects: ResMut<bridge::BridgeObjects>,
    camera: Single<Entity, With<Camera3d>>,
    mut window: Single<&mut Window, With<bevy::window::PrimaryWindow>>,
    mut params: LevelAssetParams,
    mut failed: Local<Option<String>>,
    mut reset: ResMut<ResetHistory>,
    mut unloadable: ResMut<reveal::UnloadableMap>,
) {
    let Some(snapshot) = &link.latest else { return };
    let map = snapshot.map_name();
    if map.is_empty() || map.eq_ignore_ascii_case(&stats.map_name) || failed.as_deref() == Some(map) {
        return;
    }
    let level_args = Args { map: Some(map.to_string()), ..args.clone() };
    let cache = match level_args.map_path().map_err(|e| e.to_string()).and_then(|p| CacheFile::open(&p).map_err(|e| e.to_string())) {
        Ok(cache) => cache,
        Err(e) => {
            // (the old level stays; the game plays on)
            error!("the game changed to {}, which can't be loaded: {e}", snapshot.scenario_name);
            *failed = Some(map.to_string());
            // (a hold the game keeps for it is released at once)
            unloadable.0 = Some(map.to_string());
            return;
        }
    };
    info!("the game changed level: {} -> {}", stats.map_name, snapshot.scenario_name);
    *failed = None;
    unloadable.0 = None;
    reset.0 = true;
    commands.entity(root.0).despawn();
    objects.clear();
    root.0 = commands.spawn((Name::new("level"), Transform::default(), Visibility::default())).id();
    load_level(cache, root.0, &args, overlay.0, &settings, &mut commands, &mut params);
    window.title = format!("Halo RT - {map}");
    // the camera's sky, once the new level's resources are in
    let camera = *camera;
    commands.queue(move |world: &mut World| {
        let sky = world.resource::<LevelSky>().clone();
        let settings = world.resource::<LightingSettings>().clone();
        let cubemap = world.get_resource::<SkyCubemap>().map(|c| SkyCubemap(c.0.clone(), c.1.clone()));
        let environment =
            world.resource_scope(|_, mut images: Mut<Assets<Image>>| sky_environment(&sky, cubemap.as_ref(), &settings, &mut images));
        let mut camera = world.entity_mut(camera);
        match environment {
            Some(environment) => {
                camera.insert(environment);
            }
            None => {
                camera.remove::<(EnvironmentMapLight, Skybox)>();
            }
        }
    });
    // (applies the emissive levels to the new level's materials)
    settings.set_changed();
}


/// `[`/`]` emissive, `-`/`=` sun, `9`/`0` sky, `,`/`.` exposure.
fn adjust_lighting(
    keys: Res<ButtonInput<KeyCode>>,
    mut settings: ResMut<LightingSettings>,
) {
    let step = 1.25;
    let scale = |up: KeyCode, down: KeyCode, value: &mut f32| {
        if keys.just_pressed(up) {
            *value *= step;
        }
        if keys.just_pressed(down) {
            *value /= step;
        }
    };
    let mut s = settings.clone();
    scale(KeyCode::BracketRight, KeyCode::BracketLeft, &mut s.emissive_scale);
    scale(KeyCode::Equal, KeyCode::Minus, &mut s.sun_scale);
    scale(KeyCode::Digit0, KeyCode::Digit9, &mut s.sky_scale);
    if keys.just_pressed(KeyCode::Period) {
        s.exposure_ev100 += 0.5;
    }
    if keys.just_pressed(KeyCode::Comma) {
        s.exposure_ev100 -= 0.5;
    }
    if keys.any_just_pressed([
        KeyCode::BracketRight,
        KeyCode::BracketLeft,
        KeyCode::Equal,
        KeyCode::Minus,
        KeyCode::Digit0,
        KeyCode::Digit9,
        KeyCode::Period,
        KeyCode::Comma,
    ]) {
        *settings = s;
    }
}

/// Levels lit less than their lights say, by the share of the light left:
/// every light dimmed alike, as a raised exposure.
const LEVEL_DIMMING: [(&str, f32); 1] = [
    // (343 Guilty Spark: a spooky level; play feedback: all its lights down
    // a tenth)
    ("c10", 0.9),
];

/// Levels whose light is not their maps' (by map name, and BSP where only
/// one is meant): the share kept of the sun's and sky's light (`ambient`;
/// the sky itself drawn as it was) and of their lamps' and glowing
/// surfaces' (`lamps`).
/// - Truth and Reconciliation's canyon (a50's first BSP) is night, dark
///   enough in the game to want night vision: its floodlights lit the
///   pale rock round them like day; dimmed, their pools stand out. (The
///   moon and sky lit little of it.) The ship's BSPs keep their lamps.
/// - The Forerunner structures, lit inside by their own light strips, are
///   darker within (play feedback: a30's bridge room bright from its
///   door); the sun lights them outside.
/// - The Maw's interior lights are down a fifth (play feedback of 13
///   November); The Pillar of Autumn, whose shaders and lights it shares,
///   keeps its own as they are.
/// - Keyes's Covenant ship (d20's ship BSPs; see [`D20_SHIP_LAMPS`]).
const LEVEL_LIGHTING: [(&str, Option<usize>, f32, f32); 12] = [
    ("a50", Some(0), 0.12, 0.2),
    ("a30", None, 1.0, FORERUNNER_LAMPS),
    ("b30", None, 1.0, FORERUNNER_LAMPS),
    ("b40", None, 1.0, FORERUNNER_LAMPS),
    ("c10", None, 1.0, FORERUNNER_LAMPS),
    ("c20", None, 1.0, FORERUNNER_LAMPS),
    ("c40", None, 1.0, FORERUNNER_LAMPS),
    ("d40", None, 1.0, D40_LAMPS),
    // (d20's ship: d20_start, d20_muster, d20_hangar, d20_control; BSP 1,
    // d20_exterior, keeps its light)
    ("d20", Some(0), 1.0, D20_SHIP_LAMPS),
    ("d20", Some(2), 1.0, D20_SHIP_LAMPS),
    ("d20", Some(3), 1.0, D20_SHIP_LAMPS),
    ("d20", Some(4), 1.0, D20_SHIP_LAMPS),
];
/// The Forerunner levels' lamps' share (see [`LEVEL_LIGHTING`]).
const FORERUNNER_LAMPS: f32 = 0.4;
/// Keyes's Covenant ship's lamps' share (d20's ship BSPs in
/// [`LEVEL_LIGHTING`]): the user's report of 7 December 2026 ("Can we
/// reduce the general light brightness on the covenant ship in this level
/// by 40%", d20_1796703493954.png). The lamps' share scales the structure's
/// and glowing surfaces' light, the fixtures' lights and their bounce; not
/// the game's dynamic lights, the flashlight or weapon glows.
/// `HALO_RT_LAMPS=d20:1` the old (it beats the table's per-BSP rows).
const D20_SHIP_LAMPS: f32 = 0.6;
/// The Maw's lamps' share (see [`LEVEL_LIGHTING`]; `HALO_RT_LAMPS=d40:1`
/// the old).
const D40_LAMPS: f32 = 0.8;

/// The maps whose animated model glows (flickering, pulsing model lamps:
/// `crate::level::animate_self_illumination`) take their lamps' share, as
/// their still glows do: The Maw's, dimmed with the rest of its lamps. The
/// other levels' keep the full light, as their looks were accepted with it
/// (their share left to the still glows and fixtures).
/// `HALO_RT_MODEL_ILLUMINATION_FULL_LAMPS=1`: none, as before.
const MODEL_GLOWS_TAKING_LAMPS: &[&str] = &["d40"];

/// Whether a map's animated model glows take its lamps' share (see
/// [`MODEL_GLOWS_TAKING_LAMPS`]); the switch read once.
pub(crate) fn model_glows_take_lamps(map: &str) -> bool {
    static FULL: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("HALO_RT_MODEL_ILLUMINATION_FULL_LAMPS").is_some());
    !*FULL && MODEL_GLOWS_TAKING_LAMPS.iter().any(|name| map.eq_ignore_ascii_case(name))
}

/// A level's (ambient, lamps) light in a BSP (see [`LEVEL_LIGHTING`]).
/// (tuning: `HALO_RT_LEVEL_LIGHT=ambient,lamps` for any level, which wins;
/// `HALO_RT_LAMPS=<map>:<share>[,<map>:<share>...]` the lamps' share of the
/// maps named, the ambient left as the table has it: `HALO_RT_LAMPS=d40:1`
/// The Maw's lamps as they were)
fn level_lighting(map: &str, bsp: Option<usize>) -> (f32, f32) {
    use std::sync::LazyLock;
    // (read once: this runs every frame)
    static TUNED: LazyLock<Option<(f32, f32)>> = LazyLock::new(|| {
        let text = std::env::var("HALO_RT_LEVEL_LIGHT").ok()?;
        let (ambient, lamps) = text.split_once(',')?;
        Some((ambient.trim().parse().ok()?, lamps.trim().parse().ok()?))
    });
    static LAMPS_TUNED: LazyLock<Vec<(String, f32)>> = LazyLock::new(|| {
        let text = std::env::var("HALO_RT_LAMPS").unwrap_or_default();
        text.split(',')
            .filter_map(|entry| {
                let (name, share) = entry.split_once(':')?;
                Some((name.trim().to_owned(), share.trim().parse().ok()?))
            })
            .collect()
    });
    TUNED.unwrap_or_else(|| {
        let (ambient, lamps) = table_lighting(map, bsp);
        let lamps = LAMPS_TUNED.iter().find(|(name, _)| map.eq_ignore_ascii_case(name)).map_or(lamps, |&(_, share)| share);
        (ambient, lamps)
    })
}

/// A level's (ambient, lamps) light in a BSP as [`LEVEL_LIGHTING`] has it
/// (no tuning switches).
fn table_lighting(map: &str, bsp: Option<usize>) -> (f32, f32) {
    LEVEL_LIGHTING
        .iter()
        .find(|(name, only, _, _)| map.eq_ignore_ascii_case(name) && only.is_none_or(|only| bsp == Some(only)))
        .map_or((1.0, 1.0), |&(_, _, ambient, lamps)| (ambient, lamps))
}

/// The BSP the level is seen in: the one asked for (`--bsp`), or the
/// bridged game's.
#[derive(Resource, Default)]
pub(crate) struct ActiveBsp(pub(crate) Option<usize>);

/// Bridged: the game's BSP as the active one.
fn follow_active_bsp(link: Option<Res<bridge::BridgeLink>>, stats: Res<LevelStats>, mut active: ResMut<ActiveBsp>) {
    let Some(snapshot) = link.as_ref().and_then(|link| link.latest.as_ref()) else { return };
    if !snapshot.map_name().eq_ignore_ascii_case(&stats.map_name) {
        return;
    }
    let bsp = usize::try_from(snapshot.structure_bsp_index).ok();
    if active.0 != bsp {
        active.0 = bsp;
    }
}

/// The camera's exposure: the settings', raised for a dimmed level
/// ([`LEVEL_DIMMING`]).
fn apply_level_exposure(
    settings: Res<LightingSettings>,
    level: Option<Res<bridge::BridgeLevel>>,
    mut cameras: Query<&mut Exposure>,
) {
    let map = level.as_ref().map_or("", |level| level.builder.stats.map_name.as_str());
    let dimming = LEVEL_DIMMING.iter().find(|(name, _)| map.eq_ignore_ascii_case(name)).map_or(1.0, |&(_, dimming)| dimming);
    let ev100 = settings.exposure_ev100 - dimming.log2();
    for mut exposure in &mut cameras {
        if exposure.ev100 != ev100 {
            exposure.ev100 = ev100;
        }
    }
}

fn apply_lighting(
    settings: Res<LightingSettings>,
    stats: Res<LevelStats>,
    active_bsp: Res<ActiveBsp>,
    level_sky: Res<LevelSky>,
    surfaces: Query<(Ref<EmissiveSurface>, &MeshMaterial3d<StandardMaterial>, Has<level::GameLightEmitter>)>,
    environment_surfaces: Query<(Ref<EmissiveSurface>, &MeshMaterial3d<HaloEnvironmentMaterial>)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut environment_materials: ResMut<Assets<HaloEnvironmentMaterial>>,
    mut suns: Query<&mut DirectionalLight>,
    mut cameras: Query<(Option<&mut EnvironmentMapLight>, Option<&mut Skybox>)>,
    mut point_lights: Query<(Ref<LightSource>, &mut PointLight)>,
    mut spot_lights: Query<(Ref<LightSource>, &mut SpotLight)>,
) {
    // (the level's own: see LEVEL_LIGHTING)
    let (ambient, lamps) = level_lighting(&stats.map_name, active_bsp.0);
    let emissive_scale = settings.emissive_scale * lamps;
    // (and the lights made since: a level's fixtures' spot lights)
    let changed = settings.is_changed() || stats.is_changed() || active_bsp.is_changed();
    for (source, mut light) in &mut point_lights {
        if changed || source.is_added() {
            (light.color, light.intensity) = source.color_and_intensity(emissive_scale);
        }
    }
    for (source, mut light) in &mut spot_lights {
        if changed || source.is_added() {
            (light.color, light.intensity) = source.color_and_intensity(emissive_scale);
        }
    }
    let emissive = |surface: &EmissiveSurface| {
        let radiance = surface.radiance * emissive_scale;
        LinearRgba::rgb(radiance.x, radiance.y, radiance.z)
    };
    // (and the surfaces made since: the game's objects, spawned as they
    // appear, whose shaders the level doesn't share kept no emission and lit
    // nothing, c20's holograms)
    // (a game light's stand-in at the emissive scale alone, as the game's
    // lights: level::GameLightEmitter)
    for (surface, material, game_light) in &surfaces {
        if (changed || surface.is_added()) && let Some(mut material) = materials.get_mut(&material.0) {
            material.emissive = if game_light {
                let radiance = surface.radiance * settings.emissive_scale;
                LinearRgba::rgb(radiance.x, radiance.y, radiance.z)
            } else {
                emissive(&surface)
            };
        }
    }
    for (surface, material) in &environment_surfaces {
        if (changed || surface.is_added()) && let Some(mut material) = environment_materials.get_mut(&material.0) {
            material.base.emissive = emissive(&surface);
        }
    }
    if !changed {
        return;
    }
    // (the environment shaders' sheen in the same units: level::sheen)
    level::update_sheen_units(emissive_scale, &mut environment_materials);
    if let Some((_, _, power)) = level_sky.0.sun {
        for mut sun in &mut suns {
            sun.illuminance = power * settings.sun_scale * ambient;
        }
    }
    for (environment, skybox) in &mut cameras {
        if let Some((_, power)) = level_sky.0.sky {
            if let Some(mut environment) = environment {
                environment.intensity = power * settings.sky_scale * ambient;
            }
            if let Some(mut skybox) = skybox {
                skybox.brightness = power * settings.sky_scale;
            }
        }
    }
}

/// The camera's skybox dark where the game's camera is in a cluster with no
/// sky, as the game draws none there, or where the fog pass draws the game's
/// clear under the picture of a level whose sky has no model (b40's)
/// ([`bridge::CameraSky`]); the sky's light is left as it is. Again whenever
/// a skybox changes or is put on anew (a level change's, `apply_lighting`'s
/// brightness after a BSP switch), which came back lit.
///
/// Dark too wherever a sky model is drawn (a [`level::SkyDome`] shown): the
/// game draws its sky model over its cleared picture, black or the fog's
/// colour, and the skybox behind the layers, the CPU composite of the same
/// layers seen from the model's origin (`SkyModelCubemaps::background`),
/// showed a second copy of the sky beside the drawn one wherever the camera
/// was away from the origin, as the model's parts moved by parallax and the
/// composite did not, and its stars added over a copy of themselves (a10's
/// opening in space: the moon twice, close together). Only the skybox: the
/// sky's light and what the rays see of the sky keep the `lighting` cubemap.
/// `HALO_RT_SKY_BACKDROP=1` the composite shown behind the layers, the old.
/// Checked every frame, so that it holds through a level change, a BSP's
/// sky (`follow_bsp_sky`) and `apply_lighting`'s brightness.
fn follow_camera_sky(
    settings: Res<LightingSettings>,
    level_sky: Res<LevelSky>,
    camera_sky: Option<Res<bridge::CameraSky>>,
    domes: Query<&Visibility, With<level::SkyDome>>,
    mut skyboxes: Query<&mut Skybox>,
) {
    let Some((_, power)) = level_sky.0.sky else { return };
    let camera_dark = camera_sky.as_ref().is_some_and(|sky| sky.none || sky.clear);
    let dome_shown = domes.iter().any(|visibility| *visibility != Visibility::Hidden);
    let brightness = skybox_brightness(power * settings.sky_scale, camera_dark, dome_shown, sky_backdrop());
    for mut skybox in &mut skyboxes {
        if skybox.brightness != brightness {
            skybox.brightness = brightness;
        }
    }
}

/// The camera's skybox's brightness: `lit` (the sky's power at the user's
/// scale), or none where the game's camera sees no sky or the clear
/// (`camera_dark`, [`bridge::CameraSky`]), or where a sky model is drawn
/// over it (`dome_shown`) unless the composite is wanted behind it
/// (`backdrop`, `HALO_RT_SKY_BACKDROP=1`, the old). See [`follow_camera_sky`].
fn skybox_brightness(lit: f32, camera_dark: bool, dome_shown: bool, backdrop: bool) -> f32 {
    if camera_dark || (dome_shown && !backdrop) { 0.0 } else { lit }
}

/// `HALO_RT_SKY_BACKDROP=1`: the sky model's composite cubemap shown behind
/// its drawn layers, the old (see [`follow_camera_sky`]). Read once.
fn sky_backdrop() -> bool {
    static BACKDROP: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| sky_backdrop_from(std::env::var("HALO_RT_SKY_BACKDROP").ok().as_deref()));
    *BACKDROP
}

fn sky_backdrop_from(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

/// Solarik lights the rays that leave the level from `SolarikSkyLight`,
/// where Solari took the camera's environment light: it gets the same
/// cubemap and intensity (none without one). A change of either rebuilds
/// its sampling distribution, kept otherwise (`SolarikStaticSky`).
fn sync_sky_light(
    mut commands: Commands,
    camera: Query<Option<Ref<EnvironmentMapLight>>, With<Camera3d>>,
    sky: Option<Res<SolarikSkyLight>>,
) {
    let Some(environment) = camera.iter().next() else { return };
    match environment {
        Some(environment) if environment.is_changed() || sky.as_ref().is_none_or(|s| s.image.is_none()) => {
            commands.insert_resource(SolarikSkyLight {
                image: Some(environment.specular_map.clone()),
                intensity: environment.intensity,
            });
        }
        None if sky.is_some_and(|s| s.image.is_some()) => commands.insert_resource(SolarikSkyLight { image: None, intensity: 1.0 }),
        _ => {}
    }
}

/// The camera as a `--camera` argument.
fn camera_argument(camera: &Transform) -> String {
    let p = camera.translation / METERS_PER_WORLD_UNIT;
    let f = camera.forward();
    // Bevy (x, y, z) is Halo (x, -z, y)
    let (hx, hy, hz) = (f.x, -f.z, f.y);
    let yaw = hy.atan2(hx).to_degrees();
    let pitch = hz.clamp(-1.0, 1.0).asin().to_degrees();
    format!("--camera {:.2},{:.2},{:.2},{yaw:.1},{pitch:.1}", p.x, -p.z, p.y)
}

/// P: log the camera as a `--camera` argument.
fn print_camera(keys: Res<ButtonInput<KeyCode>>, camera: Single<&Transform, With<Camera3d>>) {
    if keys.just_pressed(KeyCode::KeyP) {
        info!("{}", camera_argument(&camera));
    }
}

/// F9, in play too: save the window's picture (in `captures` beside the
/// program) and log where it was taken, in the log and a `.txt` beside it:
/// the level, the game's tick and the camera, as a `--camera` argument; and
/// the frame's times, the CPU's and the GPU's by pass (for a slow place:
/// play feedback's dips, which no scripted run had staged), with a game its
/// rates and its log's last timing lines ([`capture_game_log`]), and in
/// follow mode the display's line ([`display::DisplayState::note_line`]). Also at the
/// frames of `HALO_RT_CAPTURE_FRAME` ([`capture_frames`]).
#[allow(clippy::too_many_arguments)]
fn capture(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    camera: Single<(&Transform, Option<&dynamic_exposure::DynamicExposure>), With<Camera3d>>,
    link: Option<Res<bridge::BridgeLink>>,
    diagnostics: Option<Res<bevy::diagnostic::DiagnosticsStore>>,
    shown_lights: Option<Res<lights::ShownLights>>,
    test_lights: Option<Res<lights::TestLights>>,
    static_lights: Option<Res<lights::StaticLights>>,
    bridge_level: Option<Res<bridge::BridgeLevel>>,
    frames: Res<CaptureFrames>,
    rates: Option<Res<StatusRates>>,
    display: Option<Res<display::DisplayState>>,
) {
    use bevy::render::view::screenshot::Screenshot;
    if !keys.just_pressed(KeyCode::F9) && !capture_frames().contains(&frames.0) {
        return;
    }
    let directory = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("captures")))
        .unwrap_or_else(|| PathBuf::from("captures"));
    if let Err(error) = std::fs::create_dir_all(&directory) {
        warn!("capture: can't make {}: {error}", directory.display());
        return;
    }
    let (camera, exposure) = camera.into_inner();
    let game = link.as_ref().and_then(|link| link.latest.as_ref());
    let level = game.and_then(|g| g.scenario_name.rsplit('\\').next()).filter(|l| !l.is_empty()).unwrap_or("viewer").to_string();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let path = directory.join(format!("{level}_{stamp}.png"));
    let place = format!("{level} at tick {}, {}", game.map_or(0, |g| g.game_tick), camera_argument(camera));
    info!("capture: {} - {place}", path.display());
    // (and beside it: a packaged run's log goes nowhere)
    let times = [cpu_times::latest(), diagnostics.as_deref().map(gpu_times), diagnostics.as_deref().map(node_cpu_times)]
        .into_iter()
        .flatten();
    // (and the lights and objects about the camera: a capture of a lighting
    // problem names its source)
    let sources = capture_sources(camera.translation, game, shown_lights.as_deref(), test_lights.as_deref(), static_lights.as_deref(), bridge_level.as_deref());
    // (and with a game, its rates as the status line has them and its own
    // log's last timing lines: a slow place compared with before)
    let rates = game.zip(rates.as_deref()).map(|(game, rates)| {
        format!(
            "rates: tick {}, {} game frames/s, {} drawn/s, window {}",
            game.game_tick,
            rates.game,
            rates.drawn,
            if rates.unfocused { "unfocused" } else { "focused" }
        )
    });
    let game_log = if game.is_some() { capture_game_log() } else { Vec::new() };
    let note: String = std::iter::once(place.clone())
        .chain(rates)
        // (HALO_RT_PLAY_TRACE's folder and clock: the capture's moment in its traces)
        .chain(play_trace::note_line())
        // (follow mode's display: crate::display)
        .chain(display.map(|display| display.note_line()))
        .chain(exposure.and_then(dynamic_exposure::DynamicExposure::note_line))
        .chain(times)
        .chain(game_log)
        .chain(sources)
        .map(|line| line + "\n")
        .collect();
    if let Err(error) = std::fs::write(path.with_extension("txt"), note) {
        warn!("capture: can't write where it was taken: {error}");
    }
    commands.spawn(Screenshot::primary_window()).observe(save_in_background(path));
}

/// The capture's picture saved on a thread of its own: Bevy's `save_to_disk`
/// encodes the PNG on the main thread, 28 to 39 ms at 2560x1440, and that
/// frame's stall made the picture jump a few frames about 0.1 s after every
/// F9 (the user's play trace of 9 December 2026: the only long viewer frames
/// while driving were the twelve captures', each followed by a step of two or
/// three game frames; docs/delta-time-plan.md). Only the conversion of an
/// 8-bit window's pixels stays here; a floating-point picture is saved as
/// before. `HALO_RT_CAPTURE_SYNC=1`: the old, saved on the main thread.
fn save_in_background(path: PathBuf) -> impl FnMut(On<bevy::render::view::screenshot::ScreenshotCaptured>) {
    use bevy::render::render_resource::TextureFormat;
    let sync = std::env::var_os("HALO_RT_CAPTURE_SYNC").is_some_and(|v| v != "0");
    let mut on_main = bevy::render::view::screenshot::save_to_disk(path.clone());
    move |captured: On<bevy::render::view::screenshot::ScreenshotCaptured>| {
        let eight_bit = matches!(
            captured.image.texture_descriptor.format,
            TextureFormat::Bgra8UnormSrgb | TextureFormat::Bgra8Unorm | TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm
        );
        if sync || !eight_bit {
            on_main(captured);
            return;
        }
        let image = captured.image.clone();
        let path = path.clone();
        std::thread::spawn(move || match image.try_into_dynamic() {
            Ok(picture) => {
                if let Err(error) = picture.to_rgb8().save(&path) {
                    warn!("capture: can't save {}: {error}", path.display());
                }
            }
            Err(error) => warn!("capture: can't convert the picture: {error}"),
        });
    }
}

/// The frames (as [`CaptureFrames`] counts them, `--screenshot-from`'s)
/// at which [`capture`] acts as if F9 had been pressed, for checking the
/// capture's note in a scripted run with nobody at the keyboard:
/// `HALO_RT_CAPTURE_FRAME=<n>[,<n>...]`; none unset. Read once.
fn capture_frames() -> &'static [u32] {
    static FRAMES: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    FRAMES.get_or_init(|| {
        std::env::var("HALO_RT_CAPTURE_FRAME")
            .unwrap_or_default()
            .split(',')
            .filter_map(|frame| frame.trim().parse().ok())
            .collect()
    })
}

/// The window's sizes (physical pixels) set at frames of [`CaptureFrames`],
/// for checking what a change of the window's size does (as a drag to a
/// monitor of another scale) with one monitor and nobody at the mouse:
/// `HALO_RT_TEST_RESIZE=<frame>:<width>x<height>[,...]`; an entry that
/// doesn't parse is left out with a warning. Read once.
fn test_resizes() -> &'static [(u32, u32, u32)] {
    static RESIZES: std::sync::OnceLock<Vec<(u32, u32, u32)>> = std::sync::OnceLock::new();
    RESIZES.get_or_init(|| {
        let parse = |entry: &str| {
            let (frame, size) = entry.split_once(':')?;
            let (width, height) = size.split_once(['x', 'X'])?;
            let (width, height) = (width.trim().parse::<u32>().ok()?, height.trim().parse::<u32>().ok()?);
            Some((frame.trim().parse().ok()?, width, height)).filter(|_| width > 0 && height > 0)
        };
        std::env::var("HALO_RT_TEST_RESIZE")
            .unwrap_or_default()
            .split(',')
            .filter(|entry| !entry.trim().is_empty())
            .filter_map(|entry| {
                let resize = parse(entry);
                if resize.is_none() {
                    warn!("HALO_RT_TEST_RESIZE: {entry:?} isn't <frame>:<width>x<height>, left out");
                }
                resize
            })
            .collect()
    })
}

/// `HALO_RT_TEST_RESIZE`'s sizes at their frames ([`test_resizes`]; a set
/// size applies although the window isn't resizable by hand).
fn test_resize(frames: Res<CaptureFrames>, mut window: Single<&mut Window, With<bevy::window::PrimaryWindow>>) {
    for &(frame, width, height) in test_resizes() {
        if frame == frames.0 {
            info!("test resize at frame {frame}: {width}x{height}");
            window.resolution.set_physical_resolution(width, height);
        }
    }
}

/// The camera's places set at frames of [`CaptureFrames`], for a scripted
/// jump into a part of the level the lighting has not seen (as NRC's first
/// seconds in a new room): `HALO_RT_TEST_CAMERA=<frame>:<x,y,z,yaw,pitch>[;...]`,
/// the place as `--camera` takes it (Halo world units and degrees); an entry
/// that doesn't parse is left out with a warning. Read once.
fn test_cameras() -> &'static [(u32, [f32; 5])] {
    static CAMERAS: std::sync::OnceLock<Vec<(u32, [f32; 5])>> = std::sync::OnceLock::new();
    CAMERAS.get_or_init(|| {
        let parse = |entry: &str| {
            let (frame, place) = entry.split_once(':')?;
            Some((frame.trim().parse().ok()?, parse_camera(place).ok()?))
        };
        std::env::var("HALO_RT_TEST_CAMERA")
            .unwrap_or_default()
            .split(';')
            .filter(|entry| !entry.trim().is_empty())
            .filter_map(|entry| {
                let camera = parse(entry);
                if camera.is_none() {
                    warn!("HALO_RT_TEST_CAMERA: {entry:?} isn't <frame>:<x,y,z[,yaw,pitch]>, left out");
                }
                camera
            })
            .collect()
    })
}

/// `HALO_RT_TEST_CAMERA`'s places at their frames ([`test_cameras`]), set as
/// `--camera` sets the start; the free camera's yaw and pitch (and its
/// speed) follow, so the jump sticks. (With `--dolly` the sway keeps the
/// start it took and takes the camera back to it the next frame.)
fn test_camera(
    frames: Res<CaptureFrames>,
    mut camera: Single<(&mut Transform, Option<&mut FreeCameraState>), With<Camera3d>>,
) {
    for &(frame, [x, y, z, yaw, pitch]) in test_cameras() {
        if frame != frames.0 {
            continue;
        }
        info!("test: camera to {x},{y},{z},{yaw},{pitch} at frame {frame}");
        let (transform, state) = &mut *camera;
        **transform = halo_camera([x, y, z], yaw.to_radians(), pitch.to_radians());
        if let Some(state) = state {
            // (as the controller reads them when it starts)
            let (yaw, pitch, _roll) = transform.rotation.to_euler(EulerRot::YXZ);
            state.yaw = yaw;
            state.pitch = pitch;
            state.velocity = Vec3::ZERO;
            state.rotation_curve = None;
        }
    }
}

/// The level viewer's switches of structure BSP at frames of
/// [`CaptureFrames`], for a game's switch (a10's 1 to 2, b40's 0 to 4)
/// without the game: `HALO_RT_TEST_BSP=<frame>:<bsp>[;...]`, with `--bsp`
/// the starting one; an entry that doesn't parse is left out with a
/// warning. Read once.
fn test_bsps() -> &'static [(u32, usize)] {
    static BSPS: std::sync::OnceLock<Vec<(u32, usize)>> = std::sync::OnceLock::new();
    BSPS.get_or_init(|| {
        let parse = |entry: &str| {
            let (frame, bsp) = entry.split_once(':')?;
            Some((frame.trim().parse().ok()?, bsp.trim().parse().ok()?))
        };
        std::env::var("HALO_RT_TEST_BSP")
            .unwrap_or_default()
            .split(';')
            .filter(|entry| !entry.trim().is_empty())
            .filter_map(|entry| {
                let switch = parse(entry);
                if switch.is_none() {
                    warn!("HALO_RT_TEST_BSP: {entry:?} isn't <frame>:<bsp>, left out");
                }
                switch
            })
            .collect()
    })
}

/// Whether `HALO_RT_TEST_BSP` acts: entries given, in the level viewer (a
/// bridged game switches by itself) with `--bsp` to start in.
fn test_bsp_on(args: &Args) -> bool {
    !test_bsps().is_empty() && args.bsp.is_some() && !args.bridge
}

/// `HALO_RT_TEST_BSP`'s switches ([`test_bsps`]), as a game's switch is
/// taken (`bridge::sync_active_bsp`): the BSP's root and its placed objects
/// shown and the others hidden, [`ActiveBsp`] (the level's lighting, the
/// clusters' light selection and, by `follow_bsp_sky`, the sky follow it),
/// the lighting's history dropped and NRC told the scene changed. The first
/// run shows `--bsp`'s alone (every BSP was spawned).
fn test_bsp(
    frames: Res<CaptureFrames>,
    roots: Res<TestBspRoots>,
    mut active: ResMut<ActiveBsp>,
    mut reset: ResMut<ResetHistory>,
    mut visibility: Query<&mut Visibility>,
    fixtures: Query<(Entity, &level::OnBsps)>,
    mut started: Local<bool>,
    mut commands: Commands,
) {
    if !std::mem::replace(&mut *started, true)
        && let Some(start) = active.0
    {
        bridge::show_bsp(start, &roots.0, &mut visibility, &fixtures);
    }
    for &(frame, bsp) in test_bsps() {
        if frame != frames.0 {
            continue;
        }
        if !roots.0.iter().any(|&(index, _)| index == bsp) {
            warn!("HALO_RT_TEST_BSP: the level has no BSP {bsp}; frame {frame} left out");
            continue;
        }
        info!("test: BSP {bsp} at frame {frame}");
        bridge::show_bsp(bsp, &roots.0, &mut visibility, &fixtures);
        active.0 = Some(bsp);
        reset.0 = true;
        level::nrc_scene_changed(&mut commands);
    }
}

/// The BSPs' roots for [`test_bsp`] (by BSP index), from the level's
/// builder.
#[derive(Resource)]
struct TestBspRoots(Vec<(usize, Entity)>);

/// How much of the end of the game's log a capture's note reads (bytes).
const CAPTURE_GAME_LOG_BYTES: u64 = 64 * 1024;

/// The capture note's tail of the game's own log
/// (`bridge::game_log_path`): `game log (last lines):` and its last 12 lines
/// of frame timing or overlay pacing, or with none its last 6 lines, each
/// cut to 400 characters; `(not readable)` when it can't be read.
fn capture_game_log() -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut lines = vec!["game log (last lines):".to_string()];
    let tail = std::fs::File::open(bridge::game_log_path()).and_then(|mut file| {
        let length = file.seek(SeekFrom::End(0))?;
        let start = length.saturating_sub(CAPTURE_GAME_LOG_BYTES);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok((String::from_utf8_lossy(&bytes).into_owned(), start > 0))
    });
    let Ok((text, cut)) = tail else {
        lines.push("  (not readable)".to_string());
        return lines;
    };
    // (the first line, read from its middle, left out)
    let all: Vec<&str> = text.lines().skip(usize::from(cut)).collect();
    let timing: Vec<&str> = all.iter().copied().filter(|line| line.contains("frame timing:") || line.contains("overlay pacing:")).collect();
    let chosen = if timing.is_empty() { &all[all.len().saturating_sub(6)..] } else { &timing[timing.len().saturating_sub(12)..] };
    lines.extend(chosen.iter().map(|line| format!("  {}", line.chars().take(400).collect::<String>())));
    lines
}

/// The most lights, and objects, a capture's note lists.
const CAPTURE_MOST_LINES: usize = 64;
/// How near the camera (metres) the objects a capture's note lists are.
const CAPTURE_OBJECTS_NEAR: f32 = 10.0;

/// The capture note's lights and objects: `lights: N` and a line for each
/// light the scene took from the game this frame (its projectiles' and
/// contrails' glows and the test lights with them), nearest first, as the
/// game sent it (Halo's world units, as `--camera` and `HALO_RT_TEST_LIGHT`)
/// and as it was built; then `objects near: N` and a line for each game
/// object within [`CAPTURE_OBJECTS_NEAR`] of the camera, nearest first, with
/// what the bridge says of it (`(level viewer)` with no game). Each list at
/// most [`CAPTURE_MOST_LINES`], the rest counted.
fn capture_sources(
    camera: Vec3,
    game: Option<&halo_bridge::Snapshot>,
    shown: Option<&lights::ShownLights>,
    test: Option<&lights::TestLights>,
    statics: Option<&lights::StaticLights>,
    level: Option<&bridge::BridgeLevel>,
) -> Vec<String> {
    let tag_name = |datum: u32| level.and_then(|level| level.builder.cache.tag(datum).ok()).map(|tag| tag.name.clone());
    let objects = game.map_or(&[][..], |game| game.objects.as_slice());
    let place = |position: [f32; 3]| Vec3::from(halo_to_bevy(position, METERS_PER_WORLD_UNIT));
    let mut lines = Vec::new();
    let mut shown: Vec<&lights::ShownLight> = shown.map_or_else(Vec::new, |shown| shown.0.iter().collect());
    shown.sort_by(|a, b| place(a.light.position).distance(camera).total_cmp(&place(b.light.position).distance(camera)));
    lines.push(format!("lights: {}", shown.len()));
    for light in shown.iter().take(CAPTURE_MOST_LINES) {
        let tag = tag_name(light.light.definition_index)
            .or_else(|| test.and_then(|test| test.name(light.light.definition_index)).map(str::to_string))
            .or_else(|| statics.and_then(|statics| statics.name(light.light.definition_index)).map(str::to_string));
        // (a test light has no object; the game's first-person models carry
        // made-up indices, `0xFFFF0000 | slot`, which no light's object is)
        let object = objects
            .iter()
            .filter(|_| !light.test)
            .find(|object| object.flags & halo_bridge::OBJECT_MODEL == 0 && object.object_index == light.light.object_index)
            .and_then(|object| tag_name(object.definition_index));
        lines.push(format!("  {}", light.note(camera, tag.as_deref(), object.as_deref())));
    }
    if shown.len() > CAPTURE_MOST_LINES {
        lines.push(format!("  ({} more left out)", shown.len() - CAPTURE_MOST_LINES));
    }
    if game.is_none() {
        lines.push("objects near: (level viewer)".to_string());
        return lines;
    }
    let mut near: Vec<(f32, &halo_bridge::Object)> = objects
        .iter()
        .map(|object| (place(object.bounding_center).distance(camera), object))
        .filter(|(distance, _)| *distance <= CAPTURE_OBJECTS_NEAR)
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines.push(format!("objects near: {}", near.len()));
    for (distance, object) in near.iter().take(CAPTURE_MOST_LINES) {
        let [x, y, z] = object.bounding_center;
        let [a, b, c, d] = object.function_values;
        // (Halo's object types)
        let kind = ["biped", "vehicle", "weapon", "equipment", "garbage", "projectile", "scenery", "machine", "control", "light fixture", "placeholder", "sound scenery"]
            .get(object.kind as usize)
            .copied()
            .unwrap_or("?");
        let mut state = Vec::new();
        if object.flags & halo_bridge::OBJECT_MODEL != 0 {
            state.push("a model (first-person weapon or hands)");
        }
        if object.flags & halo_bridge::OBJECT_FIRST_PERSON_BODY != 0 {
            state.push("first-person body");
        } else if object.flags & halo_bridge::OBJECT_FIRST_PERSON != 0 {
            state.push("first person");
        }
        if object.flags & halo_bridge::OBJECT_HIDDEN != 0 {
            state.push("hidden");
        }
        if object.object_flags & halo_bridge::OBJECT_OUTSIDE_OF_MAP != 0 {
            state.push("outside the map");
        }
        let parent = if object.parent_index == u32::MAX { "none".to_string() } else { format!("{:#010x}", object.parent_index) };
        lines.push(format!(
            "  {distance:.2} m | at {x:.3},{y:.3},{z:.3} | radius {:.3} | {kind} | tag {} | object {:#010x} | parent {parent} | cluster {} | functions {a:.2},{b:.2},{c:.2},{d:.2} | camouflage {:.2} | {}",
            object.bounding_radius,
            tag_name(object.definition_index).unwrap_or_else(|| format!("{:#010x}", object.definition_index)),
            object.object_index,
            object.location_cluster,
            object.active_camouflage,
            if state.is_empty() { "shown".to_string() } else { state.join(", ") },
        ));
    }
    if near.len() > CAPTURE_MOST_LINES {
        lines.push(format!("  ({} more left out)", near.len() - CAPTURE_MOST_LINES));
    }
    lines
}

/// Frames the camera waits before it starts rendering. DLSS creates its
/// feature (on the camera's first frame) with GPU work wgpu does not track;
/// done while the window's surface is first configured, wgpu's wait for an
/// idle queue fails ("Failed to wait for GPU to come idle") and the app
/// stops. A moment later the surface has settled. (Adding DLSS to a camera
/// that already renders is not enough: it stays off.)
const CAMERA_START_FRAME: u32 = 30;

fn start_camera(mut frames: Local<u32>, mut camera: Single<&mut Camera, With<SolarikLighting>>) {
    *frames += 1;
    if *frames == CAMERA_START_FRAME {
        camera.is_active = true;
    }
}

/// Frames in one forward-and-back sweep of `--dolly` (`HALO_RT_DOLLY_PERIOD`
/// for another: a long one with a long reach is a flight, the mid-sweep spot
/// reached fresh each time after its cache cells have died).
const DOLLY_PERIOD: u32 = 120;

fn dolly_period() -> u32 {
    std::env::var("HALO_RT_DOLLY_PERIOD").ok().and_then(|v| v.trim().parse().ok()).filter(|&p: &u32| p > 0).unwrap_or(DOLLY_PERIOD)
}

/// Frames since the app started, as `--screenshot` and `--dolly` count them
/// (one count, so a capture's frame is the dolly's).
#[derive(Resource, Default)]
pub(crate) struct CaptureFrames(pub(crate) u32);

fn count_capture_frames(mut frames: ResMut<CaptureFrames>) {
    frames.0 += 1;
}

/// `HALO_RT_CACHE_LOG`: Solarik's world cache counters every 40 frames
/// (diagnostics for the interiors' slow drift); a number, every that many.
/// (The counters are read back from the GPU a few frames late.)
fn log_world_cache(frames: Res<CaptureFrames>, diagnostics: Res<DiagnosticsStore>) {
    static EVERY: std::sync::LazyLock<u32> =
        std::sync::LazyLock::new(|| std::env::var("HALO_RT_CACHE_LOG").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 1).unwrap_or(40));
    if frames.0 % *EVERY != 0 {
        return;
    }
    let mut line = format!("cache {}:", frames.0);
    for name in ["world_cache_active_cells_count", "world_cache_selected_cells", "world_cache_unlit_cells", "world_cache_selected_unlit", "world_cache_oldest_age", "world_cache_updated_cells", "world_cache_reset", "world_cache_starved_candidates"] {
        let path = DiagnosticPath::new(format!("render/solarik_lighting/{name}"));
        let value = diagnostics.get(&path).and_then(Diagnostic::value).unwrap_or(-1.0);
        line += &format!(" {}={value}", name.trim_start_matches("world_cache_"));
    }
    info!("{line}");
    // (with SOLARIK_NRC=1: NRC's query count and the first words of its
    // records, the floats by their bits; see bevy_solarik's nrc.rs)
    let mut line = format!("nrc {}:", frames.0);
    let mut any = false;
    for (name, float) in [("nrc_queries", false), ("nrc_answer0", true), ("nrc_query0_position_x", true), ("nrc_query0_albedo_r", true), ("nrc_vertex0_radiance", false), ("nrc_vertex0_throughput", false), ("nrc_path0_packed", false)] {
        let path = DiagnosticPath::new(format!("render/solarik_lighting/{name}"));
        let Some(value) = diagnostics.get(&path).and_then(Diagnostic::value) else { continue };
        any = true;
        if float {
            line += &format!(" {}={value}", name.trim_start_matches("nrc_"));
        } else {
            line += &format!(" {}={:#x}", name.trim_start_matches("nrc_"), value as u32);
        }
    }
    if any {
        info!("{line}");
    }
}

/// `--dolly`: sways the camera forward and back from where it started, and
/// with `--screenshot-every` stops there at `--screenshot-from` (a multiple
/// of the period: at rest), so the captures show the lighting settling
/// after the motion, from one view.
fn dolly_camera(
    args: Res<Args>,
    frames: Res<CaptureFrames>,
    mut start: Local<Option<Transform>>,
    mut camera: Single<&mut Transform, With<Camera3d>>,
) {
    let Some(reach) = args.dolly else { return };
    let start = *start.get_or_insert(**camera);
    // (HALO_RT_PAN=<degrees>: from --screenshot-from, turned that much left
    // more each --screenshot-every, the captures a sweep of views)
    if let (Some(step), Some(every)) = (std::env::var("HALO_RT_PAN").ok().and_then(|v| v.parse::<f32>().ok()), args.screenshot_every) {
        let turns = frames.0.saturating_sub(args.screenshot_from) / every.max(1);
        **camera = start;
        camera.rotate_y((step * turns as f32).to_radians());
        return;
    }
    // (HALO_RT_DOLLY_DURING: it sways on through the captures, taken at one
    // phase of each sweep: the lighting in motion, compared at one place)
    if args.screenshot_every.is_some() && frames.0 >= args.screenshot_from && std::env::var_os("HALO_RT_DOLLY_DURING").is_none() {
        camera.translation = start.translation;
        return;
    }
    let period = dolly_period();
    let phase = (frames.0 % period) as f32 / period as f32 * std::f32::consts::TAU;
    // (HALO_RT_DOLLY_LEVEL: along the ground, the view's pitch left out, as
    // a flight down a canyon goes)
    let mut forward = *start.forward();
    // (HALO_RT_DOLLY_SIDE: sideways, to the right, as a pan across an edge)
    if std::env::var_os("HALO_RT_DOLLY_SIDE").is_some() {
        forward = *start.right();
    }
    if std::env::var_os("HALO_RT_DOLLY_LEVEL").is_some() {
        forward = Vec3::new(forward.x, forward.y, 0.0).normalize_or(forward);
    }
    camera.translation = start.translation + forward * reach * 0.5 * (1.0 - phase.cos());
}

#[cfg(feature = "dlss")]
fn toggle_dlss_rr(
    key_input: Res<ButtonInput<KeyCode>>,
    camera: Single<(Entity, Has<Dlss<DlssRayReconstructionFeature>>), With<SolarikLighting>>,
    dlss_rr_supported: Option<Res<DlssRayReconstructionSupported>>,
    mut commands: Commands,
) {
    if key_input.just_pressed(KeyCode::Digit3) && dlss_rr_supported.is_some() {
        let (entity, dlss) = *camera;
        if dlss {
            commands.entity(entity).remove::<(Dlss<DlssRayReconstructionFeature>, TemporalJitter, MipBias)>();
        } else {
            commands.entity(entity).insert(Dlss::<DlssRayReconstructionFeature>::default());
        }
    }
}

#[cfg(feature = "dlss")]
/// Testing: `HALO_RT_TEST_DLSS=<frame>:<quality>[;...]` sets the quality at
/// that frame as the options panel would, by its name there: Auto, Dlaa,
/// Quality, Balanced, Performance, UltraPerformance.
#[cfg(feature = "dlss")]
fn test_dlss_quality(mut dlss: Query<&mut Dlss<DlssRayReconstructionFeature>>, mut frame: Local<u32>) {
    *frame += 1;
    if let Ok(text) = std::env::var("HALO_RT_TEST_DLSS") {
        for entry in text.split(';') {
            let Some((at, name)) = entry.split_once(':') else { continue };
            if at.trim().parse::<u32>().ok() != Some(*frame) {
                continue;
            }
            let quality = [
                DlssPerfQualityMode::Auto,
                DlssPerfQualityMode::Dlaa,
                DlssPerfQualityMode::Quality,
                DlssPerfQualityMode::Balanced,
                DlssPerfQualityMode::Performance,
                DlssPerfQualityMode::UltraPerformance,
            ]
            .into_iter()
            .find(|q| format!("{q:?}") == name.trim());
            if let Some(quality) = quality {
                info!("test: DLSS quality {quality:?} at frame {}", *frame);
                for mut dlss in &mut dlss {
                    dlss.perf_quality_mode = quality;
                }
            }
        }
    }
}

#[cfg(feature = "dlss")]
fn cycle_dlss_quality(key_input: Res<ButtonInput<KeyCode>>, mut dlss: Query<&mut Dlss<DlssRayReconstructionFeature>>) {
    if !key_input.just_pressed(KeyCode::Digit4) {
        return;
    }
    for mut dlss in &mut dlss {
        dlss.perf_quality_mode = match dlss.perf_quality_mode {
            DlssPerfQualityMode::Auto => DlssPerfQualityMode::Dlaa,
            DlssPerfQualityMode::Dlaa => DlssPerfQualityMode::Quality,
            DlssPerfQualityMode::Quality => DlssPerfQualityMode::Balanced,
            DlssPerfQualityMode::Balanced => DlssPerfQualityMode::Performance,
            DlssPerfQualityMode::Performance => DlssPerfQualityMode::UltraPerformance,
            DlssPerfQualityMode::UltraPerformance => DlssPerfQualityMode::Auto,
        };
    }
}

/// `--screenshot`: capture after the world cache and denoiser converge.
fn screenshot_and_exit(
    mut commands: Commands,
    args: Res<Args>,
    frames: Res<CaptureFrames>,
    mut exit: MessageWriter<AppExit>,
) {
    use bevy::render::view::screenshot::{save_to_disk, Screenshot};
    let frames = &frames.0;
    if let (Some(every), Some(path)) = (args.screenshot_every, &args.screenshot)
        && every > 0
        && *frames % every == 0
        && *frames >= args.screenshot_from
        && *frames < args.screenshot_after
    {
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let numbered = path.with_file_name(format!("{stem}_{:06}.png", *frames));
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(numbered));
    }
    if *frames == args.screenshot_after
        && let Some(path) = args.screenshot.clone()
    {
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
    }
    if *frames == args.screenshot_after + 30 {
        exit.write(AppExit::Success);
    }
}

#[derive(Component)]
struct ControlText;

#[derive(Component)]
struct PerformanceText;

fn setup_ui(mut commands: Commands) {
    commands.spawn((
        ControlText,
        options::StatsText,
        Text::default(),
        TextFont { font_size: FontSize::Px(12.0), ..default() },
        Node {
            position_type: PositionType::Absolute,
            bottom: px(8.0),
            left: px(8.0),
            padding: px(4.0).all(),
            border_radius: BorderRadius::all(px(4.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.10, 0.10, 0.10, 0.75)),
    ));
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            right: px(0.0),
            padding: px(4.0).all(),
            border_radius: BorderRadius::bottom_left(px(4.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.10, 0.10, 0.10, 0.8)),
        options::StatsText,
        children![(PerformanceText, Text::default(), TextFont { font_size: FontSize::Px(10.0), ..default() })],
    ));
}

/// The bridge's rates as its status line shows them ([`update_control_text`]),
/// for the capture's note too.
#[derive(Resource, Default)]
struct StatusRates {
    /// Seconds counted.
    counted: f32,
    /// The game's frames per second.
    game: u32,
    /// Frames drawn since the count began.
    drawn_since: u32,
    /// Frames drawn per second.
    drawn: u32,
    /// Whether the window was unfocused.
    unfocused: bool,
}

fn update_control_text(
    mut text: Single<&mut Text, With<ControlText>>,
    settings: Res<LightingSettings>,
    stats: Option<Res<LevelStats>>,
    link: Option<ResMut<bridge::BridgeLink>>,
    bridged: Option<Res<bridge::BridgeObjects>>,
    follow: Option<Res<bridge::FollowGame>>,
    forward: Option<Res<bridge::ForwardInput>>,
    overlay: Option<Res<overlay::OverlayStats>>,
    args: Res<Args>,
    time: Res<Time>,
    window: Option<Single<&Window, With<bevy::window::PrimaryWindow>>>,
    mut rate: ResMut<StatusRates>,
    #[cfg(feature = "dlss")] dlss_rr_supported: Option<Res<DlssRayReconstructionSupported>>,
    #[cfg(feature = "dlss")] dlss_camera: Query<Option<&Dlss<DlssRayReconstructionFeature>>, With<SolarikLighting>>,
) {
    let mut s = String::new();
    if let (Some(mut link), Some(bridged), Some(follow)) = (link, bridged, follow) {
        // the game's frame rate and this one's, over the last second
        rate.counted += time.delta_secs();
        rate.drawn_since += 1;
        if rate.counted >= 1.0 {
            rate.game = (link.frames as f32 / rate.counted).round() as u32;
            rate.drawn = (rate.drawn_since as f32 / rate.counted).round() as u32;
            link.frames = 0;
            rate.drawn_since = 0;
            rate.counted = 0.0;
        }
        let game = link.latest.as_ref();
        let unfocused = window.is_some_and(|window| !window.focused);
        rate.unfocused = unfocused;
        s += &format!(
            "OpenCE bridge: {} at tick {}, {} game frames/s, {} drawn/s{}, drawing {} of {} objects - F8: {}{}\n",
            game.map_or("", |g| g.scenario_name.as_str()),
            game.map_or(0, |g| g.game_tick),
            rate.game,
            rate.drawn,
            if unfocused { " (window unfocused)" } else { "" },
            bridged.count(),
            game.map_or(0, |g| g.objects.len()),
            if follow.0 { "free camera" } else { "follow the game's camera" },
            if forward.is_some_and(|f| f.active) {
                " - playing (F12 lets go of the mouse)"
            } else if follow.0 {
                " - click to play"
            } else {
                ""
            }
        );
        if let Some(overlay) = overlay {
            // (what the game still draws into it: the rest is this viewer's)
            let drawn: Vec<&str> = [
                (!args.draws_hud(), "HUD"),
                (!args.viewer_effects(), "effects"),
                (!args.viewer_transparent(), "transparent surfaces"),
                (!args.viewer_glass(), "glass and water"),
                (!args.viewer_decals(), "decals"),
                (!args.viewer_fog(), "fog"),
            ]
            .into_iter()
            .filter_map(|(drawn, what)| drawn.then_some(what))
            .collect();
            let drawn = if drawn.is_empty() { "the screen's quads".to_string() } else { drawn.join(", ") };
            s += &format!("the game's overlay ({drawn}): {}x{}\n", overlay.size.0, overlay.size.1);
        }
    }
    if let Some(stats) = stats {
        s += &format!(
            "{} - {} BSPs ({}k tris), {} objects ({}k tris), {} emissive meshes\n",
            stats.map_name,
            stats.bsps,
            stats.triangles / 1000,
            stats.objects,
            stats.object_triangles / 1000,
            stats.emissive_meshes
        );
    }
    s += &format!("[ ]: emissive {:.0}   - =: sun {:.0}   9 0: sky {:.0}   , .: exposure EV {:.1}\n",
        settings.emissive_scale, settings.sun_scale, settings.sky_scale, settings.exposure_ev100);

    #[cfg(feature = "dlss")]
    if dlss_rr_supported.is_some() {
        if let Ok(Some(dlss)) = dlss_camera.single() {
            s += &format!("\n3: disable DLSS Ray Reconstruction   4: quality {:?}", dlss.perf_quality_mode);
        } else {
            s += "\n3: enable DLSS Ray Reconstruction";
        }
    } else {
        s += "\nDLSS Ray Reconstruction not supported on this GPU";
    }
    #[cfg(not(feature = "dlss"))]
    {
        s += "\nNo denoiser: build with --features dlss";
    }
    s += "\nWASD/QE fly, Shift run, right mouse or M to look, P print camera, F9 capture, F10 options";
    text.0 = s;
}

fn update_performance_text(
    mut text: Single<&mut Text, With<PerformanceText>>,
    diagnostics: Res<DiagnosticsStore>,
    #[cfg(feature = "dlss")] dlss_camera: Query<Has<Dlss<DlssRayReconstructionFeature>>, With<SolarikLighting>>,
) {
    text.0.clear();
    let mut total = 0.0;
    // (a pass not run in the last second is left out: its average stays)
    let now = std::time::Instant::now();
    let mut add = |name: &str, path: &'static str| {
        let diagnostic = diagnostics
            .get(&DiagnosticPath::new(path))
            .filter(|d| d.measurement().is_some_and(|m| now.duration_since(m.time).as_secs_f32() < 1.0));
        if let Some(value) = diagnostic.and_then(Diagnostic::smoothed) {
            text.push_str(&format!("{name:17}  {value:.2} ms\n"));
            total += value;
        }
    };
    add("Sky distribution", "render/solarik_lighting/sky_distribution/elapsed_gpu");
    add("Light tiles", "render/solarik_lighting/presample_light_tiles/elapsed_gpu");
    add("World cache", "render/solarik_lighting/world_cache/elapsed_gpu");
    add("Direct", "render/solarik_lighting/direct_lighting/elapsed_gpu");
    add("Diffuse indirect", "render/solarik_lighting/diffuse_indirect_lighting/elapsed_gpu");
    add("Specular indirect", "render/solarik_lighting/specular_indirect_lighting/elapsed_gpu");
    // (with NRC's specular query, the pass's second stage: the rough surfaces
    // that reuse the GI reservoir, after the GI's spatial pass)
    add("Specular reuse", "render/solarik_lighting/specular_indirect_reuse/elapsed_gpu");
    // (the camera's glass and water, and its foliage: c10's swamp water was
    // 13.5 ms the panel didn't show)
    add("Glass and water", "render/solarik_lighting/primary_glass/elapsed_gpu");
    add("Foliage", "render/solarik_lighting/primary_foliage/elapsed_gpu");
    add("Lit fog", "render/solarik_lighting/lit_fog/elapsed_gpu");
    #[cfg(feature = "dlss")]
    if matches!(dlss_camera.single(), Ok(true)) {
        add("DLSS-RR", "render/dlss_ray_reconstruction/elapsed_gpu");
    }
    text.push_str(&format!("{:17}  {total:.2} ms", "Total"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tonemapping_by_its_name() {
        assert_eq!(tonemapping_by_name("none"), Some(Tonemapping::None));
        assert_eq!(tonemapping_by_name(" NONE "), Some(Tonemapping::None));
        assert_eq!(tonemapping_by_name("tony"), Some(Tonemapping::TonyMcMapface));
        assert_eq!(tonemapping_by_name("tony"), Some(Tonemapping::default()));
        assert_eq!(tonemapping_by_name("AgX"), Some(Tonemapping::AgX));
        assert_eq!(tonemapping_by_name(" AgX_Punchy "), Some(Tonemapping::AgX));
        assert!(tonemap_name_is_agx_punchy(" AgX_Punchy ") && !tonemap_name_is_agx_punchy("agx"));
        assert_eq!(tonemapping_by_name("aces"), Some(Tonemapping::AcesFitted));
        assert_eq!(tonemapping_by_name("blender_filmic"), Some(Tonemapping::BlenderFilmic));
        assert_eq!(tonemapping_by_name("reinhard"), Some(Tonemapping::Reinhard));
        assert_eq!(tonemapping_by_name("reinhard_luminance"), Some(Tonemapping::ReinhardLuminance));
        assert_eq!(tonemapping_by_name("somewhat_boring"), Some(Tonemapping::SomewhatBoringDisplayTransform));
        assert_eq!(tonemapping_by_name("filmic"), None);
        assert_eq!(tonemapping_by_name(""), None);
    }

    #[test]
    fn skybox_dark_behind_a_drawn_sky_model() {
        // (a sky model drawn: dark, unless the old backdrop is asked for)
        assert_eq!(skybox_brightness(2.0, false, true, false), 0.0);
        assert_eq!(skybox_brightness(2.0, false, true, true), 2.0);
        // (no model, the gradient's stand-in: lit as before)
        assert_eq!(skybox_brightness(2.0, false, false, false), 2.0);
        // (no sky in the camera's cluster, or the modelless clear: dark either way)
        assert_eq!(skybox_brightness(2.0, true, false, false), 0.0);
        assert_eq!(skybox_brightness(2.0, true, true, true), 0.0);
    }

    #[test]
    fn sky_backdrop_switch() {
        assert!(!sky_backdrop_from(None));
        assert!(sky_backdrop_from(Some("1")));
        assert!(sky_backdrop_from(Some(" 1 ")));
        assert!(!sky_backdrop_from(Some("0")));
        assert!(!sky_backdrop_from(Some("yes")));
    }

    #[test]
    fn d20_ship_lamps_by_bsp() {
        // (the ship's BSPs dimmed, the exterior not)
        for bsp in [0, 2, 3, 4] {
            assert_eq!(table_lighting("d20", Some(bsp)), (1.0, D20_SHIP_LAMPS));
        }
        assert_eq!(table_lighting("d20", Some(1)), (1.0, 1.0));
        assert_eq!(table_lighting("d20", None), (1.0, 1.0));
        // (a50 as it was)
        assert_eq!(table_lighting("a50", Some(0)), (0.12, 0.2));
        assert_eq!(table_lighting("a50", Some(1)), (1.0, 1.0));
    }
}
