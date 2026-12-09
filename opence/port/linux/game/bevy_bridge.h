/*
BEVY_BRIDGE.H

The world, each frame, for a Bevy renderer (bevy_bridge.c).
*/

#ifndef __BEVY_BRIDGE_H
#define __BEVY_BRIDGE_H
#pragma once

struct render_window;
struct bevy_bridge_sprite_batch;
struct bevy_bridge_sprite_vertex;
struct bevy_bridge_screen_draw;
struct bevy_bridge_screen_vertex;
struct real_matrix4x3;

/* render_frame, once a frame: the windows it draws */
void bevy_bridge_export_frame(
	struct render_window const *windows,
	short window_count);

/* game_time_initialize_for_new_map: a map was loaded, so the game holds its
ticks until the viewer has the level in place (HALO_BEVY_BRIDGE_HOLD) */
void bevy_bridge_note_map_load(void);
/* game_time_update and main_loop: TRUE while the game should run no ticks,
the viewer still compiling its shaders and loading the level after a map
load; frames are still rendered and exported */
boolean bevy_bridge_hold_ticks(void);
/* d3d8_gl.c's frame timing (port/linux/src): whether the game held its
ticks at a load since it last asked, and how many maps have been loaded */
unsigned char bevy_bridge_frame_timing_hold(unsigned long *map_loads);
/* the last exported frame's index, tick and interpolation fraction */
unsigned long bevy_bridge_frame_trace(unsigned long *tick, float *fraction);

/* a model the game draws by itself, posed and coloured (its change colours,
or NULL; first_person_weapons.c): shared with the next frame */
void bevy_bridge_record_model(
	long model_index,
	struct real_matrix4x3 const *node_matrices,
	short node_count,
	real_rgb_color const *change_colors,
	real const *function_values,
	real active_camouflage);

/* sound_manager.c: the first player's listener, which the renderer may
move to its own camera; TRUE if it did */
boolean bevy_bridge_listener(
	real_matrix4x3 *matrix);

/* with game.bevy_bridge_overlay on: TRUE (the renderer draws the opaque
world itself, so render_window draws it only into the depth buffer) */
boolean bevy_bridge_overlay_enabled(void);
/* with game.bevy_bridge_viewer_glass on too: TRUE (the renderer draws glass
and water itself, ray traced, so the game leaves them out of its overlay) */
boolean bevy_bridge_viewer_draws_glass(void);
/* with game.bevy_bridge_viewer_transparent on too: TRUE (the renderer draws
the transparent chicago and generic shaders itself, so the game leaves them
out of its overlay) */
boolean bevy_bridge_viewer_draws_transparent(void);
/* with game.bevy_bridge_viewer_fog on too: TRUE (the renderer fogs the world
itself, from the fog each frame shares, so the game draws no environment
fog into its overlay) */
boolean bevy_bridge_viewer_draws_fog(void);
/* rasterizer_window_set_fog: the fog the first player's window is drawn
with (struct render_fog), for the frame's export */
void bevy_bridge_note_fog(void const *fog);
/* rasterizer_environment_fog_screen_share: the fog screen this frame's
window would have drawn (struct bevy_bridge_fog_screen), for its export */
void bevy_bridge_note_fog_screen(void const *screen);
/* with game.bevy_bridge_viewer_decals on too: TRUE (the renderer draws the
decals itself, from those each frame shares, so the game draws none) */
boolean bevy_bridge_viewer_draws_decals(void);
/* with game.bevy_bridge_viewer_effects on too: TRUE (the renderer draws the
sprites itself, from the batches each frame shares, so the game draws
none) */
boolean bevy_bridge_viewer_draws_effects(void);
/* render_sprite.c: a batch of sprites the first player's window would have
drawn (struct bevy_bridge_sprite_batch, its vertices already in the game's
coordinates), for the frame's export; FALSE if there is no room */
boolean bevy_bridge_note_sprite_batch(struct bevy_bridge_sprite_batch const *batch,
	struct bevy_bridge_sprite_vertex const *vertices);
/* with game.bevy_bridge_viewer_hud on too: TRUE (the renderer draws the
HUD's and menus' screen quads itself, from those each frame shares, so the
game draws none whose bitmaps are tags) */
boolean bevy_bridge_viewer_draws_hud(void);
/* rasterizer_xbox_dynavobgeom.c: a screen quad a window would have drawn
(struct bevy_bridge_screen_draw and its vertices), for the frame's export;
FALSE if there is no room */
boolean bevy_bridge_note_screen_draw(struct bevy_bridge_screen_draw const *draw,
	struct bevy_bridge_screen_vertex const *vertices);
