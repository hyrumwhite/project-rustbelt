#ifndef __FRAME_PARTS_H
#define __FRAME_PARTS_H

/* HALO_FRAME_PARTS_LOG=<path> (port/linux/src/d3d8_gl.c): where a frame's
time went, marked by main.c and render.c at the ends of its parts; a line
in that file for each frame over HALO_FRAME_PARTS_LOG_MS (8) of work */
enum
{
	_frame_part_start, /* main_loop: the frame begun */
	_frame_part_input, /* input, the menus, the network */
	_frame_part_simulation, /* player_control_update and game_time_update: the ticks and steps */
	_frame_part_camera, /* director, observer, game engine */
	_frame_part_sound, /* main_game_render's sound_render */
	_frame_part_draw, /* render_frame up to bevy_bridge_export_frame */
	_frame_part_export, /* bevy_bridge_export_frame */
	_frame_part_render, /* the rest of main_game_render */
	_frame_part_present, /* main_present_frame: the overlay shared, the swap, the pacing */
	NUMBER_OF_FRAME_PARTS
};
void frame_parts_mark(int part);
/* and named sections inside the parts (a tick's calls, the steps): the
clock (nanoseconds; 0 with the log off), and the time since `started` added
to the section `name` (a string that lives as long as the game; at most 48
sections a frame), listed on a frame's line after its parts */
unsigned long long frame_parts_clock(void);
void frame_parts_section(char const *name, unsigned long long started);

#endif /* __FRAME_PARTS_H */
