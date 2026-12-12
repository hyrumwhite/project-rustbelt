//! `--bridge`: draw a running OpenCE game (ROADMAP phase 4).
//!
//! OpenCE, built from its `bevy-bridge` branch and started with
//! `HALO_BEVY_BRIDGE=1`, shares each frame's camera and every object's node
//! matrices ([`halo_bridge`]). The level's BSPs, sky and lights load from the
//! map file as usual; the objects come from the game: spawned when they
//! appear, posed by their node matrices every frame, despawned when they go.
//! The camera follows the game's (F8 detaches it into a free camera).
//!
//! While following, a click grabs the cursor and this window's keyboard and
//! mouse play the game (forwarded through the bridge; F12 lets go), so the
//! game's own window can stay in the background.

use crate::clusters::ClusterVisibility;
use crate::level::{halo_affine, halo_to_bevy_affine, AnimatedModel, LevelAssets, LevelBuilder, TracedMesh};
use crate::material::{HaloEnvironmentMaterial, HaloTransparentMaterial, NeutralDetail};
use bevy_solarik::prelude::RaytracingMesh3d;
use bevy::{
    camera_controller::free_camera::FreeCamera,
    math::Affine3A,
    platform::collections::HashMap,
    prelude::*,
};
use halo_bridge::{Bridge, Snapshot, OBJECT_FIRST_PERSON, OBJECT_FIRST_PERSON_BODY, OBJECT_HIDDEN, OBJECT_MODEL, OBJECT_OUTSIDE_OF_MAP};
use std::{sync::Arc, time::Duration};

/// The simulation the game runs: the systems in Rust (its
/// game.rust_simulation: "all", "none", or names) and the Rust simulation's
/// DLL (halo_sim.dll beside the game when None).
pub struct Simulation<'a> {
    pub systems: &'a str,
    pub dll: Option<&'a std::path::Path>,
}

/// Starts OpenCE on the map at `map_path`: its data root is the folder that
/// holds the maps folder, the level is the map's scenario, the bridge is on
/// and (unless `show`) its window is hidden. With `overlay`, it shares its
/// overlay (`crate::overlay`), drawing at the viewer's window size, and
/// with `viewer_glass` leaves glass and water out of it (the viewer draws
/// them), with `viewer_fog` its fog, with `viewer_decals` its decals and
/// with `viewer_effects` its sprites, which it shares instead. With
/// `follow_display` (follow mode, `crate::display`; hidden, with the overlay)
/// it keeps its own display settings, to share them, and draws at the size
/// the viewer writes. With `simulation`, those systems run in Rust. Its output goes to
/// `halo_rt_opence-<viewer process id>.log` in the temporary folder.
pub fn launch_game(
    exe: &std::path::Path,
    map_path: &std::path::Path,
    start_on_map: bool,
    bridge_name: &str,
    show: bool,
    overlay: bool,
    viewer_glass: bool,
    viewer_fog: bool,
    viewer_decals: bool,
    viewer_effects: bool,
    viewer_transparent: bool,
    viewer_hud: bool,
    follow_display: bool,
    simulation: Option<Simulation>,
) -> std::io::Result<std::process::Child> {
    use std::io::{Error, ErrorKind};
    let cache = halo_map::CacheFile::open(map_path).map_err(|e| Error::new(ErrorKind::InvalidData, e.to_string()))?;
    let scenario = cache.tag(cache.scenario_datum).map_err(|e| Error::new(ErrorKind::InvalidData, e.to_string()))?.name.clone();
    let data_root = map_path
        .parent()
        .and_then(|maps| maps.parent())
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "the map is not in a maps folder"))?;
    let log_path = game_log_path();
    // (where the game writes its errors, and how much it held before)
    let debug_txt = data_root.join("debug.txt");
    let _ = GAME_DEBUG_TXT.set((debug_txt.clone(), std::fs::metadata(&debug_txt).map_or(0, |m| m.len())));
    let log = std::fs::File::create(&log_path)?;
    let mut command = std::process::Command::new(exe);
    command
        .current_dir(exe.parent().unwrap_or(std::path::Path::new(".")))
        .env("HALO_BEVY_BRIDGE", "1")
        .env("HALO_BEVY_BRIDGE_NAME", bridge_name)
        .env("HALO_DATA_ROOT", data_root)
        .stdout(log.try_clone()?)
        .stderr(log);
    if start_on_map {
        command.env("HALO_BEVY_BRIDGE_MAP", &scenario);
    }
    // (no ticks after a map's load until the viewer's level is in place and
    // it releases the hold, crate::reveal)
    if crate::reveal::loading_hold() {
        command.env("HALO_BEVY_BRIDGE_HOLD", "1");
    }
    if let Some(simulation) = &simulation {
        let systems = if simulation.systems == "none" { "" } else { simulation.systems };
        command.env("HALO_RUST_SIMULATION", systems);
        if let Some(dll) = simulation.dll {
            command.env("HALO_SIM_DLL", dll);
        }
        eprintln!("the simulation in Rust: {}", if systems.is_empty() { "none" } else { systems });
    }
    if follow_display {
        // hidden, its display settings its own (its Video Setup menu shows
        // and shares them, the viewer's window follows them); a display
        // override in the viewer's environment (HALO_DISPLAY_MODE,
        // HALO_RESOLUTION, HALO_WINDOW_SIZE, HALO_RESOLUTION_SCALING,
        // HALO_NO_VSYNC, HALO_MAX_FPS) is inherited
        command.env("HALO_HIDDEN_WINDOW", "1");
    } else if !show {
        // hidden, and small and windowed so it never takes the display; it
        // stays vsynced, so its frames (and the poses it shares) come at the
        // display's rate
        command
            .env("HALO_HIDDEN_WINDOW", "1")
            .env("HALO_DISPLAY_MODE", "windowed")
            .env("HALO_WINDOW_SIZE", "640x480");
    }
    if overlay {
        command.env("HALO_BEVY_BRIDGE_OVERLAY", "1");
        if !follow_display {
            let (width, height) = crate::overlay::WINDOW_SIZE;
            command.env("HALO_WINDOW_SIZE", format!("{width}x{height}"));
        }
        // its frames paced by the viewer's looks for an overlay
        // (`Bridge::note_overlay_look`), not by the display: a vsynced swap
        // waits as long as a frame of its own (followed, its hidden window
        // never waits for the display, its V-Sync setting left as it is:
        // the viewer holds the frame limit)
        if crate::overlay::paced() {
            command.env(if follow_display { "HALO_BEVY_BRIDGE_UNSYNCED" } else { "HALO_NO_VSYNC" }, "1");
        }
        // (glass and water: the viewer's, ray traced)
        if viewer_glass {
            command.env("HALO_BEVY_BRIDGE_VIEWER_GLASS", "1");
        }
        // (and the fog: the viewer's, from what each frame shares)
        if viewer_fog {
            command.env("HALO_BEVY_BRIDGE_VIEWER_FOG", "1");
        }
        if viewer_decals {
            command.env("HALO_BEVY_BRIDGE_VIEWER_DECALS", "1");
        }
        if viewer_effects {
            command.env("HALO_BEVY_BRIDGE_VIEWER_EFFECTS", "1");
        }
        // (the transparent chicago and generic shaders: the viewer's)
        if viewer_transparent {
            command.env("HALO_BEVY_BRIDGE_VIEWER_TRANSPARENT", "1");
        }
        // (the HUD's and menus' bitmaps: the viewer's, crate::hud)
        if viewer_hud {
            command.env("HALO_BEVY_BRIDGE_VIEWER_HUD", "1");
        }
    }
    let start = if start_on_map { format!("on {scenario}") } else { "at its menus".to_string() };
    eprintln!("starting OpenCE {start} (data root {}; its log: {})", data_root.display(), log_path.display());
    command.spawn()
}

/// The game's output (`launch_game`'s).
pub fn game_log_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("halo_rt_opence-{}.log", std::process::id()))
}

/// The game's own error log (debug.txt, in its data folder, where its halt
/// messages go) and its length when the game was started.
static GAME_DEBUG_TXT: std::sync::OnceLock<(std::path::PathBuf, u64)> = std::sync::OnceLock::new();

/// The game the viewer started; stopped with the viewer.
#[derive(Resource)]
pub struct GameProcess(pub std::process::Child);

impl Drop for GameProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The bridge name for a game this viewer starts: its own, so that several
/// viewers (each with its game) can run at once, as system link needs.
pub fn own_bridge_name() -> String {
    format!("{}-{}", halo_bridge::DEFAULT_NAME, std::process::id())
}

