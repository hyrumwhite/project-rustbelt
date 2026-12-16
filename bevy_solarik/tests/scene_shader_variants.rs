//! Production material/scene consumers through the actual Bevy WESL compiler.
#[path = "support/shader_graph.rs"]
mod shader_graph;
use bevy_shader::ShaderDefVal;

#[test]
fn scene_consumers_compose_across_production_feature_variants() {
    let mut graph = shader_graph::Graph::load();
    let consumers = [
        "scene::sampling",
        "realtime::primary_foliage",
        "realtime::primary_glass",
        "realtime::restir_gi",
        "realtime::restir_di",
        "realtime::presample_light_tiles",
        "realtime::world_cache_update",
        "realtime::world_cache_priority",
        "realtime::specular_gi",
        "realtime::surface_path",
        "realtime::resolve_dlss_rr_textures",
        "pathtracer::pathtracer",
        "filtered_canopy_prepass",
    ];
    for bits in 0..16 {
        let mut definitions = vec![
            ShaderDefVal::UInt("WORLD_CACHE_SIZE".into(), 1 << 20),
            ShaderDefVal::UInt("RASTER_SUBPIXEL_BITS".into(), 8),
            ShaderDefVal::UInt("DI_TILE_CANDIDATES".into(), 16),
            ShaderDefVal::UInt("DI_CELL_CANDIDATES".into(), 16),
            ShaderDefVal::UInt("DI_CONFIDENCE_CAP".into(), 8),
            ShaderDefVal::UInt("GI_CONFIDENCE_CAP".into(), 8),
            ShaderDefVal::UInt("CACHE_TILE_CANDIDATES".into(), 128),
            ShaderDefVal::UInt("GI_ADAPTIVE_CONFIDENCE".into(), 4),
            ShaderDefVal::UInt("SPECULAR_REUSE_ROUGHNESS".into(), 30),
            ShaderDefVal::UInt("SPECULAR_SHARP_ROUGHNESS".into(), 25),
            ShaderDefVal::UInt("SPECULAR_SHARP_COATS".into(), 0),
            ShaderDefVal::UInt("CACHE_HISTORY_CLAMP".into(), 1),
            ShaderDefVal::UInt("CACHE_DROP_DETECT".into(), 1),
            ShaderDefVal::UInt("CACHE_DROP_THRESHOLD".into(), 60),
            ShaderDefVal::UInt("CACHE_DROP_FLOOR".into(), 4),
            ShaderDefVal::UInt("LIGHT_NEAR_DISTANCE".into(), 100),
            ShaderDefVal::UInt("GI_GUIDE_SHARE".into(), 50),
            ShaderDefVal::UInt("GI_GUIDE_CONE".into(), 10),
            ShaderDefVal::UInt("GI_GUIDE_WIDE".into(), 100),
            ShaderDefVal::UInt("RAY_OFFSET_SCALE".into(), 16),
            ShaderDefVal::UInt("GI_SPATIAL_RADIUS".into(), 30),
            ShaderDefVal::UInt("GI_SPATIAL_COUNT".into(), 1),
            ShaderDefVal::UInt("GI_GUIDE_NEIGHBOURS".into(), 8),
            ShaderDefVal::UInt("GI_GUIDE_RADIUS".into(), 30),
            "BINDLESS_SURFACE_DETAIL".into(),
            // (on by default in node.rs)
            "GI_GUIDE".into(),
            "CACHE_WARM_START".into(),
            "GI_ADAPTIVE_SPATIAL".into(),
            "CELL_LOOKUP_NEIGHBOURS".into(),
            "CACHE_SHADE_SECOND_RAY".into(),
        ];
        for (index, name) in [
            "RAY_MATERIAL_FOOTPRINTS",
            "REGIONAL_HISTORY",
            "DLSS_RR_GUIDE_BUFFERS",
            "FOLIAGE_TRANSMISSION",
        ]
        .iter()
        .enumerate()
        {
            if bits & (1 << index) != 0 {
                definitions.push((*name).into());
            }
        }
        for consumer in consumers {
            // The guide pass exists only with the guide buffers.
            if consumer == "realtime::resolve_dlss_rr_textures" && bits & 4 == 0 {
                continue;
            }
            let module = format!("bevy_solarik::{consumer}");
            let mut stage_definitions = definitions.clone();
            if consumer == "filtered_canopy_prepass" && bits & 1 != 0 {
                stage_definitions.push("WRITE_NORMAL".into());
            }
            if consumer == "realtime::world_cache_priority" {
                stage_definitions.push("WORLD_CACHE_PRIORITY_ATOMIC_BUFFER".into());
                if bits & 8 != 0 {
                    stage_definitions.push("ADAPTIVE_CACHE_BUDGET".into());
                }
            }
            if consumer == "realtime::world_cache_update" {
                stage_definitions.push("WORLD_CACHE_PRIORITY_ATOMIC_BUFFER".into());
                stage_definitions.push("ADAPTIVE_CACHE_BUDGET".into());
                if bits & 8 != 0 {
                    stage_definitions.push("WORLD_CACHE_QUERY_ATOMIC_MAX_LIFETIME".into());
                }
            }
            if consumer == "realtime::restir_gi" && bits & 8 != 0 {
                stage_definitions.push("WORLD_CACHE_FIRST_BOUNCE_LIGHT_LEAK_PREVENTION".into());
            }
            graph.validate(&module, &stage_definitions);
            // (the rays' fixed millimetre off their surfaces, the old
            // (SOLARIK_SHADER_DEFS=RAY_OFFSET_FIXED); every consumer but the
            // canopy prepass imports the scene bindings)
            if consumer != "filtered_canopy_prepass" {
                let mut fixed_definitions = stage_definitions.clone();
                fixed_definitions.push("RAY_OFFSET_FIXED".into());
                graph.validate(&module, &fixed_definitions);
                // (a receiver inside a local light's source sphere dark, the
                // old (SOLARIK_SHADER_DEFS=LIGHT_INSIDE_DARK))
                let mut inside_dark_definitions = stage_definitions.clone();
                inside_dark_definitions.push("LIGHT_INSIDE_DARK".into());
                graph.validate(&module, &inside_dark_definitions);
            }
            // (the coat's sharp mark ignored, the old
            // (SOLARIK_SHADER_DEFS=SHARP_COAT_MARK_IGNORED); primary_glass
            // imports specular_gi)
            if consumer == "realtime::specular_gi" || consumer == "realtime::primary_glass" {
                let mut unmarked_definitions = stage_definitions.clone();
                unmarked_definitions.push("SHARP_COAT_MARK_IGNORED".into());
                graph.validate(&module, &unmarked_definitions);
            }
            // (ReSTIR GI's guided initial sampling off, the old shader
            // (SOLARIK_GI_GUIDE=0), and its view; specular_gi has the view's
            // early return, primary_glass imports specular_gi)
            if consumer == "realtime::restir_gi"
                || consumer == "realtime::specular_gi"
                || consumer == "realtime::primary_glass"
            {
                let unguided: Vec<ShaderDefVal> = stage_definitions
                    .iter()
                    .filter(|d| !matches!(d, ShaderDefVal::Bool(name, _) if &**name == "GI_GUIDE"))
                    .cloned()
                    .collect();
                assert_eq!(unguided.len() + 1, stage_definitions.len());
                graph.validate(&module, &unguided);
                let mut view_definitions = stage_definitions.clone();
                view_definitions.push("VISUALIZE_GI_GUIDE".into());
                graph.validate(&module, &view_definitions);
            }
            // (ReSTIR GI's tunables away from their defaults, with
            // GI_ADAPTIVE_SPATIAL (on in these lists) and without it: four
            // spatial neighbours (SOLARIK_GI_SPATIAL_COUNT), the guide's
            // neighbours at 0 and 16 (SOLARIK_GI_GUIDE_NEIGHBOURS, 8 in
            // these lists); and the views leaving out a part of the picture;
            // ReSTIR DI's history unscaled for a resized light
            // (LIGHT_HISTORY_UNSCALED); with the loop's switches all off and
            // all on alone.)
            if (bits == 0 || bits == 15)
                && (consumer == "realtime::restir_gi"
                    || consumer == "realtime::restir_di"
                    || consumer == "realtime::specular_gi"
                    || consumer == "realtime::primary_glass")
            {
                let unadaptive: Vec<ShaderDefVal> = stage_definitions
                    .iter()
                    .filter(|d| !matches!(d, ShaderDefVal::Bool(name, _) if &**name == "GI_ADAPTIVE_SPATIAL"))
                    .cloned()
                    .collect();
                assert_eq!(unadaptive.len() + 1, stage_definitions.len());
                let mut variants: Vec<Vec<&str>> = Vec::new();
                if consumer == "realtime::restir_gi" {
                    variants.push(vec!["VIEW_NO_DIFFUSE_GI"]);
                    variants.push(vec!["VIEW_NO_DIFFUSE_GI", "VIEW_NO_SPECULAR_GI", "VIEW_NO_DI"]);
                    variants.push(vec!["VISUALIZE_GI_INITIAL"]);
                }
                if consumer == "realtime::restir_di" {
                    variants.push(vec!["VIEW_NO_DI"]);
                    variants.push(vec!["LIGHT_HISTORY_UNSCALED"]);
                }
                if consumer == "realtime::specular_gi" || consumer == "realtime::primary_glass" {
                    variants.push(vec!["VIEW_NO_SPECULAR_GI"]);
                }
                for names in &variants {
                    for base in [&stage_definitions, &unadaptive] {
                        let mut experiment_definitions = base.clone();
                        experiment_definitions.extend(names.iter().map(|name| ShaderDefVal::from(*name)));
                        graph.validate(&module, &experiment_definitions);
                    }
                }
                if consumer == "realtime::restir_gi" {
                    // (a tunable set to a value, the others as in the lists)
                    let with_value = |base: &Vec<ShaderDefVal>, tunable: &str, value: u32| -> Vec<ShaderDefVal> {
                        base.iter()
                            .map(|d| match d {
                                ShaderDefVal::UInt(name, _) if &**name == tunable => ShaderDefVal::UInt(name.clone(), value),
                                _ => d.clone(),
                            })
                            .collect()
                    };
                    for base in [&stage_definitions, &unadaptive] {
                        graph.validate(&module, &with_value(base, "GI_SPATIAL_COUNT", 4));
                        graph.validate(&module, &with_value(base, "GI_GUIDE_NEIGHBOURS", 0));
                        graph.validate(&module, &with_value(base, "GI_GUIDE_NEIGHBOURS", 16));
                    }
                }
            }
            // (the soft sun on terrain, SUN_SOFT as node.rs's
            // sun_soft_shader_defs gives it: the blur alone, the terminator
            // alone, both with a reach, and its two views (each with the
            // blur, as node.rs adds SUN_SOFT for a view); the GI passes
            // carry the views' early return)
            if (bits == 0 || bits == 15)
                && (consumer == "scene::sampling"
                    || consumer == "realtime::restir_di"
                    || consumer == "realtime::restir_gi"
                    || consumer == "realtime::specular_gi")
            {
                let soft = |blur: u32, terminator: u32, reach: u32, view: Option<&'static str>| -> Vec<ShaderDefVal> {
                    let mut soft_definitions = stage_definitions.clone();
                    soft_definitions.push("SUN_SOFT".into());
                    soft_definitions.push(ShaderDefVal::UInt("SUN_BLUR_MM".into(), blur));
                    soft_definitions.push(ShaderDefVal::UInt("SUN_TERMINATOR".into(), terminator));
                    soft_definitions.push(ShaderDefVal::UInt("SUN_TERMINATOR_REACH_MM".into(), reach));
                    soft_definitions.push(ShaderDefVal::UInt("SUN_BLUR_DROP_PCT".into(), 200));
                    if let Some(view) = view {
                        soft_definitions.push(view.into());
                    }
                    soft_definitions
                };
                graph.validate(&module, &soft(3660, 0, 0, None));
                graph.validate(&module, &soft(0, 1, 0, None));
                graph.validate(&module, &soft(3660, 1, 2000, None));
                // (the probe's start unclamped, the old (SUN_SOFT_APEX_UNCLAMPED))
                let mut unclamped = soft(3660, 1, 0, None);
                unclamped.push("SUN_SOFT_APEX_UNCLAMPED".into());
                graph.validate(&module, &unclamped);
                // (revision 1: a lowered start under a twentieth of a radius
                // the pixel's own point, no sight ray (SUN_SOFT_APEX_LEAST_OWN))
                let mut least_own = soft(3660, 1, 0, None);
                least_own.push("SUN_SOFT_APEX_LEAST_OWN".into());
                graph.validate(&module, &least_own);
                // (the terminator's reach unjittered, the old (SUN_TERMINATOR_REACH_FIXED))
                let mut fixed_reach = soft(3660, 1, 2000, None);
                fixed_reach.push("SUN_TERMINATOR_REACH_FIXED".into());
                graph.validate(&module, &fixed_reach);
                graph.validate(&module, &soft(3660, 0, 0, Some("VISUALIZE_SUN_SOFT")));
                graph.validate(&module, &soft(3660, 0, 0, Some("VISUALIZE_SUN_SOFT_FACES")));
            }
            if consumer == "realtime::primary_foliage" {
                // (every pixel traced in full, the old (FOLIAGE_UNPROBED))
                let mut unprobed_definitions = stage_definitions.clone();
                unprobed_definitions.push("FOLIAGE_UNPROBED".into());
                graph.validate(&module, &unprobed_definitions);
                let mut check_definitions = stage_definitions.clone();
                check_definitions.push("PROBE_CHECK".into());
                graph.validate(&module, &check_definitions);
                check_definitions.push("PROBE_CHECK_WRONG".into());
                graph.validate(&module, &check_definitions);
                let mut direct_definitions = stage_definitions.clone();
                direct_definitions.push("PRIMARY_CANOPY_DIRECT_ONLY".into());
                graph.validate(&module, &direct_definitions);
                stage_definitions.push("PRIMARY_CANOPY_QUERY_ONLY".into());
                graph.validate(&module, &stage_definitions);
            }
            // (the glass switches, each alone: the old reflected path, the
            // grime's near side alone, the reflection diagnostics, the
            // reflection's and the grime's single-cell cache reads, every
            // layer of a first-person camouflage, the pane pass unguarded and
            // rand_f unclamped, and the two together; every pixel traced in
            // full, without the pane probe)
            if consumer == "realtime::primary_glass" || consumer == "realtime::specular_gi" {
                let mut old_definitions = stage_definitions.clone();
                old_definitions.push("GLASS_UNGUARDED".into());
                old_definitions.push("RAND_F_UNBOUNDED".into());
                graph.validate(&module, &old_definitions);
                for name in [
                    "GLASS_REFLECTION_PATHS",
                    "GLASS_GRIME_ONE_SIDED",
                    "GLASS_VIEW_REFLECTION",
                    "GLASS_VIEW_MIRROR",
                    "GLASS_NO_REFLECTION",
                    "GLASS_REFLECTION_ONE_CELL",
                    "GLASS_GRIME_SPREAD",
                    "CAMOUFLAGE_ALL_LAYERS",
                    "GLASS_UNGUARDED",
                    "RAND_F_UNBOUNDED",
                    "GLASS_UNPROBED",
                    "PROBE_CHECK",
                ] {
                    let mut glass_definitions = stage_definitions.clone();
                    glass_definitions.push(name.into());
                    graph.validate(&module, &glass_definitions);
                }
                let mut wrong_definitions = stage_definitions.clone();
                wrong_definitions.push("PROBE_CHECK".into());
                wrong_definitions.push("PROBE_CHECK_WRONG".into());
                graph.validate(&module, &wrong_definitions);
            }
        }
    }
}