/* a texture the screen quads are drawn with in place of a bitmap (its id
as struct bevy_bridge_screen_texture's, its PNG, its flags), shared once:
its index, or all ones if there is no room */
unsigned long bevy_bridge_screen_texture(unsigned long id, void const *png, unsigned long size, unsigned long flags);
/* rasterizer_xbox_screen_effect.c: the first player's screen flash
(render_screen_flash's type, intensity and colour: alpha, red, green,
blue), for the frame's export */
void bevy_bridge_note_screen_flash(short type, float intensity, float const color[4]);
/* rasterizer_xbox_screen_effect.c: the screen effect over the first
player's view (struct bevy_bridge_screen_effect), for the frame's export */
struct bevy_bridge_screen_effect;
void bevy_bridge_note_screen_effect(struct bevy_bridge_screen_effect const *effect);
/* a screen map for a bitmap (struct bitmap_data): the port's art in its
place (a screen texture) or its tag's bitmap; FALSE if it is neither */
struct bevy_bridge_screen_map;
boolean bevy_bridge_screen_map_from_bitmap(void const *bitmap, struct bevy_bridge_screen_map *map);
/* the bitmap tag and index a bitmap (struct bitmap_data) belongs to; FALSE
if it is no tag's (a movie's frame, the text cache) */
boolean bevy_bridge_bitmap_tag(void const *bitmap, unsigned long *tag_index, unsigned short *bitmap_index);
/* rasterizer_xbox_decals.c: a decal the first player's window would have
drawn, its quads' vertices as the game keeps them (struct
bevy_bridge_decal_vertex), for the frame's export */
void bevy_bridge_note_decal(long decal_index, long map, short bitmap_index, short layer,
	short blend_function, unsigned long color, unsigned long intensity,
	void const *vertices, long quad_count, boolean permanent);

/* the overlay buffer to fill with a width x height picture
(bevy_bridge_protocol.h), or NULL; bevy_bridge_overlay_commit shares it */
unsigned char *bevy_bridge_overlay_begin(
	unsigned long width,
	unsigned long height);
void bevy_bridge_overlay_commit(void);
/* the pixels of the overlay last committed, if it was drawn (not empty),
shared its pixels (not a shared texture) and is width x height, else NULL (not the buffer bevy_bridge_overlay_begin
handed out) */
unsigned char const *bevy_bridge_overlay_last(
	unsigned long width,
	unsigned long height);
/* (protocol 56) the overlay buffer bevy_bridge_overlay_begin handed out
shares no pixels but the shared texture `slot` of the set `serial`
(bevy_bridge_protocol.h, struct bevy_bridge_overlay_shared) */
void bevy_bridge_overlay_mark_shared(unsigned long serial, unsigned long slot);
/* (protocol 56) the viewer's set of shared overlay textures copied into
*set, when there is one, its serial is not `known` and it was made for this
process; FALSE otherwise */
struct bevy_bridge_overlay_shared;
boolean bevy_bridge_overlay_shared_set(unsigned long known, struct bevy_bridge_overlay_shared *set);
/* (protocol 56) tells the viewer the set `serial` was imported, or refused */
void bevy_bridge_overlay_shared_answer(unsigned long serial, boolean imported);
/* (protocol 56) the shared slots the viewer may still be drawing from (bit
n for slot n), read after bevy_bridge_overlay_begin */
unsigned long bevy_bridge_overlay_shared_held(void);
/* when the viewer last looked for an overlay and how often it looks
(microseconds of the performance counter, wrapping); FALSE if it doesn't say */
boolean bevy_bridge_overlay_viewer(unsigned long *looked, unsigned long *interval);
/* (protocol 55) sdl_platform.c: the display settings (struct
bevy_bridge_display, its serial ignored), shared with the viewer for its
window to take, at the window's opening and each time Settings saves them;
the bridge mapped first if it is not yet */
struct bevy_bridge_display;
void bevy_bridge_display_share(struct bevy_bridge_display const *display);
/* (protocol 55) the size in pixels of the viewer's picture the game's is
shown at (bevy_bridge_shared.viewer_screen), which the game draws at and
the menus' pointer is a fraction of; FALSE while the viewer gives none (or
one under 320x240), or the bridge is not mapped */
boolean bevy_bridge_viewer_screen(long *width, long *height);