/// Waits for the game sharing as `name` to share a frame, so the viewer
/// knows which map to load. `None` after `timeout`.
pub fn wait_for_game(name: &str, timeout: Duration) -> Option<(Bridge, Snapshot)> {
    let start = std::time::Instant::now();
    let mut announced = false;
    while start.elapsed() < timeout {
        match Bridge::open_named(name) {
            Ok(mut bridge) => {
                if let Some(snapshot) = bridge.read()
                    && !snapshot.scenario_name.is_empty()
                {
                    return Some((bridge, snapshot));
                }
            }
            Err(e) if !announced => {
                eprintln!("waiting for OpenCE: {e}");
                announced = true;
            }
            Err(_) => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

pub struct BridgePlugin;

/// Reading the game's latest frame (in `First`).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReadFrame;

/// `sync_objects`, which takes the frame's fog ([`GameFog`]) among the rest.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct SyncObjects;

impl Plugin for BridgePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BridgeObjects>()
            .init_resource::<CameraSky>()
            .init_resource::<GameFog>()
            .init_resource::<DrawnBsp>()
            .init_resource::<LightsInSolid>()
            .init_resource::<FollowGame>()
            .init_resource::<ForwardInput>()
            .add_systems(First, read_frame.in_set(ReadFrame))
            .add_systems(PreUpdate, (grab_cursor, forward_input, forward_gamepads).chain().after(bevy::input::InputSystems))
            .add_systems(Update, (toggle_follow, sync_objects.in_set(SyncObjects), sync_camera, sync_active_bsp, sync_breakable_surfaces).chain())
            .add_systems(
                PostUpdate,
                trace_drawn
                    .after(TransformSystems::Propagate)
                    .after(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate)
                    .run_if(|| std::env::var_os("HALO_RT_DRAWN_TRACE").is_some()),
            )
            .add_systems(Update, poll_texture_bakes.after(sync_objects))
            .add_systems(Update, crate::level::follow_reflected_glows.after(sync_objects).after(crate::level::animate_transparent))
            .add_systems(Startup, spawn_game_banner)
            .add_systems(Update, watch_game);
    }
}

/// A game that shares no frame for this long has stopped (halted on an
/// error, its window left open, or hung): a level loads in less.
const GAME_STALLED_AFTER: Duration = Duration::from_secs(15);

/// The banner over the picture when the game has stopped.
#[derive(Component)]
struct GameBanner;

fn spawn_game_banner(mut commands: Commands) {
    commands.spawn((
        GameBanner,
        Node {
            position_type: PositionType::Absolute,
            top: px(8.0),
            left: px(8.0),
            // (clear of the timings, top right)
            right: px(180.0),
            padding: px(8.0).all(),
            border_radius: BorderRadius::all(px(4.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.55, 0.05, 0.05, 0.9)),
        Visibility::Hidden,
        // (over the level's cover, crate::reveal)
        GlobalZIndex(i32::MAX),
        children![(Text::default(), TextFont { font_size: FontSize::Px(16.0), ..default() }, TextColor(Color::WHITE))],
    ));
}

/// The last error the game wrote since it was started, if any: its halt
/// message (in its debug.txt), or the crash handler's (in its output).
fn last_game_error() -> Option<String> {
    let is_error = |line: &&str| ["EXCEPTION", "crash:"].iter().any(|word| line.contains(word));
    let from_debug_txt = GAME_DEBUG_TXT.get().and_then(|(path, start)| {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(path).ok()?;
        file.seek(SeekFrom::Start(*start)).ok()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        text.lines().rev().find(is_error).map(|line| line.trim().to_string())
    });
    from_debug_txt.or_else(|| {
        let text = std::fs::read_to_string(game_log_path()).ok()?;
        text.lines().rev().find(is_error).map(|line| line.trim().trim_start_matches("halo-linux: ").to_string())
    })
}

/// Tells when the game has stopped: its process gone, or no frame from it
/// for a while (a halted game keeps its window open, on its error). The
/// viewer otherwise sits on the last frame, looking frozen. A game quit from
/// its menu (exit code 0) closes the viewer too; `HALO_RT_STAY_AFTER_QUIT=1`
/// keeps it, with the banner, the old.
fn watch_game(
    link: Res<BridgeLink>,
    process: Option<ResMut<GameProcess>>,
    mut banner: Query<(&mut Visibility, &Children), With<GameBanner>>,
    mut texts: Query<&mut Text>,
    mut checked: Local<Option<std::time::Instant>>,
    mut problem: Local<Option<String>>,
    mut exit: MessageWriter<AppExit>,
) {
    if checked.is_some_and(|checked| checked.elapsed() < Duration::from_secs(1)) {
        return;
    }
    *checked = Some(std::time::Instant::now());
    let exited = process.and_then(|mut process| process.0.try_wait().ok().flatten());
    if exited.is_some_and(|status| status.success()) && !std::env::var("HALO_RT_STAY_AFTER_QUIT").is_ok_and(|v| v == "1") {
        info!("the game was quit; closing the viewer");
        exit.write(AppExit::Success);
        return;
    }
    let stalled = link.last_read.is_some_and(|read| read.elapsed() > GAME_STALLED_AFTER);
    let now = match (exited, stalled) {
        (Some(status), _) => Some(format!("The game has exited ({status}).")),
        (None, true) => Some(format!(
            "The game has shared no frame for {} seconds: it has stopped (halted on an error, or hung).",
            link.last_read.map_or(0, |read| read.elapsed().as_secs())
        )),
        (None, false) => None,
    };
    // (the reason, once, when it changes; the seconds don't count)
    let reason = |p: &Option<String>| p.as_ref().map(|p| p.split(" for ").next().unwrap_or(p).to_string());
    if reason(&now) != reason(&problem) {
        if let Some(now) = &now {
            warn!("{now} {}", last_game_error().unwrap_or_default());
        } else if problem.is_some() {
            info!("the game is sharing frames again");
        }
    }
    *problem = now;
    let Ok((mut visibility, children)) = banner.single_mut() else { return };
    let wanted = if problem.is_some() { Visibility::Inherited } else { Visibility::Hidden };
    visibility.set_if_neq(wanted);
    if let Some(problem) = problem.as_ref()
        && let Some(mut text) = children.first().and_then(|&child| texts.get_mut(child).ok())
    {
        let error = last_game_error().map_or(String::new(), |error| format!("
Its last error: {error}"));
        let debug_txt = GAME_DEBUG_TXT.get().map_or(String::new(), |(path, _)| format!("
  {}", path.display()));
        text.0 = format!("{problem}{error}
Its logs:{debug_txt}
  {}", game_log_path().display());
    }
}

/// The open bridge and the latest frame read from it.
#[derive(Resource)]
pub struct BridgeLink {
    pub bridge: Bridge,
    pub latest: Option<Snapshot>,
    /// Frames read since the last overlay update (for its rate).
    pub frames: u32,
    /// With the game's overlay: the frames read but not yet shown, oldest
    /// first; the overlay shows the one its picture was drawn for.
    pub pending: std::collections::VecDeque<Snapshot>,
    pub sync_to_overlay: bool,
    /// When the last frame was read (for telling when the game stopped).
    pub last_read: Option<std::time::Instant>,
}

impl BridgeLink {
    pub fn new(bridge: Bridge, snapshot: Snapshot) -> Self {
        BridgeLink { bridge, latest: Some(snapshot), frames: 0, pending: default(), sync_to_overlay: false, last_read: Some(std::time::Instant::now()) }
    }

    /// Shows the frame `frame_index` (the overlay's) if it was read; the
    /// frames before it are dropped. False if it wasn't among them.
    pub fn show_frame(&mut self, frame_index: u32) -> bool {
        let Some(position) = self.pending.iter().position(|s| s.frame_index == frame_index) else { return false };
        self.pending.drain(..position);
        self.latest = self.pending.pop_front();
        true
    }
}

/// The texture bakes under way on workers (a weapon's gunmetal, half a
/// second each), put in place as they land.
fn poll_texture_bakes(level: Option<ResMut<BridgeLevel>>, mut images: ResMut<Assets<Image>>) {
    let Some(mut level) = level else { return };
    let landed = level.builder.textures.poll_bakes(&mut images);
    if landed > 0 && std::env::var_os("HALO_RT_OBJECT_LOG").is_some() {
        info!("{landed} texture bakes landed");
    }
}

/// The level builder, kept to make objects' meshes as the game creates them.
#[derive(Resource)]
pub struct BridgeLevel {
    pub builder: LevelBuilder,
    pub raster: bool,
}

/// Whether the camera follows the game's.
#[derive(Resource)]
pub struct FollowGame(pub bool);

impl Default for FollowGame {
    fn default() -> Self {
        FollowGame(true)
    }
}

struct Tracked {
    root: Entity,
    definition: u32,
    permutations: [u8; 8],
    change_colors: [[f32; 3]; 4],
    /// Its functions and colours as last given to its root.
    functions: crate::level::ObjectFunctions,
    camouflaged: bool,
    model: Arc<AnimatedModel>,
    nodes: Vec<Option<Entity>>,
    /// The rays' entities for its bending parts (`AnimatedModel::traced_skins`)
    /// and the node transforms they were last skinned to (relative to the
    /// root node, which the entities follow at once). Solarik takes a new
    /// mesh into its scene the frame it is given, so the rays' copy is in the
    /// pose the camera draws.
    skins: Vec<Entity>,
    /// The rays' meshes for its bending parts, made at their first skinning
    /// and changed in place after (Solarik refits their acceleration
    /// structures; `SolarikDeformableMeshes`).
    skin_meshes: Vec<Option<Handle<Mesh>>>,
    skinned_to: Vec<Mat4>,
    /// Whether it is the first-person player's body (or what it holds),
    /// which the rays see from away from the camera only.
    body: bool,
}

/// How far round the first-person camera rays don't meet the player's own
/// body (metres): the first-person arms and weapon, which sit inside it,
/// lie within (their nodes up to 0.69 m from the camera, b40), and the
/// camera's own rays start there. Further away, the body shades the world.
/// A wall within it lost the body's shadow in a disc there (at a metre, the
/// disc grew and shrank with the wall's distance; play feedback). Since 6
/// December 2026 the radius holds only for rays from the camera and from the
/// first-person arms and weapon: rays from every other surface see the body
/// however near they start (see [`near_rays_by_surface`]; at 0.85 m the disc
/// came back on a10's wall, "a perfect circle appears, hiding the path
/// traced shadows ... getting bigger as I approach the wall").
const NEAR_RAYS_RADIUS: f32 = 0.85;

/// Whether the near rays' rule ([`NEAR_RAYS_RADIUS`]) is kept to the rays
/// leaving the first-person arms and weapon (and the camera), every other
/// surface's rays seeing the player's body however near the camera they
/// start (`SolarikNearRays::by_surface`). The first-person model's raster
/// entities carry `TransmittedShadowReceiver`, which clears their pixels'
/// G-buffer fog flag (Solarik's vendored deferred packing); Solarik's passes
/// that trace from G-buffer pixels and from the world cache's cells take
/// a pixel with the flag set, and every cell, as away from the first person.
/// No radius separates the weapon (up to 0.69 m from the camera) from a wall
/// the player stands against, so the choice is per surface: on a10 a wall
/// within 0.85 m lost the body's shadow in a sharp disc that grew as the
/// player came closer (report of 6 December 2026).
/// `HALO_RT_NEAR_RAYS_BY_SURFACE=0` the old (the radius for every ray, no
/// marking). Read once.
pub(crate) fn near_rays_by_surface() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("HALO_RT_NEAR_RAYS_BY_SURFACE").is_ok_and(|v| v.trim() == "0"))
}

/// The game's objects drawn so far, by object datum index.
#[derive(Resource, Default)]
pub struct BridgeObjects {
    tracked: HashMap<u32, Tracked>,
    /// Definitions without a model (nothing to draw).
    modelless: HashMap<(u32, [u8; 8]), ()>,
    /// Models made again, still drawn until their replacements are ready
    /// (each with the frames it has left, its object and its root node's
    /// entity, for [`trace_drawn`]). The old path's alone
    /// (`HALO_RT_REMADE_HANDOVER=0`).
    retiring: Vec<(Entity, u8, u32, Option<Entity>)>,
    /// With [`remade_handover`]: the replacements made this frame, hidden and
    /// posed, each taking its object's place the next frame (the old model
    /// still drawn and posed this one).
    pending: HashMap<u32, Tracked>,
}

/// How many frames a model made again stays drawn: its replacement takes
/// its transforms the next frame and its new materials a frame or two later.
/// (`HALO_RT_REMADE_HANDOVER=0`, the old path, alone.)
const RETIRING_FRAMES: u8 = 2;

/// Whether a model made again (an object's permutations, definition,
/// camouflage changed) hands over to its replacement in one frame: the
/// replacement is made hidden, its nodes given the frame's pose at once, the
/// old model posed and drawn as before; the next frame the replacement is
/// shown at that frame's pose and the old one is gone in the same frame. So
/// every frame draws one model of the object at the frame's pose, and the
/// replacement's first drawn frame has the frame before as its previous
/// transform (motion vectors as any moving object's). The old path left the
/// old model unposed but drawn two frames ([`RETIRING_FRAMES`]) and the
/// replacement at its spawn transforms (the level's origin) the first: a
/// moving object was drawn a frame behind, then doubled with a copy two
/// frames behind; b30's Warthog "jumped" each time its tyres changed between
/// treaded and blurred, about a second after the throttle went on and two
/// ticks after it was let go (video of 10 December 2026, delta time on or
/// off). The retiring frames were for a recoloured model missing a frame
/// (14 October 2026: the replacement had no transforms yet), which the hidden
/// frame keeps from coming back. A replacement's pieces with a non-opaque
/// material are asked of Solarik as such while hidden
/// (`AnimatedModel::non_opaque_meshes`): built opaque with no instance, they
/// were dropped and built again the frame they showed, the replacement absent
/// from the rays that frame (no shadow, its underside lit, the first time a
/// permutation was made); `HALO_RT_REMADE_HANDOVER=2` the handover without
/// asking. `HALO_RT_REMADE_HANDOVER=0` the old. Read once.
fn remade_handover() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !std::env::var("HALO_RT_REMADE_HANDOVER").is_ok_and(|v| v.trim() == "0"))
}

/// An object's change colours in steps of 1/16: some follow the object's
/// functions (the plasma rifle's heat, the cyborg's shield), and each change
/// makes the model again with newly baked textures.
fn change_color_steps(colors: &[[f32; 3]; 4]) -> [[f32; 3]; 4] {
    colors.map(|color| color.map(|c| (c.clamp(0.0, 1.0) * 16.0).round() / 16.0))
}

impl BridgeObjects {
    pub fn count(&self) -> usize {
        self.tracked.len()
    }

    /// Forgets every object (their entities went with the level).
    pub fn clear(&mut self) {
        self.tracked.clear();
        self.modelless.clear();
        self.retiring.clear();
        self.pending.clear();
    }
}

fn read_frame(mut link: ResMut<BridgeLink>) {
    while let Some(snapshot) = link.bridge.read() {
        link.frames += 1;
        link.last_read = Some(std::time::Instant::now());
        if link.sync_to_overlay {
            // (a few frames: the overlay comes at most a frame or two behind)
            if link.pending.len() >= 8 {
                link.pending.pop_front();
            }
            link.pending.push_back(snapshot);
        } else {
            // only the newest frame matters; older ones were already
            // superseded
            link.latest = Some(snapshot);
        }
    }
}

/// F8: follow the game's camera, or fly free.
fn toggle_follow(
    keys: Res<ButtonInput<KeyCode>>,
    mut follow: ResMut<FollowGame>,
    camera: Single<Entity, With<Camera3d>>,
    mut commands: Commands,
) {
    if !keys.just_pressed(KeyCode::F8) {
        return;
    }
    follow.0 = !follow.0;
    if follow.0 {
        commands.entity(*camera).remove::<FreeCamera>();
    } else {
        commands.entity(*camera).insert(FreeCamera { walk_speed: 6.0, run_speed: 25.0, ..default() });
    }
}

fn sync_objects(
    link: Res<BridgeLink>,
    mut level: ResMut<BridgeLevel>,
    mut objects: ResMut<BridgeObjects>,
    mut commands: Commands,
    mut transforms: Query<&mut Transform>,
    mut visibility: Query<&mut Visibility>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut environment_materials: ResMut<Assets<HaloEnvironmentMaterial>>,
    mut transparent_materials: ResMut<Assets<HaloTransparentMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut inverse_bindposes: ResMut<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    neutral_detail: Res<NeutralDetail>,
    (recolourable, mut animated, children, follow, mut visibility_data, (mut camera_sky, mut game_fog), mut drawn_bsp, mut drawn_rule, mut lights_in_solid, mut deformable, mut pearl_coats, mut glass_grime, mut plain_coats, mut skin_jobs, mut ray_marks, (masks, readiness)): (
        Query<(Entity, &crate::level::Recolourable)>,
        Query<&mut crate::level::AnimatedSelfIllumination>,
        Query<&Children>,
        Res<FollowGame>,
        Local<Option<(String, Vec<Option<ClusterVisibility>>)>>,
        (ResMut<CameraSky>, ResMut<GameFog>),
        ResMut<DrawnBsp>,
        Local<DrawnBspRule>,
        ResMut<LightsInSolid>,
        ResMut<bevy_solarik::scene::SolarikDeformableMeshes>,
        ResMut<bevy_solarik::lommel::PearlCoatMaterials>,
        ResMut<bevy_solarik::glass_grime::GlassGrimeMaterials>,
        ResMut<bevy_solarik::lommel::PlainCoatMaterials>,
        ResMut<crate::rt_skinning::RtSkinJobs>,
        ResMut<bevy_solarik::material_marks::RayMaterialMarks>,
        (Query<&bevy_solarik::scene::RaytracingMask>, Res<bevy::render::scene_readiness::SceneGeometryReadiness>),
    ),
    mut flat_normal: Local<Option<Handle<Image>>>,
    mut timing: Local<SyncTiming>,
) {
    let Some(snapshot) = &link.latest else { return };
    let started = std::time::Instant::now();
    let _profile = bevy::render::diagnostic::profile_scope("main.sync_objects");
    timing.frame(snapshot.frame_index);
    let flat_normal = flat_normal.get_or_insert_with(|| images.add(crate::material::flat_normal_image())).clone();
    let to_bevy = halo_to_bevy_affine();
    let from_bevy = to_bevy.inverse();
    let assets = &mut LevelAssets {
        meshes: &mut meshes,
        materials: &mut materials,
        environment_materials: &mut environment_materials,
        transparent_materials: &mut transparent_materials,
        sky_water: None,
        water_ripples: None,
        pearl_coats: Some(&mut pearl_coats),
        plain_coats: Some(&mut plain_coats),
        glass_grime: Some(&mut glass_grime),
        images: &mut images,
        inverse_bindposes: &mut inverse_bindposes,
        neutral_detail: neutral_detail.0.clone(),
        flat_normal,
    };
    let BridgeLevel { builder, raster } = &mut *level;
    let raster = *raster;
    // (a frame of another level than the one loaded: the viewer is about to
    // follow the game there, main.rs follow_level)
    if !snapshot.map_name().eq_ignore_ascii_case(&builder.stats.map_name) {
        return;
    }

    // (models made again, gone once their replacements are drawn)
    objects.retiring.retain_mut(|(entity, frames, _, _)| {
        *frames -= 1;
        if *frames == 0 {
            commands.entity(*entity).despawn();
        }
        *frames > 0
    });

    // (objects outside the map the game is in, as their outermost parent
    // is, which the game doesn't draw: in b30's interior, the trees beyond
    // a window, which stood in the other BSP)
    let flags_of: HashMap<u32, (u32, u32)> = snapshot.objects.iter().map(|o| (o.object_index, (o.object_flags, o.parent_index))).collect();
    let outside_of_map = |object: &halo_bridge::Object| {
        let (mut flags, mut parent) = (object.object_flags, object.parent_index);
        for _ in 0..8 {
            match flags_of.get(&parent) {
                Some(&(parent_flags, grandparent)) => (flags, parent) = (parent_flags, grandparent),
                None => break,
            }
        }
        flags & OBJECT_OUTSIDE_OF_MAP != 0
    };
    // (and those in clusters the game's camera can't see from its own, by
    // the BSP's potentially visible sets, which the game doesn't draw: in
    // b30's interior cutscene the trees beyond a window, in the same BSP;
    // a camera flying free sees them all)
    if visibility_data.as_ref().is_none_or(|(loaded, _)| *loaded != builder.stats.map_name) {
        *visibility_data = Some((builder.stats.map_name.clone(), ClusterVisibility::load_all(&builder.cache)));
        drawn_rule.openings = Default::default();
    }
    let all_visibility = visibility_data.as_ref().map(|(_, v)| v.as_slice()).unwrap_or(&[]);
    let active_visibility = usize::try_from(snapshot.structure_bsp_index).ok().and_then(|i| all_visibility.get(i)).and_then(|v| v.as_ref());
    let camera_cluster = match (active_visibility, snapshot.camera) {
        (Some(visibility), Some(camera)) if follow.0 => visibility.cluster(camera.position),
        _ => -1,
    };
    // (the game draws no sky from a cluster that has none: an interior's
    // windows onto nothing stay dark, as b30's Shaft B cutscene's)
    let skyless = camera_cluster >= 0 && active_visibility.is_some_and(|v| v.skies.get(camera_cluster as usize).is_some_and(|&sky| sky < 0));
    // (nor past an opaque atmospheric fog: the game brings its far plane in
    // to the fog's maximum distance and draws only fog there, as the fog
    // pass does (halo_fog.wesl); the sky drawn under that fog showed through
    // its filtered edge round every leaf against it, in blue: c10's swamps)
    // (the fog taken: the game's, or with its camera in solid the one seen
    // last from a cluster, GameFog)
    let camera_in_solid = match (active_visibility, snapshot.camera) {
        (Some(_), Some(_)) if follow.0 => Some(camera_cluster < 0),
        _ => None,
    };
    game_fog.take(&builder.stats.map_name, snapshot.frame_index, snapshot.fog, camera_in_solid);
    let fogged_out = game_fog.fog.as_ref().is_some_and(|fog| fog.atmospheric_maximum_density >= 1.0 && fog.atmospheric_maximum_distance > 0.0);
    if camera_sky.skyless != skyless {
        camera_sky.skyless = skyless;
    }
    if camera_sky.none != (skyless || fogged_out) {
        camera_sky.none = skyless || fogged_out;
    }
    // A skyless cluster that sees clusters with sky looks through its
    // openings onto the outdoors with no sky behind it: the game draws the
    // land beyond against black. A room both BSPs hold, from the BSP the
    // game hasn't switched to yet, is one (b30's Shaft B control room, in
    // its cutscene: the exterior's underside through a window onto the
    // interior's shaft). There the viewer draws the other BSP, whose copy of
    // the room sees no sky: what the window was built to look onto. (Only
    // where the other BSP holds all of the interior the game's camera sees,
    // so all that goes is the outdoors the game shows against black, and
    // closes each opening onto it with a wall of its own: b30's room alone.
    // A seam room, whose other copy runs on into nothing, is drawn as the
    // game draws it, the land beyond and all: b40's tunnel to the second
    // canyon, from BSP 0, showed rocks and trees over the void.) Nor while
    // an opening the other BSP closes with nothing drawn, collision alone, is
    // in the camera's sight: b30's Shaft A hall, from BSP 0 as the game is
    // back on it from halfway along the corridor below, showed the
    // outdoors' craft and bodies over the void through its door, BSP 1's
    // seam. (halo_map::collision::BspOverride, the rule; held off a moment
    // after such an opening goes out of sight, crate::clusters::OverrideHold.)
    let rule = *drawn_rule.rule.get_or_insert_with(crate::clusters::override_rule_from_env);
    let decision = match (snapshot.camera, usize::try_from(snapshot.structure_bsp_index), rule) {
        (Some(camera), Ok(active), Some(rule)) if follow.0 => drawn_rule.openings.decide(all_visibility, active, camera.position, rule),
        _ => Default::default(),
    };
    let drawn = drawn_rule.hold.step(&decision);
    if drawn_bsp.0 != drawn {
        drawn_bsp.0 = drawn;
    }
    // the game's lights in the drawn BSP's solid, each side of them too:
    // another BSP's, whose room overlaps this one's (a10's alarm light under
    // a Jefferies tube's floor, in a10d's room, a10e drawn: its light came
    // through the tube's thin shell, a red that boiled on its walls)
    let drawn_visibility = usize::try_from(snapshot.structure_bsp_index).ok().map(|i| drawn.unwrap_or(i)).and_then(|i| all_visibility.get(i)).and_then(|v| v.as_ref());
    let in_solid = |p: [f32; 3]| {
        const AROUND: [[f32; 3]; 7] = [[0.0; 3], [0.1, 0.0, 0.0], [-0.1, 0.0, 0.0], [0.0, 0.1, 0.0], [0.0, -0.1, 0.0], [0.0, 0.0, 0.1], [0.0, 0.0, -0.1]];
        drawn_visibility.is_some_and(|v| AROUND.iter().all(|o| v.cluster([p[0] + o[0], p[1] + o[1], p[2] + o[2]]) < 0))
    };
    let solid: Vec<(u32, u32)> = snapshot.lights.iter().filter(|l| in_solid(l.position)).map(|l| (l.definition_index, l.object_index)).collect();
    if lights_in_solid.0 != solid {
        if !solid.is_empty() {
            info!("{} of the game's lights in the drawn BSP's solid, left out: {solid:x?}", solid.len());
        }
        lights_in_solid.0 = solid;
    }
    let objects_by_index: HashMap<u32, &halo_bridge::Object> = snapshot.objects.iter().map(|o| (o.object_index, o)).collect();
    let unseen_cluster = |object: &halo_bridge::Object| {
        let Some(visibility) = active_visibility.filter(|_| camera_cluster >= 0) else { return false };
        // (a model the game draws by itself, the first-person weapon and
        // hands, comes with no cluster: its zeroed 0 isn't where it is)
        if object.flags & OBJECT_MODEL != 0 {
            return false;
        }
        // (as its outermost parent is)
        let mut outermost = object;
        for _ in 0..8 {
            match objects_by_index.get(&outermost.parent_index) {
                Some(parent) => outermost = parent,
                None => break,
            }
        }
        // The game draws an object in every cluster its bounds touch, not
        // only the one its centre is in: the clusters under its bounding
        // sphere (its centre, the axes' and its enclosing cube's corners),
        // and always one round the camera. (By its centre's cluster alone,
        // a30's crashed lifepod, round the player at the start, went now
        // and then as the camera crossed into a cluster that sees the
        // pod's centre's not.)
        let (centre, radius) = (Vec3::from(outermost.bounding_center), outermost.bounding_radius.max(0.0));
        if snapshot.camera.is_some_and(|camera| Vec3::from(camera.position).distance(centre) <= radius) {
            return false;
        }
        let mut any_cluster = false;
        for offset in BOUNDS_SAMPLES {
            let cluster = visibility.cluster((centre + Vec3::from(offset) * radius).to_array());
            if cluster >= 0 {
                if visibility.sees(camera_cluster, cluster) {
                    return false;
                }
                any_cluster = true;
            }
        }
        any_cluster
    };
    let mut seen = HashMap::<u32, ()>::default();
    for object in &snapshot.objects {
        seen.insert(object.object_index, ());
        let change_colors = change_color_steps(&object.change_colors);
        // (a replacement made the frame before, hidden and posed: it takes
        // its object's place now, shown at this frame's pose below, the old
        // model gone in the same frame; one the object no longer wants goes.
        // Its colours, as any model's, follow in place below.)
        if let Some(replacement) = objects.pending.remove(&object.object_index) {
            let wanted = replacement.definition == object.definition_index
                && replacement.permutations == object.region_permutations
                && replacement.camouflaged == camouflaged(object);
            if !wanted {
                commands.entity(replacement.root).despawn();
            } else if let Some(old) = objects.tracked.insert(object.object_index, replacement) {
                commands.entity(old.root).despawn();
            }
        }
        // its self-illumination's animation takes its change colours as they
        // are, every frame
        if let Some(tracked) = objects.tracked.get(&object.object_index)
            && let Ok(mut animation) = animated.get_mut(tracked.root)
            && animation.change_colors != object.change_colors
        {
            animation.change_colors = object.change_colors;
        }
        // an object whose change colours alone changed takes new materials
        // in place (with animated self-illumination, the animation's own
        // copies of its materials kept: made again, a30's crashed lifepod,
        // whose lights flicker by its colour, was made anew every few
        // frames, flickering and now and then gone)
        if let Some(tracked) = objects.tracked.get_mut(&object.object_index)
            && tracked.definition == object.definition_index
            && tracked.permutations == object.region_permutations
            && tracked.camouflaged == camouflaged(object)
            && tracked.change_colors != change_colors
        {
            let root = tracked.root;
            tracked.change_colors = change_colors;
            let animation = animated.get(root).ok();
            builder.recolour(&mut commands, recolourable.iter().filter(|(_, r)| r.root == root), &change_colors, animation, assets);
        }
        // an object whose definition or permutations changed is made again
        // (with remade_handover, its replacement made hidden and posed, the
        // old model posed and drawn this frame as before)
        let current = objects.tracked.get(&object.object_index);
        let mut replacing = false;
        if let Some(old) = current
            && (old.definition != object.definition_index
                || old.permutations != object.region_permutations
                || old.change_colors != change_colors
                || old.camouflaged != camouflaged(object))
        {
            if std::env::var_os("HALO_RT_HIDE_LOG").is_some() {
                info!(
                    "frame {}: {} {:#x} made again (definition {}, permutations {}, colours {:?} to {:?}, camouflage {})",
                    snapshot.frame_index,
                    old.model.name,
                    object.object_index,
                    old.definition != object.definition_index,
                    old.permutations != object.region_permutations,
                    old.change_colors,
                    change_colors,
                    old.camouflaged != camouflaged(object)
                );
            }
            if remade_handover() {
                replacing = true;
            } else {
                let old = objects.tracked.remove(&object.object_index).unwrap();
                objects.retiring.push((old.root, RETIRING_FRAMES, object.object_index, old.nodes.first().copied().flatten()));
            }
        }
        if replacing || !objects.tracked.contains_key(&object.object_index) {
            let key = (object.definition_index, object.region_permutations);
            // (a replacement with no model: the old one goes at once)
            let drop_old = |objects: &mut BridgeObjects, commands: &mut Commands| {
                if replacing && let Some(old) = objects.tracked.remove(&object.object_index) {
                    commands.entity(old.root).despawn();
                }
            };
            if objects.modelless.contains_key(&key) {
                drop_old(&mut objects, &mut commands);
                continue;
            }
            // (a model the game draws by itself names its model tag directly)
            let model_datum = if object.flags & OBJECT_MODEL != 0 {
                Some(object.definition_index)
            } else {
                let definition = halo_map::TagRef { group: 0, datum: Some(object.definition_index) };
                halo_map::objects::object_model(&builder.cache, definition).ok().flatten().and_then(|m| m.datum)
            };
            let model = model_datum.and_then(|m| builder.animated_model(m, object.region_permutations, assets));
            let Some(model) = model else {
                objects.modelless.insert(key, ());
                drop_old(&mut objects, &mut commands);
                continue;
            };
            builder.first_person = object.flags & OBJECT_MODEL != 0;
            // (its modifier shader, a shield's plasma, over it)
            if object.flags & OBJECT_MODEL == 0 {
                let definition = halo_map::TagRef { group: 0, datum: Some(object.definition_index) };
                builder.modifier_shader = halo_map::objects::modifier_shader(&builder.cache, definition).ok().flatten();
                // (Cortana's parts each shown where nearest: her eyelids
                // over her eyes)
                builder.self_occluding = halo_map::objects::transparency_self_occludes(&builder.cache, definition).unwrap_or(false);
            }
            let (root, nodes, skins) =
                builder.spawn_animated_model(&mut commands, &model, raster, &change_colors, camouflaged(object), object.object_index, assets);
            builder.first_person = false;
            builder.self_occluding = false;
            // (the materials it made for Solarik to mark: the first person's
            // camouflage glass, Cortana's glow for reflections; the marks
            // touched only when there are new ones, a change being a
            // rebuild of the rays' scene)
            if !builder.nearest_layer_panes.is_empty() || !builder.reflected_glow_materials.is_empty() {
                ray_marks.nearest_layer.extend(builder.nearest_layer_panes.drain(..));
                ray_marks.reflected_glow.extend(builder.reflected_glow_materials.drain(..));
            }
            commands.entity(root).insert(object_functions(object));
            let made = Tracked {
                root,
                definition: object.definition_index,
                permutations: object.region_permutations,
                change_colors,
                camouflaged: camouflaged(object),
                model,
                nodes,
                skins,
                skin_meshes: Vec::new(),
                skinned_to: Vec::new(),
                body: false,
                functions: object_functions(object),
            };
            if !replacing {
                objects.tracked.insert(object.object_index, made);
                // newly spawned entities take their transforms next frame
                continue;
            }
            // a replacement: hidden this frame, its nodes at this frame's
            // pose already (its first drawn frame, the next, then has this
            // one's as its previous transform); its rays' skinned copies made
            // the frame it is shown, as any new model's
            commands.entity(made.root).insert(Visibility::Hidden);
            let nodes = snapshot.object_nodes(object);
            for (index, entity) in made.nodes.iter().enumerate() {
                if let (Some(entity), Some(node), Some(default_inverse)) = (entity, nodes.get(index), made.model.default_inverses.get(index)) {
                    commands.entity(*entity).insert(Transform::from_matrix(node_matrix(node, default_inverse, &to_bevy, &from_bevy)));
                }
            }
            // (its pieces whose rays' material isn't opaque built so before
            // their instances show: see AnimatedModel::non_opaque_meshes)
            // (`HALO_RT_REMADE_HANDOVER=2`: not asked, to see what it is for)
            let non_opaque = if std::env::var("HALO_RT_REMADE_HANDOVER").is_ok_and(|v| v.trim() == "2") { Vec::new() } else { made.model.non_opaque_meshes(assets.materials) };
            for mesh in &non_opaque {
                readiness.request_alpha(mesh.untyped());
            }
            if std::env::var_os("HALO_RT_HIDE_LOG").is_some() {
                info!("frame {}: {:#x} replacement made hidden, {} non-opaque meshes asked for", snapshot.frame_index, object.object_index, non_opaque.len());
            }
            objects.pending.insert(object.object_index, made);
        }
        let Some(tracked) = objects.tracked.get_mut(&object.object_index) else { continue };
        // its functions and colours, for its shaders' animations
        let functions = object_functions(object);
        if tracked.functions != functions {
            tracked.functions = functions;
            commands.entity(tracked.root).insert(functions);
        }
        if let Ok(mut v) = visibility.get_mut(tracked.root) {
            // (the first-person unit as the game leaves it out: drawn, its
            // body would close round the camera and shade the first-person
            // weapon and hands, which sit inside it; but for a camera flying
            // free of the game's, which sees the player)
            let seen_body = !follow.0 && object.flags & OBJECT_FIRST_PERSON_BODY != 0;
            let wanted = if (object.flags & (OBJECT_HIDDEN | OBJECT_FIRST_PERSON) != 0 && !seen_body) || outside_of_map(object) || unseen_cluster(object) {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            };
            if *v != wanted {
                // (`HALO_RT_HIDE_LOG=1`: each object shown or hidden, and why)
                if std::env::var_os("HALO_RT_HIDE_LOG").is_some() {
                    info!(
                        "frame {}: {} {:#x} {:?} (flags {:#x}, outside {}, unseen cluster {}, its cluster {}, the camera's {camera_cluster})",
                        snapshot.frame_index,
                        tracked.model.name,
                        object.object_index,
                        wanted,
                        object.flags,
                        outside_of_map(object),
                        unseen_cluster(object),
                        object.location_cluster
                    );
                }
                *v = wanted;
            }
            // (`HALO_RT_OBJECT_LOG=<text>`: why the objects whose model's
            // name holds it are shown or not, every few hundred game frames)
            if let Some(text) = std::env::var_os("HALO_RT_OBJECT_LOG")
                && tracked.model.name.contains(text.to_string_lossy().as_ref())
                && snapshot.frame_index % 300 == 0
            {
                let node: Vec<_> = snapshot
                    .nodes
                    .iter()
                    .skip(object.first_node as usize)
                    .take(3)
                    .map(|n| (n.position, n.scale, n.forward, n.left, n.up))
                    .collect();
                info!(
                    "object {} {:#x}: flags {:#x}, cluster {}, outside {}, unseen cluster {}, {:?}, first node {node:?} of {}, functions {:?}, colours {:?}",
                    tracked.model.name,
                    object.object_index,
                    object.flags,
                    object.location_cluster,
                    outside_of_map(object),
                    unseen_cluster(object),
                    wanted,
                    object.node_count,
                    object.function_values,
                    object.change_colors
                );
            }
        }
        // the first-person player's body and what it holds: the camera's
        // view leaves it out, but it shadows the world (and shows in
        // reflections), seen by rays from away from the camera alone
        let body = object.flags & OBJECT_FIRST_PERSON_BODY != 0;
        if body != tracked.body {
            for entity in children.iter_descendants(tracked.root) {
                // (but a glow reflections alone see keeps its mask:
                // crate::level's REFLECTED_GLOWS)
                if masks.get(entity).is_ok_and(|mask| *mask == bevy_solarik::scene::RaytracingMask::REFLECTED) {
                    continue;
                }
                if body {
                    commands.entity(entity).try_insert(bevy_solarik::scene::RaytracingMask::AWAY);
                } else {
                    commands.entity(entity).try_remove::<bevy_solarik::scene::RaytracingMask>();
                }
            }
            tracked.body = body;
        }
        let nodes = snapshot.object_nodes(object);
        let mut node_matrices = Vec::with_capacity(tracked.nodes.len());
        for (index, entity) in tracked.nodes.iter().enumerate() {
            let (Some(node), Some(default_inverse)) = (nodes.get(index), tracked.model.default_inverses.get(index)) else {
                node_matrices.push(Mat4::IDENTITY);
                continue;
            };
            let matrix = node_matrix(node, default_inverse, &to_bevy, &from_bevy);
            node_matrices.push(matrix);
            if let Some(entity) = entity
                && let Ok(mut transform) = transforms.get_mut(*entity)
            {
                // (written only when it moved: a write marks the transform
                // changed, and every changed instance is a row the scene
                // uploads again and a root the binder revisits each frame)
                let moved = Transform::from_matrix(matrix);
                if *transform != moved {
                    *transform = moved;
                }
            }
        }
        // the rays' copies of the bending parts, skinned again when the
        // nodes moved relative to the root node (and not for a hidden
        // object, which the rays don't see, but the first-person body, nor
        // the first-person arms and weapon but camouflaged, as glass)
        let to_root = node_matrices.first().map_or(Mat4::IDENTITY, |root| root.inverse());
        let relative: Vec<Mat4> = node_matrices.iter().map(|m| to_root * *m).collect();
        if !tracked.skins.is_empty()
            && (object.flags & (OBJECT_HIDDEN | OBJECT_FIRST_PERSON) == 0
                || body
                || (tracked.camouflaged && object.flags & OBJECT_HIDDEN == 0))
            && tracked.skinned_to != relative
        {
            // (each its own mesh, made the first time: the one it was spawned
            // with may be a pane's too; then changed in place, as a deformable
            // mesh whose acceleration structure is refit rather than built
            // again)
            tracked.skin_meshes.resize(tracked.skins.len(), None);
            for ((skin, entity), mesh) in tracked.model.traced_skins.iter().zip(&tracked.skins).zip(&mut tracked.skin_meshes) {
                timing.skins += 1;
                timing.skinned_vertices += skin.vertex_count() as u64;
                // (on the GPU: the copy made once, posed as the camera's
                // skinned mesh then; after that a job a move, the compute pass
                // writing the copy's slab from the camera's mesh and these
                // matrices: `crate::rt_skinning`)
                if crate::rt_skinning::gpu_skinning()
                    && !no_refit()
                    && let (Some(mesh), Some(raster)) = (mesh.as_ref(), skin.raster_mesh())
                {
                    skin_jobs.push(raster.id(), mesh.id(), &relative);
                    continue;
                }
                let posed = skin.mesh(&relative);
                // (`HALO_RT_NO_REFIT=1`: a new mesh each time, its acceleration
                // structure built afresh, as before 2026-10-23)
                if no_refit() {
                    let made = assets.meshes.add(posed);
                    commands.entity(*entity).insert((RaytracingMesh3d(made.clone()), TracedMesh(made)));
                    continue;
                }
                match mesh {
                    Some(mesh) => {
                        let _ = assets.meshes.insert(mesh.id(), posed);
                    }
                    None => {
                        let made = assets.meshes.add(posed);
                        deformable.0.insert(made.id());
                        commands.entity(*entity).insert((RaytracingMesh3d(made.clone()), TracedMesh(made.clone())));
                        *mesh = Some(made);
                    }
                }
            }
            tracked.skinned_to = relative;
        }
    }

    // the game deleted these
    objects.tracked.retain(|index, tracked| {
        let keep = seen.contains_key(index);
        if !keep {
            commands.entity(tracked.root).despawn();
        }
        keep
    });
    objects.pending.retain(|index, replacement| {
        let keep = seen.contains_key(index);
        if !keep {
            commands.entity(replacement.root).despawn();
        }
        keep
    });
    // (and their deformable meshes, once gone)
    if deformable.0.iter().any(|id| !assets.meshes.contains(*id)) {
        let meshes = &assets.meshes;
        deformable.0.retain(|id| meshes.contains(*id));
    }
    timing.busy += started.elapsed();
    timing.report();
}

/// `HALO_RT_DRAWN_TRACE=<path>`: a line a frame, after the transforms and
/// visibility are propagated (what the frame draws): the performance counter
/// (microseconds), the game frame, the vehicle nearest the game's camera
/// (as the frame trace picks it, `HALO_RT_FRAME_TRACE`), `vf` the viewer's
/// frame count (`--screenshot-from`'s, to aim captures), the camera's place
/// and forward and vertical field of view (Bevy space), the place the
/// snapshot's root node puts the model's origin (`exp`), then each model of
/// that object: `T` its tracked one, `P` a replacement waiting
/// ([`remade_handover`]), `R` a retiring one (the old path), with whether it
/// is drawn (its root's inherited visibility) and where its root node's
/// entity puts the model's origin, and `mv` its first unskinned camera mesh's
/// step from its previous transform (thousandths; `none`, none such or no
/// previous transform; a skinned mesh, as the Warthog's, moves by its joints).
/// A model drawn a frame behind, or two
/// drawn at once, shows in the numbers (b30's Warthog as its tyres change).
fn trace_drawn(
    link: Res<BridgeLink>,
    objects: Res<BridgeObjects>,
    globals: Query<(&GlobalTransform, Option<&InheritedVisibility>)>,
    camera: Query<(&GlobalTransform, &Projection), With<Camera3d>>,
    capture_frames: Option<Res<crate::CaptureFrames>>,
    (children, meshes): (Query<&Children>, Query<(&GlobalTransform, Option<&bevy::pbr::PreviousGlobalTransform>), (With<Mesh3d>, Without<bevy::mesh::skinning::SkinnedMesh>)>),
    mut file: Local<Option<Option<std::io::BufWriter<std::fs::File>>>>,
) {
    use std::io::Write;
    let file = file.get_or_insert_with(|| Some(std::io::BufWriter::new(std::fs::File::create(std::env::var_os("HALO_RT_DRAWN_TRACE")?).ok()?)));
    let (Some(file), Some(snapshot), Some(now)) = (file.as_mut(), link.latest.as_ref(), halo_bridge::performance_microseconds()) else { return };
    let position = snapshot.camera.map(|c| c.position).unwrap_or_default();
    let distance = |p: [f32; 3]| (0..3).map(|i| (p[i] - position[i]) * (p[i] - position[i])).sum::<f32>();
    let Some(object) = snapshot
        .objects
        .iter()
        .filter(|o| o.kind == 1 && o.flags & OBJECT_MODEL == 0 && !snapshot.object_nodes(o).is_empty())
        .min_by(|a, b| distance(a.bounding_center).total_cmp(&distance(b.bounding_center)))
    else {
        return;
    };
    let to_bevy = halo_to_bevy_affine();
    let from_bevy = to_bevy.inverse();
    let index = object.object_index;
    let model = objects.tracked.get(&index).or_else(|| objects.pending.get(&index)).map(|t| t.model.clone());
    let expected = match (snapshot.object_nodes(object).first(), model.as_ref().and_then(|m| m.default_inverses.first())) {
        (Some(node), Some(default_inverse)) => node_matrix(node, default_inverse, &to_bevy, &from_bevy).w_axis.truncate(),
        _ => return,
    };
    let (cam, fwd, fov) = camera.iter().next().map_or((Vec3::ZERO, Vec3::ZERO, 0.0), |(g, p)| {
        let fov = match p {
            Projection::Perspective(p) => p.fov,
            _ => 0.0,
        };
        (g.translation(), g.forward().as_vec3(), fov)
    });
    let mut line = format!(
        "D {now} {} {index:x} vf {} cam {:.4} {:.4} {:.4} fwd {:.5} {:.5} {:.5} fov {fov:.5} exp {:.4} {:.4} {:.4}",
        snapshot.frame_index,
        capture_frames.map_or(0, |f| f.0),
        cam.x, cam.y, cam.z, fwd.x, fwd.y, fwd.z, expected.x, expected.y, expected.z
    );
    let mut model_text = |role: &str, root: Entity, node: Option<Entity>| {
        let drawn = globals.get(root).ok().and_then(|(_, v)| v).is_some_and(|v| v.get());
        let place = node.and_then(|n| globals.get(n).ok()).map(|(g, _)| g.translation());
        match place {
            Some(p) => line.push_str(&format!(" | {role} {} {:.4} {:.4} {:.4}", drawn as u8, p.x, p.y, p.z)),
            None => line.push_str(&format!(" | {role} {} none", drawn as u8)),
        }
        // (its first unskinned camera mesh's step from its previous
        // transform, the motion vectors' source: `mv none` without one; a
        // skinned mesh's motion is its joints', not shown)
        let step = children.iter_descendants(root).find_map(|e| meshes.get(e).ok()).map(|(g, previous)| {
            previous.map(|previous| (g.translation() - Vec3::from(previous.0.translation)).length())
        });
        match step {
            Some(Some(step)) => line.push_str(&format!(" mv {:.2}", step * 1000.0)),
            _ => line.push_str(" mv none"),
        }
    };
    if let Some(t) = objects.tracked.get(&index) {
        model_text("T", t.root, t.nodes.first().copied().flatten());
    }
    if let Some(t) = objects.pending.get(&index) {
        model_text("P", t.root, t.nodes.first().copied().flatten());
    }
    for (root, _, object_index, node) in &objects.retiring {
        if *object_index == index {
            model_text("R", *root, *node);
        }
    }
    let _ = writeln!(file, "{line}");
}

fn no_refit() -> bool {
    static NO_REFIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NO_REFIT.get_or_init(|| std::env::var_os("HALO_RT_NO_REFIT").is_some())
}

/// `HALO_RT_FRAME_LOG`: logs every few seconds how often the viewer drew,
/// how many of the game's frames it showed, and what sync_objects cost.
#[derive(Default)]
struct SyncTiming {
    since: Option<std::time::Instant>,
    frames: u32,
    /// frames that showed the same game frame as the one before, and game
    /// frames never shown
    repeated: u32,
    skipped: u32,
    last_game_frame: u32,
    busy: Duration,
    skins: u32,
    skinned_vertices: u64,
}

impl SyncTiming {
    fn frame(&mut self, game_frame: u32) {
        self.frames += 1;
        if game_frame == self.last_game_frame {
            self.repeated += 1;
        } else if self.last_game_frame != 0 && game_frame > self.last_game_frame + 1 {
            self.skipped += game_frame - self.last_game_frame - 1;
        }
        self.last_game_frame = game_frame;
    }

    fn report(&mut self) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("HALO_RT_FRAME_LOG").is_some()) {
            return;
        }
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        let elapsed = since.elapsed().as_secs_f32();
        if elapsed < 3.0 {
            return;
        }
        info!(
            "frames: {:.0}/s drawn, {} repeated a game frame, {} game frames not shown; sync_objects {:.2} ms a frame; {:.0} skins ({:.0}k vertices) a second",
            self.frames as f32 / elapsed,
            self.repeated,
            self.skipped,
            self.busy.as_secs_f32() * 1000.0 / self.frames.max(1) as f32,
            self.skins as f32 / elapsed,
            self.skinned_vertices as f32 / elapsed / 1000.0
        );
        *self = SyncTiming { last_game_frame: self.last_game_frame, ..default() };
    }
}

/// Whether an object draws as camouflaged (the game's own fades in; this
/// switches halfway).
fn camouflaged(object: &halo_bridge::Object) -> bool {
    object.active_camouflage >= 0.5
}

/// An object's functions and colours, as its shaders' animations take them.
fn object_functions(object: &halo_bridge::Object) -> crate::level::ObjectFunctions {
    crate::level::ObjectFunctions {
        values: object.function_values,
        colors: object.change_colors,
        camouflage: object.active_camouflage,
    }
}

/// A node's draw transform in Bevy space: the game's node matrix times the
/// node's default inverse (model space to world), conjugated by the Halo to
/// Bevy change of space (the meshes are already in Bevy space).
fn node_matrix(node: &halo_bridge::Node, default_inverse: &Affine3A, to_bevy: &Affine3A, from_bevy: &Affine3A) -> Mat4 {
    let world = halo_affine(&halo_map::model::Matrix4x3 {
        scale: node.scale,
        forward: node.forward,
        left: node.left,
        up: node.up,
        position: node.position,
    });
    Mat4::from(*to_bevy * world * *default_inverse * *from_bevy)
}

/// The BSP the viewer draws in place of the one the game is in, when the
/// game's camera stands in a room both hold and sees from the game's only
/// outdoors without sky (`sync_objects`).
#[derive(Resource, Default)]
pub struct DrawnBsp(pub Option<usize>);

/// `sync_objects`' state for [`DrawnBsp`]: the rule (`HALO_RT_BSP_OVERRIDE`,
/// read once; None, off), the openings the BSPs leave unclosed, by camera
/// cluster, and the hold.
#[derive(Default)]
struct DrawnBspRule {
    rule: Option<Option<halo_map::collision::OverrideRule>>,
    openings: halo_map::collision::BspOverride,
    hold: crate::clusters::OverrideHold,
}

/// Whether the game's camera is in a cluster with no sky, where the game
/// draws none, and whether the level's sky has no model and the fog pass
/// draws the game's clear, the fog's colour, under the picture
/// (`crate::fog`): either, the camera's skybox goes dark
/// (`crate::follow_camera_sky`).
#[derive(Resource, Default)]
pub struct CameraSky {
    pub none: bool,
    /// b40's: its dome's panes and the energy field behind them, with
    /// nothing opaque beyond, had been painted over with the fog's colour,
    /// the stand-in skybox under it (`HALO_RT_SKY_CLEAR_OVER=1` the old)
    pub clear: bool,
    /// the camera's cluster names no sky alone (not the opaque fog):
    /// the game draws no sky model (`crate::hide_skyless_dome`)
    pub skyless: bool,
}

/// The atmospheric fog the viewer takes for a frame (`sync_objects`; read by
/// `crate::fog::follow_fog` and for [`CameraSky::none`]): the game's, but
/// while the game's camera stands in the active BSP's solid, outside all of
/// its clusters, the one last seen with the camera in a cluster of this map.
///
/// There the game's sky and fog rest on a stale leaf: its
/// `structure_visibility_find_camera` keeps the last leaf it found when the
/// camera's point is in no leaf, an index into whatever BSP that was. a10's
/// first cut to the bridge (tick 1307) puts the cutscene's camera behind the
/// bridge's back wall, in the solid of every BSP, for about 60 ticks; the
/// leaf kept was a10_space's, read as a leaf of a10b with no sky, so the
/// game drew no sky and took the interior's fog, black and opaque at 120
/// world units: the viewer's fog pass painted the sky dome and the skybox
/// black behind the windows and the rays' fog took the sky's light from the
/// room, until the camera moved into the bridge's cluster (sky 0, the fog
/// with no density) two seconds later. `HALO_RT_SOLID_CAMERA_FOG=0` takes the
/// game's fog there too, the old.
#[derive(Resource, Default)]
pub struct GameFog {
    /// The frame (`frame_index`) the fog below is for; another frame's, the
    /// snapshot's own fog is taken.
    pub frame_index: u32,
    pub fog: Option<halo_bridge::Fog>,
    /// The fog last seen with the camera in a cluster, and the map it was on.
    last_in_cluster: Option<(String, Option<halo_bridge::Fog>)>,
    /// The camera was in solid at the last frame (logged at each change).
    in_solid: bool,
}

impl GameFog {
    /// The fog for `snapshot`: [`GameFog::fog`] when it was taken for this
    /// frame, else the game's.
    pub fn for_snapshot(this: Option<&Self>, snapshot: &Snapshot) -> Option<halo_bridge::Fog> {
        match this {
            Some(this) if this.frame_index == snapshot.frame_index => this.fog,
            _ => snapshot.fog,
        }
    }

    /// Takes the frame's fog: `camera_in_solid` is whether the game's camera
    /// is outside every cluster of the active BSP (None: not known, the
    /// camera not followed or no visibility data).
    fn take(&mut self, map: &str, frame_index: u32, game_fog: Option<halo_bridge::Fog>, camera_in_solid: Option<bool>) {
        let held = self
            .last_in_cluster
            .as_ref()
            .filter(|(last_map, _)| last_map.eq_ignore_ascii_case(map))
            .map(|(_, fog)| *fog);
        let in_solid = camera_in_solid == Some(true) && solid_camera_fog_held();
        self.fog = match (in_solid, held) {
            (true, Some(held)) => held,
            _ => game_fog,
        };
        if camera_in_solid == Some(false) {
            self.last_in_cluster = Some((map.to_string(), game_fog));
        }
        if in_solid != self.in_solid {
            if in_solid {
                info!(
                    "the game's camera is in the BSP's solid: {}",
                    if held.is_some() { "the fog last seen from a cluster held (HALO_RT_SOLID_CAMERA_FOG=0 the game's)" } else { "no fog seen from a cluster on this map yet, the game's taken" }
                );
            } else {
                info!("the game's camera is in a cluster again: the game's fog");
            }
            self.in_solid = in_solid;
        }
        self.frame_index = frame_index;
    }
}

/// `HALO_RT_SOLID_CAMERA_FOG=0`: the game's fog taken with its camera in
/// solid too, the old (see [`GameFog`]). Read once.
fn solid_camera_fog_held() -> bool {
    static HELD: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var("HALO_RT_SOLID_CAMERA_FOG").map_or(true, |v| v.trim() != "0"));
    *HELD
}