/// The world cache's miss continuation (opt-in in node.rs by
/// SOLARIK_CACHE_MISS_CONTINUE=1, world_cache_estimate.wesl) in every pass it
/// reaches: the cache's update, the diffuse and specular GI passes, the
/// panes' pass that imports specular_gi; with the loop's switches all off and
/// all on, the tunables at their defaults, away from them and missing, and
/// NRC's GI passes (the warm-up fallback).
#[test]
fn world_cache_miss_continue_composes() {
    let mut graph = shader_graph::Graph::load();
    let base = vec![
        ShaderDefVal::UInt("WORLD_CACHE_SIZE".into(), 1 << 20),
        ShaderDefVal::UInt("RASTER_SUBPIXEL_BITS".into(), 8),
        ShaderDefVal::UInt("DI_TILE_CANDIDATES".into(), 16),
        ShaderDefVal::UInt("DI_CELL_CANDIDATES".into(), 16),
        ShaderDefVal::UInt("DI_CONFIDENCE_CAP".into(), 8),
        ShaderDefVal::UInt("GI_CONFIDENCE_CAP".into(), 8),
        ShaderDefVal::UInt("CACHE_TILE_CANDIDATES".into(), 128),
        ShaderDefVal::UInt("GI_ADAPTIVE_CONFIDENCE".into(), 4),
        ShaderDefVal::UInt("SPECULAR_REUSE_ROUGHNESS".into(), 30),
        ShaderDefVal::UInt("SPECULAR_SHARP_ROUGHNESS".into(), 25),
        ShaderDefVal::UInt("SPECULAR_SHARP_COATS".into(), 0),
        ShaderDefVal::UInt("CACHE_HISTORY_CLAMP".into(), 1),
        ShaderDefVal::UInt("CACHE_DROP_DETECT".into(), 1),
        ShaderDefVal::UInt("CACHE_DROP_THRESHOLD".into(), 60),
        ShaderDefVal::UInt("CACHE_DROP_FLOOR".into(), 4),
        ShaderDefVal::UInt("LIGHT_NEAR_DISTANCE".into(), 100),
        ShaderDefVal::UInt("GI_GUIDE_SHARE".into(), 50),
        ShaderDefVal::UInt("GI_GUIDE_CONE".into(), 10),
        ShaderDefVal::UInt("GI_GUIDE_WIDE".into(), 100),
        ShaderDefVal::UInt("RAY_OFFSET_SCALE".into(), 16),
        ShaderDefVal::UInt("GI_SPATIAL_RADIUS".into(), 30),
        ShaderDefVal::UInt("GI_SPATIAL_COUNT".into(), 1),
        ShaderDefVal::UInt("GI_GUIDE_NEIGHBOURS".into(), 8),
        ShaderDefVal::UInt("GI_GUIDE_RADIUS".into(), 30),
        "BINDLESS_SURFACE_DETAIL".into(),
        // (on by default in node.rs)
        "GI_GUIDE".into(),
        "CACHE_WARM_START".into(),
        "GI_ADAPTIVE_SPATIAL".into(),
        "CELL_LOOKUP_NEIGHBOURS".into(),
        "CACHE_SHADE_SECOND_RAY".into(),
    ];
    let tunables = |samples: u32, sites: u32| -> Vec<ShaderDefVal> {
        vec![
            ShaderDefVal::UInt("CACHE_MISS_SAMPLES".into(), samples),
            ShaderDefVal::UInt("CACHE_MISS_SITES".into(), sites),
        ]
    };
    // (each consumer with the defs node.rs's pipelines give it)
    let consumers: [(&str, &[&str]); 5] = [
        ("realtime::world_cache_update", &["WORLD_CACHE_PRIORITY_ATOMIC_BUFFER"]),
        (
            "realtime::world_cache_update",
            &["WORLD_CACHE_PRIORITY_ATOMIC_BUFFER", "WORLD_CACHE_QUERY_ATOMIC_MAX_LIFETIME", "FOLIAGE_TRANSMISSION"],
        ),
        ("realtime::restir_gi", &["WORLD_CACHE_FIRST_BOUNCE_LIGHT_LEAK_PREVENTION"]),
        ("realtime::specular_gi", &[]),
        ("realtime::primary_glass", &[]),
    ];
    for switches in [
        &[][..],
        &["RAY_MATERIAL_FOOTPRINTS", "REGIONAL_HISTORY", "DLSS_RR_GUIDE_BUFFERS", "FOLIAGE_TRANSMISSION"],
    ] {
        // (the tunables at their defaults, away from them, and missing:
        // tuning.wesl's fallbacks)
        for values in [tunables(1, 7), tunables(4, 3), vec![]] {
            for (consumer, stage) in consumers {
                let module = format!("bevy_solarik::{consumer}");
                let mut definitions = base.clone();
                definitions.extend(values.iter().cloned());
                definitions.push("CACHE_MISS_CONTINUE".into());
                definitions.extend(switches.iter().map(|name| ShaderDefVal::from(*name)));
                definitions.extend(stage.iter().map(|name| ShaderDefVal::from(*name)));
                graph.validate(&module, &definitions);
            }
        }
    }
    // (NRC's GI passes: the diffuse pass's warm-up falls back on the cache
    // path, the specular pass with NRC_SPECULAR)
    for (consumer, stage) in [
        ("realtime::restir_gi", &["NRC"][..]),
        ("realtime::restir_gi", &["NRC", "REGIONAL_HISTORY", "FOLIAGE_TRANSMISSION"]),
        ("realtime::specular_gi", &["NRC", "NRC_SPECULAR"]),
    ] {
        let module = format!("bevy_solarik::{consumer}");
        let mut definitions = base.clone();
        definitions.extend(tunables(1, 7));
        definitions.push("CACHE_MISS_CONTINUE".into());
        definitions.extend(stage.iter().map(|name| ShaderDefVal::from(*name)));
        graph.validate(&module, &definitions);
    }
    // (with it off, none of its code is in any pass; with it on, the
    // estimate reaches the passes that ask for it)
    for (consumer, stage) in consumers {
        let module = format!("bevy_solarik::{consumer}");
        let mut definitions = base.clone();
        definitions.extend(tunables(1, 7));
        definitions.extend(stage.iter().map(|name| ShaderDefVal::from(*name)));
        let source = graph.compile(&module, &definitions).unwrap();
        for name in ["world_cache_query_samples", "estimate_point_irradiance", "world_cache_estimate_tile"] {
            assert!(!source.contains(name), "{consumer} holds {name} with the continuation off");
        }
        if consumer != "realtime::primary_glass" {
            definitions.push("CACHE_MISS_CONTINUE".into());
            let source = graph.compile(&module, &definitions).unwrap();
            assert!(source.contains("estimate_point_irradiance"), "{consumer} lacks the estimate with the continuation on");
        }
    }
}

