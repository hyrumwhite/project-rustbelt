// The lighting's tuning knobs that the renderer passes as shader definitions
// with values (node.rs reads them from the environment, defaults as they were,
// while Phase 3 of docs/boiling-plan.md tunes them in the harness without a
// build a variant): the DI pass's candidates and confidence cap, the GI pass's
// confidence cap, the world cache update's tile candidates, the history
// below which the GI spatial pass takes a second neighbour, the roughness
// above which specular GI reuses the diffuse GI instead of tracing.
const DI_TILE_CANDIDATES: u32 = constants::DI_TILE_CANDIDATES;
const DI_CELL_CANDIDATES: u32 = constants::DI_CELL_CANDIDATES;
const DI_CONFIDENCE_CAP: f32 = f32(constants::DI_CONFIDENCE_CAP);
const GI_CONFIDENCE_CAP: f32 = f32(constants::GI_CONFIDENCE_CAP);
const CACHE_TILE_CANDIDATES: u32 = constants::CACHE_TILE_CANDIDATES;
const GI_ADAPTIVE_CONFIDENCE: f32 = f32(constants::GI_ADAPTIVE_CONFIDENCE);
// (in hundredths from the environment: the roughness above which specular GI
// reuses the diffuse GI's reservoir instead of tracing a glossy path)
const SPECULAR_REUSE_ROUGHNESS: f32 = f32(constants::SPECULAR_REUSE_ROUGHNESS) / 100.0;
// (in thousandths of the roughness (alpha) from the environment: under it a
// surface's own glossy path ends in the world cache at its first opaque hit
// that is not a mirror, as a pane's reflection does; 0 none, the old)
const SPECULAR_SHARP_ROUGHNESS: f32 = f32(constants::SPECULAR_SHARP_ROUGHNESS) / 1000.0;
// (1: a clear coat's lobe under it takes that rule too, which turned Chief's
// armour to a mirror; 0: the coats' paths as before, the default)
const SPECULAR_SHARP_COATS: u32 = constants::SPECULAR_SHARP_COATS;
// (1: a cache cell's stored sample count is the history its blend used, so
// a cell that just followed a change holds a short history and lets go of a
// flash as fast as it took it; 0: the count climbs regardless, as before)
const CACHE_HISTORY_CLAMP: u32 = constants::CACHE_HISTORY_CLAMP;
// (1: a cell's light dropping is seen the update it drops, not when the
// smoothed delta catches up: a flash let go in a few updates; 0: as before)
const CACHE_DROP_DETECT: u32 = constants::CACHE_DROP_DETECT;
// (the drop, in hundredths of the cell's light, below which a drop is not
// one; and the fewest samples a drop, or the clamp, leaves a cell)
const CACHE_DROP_THRESHOLD: u32 = constants::CACHE_DROP_THRESHOLD;
const CACHE_DROP_FLOOR: u32 = constants::CACHE_DROP_FLOOR;
// (ReSTIR GI's guided initial sampling, GI_GUIDE in restir_gi.wesl: the most
// of the candidates aimed at the temporal reservoir's sample, in hundredths,
// held under 0.9 where it is used; the cone's half-angle in degrees, held to
// 1 to 80 there; and in hundredths of a steradian the effective solid angle
// of the pixel's light at which the guide fades out)
const GI_GUIDE_SHARE: f32 = f32(constants::GI_GUIDE_SHARE) / 100.0;
const GI_GUIDE_CONE: f32 = f32(constants::GI_GUIDE_CONE);
const GI_GUIDE_WIDE: f32 = f32(constants::GI_GUIDE_WIDE) / 100.0;
// (ReSTIR GI's spatial reuse radius in pixels, restir_gi.wesl: the disk its
// spatial pass draws a neighbour from; 30 by default, as the constant was,
// and 30 for a pipeline built without the definition)
@if((GI_SPATIAL_RADIUS))
const GI_SPATIAL_RADIUS: f32 = f32(constants::GI_SPATIAL_RADIUS);
@if((!(GI_SPATIAL_RADIUS)))
const GI_SPATIAL_RADIUS: f32 = 30.0;
// (ReSTIR GI's spatial neighbours a pixel merges, restir_gi.wesl, held to
// at most 16 there; 1 by default, as before, and 1 for a pipeline built
// without the definition)
@if((GI_SPATIAL_COUNT))
const GI_SPATIAL_COUNT: u32 = constants::GI_SPATIAL_COUNT;
@if((!(GI_SPATIAL_COUNT)))
const GI_SPATIAL_COUNT: u32 = 1u;
// (ReSTIR GI's guide taken from a neighbour's history where the pixel's own
// gives none, restir_gi.wesl, GI_GUIDE: how many of last frame's reservoirs
// near the pixel it offers, held to at most 16 there, 8 by node.rs's
// default, 0 the old (and 0 for a pipeline built without the definition);
// and within how many pixels of the pixel's reprojected place, 30)
@if((GI_GUIDE_NEIGHBOURS))
const GI_GUIDE_NEIGHBOURS: u32 = constants::GI_GUIDE_NEIGHBOURS;
@if((!(GI_GUIDE_NEIGHBOURS)))
const GI_GUIDE_NEIGHBOURS: u32 = 0u;
@if((GI_GUIDE_RADIUS))
const GI_GUIDE_RADIUS: f32 = f32(constants::GI_GUIDE_RADIUS);
@if((!(GI_GUIDE_RADIUS)))
const GI_GUIDE_RADIUS: f32 = 30.0;
// (lit fog, lit_fog.wesl: the a-trous prefilter's levels, 0 none, the old
// 5x5 inside lit_fog_accumulate; the most frames of the history, 24 the old;
// the history's clamp band in hundredths of the prefiltered light, 0 none,
// the old; the depth weights' tolerance in thousandths of the view depth;
// the estimate's candidates from the light tiles. A pipeline built without
// the definitions gets the old values throughout)
@if((LIT_FOG_LEVELS))
const LIT_FOG_LEVELS: u32 = constants::LIT_FOG_LEVELS;
@if((!(LIT_FOG_LEVELS)))
const LIT_FOG_LEVELS: u32 = 0u;
@if((LIT_FOG_FRAMES))
const LIT_FOG_FRAMES: u32 = constants::LIT_FOG_FRAMES;
@if((!(LIT_FOG_FRAMES)))
const LIT_FOG_FRAMES: u32 = 24u;
@if((LIT_FOG_CLAMP))
const LIT_FOG_CLAMP: u32 = constants::LIT_FOG_CLAMP;
@if((!(LIT_FOG_CLAMP)))
const LIT_FOG_CLAMP: u32 = 0u;
// (the power of the share a clamped history kept by which its frame count is
// scaled; 2 the first form, and 2 for a pipeline built without the
// definition, where the clamp is off anyway)
@if((LIT_FOG_CLAMP_POWER))
const LIT_FOG_CLAMP_POWER: u32 = constants::LIT_FOG_CLAMP_POWER;
@if((!(LIT_FOG_CLAMP_POWER)))
const LIT_FOG_CLAMP_POWER: u32 = 2u;
// (the clamp band widened by this many tenths of the prefiltered light's own
// noise at the pixel, 0 the old band, and 0 for a pipeline built without the
// definition)
@if((LIT_FOG_CLAMP_NOISE))
const LIT_FOG_CLAMP_NOISE: u32 = constants::LIT_FOG_CLAMP_NOISE;
@if((!(LIT_FOG_CLAMP_NOISE)))
const LIT_FOG_CLAMP_NOISE: u32 = 0u;
// (a surface past an opaque fog's reach taken as the sky, 1 by default, 0
// the old, and 0 for a pipeline built without the definition)
@if((LIT_FOG_REACH))
const LIT_FOG_REACH: u32 = constants::LIT_FOG_REACH;
@if((!(LIT_FOG_REACH)))
const LIT_FOG_REACH: u32 = 0u;
// (the clamp band's widening by the noise faded out by the pixel's motion,
// gone at this many tenths of a render pixel a frame; 0 the old: in full)
@if((LIT_FOG_NOISE_STILL))
const LIT_FOG_NOISE_STILL: u32 = constants::LIT_FOG_NOISE_STILL;
@if((!(LIT_FOG_NOISE_STILL)))
const LIT_FOG_NOISE_STILL: u32 = 0u;
// (lit fog's point and spot lights sampled on their own, by their light along
// the ray, LIT_FOG_LOCAL samples a pixel, 1 by default; 0 the old, from the
// light tiles, and 0 for a pipeline built without the definition)
@if((LIT_FOG_LOCAL))
const LIT_FOG_LOCAL: u32 = constants::LIT_FOG_LOCAL;
@if((!(LIT_FOG_LOCAL)))
const LIT_FOG_LOCAL: u32 = 0u;
// (the history refused where the surface it was gathered over is not the
// pixel's, by the previous frame's depth, 1 by default, 0 the old, and 0 for a
// pipeline built without the definition)
@if((LIT_FOG_DISOCCLUSION))
const LIT_FOG_DISOCCLUSION: u32 = constants::LIT_FOG_DISOCCLUSION;
@if((!(LIT_FOG_DISOCCLUSION)))
const LIT_FOG_DISOCCLUSION: u32 = 0u;
@if((LIT_FOG_DEPTH))
const LIT_FOG_DEPTH: u32 = constants::LIT_FOG_DEPTH;
@if((!(LIT_FOG_DEPTH)))
const LIT_FOG_DEPTH: u32 = 50u;
@if((LIT_FOG_CANDIDATES))
const LIT_FOG_CANDIDATES: u32 = constants::LIT_FOG_CANDIDATES;
@if((!(LIT_FOG_CANDIDATES)))
const LIT_FOG_CANDIDATES: u32 = 16u;
// (CACHE_MISS_CONTINUE, world_cache_estimate.wesl: a query counts as a miss,
// its path continued one bounce, when the cell it answered from has fewer
// than CACHE_MISS_SAMPLES samples (no cell and a cell never updated always
// do; 4 takes in a warm-started birth too); and the sites that continue, a
// bit mask: 1 ReSTIR GI's initial sample point, 2 specular GI's cache reads
// at rough hits, 4 the cache's own GI ray. 1 and 7 by default, and for a
// pipeline built without the definitions)
@if((CACHE_MISS_SAMPLES))
const CACHE_MISS_SAMPLES: u32 = constants::CACHE_MISS_SAMPLES;
@if((!(CACHE_MISS_SAMPLES)))
const CACHE_MISS_SAMPLES: u32 = 1u;
// (CACHE_MISS_COARSER, world_cache_query.wesl: how many levels of detail
// coarser a read that would be black looks for a cell with a sample; 2 by
// default, and for a pipeline built without the definition; 0 none)
@if((CACHE_MISS_COARSER_LEVELS))
const CACHE_MISS_COARSER_LEVELS: u32 = constants::CACHE_MISS_COARSER_LEVELS;
@if((!(CACHE_MISS_COARSER_LEVELS)))
const CACHE_MISS_COARSER_LEVELS: u32 = 2u;
// (the world cache's probe steps after a hash collision, at least 1, and the
// frames a cell lives unread, at least 1: world_cache_query.wesl's
// WORLD_CACHE_MAX_SEARCH_STEPS and WORLD_CACHE_CELL_LIFETIME; 3 and 10 by
// default, as the constants were, and for a pipeline built without the
// definitions)
@if((CACHE_SEARCH_STEPS))
const CACHE_SEARCH_STEPS: u32 = constants::CACHE_SEARCH_STEPS;
@if((!(CACHE_SEARCH_STEPS)))
const CACHE_SEARCH_STEPS: u32 = 3u;
@if((CACHE_CELL_LIFETIME))
const CACHE_CELL_LIFETIME: u32 = constants::CACHE_CELL_LIFETIME;
@if((!(CACHE_CELL_LIFETIME)))
const CACHE_CELL_LIFETIME: u32 = 10u;
// (restir_di's cold cells, DI_COLD_CELLS: a cell with fewer samples than
// this and no light slots counts as cold; 8 by default, and for a pipeline
// built without the definition)
@if((DI_COLD_CELL_SAMPLES))
const DI_COLD_CELL_SAMPLES: u32 = constants::DI_COLD_CELL_SAMPLES;
@if((!(DI_COLD_CELL_SAMPLES)))
const DI_COLD_CELL_SAMPLES: u32 = 8u;
@if((CACHE_MISS_SITES))
const CACHE_MISS_SITES: u32 = constants::CACHE_MISS_SITES;
@if((!(CACHE_MISS_SITES)))
const CACHE_MISS_SITES: u32 = 7u;