/* projectiles.c, with game.bevy_bridge_ray_tests: each projectile_update
recorded for a renderer to replay (bevy_bridge_projectile_record) */
void bevy_bridge_projectile_begin(long projectile_index);
void bevy_bridge_projectile_collision(void);
void bevy_bridge_projectile_touched_object(void);
/* collisions.c: an object a projectile's ray test visited; projectiles.c:
what its impact damage reported, and its guided steering */
void bevy_bridge_projectile_object(long object_index);
void bevy_bridge_projectile_damage(short material_type);
void bevy_bridge_projectile_guidance(long projectile_index, long target_index, void const *target_center_of_mass);
void bevy_bridge_projectile_end(long projectile_index);

/* bipeds.c, with game.bevy_bridge_ray_tests: each biped_update_physics
recorded for a renderer to replay (bevy_bridge_biped_record); `physics` is
bipeds.c's struct biped_physics */
void bevy_bridge_biped_physics_begin(long biped_index, void const *physics, unsigned long size,
	int stand_test, float stand_height, float stand_radius);
void bevy_bridge_biped_physics_end(void const *physics, unsigned long size);
/* bipeds.c, with game.bevy_bridge_ray_tests: each biped_update_moving
recorded for a renderer to replay (bevy_bridge_biped_moving_record), with
what it asks of the rest of the game; and, during it, what the actor's jump
aim answered and whether it aborted the unit's animation */
int bevy_bridge_biped_moving_recording(void);
void bevy_bridge_biped_moving_begin(long biped_index, char state_desired, int crouching,
	float const *aiming_vector, float difficulty_infection_forms, float speed_multiplier,
	int cinematic, int double_speed, int coop_player_collisions, int actor_leaping, int recorded_animation);
void bevy_bridge_biped_moving_end(long biped_index, char state_desired, int crouching);
void bevy_bridge_biped_actor_jump(int jumped, float const *velocity);
void bevy_bridge_biped_aborted_animation(void);
/* bipeds.c: each biped_update of an unparented biped recorded up to its
animation update (bevy_bridge_biped_update_record), and the random seed as
its airborne update begins */
void bevy_bridge_biped_update_begin(long biped_index, int enhanced_animation);
void bevy_bridge_biped_update_end(long biped_index, char state_desired, int crouching);
void bevy_bridge_biped_update_airborne(void);
/* units.c: each unit_update_animation of a biped recorded
(bevy_bridge_unit_animation_record), with the side effects it had */
void bevy_bridge_unit_animation_begin(long unit_index, char state_desired, int crouching,
	short magic_base_seat_index, char const *weapon_label);
void bevy_bridge_unit_animation_end(long unit_index, short result);
void bevy_bridge_unit_animation_side_effect(unsigned long effect);
/* objects.c: a sample of object_compute_node_matrices recorded
(bevy_bridge_pose_record): the orientations before and after the object
type's preprocess, and the matrices */
void bevy_bridge_pose_begin(long object_index, void const *node_orientations, short node_count,
	short frame_index, int world_relative, void const *parent_node_matrix);
void bevy_bridge_pose_preprocessed(long object_index, void const *node_orientations);
void bevy_bridge_pose_end(long object_index, void const *node_matrices);
/* bipeds.c: a player's melee step recorded (bevy_bridge_melee_record):
begun with its weapon (NONE for none), a melee started or its damage caused
(1, 2), and ended */
void bevy_bridge_melee_begin(long biped_index, long weapon_index);
/* physics.c: a vehicle's physics_update recorded
(bevy_bridge_vehicle_physics_record): begun with what its vehicle code gave
it, each other vehicle its unit collisions consider, and ended with its
mass points */
void bevy_bridge_vehicle_physics_begin(long vehicle_index, void const *powered_mass_points, short powered_count,
	void const *magic_force, void const *magic_torque, int old_physics);
void bevy_bridge_vehicle_physics_other(long object_index);
/* vehicles.c: a vehicle_update recorded (bevy_bridge_vehicle_update_record),
to its animation */
void bevy_bridge_vehicle_update_begin(long vehicle_index);
void bevy_bridge_vehicle_update_end(long vehicle_index);
void bevy_bridge_vehicle_physics_end(long vehicle_index, void const *mass_points, short mass_point_count);
void bevy_bridge_melee_event(long biped_index, unsigned long event);
void bevy_bridge_melee_end(long biped_index);

/* collisions.c: collision_get_features_in_sphere's calls, and each object
object_get_features_in_sphere visits, during a recorded biped update */
void bevy_bridge_features_call(void);
void bevy_bridge_feature_object(long object_index);

#include "frame_parts.h" /* HALO_FRAME_PARTS_LOG */

#endif /* __BEVY_BRIDGE_H */