/// The world cache's coarser-level answer for a read that would be black
/// (opt-in in node.rs by SOLARIK_CACHE_MISS_COARSER=1, world_cache_query.wesl)
/// and the table's tunables (SOLARIK_CACHE_SEARCH_STEPS,
/// SOLARIK_CACHE_CELL_LIFETIME), in every pass that reads or keeps the cells:
/// alone, with the warm start off, with the miss continuation, with
/// VISUALIZE_CACHE_AGE, with the loop's switches on, the tunables away from
/// their defaults and missing.
#[test]
fn world_cache_coarser_and_table_tunables_compose() {
    let mut graph = shader_graph::Graph::load();
    let base = vec![
        ShaderDefVal::UInt("WORLD_CACHE_SIZE".into(), 1 << 20),
        ShaderDefVal::UInt("RASTER_SUBPIXEL_BITS".into(), 8),
        ShaderDefVal::UInt("DI_TILE_CANDIDATES".into(), 16),
        ShaderDefVal::UInt("DI_CELL_CANDIDATES".into(), 16),
        ShaderDefVal::UInt("DI_CONFIDENCE_CAP".into(), 8),
        ShaderDefVal::UInt("GI_CONFIDENCE_CAP".into(), 8),
        ShaderDefVal::UInt("CACHE_TILE_CANDIDATES".into(), 128),
        ShaderDefVal::UInt("GI_ADAPTIVE_CONFIDENCE".into(), 4),
        ShaderDefVal::UInt("SPECULAR_REUSE_ROUGHNESS".into(), 30),
        ShaderDefVal::UInt("SPECULAR_SHARP_ROUGHNESS".into(), 25),
        ShaderDefVal::UInt("SPECULAR_SHARP_COATS".into(), 0),
        ShaderDefVal::UInt("CACHE_HISTORY_CLAMP".into(), 1),
        ShaderDefVal::UInt("CACHE_DROP_DETECT".into(), 1),
        ShaderDefVal::UInt("CACHE_DROP_THRESHOLD".into(), 60),
        ShaderDefVal::UInt("CACHE_DROP_FLOOR".into(), 4),
        ShaderDefVal::UInt("LIGHT_NEAR_DISTANCE".into(), 100),
        ShaderDefVal::UInt("GI_GUIDE_SHARE".into(), 50),
        ShaderDefVal::UInt("GI_GUIDE_CONE".into(), 10),
        ShaderDefVal::UInt("GI_GUIDE_WIDE".into(), 100),
        ShaderDefVal::UInt("RAY_OFFSET_SCALE".into(), 16),
        ShaderDefVal::UInt("GI_SPATIAL_RADIUS".into(), 30),
        ShaderDefVal::UInt("GI_SPATIAL_COUNT".into(), 1),
        ShaderDefVal::UInt("GI_GUIDE_NEIGHBOURS".into(), 8),
        ShaderDefVal::UInt("GI_GUIDE_RADIUS".into(), 30),
        "BINDLESS_SURFACE_DETAIL".into(),
        "GI_GUIDE".into(),
        "GI_ADAPTIVE_SPATIAL".into(),
        "CELL_LOOKUP_NEIGHBOURS".into(),
        "CACHE_SHADE_SECOND_RAY".into(),
    ];
    let tunables = |levels: u32, steps: u32, lifetime: u32| -> Vec<ShaderDefVal> {
        vec![
            ShaderDefVal::UInt("CACHE_MISS_SAMPLES".into(), 1),
            ShaderDefVal::UInt("CACHE_MISS_SITES".into(), 7),
            ShaderDefVal::UInt("CACHE_MISS_COARSER_LEVELS".into(), levels),
            ShaderDefVal::UInt("CACHE_SEARCH_STEPS".into(), steps),
            ShaderDefVal::UInt("CACHE_CELL_LIFETIME".into(), lifetime),
        ]
    };
    // (each consumer with the defs node.rs's pipelines give it)
    let consumers: [(&str, &[&str]); 9] = [
        ("realtime::world_cache_update", &["WORLD_CACHE_PRIORITY_ATOMIC_BUFFER"]),
        (
            "realtime::world_cache_update",
            &["WORLD_CACHE_PRIORITY_ATOMIC_BUFFER", "WORLD_CACHE_QUERY_ATOMIC_MAX_LIFETIME", "FOLIAGE_TRANSMISSION"],
        ),
        ("realtime::world_cache_compact", &["WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER"]),
        ("realtime::world_cache_compact", &[]),
        ("realtime::world_cache_priority", &["WORLD_CACHE_PRIORITY_ATOMIC_BUFFER"]),
        ("realtime::restir_di", &[]),
        ("realtime::restir_gi", &["WORLD_CACHE_FIRST_BOUNCE_LIGHT_LEAK_PREVENTION"]),
        ("realtime::specular_gi", &[]),
        ("realtime::primary_glass", &[]),
    ];
    for (warm, extra) in [
        (true, &[][..]),
        (true, &["CACHE_MISS_COARSER"]),
        (false, &["CACHE_MISS_COARSER"]),
        (true, &["CACHE_MISS_COARSER", "CACHE_MISS_CONTINUE"]),
        (false, &["CACHE_MISS_COARSER", "CACHE_MISS_CONTINUE"]),
        (true, &["CACHE_MISS_COARSER", "VISUALIZE_CACHE_AGE"]),
        (true, &["CACHE_MISS_COARSER", "CACHE_MISS_CONTINUE", "VISUALIZE_CACHE_AGE"]),
        (true, &["CACHE_MISS_COARSER", "RAY_MATERIAL_FOOTPRINTS", "REGIONAL_HISTORY", "DLSS_RR_GUIDE_BUFFERS", "FOLIAGE_TRANSMISSION"]),
    ] {
        for values in [tunables(2, 3, 10), tunables(0, 1, 1), tunables(4, 8, 30), vec![]] {
            for (consumer, stage) in consumers {
                let module = format!("bevy_solarik::{consumer}");
                let mut definitions = base.clone();
                if warm {
                    definitions.push("CACHE_WARM_START".into());
                }
                definitions.extend(values.iter().cloned());
                definitions.extend(extra.iter().map(|name| ShaderDefVal::from(*name)));
                definitions.extend(stage.iter().map(|name| ShaderDefVal::from(*name)));
                graph.validate(&module, &definitions);
            }
        }
    }
    // (NRC's GI passes with it)
    for (consumer, stage) in [
        ("realtime::restir_gi", &["NRC", "CACHE_MISS_COARSER"][..]),
        ("realtime::specular_gi", &["NRC", "NRC_SPECULAR", "CACHE_MISS_COARSER"]),
        ("realtime::nrc_training", &["NRC", "FOLIAGE_TRANSMISSION", "CACHE_MISS_COARSER"]),
    ] {
        let module = format!("bevy_solarik::{consumer}");
        let mut definitions = base.clone();
        definitions.push("CACHE_WARM_START".into());
        definitions.extend(tunables(2, 3, 10));
        definitions.extend(stage.iter().map(|name| ShaderDefVal::from(*name)));
        graph.validate(&module, &definitions);
    }
    // (off, none of its code in the passes; on, in the cache's reads)
    for (consumer, stage) in consumers {
        let module = format!("bevy_solarik::{consumer}");
        let mut definitions = base.clone();
        definitions.push("CACHE_WARM_START".into());
        definitions.extend(tunables(2, 3, 10));
        definitions.extend(stage.iter().map(|name| ShaderDefVal::from(*name)));
        let source = graph.compile(&module, &definitions).unwrap();
        assert!(!source.contains("find_world_cache_coarser"), "{consumer} holds the coarser answer with it off");
        if consumer == "realtime::world_cache_update" || consumer == "realtime::restir_gi" || consumer == "realtime::specular_gi" {
            definitions.push("CACHE_MISS_COARSER".into());
            let source = graph.compile(&module, &definitions).unwrap();
            assert!(source.contains("find_world_cache_coarser"), "{consumer} lacks the coarser answer with it on");
        }
    }
}

