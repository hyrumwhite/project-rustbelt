//! `HALO_RT_PLAY_TRACE=1` (or `=<folder>`): the frame traces of a play
//! session in one folder, for a report of the picture jumping (the Warthog's
//! jumps of 9 December 2026, which the scripted drives did not show; see
//! docs/delta-time-plan.md): with `1`, `captures\trace_<unix ms>` beside the
//! executable. Sets, unless already set, before the game is launched (it
//! inherits them):
//!
//! - `HALO_RT_FRAME_TRACE=<folder>\viewer_trace.txt`: this viewer's `V` line a
//!   frame (overlay.rs `trace_frame`: its clock, the game frame shown, the
//!   camera, the nearest vehicle and the input forwarded: the throttle keys,
//!   the mouse, the first gamepad), `.cpu` beside it (cpu_times.rs) and
//!   `.nodes` (in a vehicle: its nodes and its riders' in its frame, about
//!   10 MB a minute of driving; `HALO_RT_FRAME_TRACE_NODES=0` none);
//! - `HALO_FRAME_TRACE=<folder>\game_trace.txt`: the game's `G` line a frame
//!   (d3d8_gl.c `frame_trace`: when it was shared and ended, the pacing);
//! - `HALO_FRAME_PARTS_LOG=<folder>\frame_parts.txt` with
//!   `HALO_FRAME_PARTS_LOG_MS=6`: a line for each game frame of more than 6 ms
//!   of work, split into its parts and sections (simulation, a tick's calls,
//!   sound, drawing, export), and every 5 s the frames' mean and longest;
//! - `HALO_FRAME_TIMING_LOG=1`: the game's `frame timing:` line every 5 s.
//!
//! About 3 MB a minute, nearly all the viewer's lines. Each F9 capture's
//! note then names the folder and the traces' clock at the capture, so that
//! the moment can be found in them (`scripts/delta/hogplay.py <folder>`).

use std::path::PathBuf;
use std::sync::OnceLock;

static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Makes the folder and sets the traces' variables. At start-up, before
/// any other thread runs (it calls `set_var`).
pub fn set_up() {
    FOLDER.get_or_init(|| {
        let value = std::env::var_os("HALO_RT_PLAY_TRACE")?;
        if value.is_empty() || value == "0" {
            return None;
        }
        let folder = if value == "1" {
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("captures")))
                .unwrap_or_else(|| PathBuf::from("captures"))
                .join(format!("trace_{stamp}"))
        } else {
            PathBuf::from(value)
        };
        if let Err(error) = std::fs::create_dir_all(&folder) {
            eprintln!("HALO_RT_PLAY_TRACE: can't make {}: {error}", folder.display());
            return None;
        }
        let set = |name: &str, value: std::ffi::OsString| {
            if std::env::var_os(name).is_none() {
                // SAFETY: at start-up, before any other thread runs
                unsafe { std::env::set_var(name, value) };
            }
        };
        set("HALO_RT_FRAME_TRACE", folder.join("viewer_trace.txt").into_os_string());
        set("HALO_FRAME_TRACE", folder.join("game_trace.txt").into_os_string());
        set("HALO_FRAME_PARTS_LOG", folder.join("frame_parts.txt").into_os_string());
        set("HALO_FRAME_PARTS_LOG_MS", "6".into());
        set("HALO_FRAME_TIMING_LOG", "1".into());
        eprintln!("HALO_RT_PLAY_TRACE: the frame traces go to {}", folder.display());
        Some(folder)
    });
}

/// The capture note's line: the folder and the traces' clock now
/// (microseconds of the performance counter, as their lines have it).
pub fn note_line() -> Option<String> {
    let folder = FOLDER.get()?.as_ref()?;
    let clock = halo_bridge::performance_microseconds().unwrap_or(0);
    Some(format!("play trace: {}, clock {clock}", folder.display()))
}