/// The game's lights (by definition and object) in the solid of the BSP
/// drawn, 0.1 world units round them too: another BSP's, in a room of its
/// that overlaps this one's; left out (`crate::lights`).
#[derive(Resource, Default)]
pub struct LightsInSolid(pub Vec<(u32, u32)>);

/// A structure BSP's clusters and potentially visible sets: which clusters
/// the game draws from the one its camera is in.
/// Where an object's bounds are sampled for the clusters they touch, in
/// bounding radii from its centre: the centre, the axes and the corners of
/// the cube round the sphere.
const BOUNDS_SAMPLES: [[f32; 3]; 15] = [
    [0.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
    [-1.0, 0.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, -1.0, 0.0],
    [0.0, 0.0, 1.0],
    [0.0, 0.0, -1.0],
    [1.0, 1.0, 1.0],
    [1.0, 1.0, -1.0],
    [1.0, -1.0, 1.0],
    [1.0, -1.0, -1.0],
    [-1.0, 1.0, 1.0],
    [-1.0, 1.0, -1.0],
    [-1.0, -1.0, 1.0],
    [-1.0, -1.0, -1.0],
];

/// Hides the game's BSP's breakable surfaces it has broken (c10's windows,
/// shot out), as structure_render.c leaves out a material naming one.
fn sync_breakable_surfaces(link: Res<BridgeLink>, level: Res<BridgeLevel>, mut visibility: Query<&mut Visibility>) {
    let Some(snapshot) = &link.latest else { return };
    let builder = &level.builder;
    if !snapshot.map_name().eq_ignore_ascii_case(&builder.stats.map_name) {
        return;
    }
    for &(bsp, index, root) in &builder.breakable_roots {
        let index = index as usize;
        let standing = bsp as i32 != snapshot.structure_bsp_index as i32
            || snapshot.breakable_surfaces.get(index / 8).is_none_or(|bits| bits & (1 << (index % 8)) != 0);
        let wanted = if standing { Visibility::Inherited } else { Visibility::Hidden };
        if let Ok(mut v) = visibility.get_mut(root)
            && *v != wanted
        {
            *v = wanted;
        }
    }
}

/// Shows only the BSP the game is in (and the placed light fixtures of it),
/// as the game draws only that one.
fn sync_active_bsp(
    link: Res<BridgeLink>,
    level: Res<BridgeLevel>,
    drawn_bsp: Res<DrawnBsp>,
    mut visibility: Query<&mut Visibility>,
    fixtures: Query<(Entity, &crate::level::OnBsps)>,
    (mut shown, mut game_bsp, mut map): (Local<Option<usize>>, Local<Option<i32>>, Local<String>),
    mut reset: ResMut<crate::ResetHistory>,
    mut commands: Commands,
) {
    let Some(snapshot) = &link.latest else { return };
    let builder = &level.builder;
    // (a new level: the BSP remembered was the old map's, so the first one
    // seen on this map is no switch; the level change resets the history
    // and NRC itself. Remembered across, a10's first BSP after the menu's
    // or another map's read as one, and NRC was reset a second time a frame
    // after the level's own; before the check of the BSPs' count, so a map
    // of one BSP between two loads of a level forgets it too)
    if !builder.stats.map_name.eq_ignore_ascii_case(&map) {
        *shown = None;
        *game_bsp = None;
        *map = builder.stats.map_name.clone();
    }
    if builder.bsp_roots.len() < 2 || snapshot.structure_bsp_index < 0 {
        return;
    }
    if !snapshot.map_name().eq_ignore_ascii_case(&builder.stats.map_name) {
        return;
    }
    let active = drawn_bsp.0.unwrap_or(snapshot.structure_bsp_index as usize);
    if *shown != Some(active) {
        match drawn_bsp.0 {
            Some(drawn) => info!("the game is in BSP {}, its camera in a room BSP {drawn} holds too: drawing BSP {drawn}", snapshot.structure_bsp_index),
            None => info!("the game is in BSP {active}"),
        }
        *shown = Some(active);
    }
    // (the other BSP's light and surfaces are gone from the history, when
    // the game switches; not for a room both BSPs hold, which the camera
    // walks in and out of)
    if *game_bsp != Some(snapshot.structure_bsp_index) {
        if game_bsp.is_some() {
            reset.0 = true;
            // (and NRC's network learnt the old BSP: SOLARIK_NRC_ON_SCENE_CHANGE)
            crate::level::nrc_scene_changed(&mut commands);
        }
        *game_bsp = Some(snapshot.structure_bsp_index);
    }
    show_bsp(active, &builder.bsp_roots, &mut visibility, &fixtures);
}

/// Shows BSP `active`'s root and the placed objects of it (their
/// [`crate::level::OnBsps`]), and hides the other BSPs' and their objects:
/// a game's switch of BSP ([`sync_active_bsp`]) and the level viewer's
/// `HALO_RT_TEST_BSP`.
pub(crate) fn show_bsp(
    active: usize,
    bsp_roots: &[(usize, Entity)],
    visibility: &mut Query<&mut Visibility>,
    fixtures: &Query<(Entity, &crate::level::OnBsps)>,
) {
    let mut show = |entity: Entity, shown: bool| {
        if let Ok(mut v) = visibility.get_mut(entity) {
            let wanted = if shown { Visibility::Inherited } else { Visibility::Hidden };
            if *v != wanted {
                *v = wanted;
            }
        }
    };
    for &(index, root) in bsp_roots {
        show(root, index == active);
    }
    for (entity, bsps) in fixtures {
        show(entity, active < 32 && bsps.0 & (1 << active) != 0);
    }
}

fn sync_camera(
    link: Res<BridgeLink>,
    follow: Res<FollowGame>,
    camera: Single<(&mut Transform, &mut Projection), With<Camera3d>>,
    mut near_rays: ResMut<bevy_solarik::scene::SolarikNearRays>,
) {
    // round a first-person camera, rays don't meet the player's body
    let first_person = link.latest.as_ref().filter(|s| s.objects.iter().any(|o| o.flags & OBJECT_FIRST_PERSON != 0));
    let near = match first_person.and_then(|s| s.camera) {
        Some(game) => bevy_solarik::scene::SolarikNearRays {
            centre: Vec3::from(halo_map::math::halo_to_bevy(game.position, halo_map::math::METERS_PER_WORLD_UNIT)),
            radius: NEAR_RAYS_RADIUS,
            by_surface: near_rays_by_surface(),
        },
        None => bevy_solarik::scene::SolarikNearRays::default(),
    };
    if *near_rays != near {
        *near_rays = near;
    }
    // (HALO_RT_CAMERA_LOG: the game's camera each second, in --camera's form)
    if let Some(snapshot) = link.latest.as_ref()
        && let Some(game) = snapshot.camera
        && snapshot.game_tick % 30 == 0
        && std::env::var_os("HALO_RT_CAMERA_LOG").is_some()
    {
        let [x, y, z] = game.forward;
        info!(
            "camera at tick {}: {:.2},{:.2},{:.2},{:.1},{:.1}",
            snapshot.game_tick,
            game.position[0],
            game.position[1],
            game.position[2],
            y.atan2(x).to_degrees(),
            z.clamp(-1.0, 1.0).asin().to_degrees()
        );
    }
    if !follow.0 {
        return;
    }
    let Some(game) = link.latest.as_ref().and_then(|s| s.camera) else { return };
    let (mut transform, mut projection) = camera.into_inner();
    let position = Vec3::from(halo_map::math::halo_to_bevy(game.position, halo_map::math::METERS_PER_WORLD_UNIT));
    let forward = Vec3::from(halo_map::math::halo_to_bevy(game.forward, 1.0));
    let up = Vec3::from(halo_map::math::halo_to_bevy(game.up, 1.0));
    *transform = Transform::from_translation(position).looking_to(forward, up);
    if let Projection::Perspective(perspective) = &mut *projection
        && game.vertical_field_of_view > 0.0
    {
        perspective.fov = game.vertical_field_of_view;
        // the game's near clip plane where it comes nearer than the usual
        // (a10's close-ups: 3 cm, where 10 cm cut into Keyes' face); not
        // further, where the game draws the first-person weapon in a pass
        // of its own with a nearer one
        let near = if game.near_clip_distance > 0.0 {
            (game.near_clip_distance * halo_map::math::METERS_PER_WORLD_UNIT).min(CAMERA_NEAR)
        } else {
            CAMERA_NEAR
        };
        if perspective.near != near {
            perspective.near = near;
        }
    }
}

/// The camera's usual near clip distance (metres; Bevy's default).
const CAMERA_NEAR: f32 = 0.1;

/// Whether this window's keyboard and mouse go to the game: while following
/// the game's camera, focused, with the cursor grabbed, or free over the
/// game's menus, which take a pointer (F12 or losing the focus lets go, a
/// click takes it back).
#[derive(Resource, Default)]
pub struct ForwardInput {
    pub active: bool,
    released: bool,
    /// the cursor over the menus, a fraction of the window
    pointer: Option<Vec2>,
    /// `HALO_RT_TEST_POINTER` placed it (testing).
    test_pointer: bool,
    state: halo_bridge::Input,
    /// The first gamepad's axes as last forwarded (SDL's order: left x, y,
    /// right x, y, left and right triggers), for the frame trace.
    pad_axes: [i16; 6],
}

impl ForwardInput {
    /// The frame trace's input field (overlay.rs `trace_frame`): `in
    /// <forwarded 0|1> <W><S><A><D> <cumulative mouse x> <y> <pad left x>
    /// <left y> <left trigger> <right trigger>`, the keys as 1 or 0 (a
    /// throttle on or off, for scripts/delta/hogplay.py).
    pub fn trace_text(&self) -> String {
        let key = |scancode: u32| (self.state.keys[(scancode / 32) as usize] >> (scancode % 32)) & 1;
        let a = &self.pad_axes;
        format!(
            "in {} {}{}{}{} {} {} {} {} {} {}",
            self.state.active,
            key(26),
            key(22),
            key(4),
            key(7),
            self.state.mouse_x,
            self.state.mouse_y,
            a[0],
            a[1],
            a[4],
            a[5]
        )
    }
}

/// A run condition: the viewer's own hotkeys work only while input is not
/// going to the game.
pub fn not_forwarding(forward: Option<Res<ForwardInput>>) -> bool {
    forward.is_none_or(|f| !f.active)
}

/// Keys the viewer keeps for itself even while forwarding (and in follow
/// mode F11 too, its window's fullscreen toggle: `viewer_key`).
const VIEWER_KEYS: [KeyCode; 3] = [KeyCode::F8, KeyCode::F10, KeyCode::F12];

/// Whether the viewer keeps a key for itself: [`VIEWER_KEYS`], and F11 in
/// follow mode (`crate::display`; fixed, F11 goes to the game as before).
fn viewer_key(key: KeyCode, follow_display: bool) -> bool {
    VIEWER_KEYS.contains(&key) || (follow_display && key == KeyCode::F11)
}

/// Click to play (grab the cursor; over the game's menus, free, its place
/// forwarded), F12 to let go.
fn grab_cursor(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    follow: Res<FollowGame>,
    window: Single<(&Window, &mut bevy::window::CursorOptions), With<bevy::window::PrimaryWindow>>,
    mut forward: ResMut<ForwardInput>,
    panel: Option<Res<crate::options::OptionsPanel>>,
    link: Res<BridgeLink>,
    display: Option<Res<crate::display::DisplayState>>,
    mut frame: Local<u32>,
) {
    use bevy::window::CursorGrabMode;
    let (window, mut cursor) = window.into_inner();
    // (the options panel has the mouse while it's open)
    let panel_open = panel.is_some_and(|p| p.open);
    let attending = follow.0 && window.focused && !panel_open;
    if keys.just_pressed(KeyCode::F12) || !window.focused {
        forward.released = true;
    } else if attending && buttons.just_pressed(MouseButton::Left) {
        forward.released = false;
    }
    let playing = attending && !forward.released;
    let menus = link.bridge.menus_want_pointer();
    let grab = playing && !menus;
    if grab != (cursor.grab_mode != CursorGrabMode::None) {
        cursor.grab_mode = if grab { CursorGrabMode::Locked } else { CursorGrabMode::None };
        cursor.visible = !grab;
    }
    forward.active = playing;
    // (a fraction of the window, or of the picture's rectangle while it's
    // scaled into it, crate::display: the game takes it as its screen's)
    let rect = display.as_deref().and_then(crate::display::DisplayState::scaled_rect);
    // (testing: `HALO_RT_TEST_POINTER=<frame>:<x>,<y>[;...]` holds the
    // pointer at that pixel of the window from that frame on, the window's
    // attention or not, through the same mapping as the mouse's)
    *frame += 1;
    let test = std::env::var("HALO_RT_TEST_POINTER").ok().and_then(|text| {
        text.split(';')
            .filter_map(|entry| {
                let (at, place) = entry.split_once(':')?;
                let (x, y) = place.split_once(',')?;
                Some((at.trim().parse::<u32>().ok()?, Vec2::new(x.trim().parse().ok()?, y.trim().parse().ok()?)))
            })
            .filter(|(at, _)| *at <= *frame)
            .max_by_key(|(at, _)| *at)
            .map(|(_, place)| place / window.scale_factor())
    });
    forward.test_pointer = test.is_some() && menus;
    let at = match test {
        Some(at) => menus.then_some(at),
        None => (playing && menus).then(|| window.cursor_position()).flatten(),
    };
    forward.pointer = at.map(|at| match rect {
        Some(rect) => {
            let at = at * window.scale_factor();
            ((at - Vec2::new(rect.x as f32, rect.y as f32)) / Vec2::new(rect.width as f32, rect.height as f32).max(Vec2::ONE)).clamp(Vec2::ZERO, Vec2::ONE)
        }
        None => at / Vec2::new(window.width(), window.height()).max(Vec2::ONE),
    });
}

fn forward_input(
    follow: Res<FollowGame>,
    camera: Single<&GlobalTransform, With<Camera3d>>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<bevy::input::mouse::AccumulatedMouseMotion>,
    scroll: Res<bevy::input::mouse::AccumulatedMouseScroll>,
    mut forward: ResMut<ForwardInput>,
    mut link: ResMut<BridgeLink>,
    mut frame: Local<u32>,
    display: Option<Res<crate::display::DisplayState>>,
) {
    let follow_display = display.is_some();
    let ForwardInput { active, pointer, test_pointer, state, .. } = &mut *forward;
    state.active = u32::from(*active);
    state.keys = [0; 16];
    state.mouse_buttons = 0;
    state.pointer = pointer.map_or(0, |at| halo_bridge::Input::pointer_at(at.x, at.y));
    if *test_pointer {
        state.active = 1;
    }
    // (testing: `HALO_RT_TEST_KEYS=<SDL scancode>@<frame>[+<frames>],...`
    // presses a key from that frame for six frames or as many as given, the
    // window's attention or not: 29@4000 zooms, 26@4000+300 walks forward)
    *frame += 1;
    if let Ok(text) = std::env::var("HALO_RT_TEST_KEYS") {
        for entry in text.split(',') {
            let Some((scancode, at)) = entry.split_once('@') else { continue };
            let (at, frames) = at.split_once('+').unwrap_or((at, "6"));
            let (Ok(scancode), Ok(at), Ok(frames)) = (scancode.trim().parse::<u32>(), at.trim().parse::<u32>(), frames.trim().parse::<u32>())
            else {
                continue;
            };
            if (at..at + frames).contains(&*frame) {
                state.active = 1;
                state.set_key(scancode, true);
            }
        }
    }
    // (testing: `HALO_RT_TEST_MOUSE=<frame>:<dx>,<dy>[;...]` moves the
    // mouse by that many counts in that frame, to turn the player's look)
    if let Ok(text) = std::env::var("HALO_RT_TEST_MOUSE") {
        for entry in text.split(';') {
            let Some((at, delta)) = entry.split_once(':') else { continue };
            let Some((dx, dy)) = delta.split_once(',') else { continue };
            let (Ok(at), Ok(dx), Ok(dy)) = (at.trim().parse::<u32>(), dx.trim().parse::<i32>(), dy.trim().parse::<i32>()) else { continue };
            if at == *frame {
                state.active = 1;
                state.mouse_x = state.mouse_x.wrapping_add(dx);
                state.mouse_y = state.mouse_y.wrapping_add(dy);
            }
        }
    }
    if *active {
        for key in keys.get_pressed().filter(|k| !viewer_key(**k, follow_display)) {
            if let Some(scancode) = scancode(*key) {
                state.set_key(scancode, true);
            }
        }
        for button in buttons.get_pressed() {
            let bit = match button {
                MouseButton::Left => 1,
                MouseButton::Middle => 2,
                MouseButton::Right => 3,
                MouseButton::Back => 4,
                MouseButton::Forward => 5,
                MouseButton::Other(n) if *n < 32 => *n as u32,
                MouseButton::Other(_) => continue,
            };
            state.mouse_buttons |= 1 << bit;
        }
        state.mouse_x = state.mouse_x.wrapping_add(motion.delta.x.round() as i32);
        state.mouse_y = state.mouse_y.wrapping_add(motion.delta.y.round() as i32);
        let steps = match scroll.unit {
            bevy::input::mouse::MouseScrollUnit::Line => scroll.delta.y,
            bevy::input::mouse::MouseScrollUnit::Pixel => scroll.delta.y / 100.0,
        };
        state.wheel = state.wheel.wrapping_add(steps.round() as i32);
    }
    // flying free, the game hears from this camera
    state.listener_valid = u32::from(!follow.0);
    if !follow.0 {
        let to_halo = |v: Vec3, scale: f32| [v.x / scale, -v.z / scale, v.y / scale];
        let scale = halo_map::math::METERS_PER_WORLD_UNIT;
        state.listener_position = to_halo(camera.translation(), scale);
        state.listener_forward = to_halo(*camera.forward(), 1.0);
        state.listener_up = to_halo(*camera.up(), 1.0);
    }
    link.bridge.write_input(state);
}

/// Forwards the gamepads to the game while it has this window's attention
/// (focused, following the game's camera, the options closed), and plays
/// the game's rumble on them.
fn forward_gamepads(
    gamepads: Query<(Entity, &bevy::input::gamepad::Gamepad)>,
    follow: Res<FollowGame>,
    window: Single<&Window, With<bevy::window::PrimaryWindow>>,
    panel: Option<Res<crate::options::OptionsPanel>>,
    mut link: ResMut<BridgeLink>,
    mut forward: ResMut<ForwardInput>,
    mut rumble_requests: MessageWriter<bevy::input::gamepad::GamepadRumbleRequest>,
    mut playing: Local<Vec<(Entity, [u16; 2])>>,
    time: Res<Time>,
    mut since_refresh: Local<f32>,
) {
    use bevy::input::gamepad::{GamepadAxis, GamepadButton, GamepadRumbleIntensity, GamepadRumbleRequest};
    use halo_bridge::sdl_button as b;
    const BUTTONS: [(GamepadButton, u32); 15] = [
        (GamepadButton::South, b::SOUTH),
        (GamepadButton::East, b::EAST),
        (GamepadButton::West, b::WEST),
        (GamepadButton::North, b::NORTH),
        (GamepadButton::Select, b::BACK),
        (GamepadButton::Mode, b::GUIDE),
        (GamepadButton::Start, b::START),
        (GamepadButton::LeftThumb, b::LEFT_STICK),
        (GamepadButton::RightThumb, b::RIGHT_STICK),
        (GamepadButton::LeftTrigger, b::LEFT_SHOULDER),
        (GamepadButton::RightTrigger, b::RIGHT_SHOULDER),
        (GamepadButton::DPadUp, b::DPAD_UP),
        (GamepadButton::DPadDown, b::DPAD_DOWN),
        (GamepadButton::DPadLeft, b::DPAD_LEFT),
        (GamepadButton::DPadRight, b::DPAD_RIGHT),
    ];
    let attending = window.focused && follow.0 && panel.is_none_or(|p| !p.open);
    let mut pads = Vec::new();
    let mut entities = Vec::new();
    if attending {
        for (entity, gamepad) in gamepads.iter().take(halo_bridge::GAMEPADS) {
            let mut pad = halo_bridge::Gamepad::default();
            for (button, bit) in BUTTONS {
                if gamepad.pressed(button) {
                    pad.buttons |= 1 << bit;
                }
            }
            let stick = |v: Option<f32>| (v.unwrap_or(0.0).clamp(-1.0, 1.0) * 32767.0).round() as i16;
            let trigger = |v: Option<f32>| (v.unwrap_or(0.0).clamp(0.0, 1.0) * 32767.0).round() as i16;
            // (SDL's y axes point down, Bevy's up)
            pad.axes = [
                stick(gamepad.get(GamepadAxis::LeftStickX)),
                stick(gamepad.get(GamepadAxis::LeftStickY).map(|v| -v)),
                stick(gamepad.get(GamepadAxis::RightStickX)),
                stick(gamepad.get(GamepadAxis::RightStickY).map(|v| -v)),
                trigger(gamepad.get(GamepadButton::LeftTrigger2)),
                trigger(gamepad.get(GamepadButton::RightTrigger2)),
            ];
            pads.push(pad);
            entities.push(entity);
        }
    }
    forward.pad_axes = pads.first().map_or([0; 6], |pad| pad.axes);
    link.bridge.write_gamepads(&pads);

    // the game's rumble: started or stopped as it changes, and renewed
    // while it lasts (each request plays for a second)
    *since_refresh += time.delta_secs();
    let refresh = *since_refresh > 0.5;
    if refresh {
        *since_refresh = 0.0;
    }
    let rumble = link.bridge.rumble();
    let mut now = Vec::new();
    for (index, &entity) in entities.iter().enumerate() {
        let motors = rumble[index];
        let before = playing.iter().find(|(e, _)| *e == entity).map(|(_, m)| *m).unwrap_or([0, 0]);
        if motors != before || (refresh && motors != [0, 0]) {
            rumble_requests.write(GamepadRumbleRequest::Stop { gamepad: entity });
            if motors != [0, 0] {
                rumble_requests.write(GamepadRumbleRequest::Add {
                    gamepad: entity,
                    duration: Duration::from_secs(1),
                    intensity: GamepadRumbleIntensity {
                        strong_motor: motors[0] as f32 / 65535.0,
                        weak_motor: motors[1] as f32 / 65535.0,
                    },
                });
            }
        }
        now.push((entity, motors));
    }
    // (pads no longer forwarded stop)
    for (entity, motors) in playing.iter() {
        if *motors != [0, 0] && !entities.contains(entity) {
            rumble_requests.write(GamepadRumbleRequest::Stop { gamepad: *entity });
        }
    }
    *playing = now;
}

/// A key's SDL scancode: its USB HID keyboard usage.
fn scancode(key: KeyCode) -> Option<u32> {
    use KeyCode::*;
    Some(match key {
        KeyA => 4, KeyB => 5, KeyC => 6, KeyD => 7, KeyE => 8, KeyF => 9, KeyG => 10, KeyH => 11, KeyI => 12,
        KeyJ => 13, KeyK => 14, KeyL => 15, KeyM => 16, KeyN => 17, KeyO => 18, KeyP => 19, KeyQ => 20, KeyR => 21,
        KeyS => 22, KeyT => 23, KeyU => 24, KeyV => 25, KeyW => 26, KeyX => 27, KeyY => 28, KeyZ => 29,
        Digit1 => 30, Digit2 => 31, Digit3 => 32, Digit4 => 33, Digit5 => 34, Digit6 => 35, Digit7 => 36,
        Digit8 => 37, Digit9 => 38, Digit0 => 39,
        Enter => 40, Escape => 41, Backspace => 42, Tab => 43, Space => 44, Minus => 45, Equal => 46,
        BracketLeft => 47, BracketRight => 48, Backslash => 49, Semicolon => 51, Quote => 52, Backquote => 53,
        Comma => 54, Period => 55, Slash => 56, CapsLock => 57,
        F1 => 58, F2 => 59, F3 => 60, F4 => 61, F5 => 62, F6 => 63, F7 => 64, F8 => 65, F9 => 66, F10 => 67,
        F11 => 68, F12 => 69,
        PrintScreen => 70, ScrollLock => 71, Pause => 72, Insert => 73, Home => 74, PageUp => 75, Delete => 76,
        End => 77, PageDown => 78, ArrowRight => 79, ArrowLeft => 80, ArrowDown => 81, ArrowUp => 82,
        NumLock => 83, NumpadDivide => 84, NumpadMultiply => 85, NumpadSubtract => 86, NumpadAdd => 87,
        NumpadEnter => 88, Numpad1 => 89, Numpad2 => 90, Numpad3 => 91, Numpad4 => 92, Numpad5 => 93,
        Numpad6 => 94, Numpad7 => 95, Numpad8 => 96, Numpad9 => 97, Numpad0 => 98, NumpadDecimal => 99,
        ControlLeft => 224, ShiftLeft => 225, AltLeft => 226, SuperLeft => 227,
        ControlRight => 228, ShiftRight => 229, AltRight => 230, SuperRight => 231,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fog(density: f32) -> Option<halo_bridge::Fog> {
        Some(halo_bridge::Fog { atmospheric_maximum_density: density, atmospheric_maximum_distance: 120.0, ..Default::default() })
    }

    #[test]
    fn solid_camera_holds_the_cluster_fog() {
        let mut taken = GameFog::default();
        // (no fog seen from a cluster yet: the game's)
        taken.take("a10", 1, fog(1.0), Some(true));
        assert_eq!(taken.fog, fog(1.0));
        taken.take("a10", 2, fog(0.0), Some(false));
        assert_eq!(taken.fog, fog(0.0));
        // (in solid, the game's fog from a stale leaf: the cluster's held)
        taken.take("a10", 3, fog(1.0), Some(true));
        assert_eq!(taken.fog, fog(0.0));
        assert_eq!(taken.frame_index, 3);
        // (not known: the game's)
        taken.take("a10", 4, fog(1.0), None);
        assert_eq!(taken.fog, fog(1.0));
        // (another map's fog is not held)
        taken.take("b30", 5, fog(0.5), Some(true));
        assert_eq!(taken.fog, fog(0.5));
        taken.take("a10", 6, fog(1.0), Some(false));
        assert_eq!(taken.fog, fog(1.0));
    }
}