/// The cold cells' help (node.rs's cold_cells, on unless SOLARIK_COLD_CELLS=0:
/// DI_SEED_CELLS, DI_COLD_TILES, CACHE_FIRST_LIGHT, CACHE_WARM_SLOTS) in every
/// pass that reads or keeps the cells, with the cell lights on and off, the
/// warm start on and off, its tunable given and missing, the diagnostic views
/// that touch DI's candidates, and NRC's passes; off, none of its code there.
#[test]
fn cold_cells_compose() {
    let mut graph = shader_graph::Graph::load();
    let base = vec![
        ShaderDefVal::UInt("WORLD_CACHE_SIZE".into(), 1 << 20),
        ShaderDefVal::UInt("RASTER_SUBPIXEL_BITS".into(), 8),
        ShaderDefVal::UInt("DI_TILE_CANDIDATES".into(), 16),
        ShaderDefVal::UInt("DI_CELL_CANDIDATES".into(), 16),
        ShaderDefVal::UInt("DI_CONFIDENCE_CAP".into(), 8),
        ShaderDefVal::UInt("GI_CONFIDENCE_CAP".into(), 8),
        ShaderDefVal::UInt("CACHE_TILE_CANDIDATES".into(), 64),
        ShaderDefVal::UInt("GI_ADAPTIVE_CONFIDENCE".into(), 4),
        ShaderDefVal::UInt("SPECULAR_REUSE_ROUGHNESS".into(), 30),
        ShaderDefVal::UInt("SPECULAR_SHARP_ROUGHNESS".into(), 25),
        ShaderDefVal::UInt("SPECULAR_SHARP_COATS".into(), 0),
        ShaderDefVal::UInt("CACHE_HISTORY_CLAMP".into(), 1),
        ShaderDefVal::UInt("CACHE_DROP_DETECT".into(), 1),
        ShaderDefVal::UInt("CACHE_DROP_THRESHOLD".into(), 60),
        ShaderDefVal::UInt("CACHE_DROP_FLOOR".into(), 4),
        ShaderDefVal::UInt("LIGHT_NEAR_DISTANCE".into(), 100),
        ShaderDefVal::UInt("GI_GUIDE_SHARE".into(), 50),
        ShaderDefVal::UInt("GI_GUIDE_CONE".into(), 10),
        ShaderDefVal::UInt("GI_GUIDE_WIDE".into(), 100),
        ShaderDefVal::UInt("RAY_OFFSET_SCALE".into(), 16),
        ShaderDefVal::UInt("GI_SPATIAL_RADIUS".into(), 30),
        ShaderDefVal::UInt("GI_SPATIAL_COUNT".into(), 1),
        ShaderDefVal::UInt("GI_GUIDE_NEIGHBOURS".into(), 8),
        ShaderDefVal::UInt("GI_GUIDE_RADIUS".into(), 30),
        ShaderDefVal::UInt("CACHE_SEARCH_STEPS".into(), 3),
        ShaderDefVal::UInt("CACHE_CELL_LIFETIME".into(), 10),
        "BINDLESS_SURFACE_DETAIL".into(),
        "GI_GUIDE".into(),
        "CELL_LOOKUP_NEIGHBOURS".into(),
        "CACHE_SHADE_SECOND_RAY".into(),
        "CELL_KEY_PLANE".into(),
        "CELL_LOOKUP_GEOMETRIC".into(),
        "CACHE_CELL_UNJITTERED".into(),
    ];
    let cold = ["DI_SEED_CELLS", "DI_COLD_TILES", "CACHE_FIRST_LIGHT", "CACHE_WARM_SLOTS"];
    let consumers: [(&str, &[&str]); 8] = [
        ("realtime::world_cache_update", &["WORLD_CACHE_PRIORITY_ATOMIC_BUFFER"]),
        (
            "realtime::world_cache_update",
            &["WORLD_CACHE_PRIORITY_ATOMIC_BUFFER", "WORLD_CACHE_QUERY_ATOMIC_MAX_LIFETIME", "FOLIAGE_TRANSMISSION"],
        ),
        ("realtime::world_cache_compact", &["WORLD_CACHE_NON_ATOMIC_LIFE_BUFFER"]),
        ("realtime::restir_di", &[]),
        ("realtime::restir_di", &["DLSS_RR_GUIDE_BUFFERS"]),
        ("realtime::restir_gi", &["WORLD_CACHE_FIRST_BOUNCE_LIGHT_LEAK_PREVENTION"]),
        ("realtime::specular_gi", &[]),
        ("realtime::primary_glass", &[]),
    ];
    for extra in [
        &["DI_CELL_LIGHTS", "CACHE_WARM_START"][..],
        &["CACHE_WARM_START"],
        &["DI_CELL_LIGHTS"],
        &["DI_CELL_LIGHTS", "CACHE_WARM_START", "VISUALIZE_DI_PICK"],
        &["DI_CELL_LIGHTS", "CACHE_WARM_START", "VISUALIZE_LIGHT_NEAR"],
        &["DI_CELL_LIGHTS", "CACHE_WARM_START", "LIGHT_NEAR_INLINE", "DI_SLOT_VISIBILITY_PRIOR"],
        &["DI_CELL_LIGHTS", "CACHE_WARM_START", "DI_TIME_NO_TEMPORAL", "CACHE_MISS_COARSER", "CACHE_MISS_CONTINUE"],
    ] {
        for samples in [Some(8u32), Some(1), None] {
            for (consumer, stage) in consumers {
                let module = format!("bevy_solarik::{consumer}");
                let mut definitions = base.clone();
                definitions.extend(samples.map(|n| ShaderDefVal::UInt("DI_COLD_CELL_SAMPLES".into(), n)));
                definitions.extend(extra.iter().map(|name| ShaderDefVal::from(*name)));
                definitions.extend(stage.iter().map(|name| ShaderDefVal::from(*name)));
                definitions.extend(cold.iter().map(|name| ShaderDefVal::from(*name)));
                graph.validate(&module, &definitions);
            }
        }
    }
    // (NRC's passes with it)
    for (consumer, stage) in [
        ("realtime::restir_gi", &["NRC"][..]),
        ("realtime::specular_gi", &["NRC", "NRC_SPECULAR"]),
        ("realtime::nrc_training", &["NRC", "FOLIAGE_TRANSMISSION"]),
    ] {
        let module = format!("bevy_solarik::{consumer}");
        let mut definitions = base.clone();
        definitions.push("CACHE_WARM_START".into());
        definitions.push("DI_CELL_LIGHTS".into());
        definitions.extend(stage.iter().map(|name| ShaderDefVal::from(*name)));
        definitions.extend(cold.iter().map(|name| ShaderDefVal::from(*name)));
        graph.validate(&module, &definitions);
    }
    // (off, none of its code in DI's pass; on, there)
    let module = "bevy_solarik::realtime::restir_di";
    let mut definitions = base.clone();
    definitions.push("CACHE_WARM_START".into());
    definitions.push("DI_CELL_LIGHTS".into());
    let source = graph.compile(module, &definitions).unwrap();
    assert!(!source.contains("seed_cell_slots"), "restir_di holds the cold cells' code with it off");
    definitions.extend(cold.iter().map(|name| ShaderDefVal::from(*name)));
    let source = graph.compile(module, &definitions).unwrap();
    assert!(source.contains("seed_cell_slots"), "restir_di lacks the cold cells' code with it on");
}

/// The DLSS-RR guides' fade by the fog (RR_FOG_GUIDE, opt-in in node.rs by
/// SOLARIK_RR_FOG_GUIDE=1): the guide pass and the two
/// primary passes that resolve guides, with and without it, validated; the
/// fade's code there only with it (its gate on SolarikRayFog's planar.w), and the panes' resolve (primary_glass)
/// never fading.
#[test]
fn rr_fog_guide_composes_and_skips_panes() {
    let mut graph = shader_graph::Graph::load();
        let base = vec![
            ShaderDefVal::UInt("WORLD_CACHE_SIZE".into(), 1 << 20),
            ShaderDefVal::UInt("RASTER_SUBPIXEL_BITS".into(), 8),
            ShaderDefVal::UInt("DI_TILE_CANDIDATES".into(), 16),
            ShaderDefVal::UInt("DI_CELL_CANDIDATES".into(), 16),
            ShaderDefVal::UInt("DI_CONFIDENCE_CAP".into(), 8),
            ShaderDefVal::UInt("GI_CONFIDENCE_CAP".into(), 8),
            ShaderDefVal::UInt("CACHE_TILE_CANDIDATES".into(), 128),
            ShaderDefVal::UInt("GI_ADAPTIVE_CONFIDENCE".into(), 4),
            ShaderDefVal::UInt("SPECULAR_REUSE_ROUGHNESS".into(), 30),
            ShaderDefVal::UInt("SPECULAR_SHARP_ROUGHNESS".into(), 25),
            ShaderDefVal::UInt("SPECULAR_SHARP_COATS".into(), 0),
            ShaderDefVal::UInt("CACHE_HISTORY_CLAMP".into(), 1),
            ShaderDefVal::UInt("CACHE_DROP_DETECT".into(), 1),
            ShaderDefVal::UInt("CACHE_DROP_THRESHOLD".into(), 60),
            ShaderDefVal::UInt("CACHE_DROP_FLOOR".into(), 4),
            ShaderDefVal::UInt("LIGHT_NEAR_DISTANCE".into(), 100),
            ShaderDefVal::UInt("GI_GUIDE_SHARE".into(), 50),
            ShaderDefVal::UInt("GI_GUIDE_CONE".into(), 10),
            ShaderDefVal::UInt("GI_GUIDE_WIDE".into(), 100),
            ShaderDefVal::UInt("RAY_OFFSET_SCALE".into(), 16),
            ShaderDefVal::UInt("GI_SPATIAL_RADIUS".into(), 30),
            ShaderDefVal::UInt("GI_SPATIAL_COUNT".into(), 1),
            ShaderDefVal::UInt("GI_GUIDE_NEIGHBOURS".into(), 8),
            ShaderDefVal::UInt("GI_GUIDE_RADIUS".into(), 30),
            "BINDLESS_SURFACE_DETAIL".into(),
            // (on by default in node.rs)
            "GI_GUIDE".into(),
            "CACHE_WARM_START".into(),
            "GI_ADAPTIVE_SPATIAL".into(),
            "CELL_LOOKUP_NEIGHBOURS".into(),
            "CACHE_SHADE_SECOND_RAY".into(),
        ];
    for consumer in ["realtime::resolve_dlss_rr_textures", "realtime::primary_glass", "realtime::primary_foliage"] {
        let module = format!("bevy_solarik::{consumer}");
        for transmission in [false, true] {
            for fade in [false, true] {
                let mut definitions = base.clone();
                definitions.push("DLSS_RR_GUIDE_BUFFERS".into());
                if transmission {
                    definitions.push("FOLIAGE_TRANSMISSION".into());
                }
                if fade {
                    definitions.push("RR_FOG_GUIDE".into());
                }
                graph.validate(&module, &definitions);
                let source = graph.compile(&module, &definitions).unwrap();
                // (the fade's gate, the application's flag: read nowhere else)
                assert_eq!(source.contains("fog.planar.w"), fade, "{consumer} {fade}");
                if consumer == "realtime::primary_glass" {
                    assert!(source.contains("resolve_pane_guides"), "{consumer}");
                }
            }
        }
    }
}
