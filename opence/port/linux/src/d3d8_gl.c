/*
D3D8_GL.C

The Xbox Direct3D 8 device, implemented with OpenGL 4.5.

The game drives the device through the XDK's inline functions, which keep
the "simple" render states in D3D__RenderState and call into this file for
everything else. At each draw the full state is read back from there and
translated: the vertex program into GLSL once per shader (nv2a_vsh.c), the
pixel shader - texture stages and register combiners, 57 render states -
into GLSL once per combination (nv2a_psh.c), and the rest into GL state.

Conventions carried over from the Xbox:
- Clip space is D3D's (depth 0..1, y down in window space). glClipControl
  (GL_UPPER_LEFT, GL_ZERO_TO_ONE) makes GL agree, so viewports, scissors and
  texture rows line up with D3D's top-left origin; the window blit at
  Present flips the image back for display.
- Render targets and textures are identified by the physical address in
  their Data field. A texture whose data is a render target samples the GL
  render target directly (render-to-texture).
- Vertex data is read from guest memory at draw time.
*/

#include "xgpu.h"
#include "sdl_platform.h"
#include "halo_ui_pointer.h"
#include "port_config.h"
#include "main/console.h"
#include "../game/bevy_bridge_protocol.h"

#include <SDL3/SDL.h>

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

void d3d8_surface_initialize(D3DSurface *surface, D3DFORMAT format, unsigned long width, unsigned long height);
void d3d8_surface_resize(D3DSurface *surface, D3DFORMAT format, unsigned long width, unsigned long height);

#ifdef HALO_ANDROID
/* OpenGL ES 3 (port/android/README.md): the desktop formats, enumerants
and entry points used below that ES lacks */
#define GL_BGRA GL_RGBA
#define glDepthRange glDepthRangef
#define glClearDepth glClearDepthf
#ifndef GL_TEXTURE_MAX_ANISOTROPY_EXT
#define GL_TEXTURE_MAX_ANISOTROPY_EXT 0x84fe
#endif
#ifndef GL_TEXTURE_BORDER_COLOR
#define GL_TEXTURE_BORDER_COLOR 0x1004
#endif
#ifndef GL_CLAMP_TO_BORDER
#define GL_CLAMP_TO_BORDER 0x812d
#endif

/* what the context supports (gl_initialize) */
struct xgpu_capabilities xgpu_capabilities;
#endif

/* ---------- the screen's width

The Xbox screen is 640x480. The native ports can draw a wider one: 480
lines, and as many columns as the display's shape gives. On Android that is
display.screen_width (port_config.c; 640 keeps 4:3); on the desktop, the
shape of the window (of the display while the game is fullscreen, or of
display.resolution), and 640 where display.resolution_scaling is "original".
The game's camera derives its horizontal field of view from the viewport, so
the 3D view simply widens. The menus and full-screen overlays are laid out
for 640 columns; while they draw (halo_screen_ui_offset), everything shifts
right to center them.

The desktop also draws at that resolution (platform_screen_mode): render
targets the size of the screen get that many pixels (screen_scale), and
viewports, clears and visibility counts are scaled to match, so the game
still works in its 480 lines; "original" draws 640x480, scaled up at
presentation. The width and the scale change only between frames, after one
is presented (halo_screen_commit). */

#define SCREEN_HEIGHT 480
#define SCREEN_MAXIMUM_WIDTH 1920

/* the width the game draws, 0 until first asked, and how many pixels a
render target the size of the screen has per unit of it */
static long screen_width;
static float screen_scale[2] = { 1.0f, 1.0f };
static long ui_offset;
#define UI_OFFSET ((GLint)ui_offset)

/* ---------- anti-aliasing

display.anti_aliasing, off unless it is set: the Xbox drew without any.
"fxaa" and "smaa" are passes over each window's 3D view before the HUD and
menus are drawn over it (halo_screen_anti_alias, xgpu_post.c); "ssaa2x"
draws the screen's targets at twice the resolution each way
(screen_mode_choose), which the display blit scales down; "msaa2x" to
"msaa8x" draw the back buffer and its depth buffer with that many samples a
pixel (render_target_multisample). The setting is read again between frames
(halo_screen_commit), so that a change applies from the next one. */

enum
{
	_anti_aliasing_off,
	_anti_aliasing_fxaa,
	_anti_aliasing_smaa,
	_anti_aliasing_ssaa,
	_anti_aliasing_msaa,
};

static const struct
{
	const char *name;
	int mode;
	int samples;
} anti_aliasing_values[] =
{
	{ "off", _anti_aliasing_off, 0 },
	{ "fxaa", _anti_aliasing_fxaa, 0 },
#ifdef HALO_ANDROID
	/* (SMAA's three passes and supersampling's four times the pixels are
	more than a phone's GPU has to spare: FXAA in SMAA's place, and none) */
	{ "smaa", _anti_aliasing_fxaa, 0 },
	{ "ssaa2x", _anti_aliasing_off, 0 },
#else
	{ "smaa", _anti_aliasing_smaa, 0 },
	{ "ssaa2x", _anti_aliasing_ssaa, 0 },
#endif
	{ "msaa2x", _anti_aliasing_msaa, 2 },
	{ "msaa4x", _anti_aliasing_msaa, 4 },
	{ "msaa8x", _anti_aliasing_msaa, 8 },
};

#define NUMBER_OF_ANTI_ALIASING_VALUES ((int)(sizeof(anti_aliasing_values) / sizeof(anti_aliasing_values[0])))

/* the value in effect, -1 until the setting is first read; multisampling's
samples a pixel, at most the GPU's (anti_aliasing_prepare); and the GPU's
most samples and largest target (texture and renderbuffer), 0 until the GL
context exists */
static int anti_aliasing_value = -1;
static int anti_aliasing_samples;
static GLint anti_aliasing_maximum_samples, maximum_target_size;

static void anti_aliasing_prepare(void);

/* display.anti_aliasing's value (none of them: the first, off) */
static void anti_aliasing_read(void)
{
	const char *setting = config_string("display.anti_aliasing");
	int value;

	for (value = NUMBER_OF_ANTI_ALIASING_VALUES - 1;
		value > 0 && strcmp(setting, anti_aliasing_values[value].name);
		value--)
	{
	}
	if (value == anti_aliasing_value)
		return;
	anti_aliasing_value = value;
	if (strcmp(setting, anti_aliasing_values[value].name))
		platform_log("anti-aliasing: \"%s\" is unknown, so off", setting);
	else
		platform_log("anti-aliasing: %s", setting);
	anti_aliasing_prepare();
}

static int anti_aliasing(void)
{
	if (anti_aliasing_value < 0)
		anti_aliasing_read();
	return anti_aliasing_values[anti_aliasing_value].mode;
}

#ifndef HALO_ANDROID
static BOOL overlay_enabled(void);
#endif

static void screen_mode_choose(long *width, float scale[2])
{
#ifdef HALO_ANDROID
	/* display.screen_width, or 0 for the display's shape, which the app
	passes (port/android/host/host_main.c) */
	const char *display = getenv("HALO_DISPLAY_WIDTH");

	*width = config_integer("display.screen_width");
	if (*width <= 0)
		*width = display ? atol(display) : 640;
	if (*width < 640)
		*width = 640;
	if (*width > 1600)
		*width = 1600;
	*width &= ~1L;
	scale[0] = scale[1] = 1.0f;
#else
	long display_width, display_height;

	*width = 640;
	scale[0] = scale[1] = 1.0f;
	if (platform_screen_mode(&display_width, &display_height) && display_width > 0 && display_height > 0)
	{
		long wanted = (SCREEN_HEIGHT * display_width + display_height / 2) / display_height;

		*width = wanted < 640 ? 640 : wanted > SCREEN_MAXIMUM_WIDTH ? SCREEN_MAXIMUM_WIDTH : wanted & ~1L;
		scale[0] = (float)display_width / (float)*width;
		scale[1] = (float)display_height / (float)SCREEN_HEIGHT;
		/* a display narrower or wider than the game can be: the picture
		keeps its shape and the display blit letterboxes it */
		if (*width != wanted && *width != (wanted & ~1L))
			scale[0] = scale[1] = scale[0] < scale[1] ? scale[0] : scale[1];
		/* supersampling: twice the pixels each way, or as many as the GPU's
		largest target has (once it is known), which the display blit
		scales down; not with "original" resolution scaling, which draws
		the Xbox's 640x480 */
		if (anti_aliasing() == _anti_aliasing_ssaa && maximum_target_size > 0)
		{
			float factor = 2.0f;

			if (*width * scale[0] * factor > (float)maximum_target_size)
				factor = (float)maximum_target_size / (*width * scale[0]);
			if (SCREEN_HEIGHT * scale[1] * factor > (float)maximum_target_size)
				factor = (float)maximum_target_size / (SCREEN_HEIGHT * scale[1]);
			/* (nor more than the largest overlay, which is the back buffer:
			a larger one is not shared, and the viewer waits for it) */
			if (overlay_enabled() && *width * scale[0] * SCREEN_HEIGHT * scale[1] * factor * factor >
				(float)BEVY_BRIDGE_OVERLAY_MAXIMUM_PIXELS)
			{
				factor = sqrtf((float)BEVY_BRIDGE_OVERLAY_MAXIMUM_PIXELS / (*width * scale[0] * SCREEN_HEIGHT * scale[1])) * 0.999f;
			}
			if (factor > 1.0f)
			{
				scale[0] *= factor;
				scale[1] *= factor;
			}
		}
	}
#endif
}

long halo_screen_width(void)
{
	if (!screen_width)
	{
		screen_mode_choose(&screen_width, screen_scale);
		platform_log("screen: %ldx%d drawn at %.0fx%.0f", screen_width, SCREEN_HEIGHT,
			screen_width * screen_scale[0], SCREEN_HEIGHT * screen_scale[1]);
	}
	return screen_width;
}

/* the display's pixels for each of the 480 lines (text_hires.c) */
float halo_screen_pixel_scale(void)
{
	halo_screen_width();
	return screen_scale[1];
}

/* display.shadow_resolution: the size the shadow maps are drawn at.

Each object's shadow is drawn from above into a 128x128 map, blurred into
another and projected onto the level under it (rasterizer_xbox_shadows.c).
On a large screen, a shadow's 128 texels show as steps along its edge, which
crawl as the object moves. The two maps, the game's only R5G6B5 render
targets (rasterizer_xbox.c), can be drawn larger as the screen's targets are
(render_target_get): the game's viewports, clears and quads, in its 128 units,
scale up with them. The scale is a power of two up to 8 (1024x1024), which
the blur needs to cover the same part of the map as the Xbox's
(rasterizer_shadow_convolve); 1, the default, draws them as the Xbox did. It
changes only between frames (halo_screen_commit). */
#define SHADOW_MAP_SIZE 128
#define SHADOW_MAP_MAXIMUM_SCALE 8

/* 0 until first asked */
static long shadow_scale;
static unsigned long shadow_scale_read_at;

static long shadow_scale_choose(void)
{
	long resolution = config_integer("display.shadow_resolution");
	long scale = 1;

	while (scale < SHADOW_MAP_MAXIMUM_SCALE && SHADOW_MAP_SIZE * scale * 2 <= resolution)
		scale *= 2;
	return scale;
}

/* the shadow maps' pixels for each of their 128 texels each way */
long halo_shadow_map_scale(void)
{
	if (!shadow_scale)
	{
		shadow_scale_read_at = config_changes();
		shadow_scale = shadow_scale_choose();
		platform_log("shadow maps: %ldx%ld", SHADOW_MAP_SIZE * shadow_scale, SHADOW_MAP_SIZE * shadow_scale);
	}
	return shadow_scale;
}

void halo_screen_ui_offset(unsigned char centered)
{
	ui_offset = centered ? (halo_screen_width() - 640) / 2 : 0;
}

/* how far right the menus are shifted while they draw (in the 480 lines'
units), for what the game shares instead of drawing (bevy_bridge.c) */
long halo_screen_ui_offset_get(void)
{
	return ui_offset;
}

/* ---------- state the XDK header's inline functions read and write */

DWORD D3D__RenderState[D3DRS_MAX];
DWORD D3D__TextureState[D3DTSS_MAXSTAGES][D3DTSS_MAX];
WORD *D3D__IndexData;
BYTE D3D__StateBlockDirty[1024];

/* ---------- vertex shaders */

#define VERTEX_SHADER_SIGNATURE 0x76736864UL /* 'vshd' */
#define VERTEX_PROGRAM_SLOTS 136

struct vertex_element
{
	unsigned char reg;
	unsigned char stream;
	unsigned char type;
	unsigned char bytes;
	unsigned short offset;
};

struct vertex_shader_object
{
	unsigned long signature;
	unsigned long id;
	DWORD *instructions;
	unsigned long instruction_count;
	struct vertex_element elements[XGPU_VERTEX_ATTRIBUTE_COUNT];
	unsigned long element_count;
	unsigned long packed_mask;
	/* [0] streams per the declaration, [1] immediate mode (all floats) */
	GLuint shader[2];
	/* one of the game's model lighting programs (halo_vertex_shader_lighting),
	whose draws can be lit for each pixel (display.per_pixel_lighting): where
	its lighting's normal and position are (lighting.lights is 0 for the
	others), and its shaders that hand them on, as shader[] */
	struct nv2a_vertex_lighting lighting;
	GLuint lit_shader[2];
	/* a shader lit for each pixel failed to compile or link: lit as the
	vertex shader lights it from then on */
	BOOL lighting_failed;
#ifndef HALO_ANDROID
	/* the vertex array its draws last used, and the streams they had
	(setup_streams: the layout follows from the two) */
	struct vertex_array_entry *vertex_array;
	unsigned long vertex_array_streams;
#endif
	/* which of shader[] and lit_shader[] have been compiled (bits 0 and 1,
	and 2 and 3): one that failed stays 0 and is not compiled again at each
	draw */
	unsigned char shaders_tried;
};

/* ---------- programs */

struct fragment_entry
{
	struct fragment_entry *next;
	unsigned long hash;
	struct nv2a_pixel_shader_key key;
	GLuint shader;
};

/* the uniforms a draw sets besides the vertex constants */
struct draw_uniforms
{
	float viewport_scale[4];
	float viewport_offset[4];
	float point_size;
	float ps_c0[8][4];
	float ps_c1[8][4];
	float ps_final_c0[4];
	float ps_final_c1[4];
	float fog_color[4];
	float fog_parameters[4];
	float alpha_reference;
	float bump_matrix[4][4];
	float bump_luminance[4][4];
	float texture_scale[4][4];
	float screen_offset;
	float texture_lod_bias[4];
};

struct program_entry
{
	struct program_entry *next;
	GLuint vertex_shader;
	GLuint fragment_shader;
	GLuint program;
	GLint constants;
	GLint viewport_scale;
	GLint viewport_offset;
	GLint point_size;
	GLint ps_c0, ps_c1, ps_final_c0, ps_final_c1;
	GLint fog_color, fog_parameters, alpha_reference;
	GLint bump_matrix, bump_luminance, texture_scale;
	GLint texture_lod_bias;
	GLint screen_offset;
	/* the lights of a draw lit for each pixel (XGPU_MODEL_LIGHT_COUNT), and
	constants_serial at their last upload */
	GLint model_lights;
	unsigned long long model_lights_serial;

	/* the vertex constants c[0..constant_count) the program uses; with
	consecutive locations, a changed range is uploaded by itself */
	unsigned long constant_count;
	BOOL constants_consecutive;
	/* constants_serial at the program's last constant upload (constants_store) */
	unsigned long long constants_serial;
	/* draw_uniforms_serial when the uniforms below were brought up to date */
	unsigned long uniforms_serial;
	/* what the program's other uniforms hold (all ones: unknown) */
	struct draw_uniforms uniforms;
};

#define FRAGMENT_BUCKETS 1024
#define PROGRAM_BUCKETS 1024

static struct fragment_entry *fragment_buckets[FRAGMENT_BUCKETS];
static struct program_entry *program_buckets[PROGRAM_BUCKETS];

/* ---------- render targets */

struct render_target_entry
{
	struct render_target_entry *next;
	/* the next with the same address bucket (render_target_bucket) */
	struct render_target_entry *next_in_bucket;
	struct xgpu_render_target target;
	unsigned long last_rendered;
	/* the back buffer or its depth buffer, which the 3D view is drawn into:
	multisampled with multisampling (render_target_multisample) */
	BOOL screen_buffer;
};

/* every draw looks up its targets and whether its textures are render
targets, of which there are dozens */
#define RENDER_TARGET_BUCKET_COUNT 256

static struct render_target_entry *render_target_buckets[RENDER_TARGET_BUCKET_COUNT];

static struct render_target_entry **render_target_bucket(unsigned long data)
{
	return &render_target_buckets[((data >> 12) ^ (data >> 20)) % RENDER_TARGET_BUCKET_COUNT];
}

struct framebuffer_entry
{
	struct framebuffer_entry *next;
	GLuint color;
	GLuint depth;
	/* color and depth are multisampled renderbuffers, not textures */
	BOOL renderbuffers;
	GLuint framebuffer;
};

static struct render_target_entry *render_targets;
static struct framebuffer_entry *framebuffers;

#ifdef _WIN32
/* the back buffer drawn straight into a shared overlay texture (the
overlay's slots, overlay_slots_redirect): the render target whose texture
is a slot's view for the frame (NULL none), the texture of its own, put
back whenever the slots go, and the texture it had the frame before, whose
picture the frame must start from unless it first clears the whole target
(carry, until the frame's first use of it decides; carries counts the
copies made, for HALO_BEVY_DRAW_LOG) */
static struct
{
	struct render_target_entry *entry;
	GLuint own;
	GLuint previous;
	BOOL carry;
	unsigned long carries;
} back_buffer_redirect;

/* the frame's first use of a target: for the back buffer drawn into a slot,
the picture of the frame before copied in, unless the use clears all of
it (cleared) and so needs none of it */
static void back_buffer_used(const struct render_target_entry *entry, BOOL cleared)
{
	if (!back_buffer_redirect.carry || entry != back_buffer_redirect.entry)
		return;
	back_buffer_redirect.carry = FALSE;
	if (cleared || back_buffer_redirect.previous == entry->target.texture)
		return;
	glCopyImageSubData(back_buffer_redirect.previous, GL_TEXTURE_2D, 0, 0, 0, 0,
		entry->target.texture, GL_TEXTURE_2D, 0, 0, 0, 0, (GLsizei)entry->target.gl_width,
		(GLsizei)entry->target.gl_height, 1);
	back_buffer_redirect.carries++;
}
#endif

/* ---------- the device */

#ifdef HALO_ANDROID
/* Mobile drivers (Mali) keep every orphaned copy of a buffer until the GPU
is done with it, so a large buffer orphaned each frame costs its size per
frame in flight and more. Instead each frame streams into the next of a few
smaller buffers, reusing one only once the GPU has finished the frame that
last used it (host_gl_wait_frame). A busy frame streams about 5 MB of
vertices. */
#define STREAM_BUFFER_SIZE (16 * 1024 * 1024)
#define INDEX_BUFFER_SIZE (2 * 1024 * 1024)
#define STREAM_BUFFER_RING 3
#else
#define STREAM_BUFFER_SIZE (32 * 1024 * 1024)
#define INDEX_BUFFER_SIZE (8 * 1024 * 1024)
#endif
#define VISIBILITY_TEST_SLOTS 4096
#ifdef HALO_ANDROID
#define VISIBILITY_QUERY GL_ANY_SAMPLES_PASSED
#define VISIBILITY_ALL_SAMPLES 1000000
#else
#define VISIBILITY_QUERY GL_SAMPLES_PASSED
#endif

struct gl_device
{
	D3DPRESENT_PARAMETERS presentation;
	D3DSurface back_buffer;
	D3DSurface depth_buffer;
	D3DSurface *render_target;
	D3DSurface *depth_stencil;
	D3DVIEWPORT8 viewport;
	D3DMATRIX transforms[D3DTS_MAX];
	D3DBaseTexture *textures[D3DTSS_MAXSTAGES];
	D3DPalette *palettes[D3DTSS_MAXSTAGES];
	D3DSHADERCONSTANTMODE shader_constant_mode;

	struct vertex_shader_object *vertex_shader;
	struct vertex_shader_object *program_slots[VERTEX_PROGRAM_SLOTS];
	unsigned long program_address;
	float constants[XGPU_VERTEX_CONSTANT_COUNT][4];
	float viewport_scale[4];
	float viewport_offset[4];

	struct
	{
		DWORD data;
		UINT stride;
	} streams[16];
	/* SetIndices' base vertex: added to every index of an indexed draw (the
	dynamic vertex buffers keep each buffer's vertices at an offset into one
	vertex buffer, and their triangles count from 0: contrails, lightning) */
	UINT base_vertex_index;

	/* the current value of each input register (SetVertexData) */
	float attributes[XGPU_VERTEX_ATTRIBUTE_COUNT][4];
	BOOL immediate_active;
	D3DPRIMITIVETYPE immediate_type;
	float *immediate_vertices;
	unsigned long immediate_count;
	unsigned long immediate_capacity;

	GLuint vertex_array;
	GLuint stream_buffer;
#ifdef HALO_ANDROID
	GLuint stream_buffers[STREAM_BUFFER_RING];
	GLuint index_buffers[STREAM_BUFFER_RING];
	unsigned long buffer_ring;
#endif
	unsigned long stream_offset;
	GLuint index_buffer;
	unsigned long index_offset;
	GLuint samplers[D3DTSS_MAXSTAGES];

	GLuint queries[VISIBILITY_TEST_SLOTS];
	BOOL query_pending[VISIBILITY_TEST_SLOTS];
	/* the pixels each of the game's pixels covered in the test's target
	(render_target_get), which its count is divided by */
	float query_area[VISIBILITY_TEST_SLOTS];
	GLuint active_query;
	/* the query a test runs on until it ends (swapped into its slot, or with
	the results mapped and the batch full, dropped): a slot of its own, so
	that every slot, 0 too, is a test's (the game's lens flares number
	theirs from 0) */
	GLuint scratch_query;
	BOOL visibility_test_active;
	/* (queries read on the CPU) each slot's latest count known, and whether
	its query has yet to be read: the game spins on a result it is told is
	incomplete, so a query is read only once it says it is available, and
	until then the slot's earlier count stands. A frame of The Library's
	lights makes hundreds of tests. */
	GLuint visibility_known[VISIBILITY_TEST_SLOTS];
	BOOL visibility_unread[VISIBILITY_TEST_SLOTS];
#ifdef HALO_ANDROID
	/* with atomic counters: one counter per test, used as a ring */
	GLuint visibility_counters;
	unsigned long counter_next;
	unsigned long counter_active;
	/* Reading the counters waits for the draws that counted, which stops
	the CPU until the GPU has caught up (the game asks at the start of the
	next frame), halving the frame rate on drivers that queue frames (Zink,
	Turnip). Instead, at the end of each frame the GPU copies them into the
	frame's snapshot buffer of the stream ring, and the frame's tests (each
	a result slot and its counter) are listed with it. Once its fence has
	passed (two frames on, D3DDevice_Present) the CPU reads the snapshot
	into counter_values and gives each listed slot its count: a result is
	the latest count known, as the desktop's query buffer gives. */
	GLuint counter_snapshots[STREAM_BUFFER_RING];
	unsigned short ring_tests[STREAM_BUFFER_RING][VISIBILITY_TEST_SLOTS][2];
	unsigned long ring_test_count[STREAM_BUFFER_RING];
	GLuint counter_values[VISIBILITY_TEST_SLOTS];
	GLuint visibility_latest[VISIBILITY_TEST_SLOTS];
#else
	/* each test's latest result, which the GPU writes (as a query buffer)
	a frame after the test (visibility_copy_batch): the game waits for
	results at the start of the next frame, and a query would stop the CPU
	there until the GPU had caught up */
	GLuint visibility_results_buffer;
	volatile GLuint *visibility_results;
	/* the tests of this frame and of the one before, whose counts the GPU
	is yet to copy into their slots; each batch keeps its own query objects,
	which are not reused until their counts are copied */
	struct
	{
		GLuint queries[VISIBILITY_TEST_SLOTS];
		unsigned short slots[VISIBILITY_TEST_SLOTS];
		unsigned long count;
	} visibility_batches[2];
	unsigned long visibility_batch;
	/* a pipeline flush every flush_every draws (draw_flush), 0 never */
	unsigned long flush_every;
	unsigned long flush_draws;
#endif

	unsigned long frame;
	unsigned long next_vertex_shader_id;
	BOOL gl_ready;
	BOOL created;
};

static struct gl_device device;

/* debug.gpu_stats prints these once a second */
static struct
{
	unsigned long draws, immediate_draws, clears, presents;
	unsigned long skipped_no_program, skipped_no_target, skipped_link;
	unsigned long target_changes;
	/* vertex and index bytes drawn from the mirror, and streamed */
	unsigned long mirrored_bytes, streamed_bytes;
} stats;

static D3DDevice *device_pointer(void)
{
	return (D3DDevice *)&device;
}

static float dword_to_float(DWORD value)
{
	union { DWORD d; float f; } u;

	u.d = value;
	return u.f;
}

static void color_to_vec4(D3DCOLOR color, float *out)
{
	out[0] = ((color >> 16) & 0xff) / 255.0f;
	out[1] = ((color >> 8) & 0xff) / 255.0f;
	out[2] = (color & 0xff) / 255.0f;
	out[3] = ((color >> 24) & 0xff) / 255.0f;
}

/* ---------- debugging settings, read once (gl_initialize) */

static struct
{
	/* debug.gpu_skip_vertex_shaders "<id>,<id>..." drops draws by vertex
	shader, for finding which pass produces something (port_config.c) */
	const char *skip_vertex_shaders;
	const char *dump_shaders;
	BOOL statistics;
} debug_settings;

/* ---------- GL state cache

Consecutive draws share most of their state, but each sets all of it: the
setters here skip the call when GL already holds the value. Code that
changes GL state behind the cache's back (clears, presentation, texture
uploads, render target and framebuffer creation) calls
xgpu_gl_state_invalidate, after which every value is set again. Unknown
values are all ones, which no real value matches (floats become NaN, which
compares unequal to everything). */

#ifdef HALO_ANDROID
struct attribute_pointer
{
	GLuint buffer;
	GLint size;
	GLenum type;
	GLboolean normalized;
	GLboolean integer;
	GLsizei stride;
	unsigned long offset;
};
#else
/* desktop GL (4.3) separates an attribute's format from the buffer it
reads: the attributes of a stream share one binding, so a draw that moves
the stream rebinds it once instead of pointing each attribute again */
struct attribute_format
{
	GLint size;
	GLenum type;
	GLboolean normalized;
	GLboolean integer;
	GLuint relative_offset;
	GLuint binding;
};

struct vertex_binding
{
	GLuint buffer;
	unsigned long offset;
	GLsizei stride;
};

/* a binding per stream (setup_streams); GL has at least 16 */
#define VERTEX_BINDING_COUNT 16

/* a vertex array object for each vertex layout (the attributes a draw
enables, and each one's format and binding), made once: a draw binds its
layout's and points the bindings at its streams, rather than enabling,
formatting and binding each attribute again (setup_streams) */
struct vertex_layout
{
	unsigned long enabled;
	struct attribute_format formats[XGPU_VERTEX_ATTRIBUTE_COUNT];
};

struct vertex_array_entry
{
	struct vertex_array_entry *next;
	unsigned long hash;
	struct vertex_layout layout;
	GLuint vertex_array;
	/* its bindings, as last pointed (nothing else changes them) */
	struct vertex_binding bindings[VERTEX_BINDING_COUNT];
};

#define VERTEX_ARRAY_BUCKET_COUNT 64
static struct vertex_array_entry *vertex_array_buckets[VERTEX_ARRAY_BUCKET_COUNT];
static struct vertex_array_entry *current_vertex_array;
#endif

static struct
{
	GLuint program;
	GLuint framebuffer;
	GLint viewport[4];
	GLint scissor[4];
	float depth_range[2];
	unsigned char depth_test, stencil_test, blend, cull_face, offset_fill, offset_line;
	unsigned char scissor_test;
	GLenum depth_function;
	unsigned char depth_mask;
	GLenum stencil_function;
	GLint stencil_reference;
	GLuint stencil_value_mask;
	GLenum stencil_operations[3];
	GLuint stencil_write_mask;
	GLenum blend_source, blend_destination, blend_equation;
	float blend_color[4];
	unsigned char color_mask;
	GLenum front_face, cull_mode, polygon_mode;
	float polygon_offset[2];
	GLenum active_texture;
	/* per unit: the GL_TEXTURE_2D, GL_TEXTURE_CUBE_MAP and GL_TEXTURE_3D
	bindings */
	GLuint textures[D3DTSS_MAXSTAGES][3];
	GLuint samplers[D3DTSS_MAXSTAGES];
	GLuint array_buffer;
	GLuint element_array_buffer;
	unsigned char attribute_enabled[XGPU_VERTEX_ATTRIBUTE_COUNT];
#ifdef HALO_ANDROID
	struct attribute_pointer attribute_pointers[XGPU_VERTEX_ATTRIBUTE_COUNT];
#else
	GLuint vertex_array;
#endif
	/* a disabled attribute's value; kind 1 is the integer zero */
	unsigned char attribute_value_kind[XGPU_VERTEX_ATTRIBUTE_COUNT];
	float attribute_values[XGPU_VERTEX_ATTRIBUTE_COUNT][4];
} gl_state;

void xgpu_gl_state_invalidate(void)
{
	memset(&gl_state, 0xff, sizeof(gl_state));
}

static void state_enable(unsigned char *shadow, GLenum capability, BOOL enabled)
{
	unsigned char value = enabled ? 1 : 0;

	if (*shadow == value)
		return;
	*shadow = value;
	if (value)
		glEnable(capability);
	else
		glDisable(capability);
}

static void state_program(GLuint program)
{
	if (gl_state.program != program)
	{
		gl_state.program = program;
		glUseProgram(program);
	}
}

static void state_framebuffer(GLuint framebuffer)
{
	if (gl_state.framebuffer != framebuffer)
	{
		gl_state.framebuffer = framebuffer;
		glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
	}
}

/* gl_state.textures' slot of a target */
static int texture_slot(GLenum target)
{
	return target == GL_TEXTURE_CUBE_MAP ? 1 : target == GL_TEXTURE_3D ? 2 : 0;
}

#ifdef HALO_ANDROID
static void state_texture(int unit, GLenum target, GLuint texture)
{
	int slot = texture_slot(target);

	if (gl_state.textures[unit][slot] == texture)
		return;
	if (gl_state.active_texture != GL_TEXTURE0 + (GLenum)unit)
	{
		gl_state.active_texture = GL_TEXTURE0 + (GLenum)unit;
		glActiveTexture(gl_state.active_texture);
	}
	gl_state.textures[unit][slot] = texture;
	glBindTexture(target, texture);
}
#endif

static void state_sampler(int unit, GLuint sampler)
{
	if (gl_state.samplers[unit] != sampler)
	{
		gl_state.samplers[unit] = sampler;
		glBindSampler((GLuint)unit, sampler);
	}
}

static void state_array_buffer(GLuint buffer)
{
	if (gl_state.array_buffer != buffer)
	{
		gl_state.array_buffer = buffer;
		glBindBuffer(GL_ARRAY_BUFFER, buffer);
	}
}

static void state_element_array_buffer(GLuint buffer)
{
	if (gl_state.element_array_buffer != buffer)
	{
		gl_state.element_array_buffer = buffer;
		glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, buffer);
	}
}

#ifdef HALO_ANDROID
/* enables the attribute, reading size elements of type from buffer: each
vertex is stride bytes on from the one before it, starting at
buffer_offset, with the attribute relative_offset bytes into it */
static void state_attribute_stream(GLuint index, GLuint binding, GLuint buffer, GLint size, GLenum type,
	GLboolean normalized, BOOL integer, GLsizei stride, unsigned long buffer_offset, unsigned long relative_offset)
{
	struct attribute_pointer *pointer = &gl_state.attribute_pointers[index];
	unsigned long offset = buffer_offset + relative_offset;

	(void)binding;
	if (gl_state.attribute_enabled[index] != 1)
	{
		gl_state.attribute_enabled[index] = 1;
		glEnableVertexAttribArray(index);
	}
	if (pointer->buffer == buffer && pointer->size == size && pointer->type == type &&
		pointer->normalized == normalized && pointer->integer == (integer ? GL_TRUE : GL_FALSE) &&
		pointer->stride == stride && pointer->offset == offset)
	{
		return;
	}
	state_array_buffer(buffer);
	if (integer)
		glVertexAttribIPointer(index, size, type, stride, (const void *)offset);
	else
		glVertexAttribPointer(index, size, type, normalized, stride, (const void *)offset);
	pointer->buffer = buffer;
	pointer->size = size;
	pointer->type = type;
	pointer->normalized = normalized;
	pointer->integer = integer ? GL_TRUE : GL_FALSE;
	pointer->stride = stride;
	pointer->offset = offset;
}
#else
/* the vertex array of a layout, made the first time (its attributes enabled,
formatted and bound to their bindings) */
static struct vertex_array_entry *vertex_array_get(const struct vertex_layout *layout)
{
	const unsigned char *bytes = (const unsigned char *)layout;
	unsigned long hash = 2166136261UL, index;
	struct vertex_array_entry **bucket, *entry;

	for (index = 0; index < sizeof(*layout); index++)
		hash = (hash ^ bytes[index]) * 16777619UL;
	bucket = &vertex_array_buckets[hash % VERTEX_ARRAY_BUCKET_COUNT];
	for (entry = *bucket; entry; entry = entry->next)
	{
		if (entry->hash == hash && !memcmp(&entry->layout, layout, sizeof(*layout)))
			return entry;
	}
	entry = calloc(1, sizeof(*entry));
	entry->hash = hash;
	entry->layout = *layout;
	memset(entry->bindings, 0xff, sizeof(entry->bindings));
	glGenVertexArrays(1, &entry->vertex_array);
	glBindVertexArray(entry->vertex_array);
	gl_state.vertex_array = entry->vertex_array;
	/* (the index buffer's binding is the vertex array's) */
	gl_state.element_array_buffer = (GLuint)-1;
	for (index = 0; index < XGPU_VERTEX_ATTRIBUTE_COUNT; index++)
	{
		const struct attribute_format *format = &layout->formats[index];

		if (!(layout->enabled & (1UL << index)))
			continue;
		glEnableVertexAttribArray((GLuint)index);
		if (format->integer)
			glVertexAttribIFormat((GLuint)index, format->size, format->type, format->relative_offset);
		else
			glVertexAttribFormat((GLuint)index, format->size, format->type, format->normalized, format->relative_offset);
		glVertexAttribBinding((GLuint)index, format->binding);
	}
	entry->next = *bucket;
	*bucket = entry;
	return entry;
}

static void state_vertex_array(struct vertex_array_entry *entry)
{
	if (gl_state.vertex_array != entry->vertex_array)
	{
		gl_state.vertex_array = entry->vertex_array;
		glBindVertexArray(entry->vertex_array);
		/* (the index buffer's binding is the vertex array's) */
		gl_state.element_array_buffer = (GLuint)-1;
	}
	current_vertex_array = entry;
}

/* points the bound vertex array's binding at buffer: each vertex is stride
bytes on from the one before it, starting at offset */
static void state_vertex_buffer(GLuint binding, GLuint buffer, unsigned long offset, GLsizei stride)
{
	struct vertex_binding *vertex_binding = &current_vertex_array->bindings[binding];

	if (vertex_binding->buffer != buffer || vertex_binding->offset != offset || vertex_binding->stride != stride)
	{
		glBindVertexBuffer(binding, buffer, (GLintptr)offset, stride);
		vertex_binding->buffer = buffer;
		vertex_binding->offset = offset;
		vertex_binding->stride = stride;
	}
}

/* an attribute of a layout */
static void layout_attribute(struct vertex_layout *layout, unsigned long index, GLuint binding, GLint size,
	GLenum type, GLboolean normalized, BOOL integer, unsigned long relative_offset)
{
	struct attribute_format *format = &layout->formats[index];

	format->size = size;
	format->type = type;
	format->normalized = normalized;
	format->integer = integer ? GL_TRUE : GL_FALSE;
	format->relative_offset = (GLuint)relative_offset;
	format->binding = binding;
	layout->enabled |= 1UL << index;
}
#endif

/* disables the attribute, which then reads value, or the integer zero */
static void state_attribute_value(GLuint index, const float *value)
{
	unsigned char kind = value ? 0 : 1;

#ifdef HALO_ANDROID
	if (gl_state.attribute_enabled[index] != 0)
	{
		gl_state.attribute_enabled[index] = 0;
		glDisableVertexAttribArray(index);
	}
#endif
	if (gl_state.attribute_value_kind[index] == kind &&
		(!value || !memcmp(gl_state.attribute_values[index], value, sizeof(gl_state.attribute_values[index]))))
	{
		return;
	}
	gl_state.attribute_value_kind[index] = kind;
	if (value)
	{
		memcpy(gl_state.attribute_values[index], value, sizeof(gl_state.attribute_values[index]));
		glVertexAttrib4fv(index, value);
	}
	else
	{
		glVertexAttribI4ui(index, 0, 0, 0, 0);
	}
}

/* ---------- vertical blank emulation */

#define VERTICAL_BLANK_NANOSECONDS (1000000000L / 60)

static pthread_mutex_t vertical_blank_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t vertical_blank_condition = PTHREAD_COND_INITIALIZER;
static D3DCALLBACK vertical_blank_callback;
static unsigned long vertical_blank_count;
static volatile unsigned int flip_count;
static unsigned long pending_flips;
static BOOL vertical_blank_thread_started = FALSE;

static void *vertical_blank_thread(void *unused)
{
	struct timespec next;

	(void)unused;
	clock_gettime(CLOCK_MONOTONIC, &next);
	for (;;)
	{
		D3DCALLBACK callback;

		next.tv_nsec += VERTICAL_BLANK_NANOSECONDS;
		if (next.tv_nsec >= 1000000000L)
		{
			next.tv_nsec -= 1000000000L;
			next.tv_sec++;
		}
		clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &next, NULL);

		pthread_mutex_lock(&vertical_blank_lock);
		vertical_blank_count++;
		/* a presented frame becomes visible at the next vertical blank */
		if (pending_flips)
		{
			pending_flips--;
			flip_count++;
		}
		callback = vertical_blank_callback;
		pthread_cond_broadcast(&vertical_blank_condition);
		pthread_mutex_unlock(&vertical_blank_lock);

		if (callback)
			callback(0);
	}
	return NULL;
}

static void vertical_blank_start(void)
{
	pthread_mutex_lock(&vertical_blank_lock);
	if (!vertical_blank_thread_started)
	{
		pthread_t thread;

		if (pthread_create(&thread, NULL, vertical_blank_thread, NULL) == 0)
		{
			pthread_detach(thread);
			vertical_blank_thread_started = TRUE;
		}
		else
		{
			platform_log("cannot start the vertical blank thread");
		}
	}
	pthread_mutex_unlock(&vertical_blank_lock);
}

/* replaces main/d3d_intimacy.cpp, which reads the counter out of the Xbox
Direct3D runtime's private device structure */
volatile unsigned int *d3d_find_flipcount(void)
{
	return &flip_count;
}

void WINAPI D3DDevice_SetVerticalBlankCallback(D3DCALLBACK callback)
{
	pthread_mutex_lock(&vertical_blank_lock);
	vertical_blank_callback = callback;
	pthread_mutex_unlock(&vertical_blank_lock);
	vertical_blank_start();
}

void WINAPI D3DDevice_BlockUntilVerticalBlank(void)
{
	unsigned long count;

	vertical_blank_start();
	pthread_mutex_lock(&vertical_blank_lock);
	count = vertical_blank_count;
	while (vertical_blank_count == count)
		pthread_cond_wait(&vertical_blank_condition, &vertical_blank_lock);
	pthread_mutex_unlock(&vertical_blank_lock);
}

/* ---------- GL helpers */

GLuint xgpu_compile_shader(GLenum type, const char *source, const char *what)
{
	GLuint shader = glCreateShader(type);
	GLint status = 0;

	glShaderSource(shader, 1, &source, NULL);
	glCompileShader(shader);
	glGetShaderiv(shader, GL_COMPILE_STATUS, &status);
	if (!status)
	{
		char log[4096];

		glGetShaderInfoLog(shader, sizeof(log), NULL, log);
		platform_log("cannot compile the %s shader:\n%s\n%s", what, log, source);
		glDeleteShader(shader);
		return 0;
	}
	return shader;
}

GLuint xgpu_link_program(GLuint vertex_shader, GLuint fragment_shader, const char *what)
{
	GLuint program = glCreateProgram();
	GLint status = 0;

	glAttachShader(program, vertex_shader);
	glAttachShader(program, fragment_shader);
	glLinkProgram(program);
	glGetProgramiv(program, GL_LINK_STATUS, &status);
	if (!status)
	{
		char log[4096];

		glGetProgramInfoLog(program, sizeof(log), NULL, log);
		platform_log("cannot link the %s program: %s", what, log);
		return 0;
	}
	return program;
}

#ifndef HALO_ANDROID
static void GLAPIENTRY gl_debug_callback(GLenum source, GLenum type, GLuint id, GLenum severity,
	GLsizei length, const GLchar *message, const void *user)
{
	(void)source; (void)id; (void)length; (void)user;
	if (severity != GL_DEBUG_SEVERITY_NOTIFICATION)
		platform_log("GL %s: %s", type == GL_DEBUG_TYPE_ERROR ? "error" : "debug", message);
}
#endif

/* ---------- render targets */

static void surface_dimensions(const D3DSurface *surface, unsigned long *width, unsigned long *height, BOOL *depth)
{
	struct xgpu_texture_description description;
	DWORD format;

	xgpu_texture_describe(surface->Format, surface->Size, &description);
	*width = description.width;
	*height = description.height;
	format = description.format;
	*depth = format == D3DFMT_D24S8 || format == D3DFMT_F24S8 || format == D3DFMT_D16 || format == D3DFMT_F16 ||
		format == D3DFMT_LIN_D24S8 || format == D3DFMT_LIN_F24S8 || format == D3DFMT_LIN_D16 || format == D3DFMT_LIN_F16;
}

/* the shadow maps: the game's only R5G6B5 render targets, 128x128
(rasterizer_xbox.c) */
static BOOL surface_is_shadow_map(const D3DSurface *surface)
{
	struct xgpu_texture_description description;

	xgpu_texture_describe(surface->Format, surface->Size, &description);
	return description.format == D3DFMT_R5G6B5 && description.width == SHADOW_MAP_SIZE &&
		description.height == SHADOW_MAP_SIZE;
}

/* the secondary render target, the size of the Xbox's (rasterizer_xbox.c) */
#define SECONDARY_TARGET_WIDTH 320
#define SECONDARY_TARGET_HEIGHT 240

/* the targets render_target_get found last, by what it found them from:
each draw asks again for the same two (bind_targets) */
#define RECENT_RENDER_TARGET_COUNT 4

static struct
{
	DWORD data, format, size;
	long screen_width;
	float scale[2];
	struct render_target_entry *entry;
} recent_render_targets[RECENT_RENDER_TARGET_COUNT];
static unsigned long recent_render_target_next;

static struct render_target_entry *render_target_remember(const D3DSurface *surface, long screen,
	struct render_target_entry *entry)
{
	unsigned long slot = recent_render_target_next++ % RECENT_RENDER_TARGET_COUNT;

	recent_render_targets[slot].data = surface->Data;
	recent_render_targets[slot].format = surface->Format;
	recent_render_targets[slot].size = surface->Size;
	recent_render_targets[slot].screen_width = screen;
	recent_render_targets[slot].scale[0] = screen_scale[0];
	recent_render_targets[slot].scale[1] = screen_scale[1];
	recent_render_targets[slot].entry = entry;
	return entry;
}

static struct render_target_entry *render_target_get(const D3DSurface *surface)
{
	struct render_target_entry *entry;
	unsigned long width, height, slot;
	long screen;
	BOOL depth;

	if (!surface || !surface->Data)
		return NULL;
	float scale[2] = { 1.0f, 1.0f };

	/* (the entries are never freed) */
	screen = halo_screen_width();
	for (slot = 0; slot < RECENT_RENDER_TARGET_COUNT; slot++)
	{
		if (recent_render_targets[slot].entry && recent_render_targets[slot].data == surface->Data &&
			recent_render_targets[slot].format == surface->Format && recent_render_targets[slot].size == surface->Size &&
			recent_render_targets[slot].screen_width == screen && recent_render_targets[slot].scale[0] == screen_scale[0] &&
			recent_render_targets[slot].scale[1] == screen_scale[1])
		{
			return recent_render_targets[slot].entry;
		}
	}
	surface_dimensions(surface, &width, &height, &depth);
	/* the screen's targets are drawn at the screen's scale, and so is the
	secondary target (the reflections' and active camouflage's: its size is
	rasterizer_xbox.c's), which keeps the game's 320x240 units, that its
	shaders' constants are in, and gets the screen's pixels a unit; the
	shadow maps at display.shadow_resolution's (halo_shadow_map_scale) */
	if ((width == (unsigned long)halo_screen_width() && height == SCREEN_HEIGHT) ||
		(!depth && width == SECONDARY_TARGET_WIDTH && height == SECONDARY_TARGET_HEIGHT))
	{
		scale[0] = screen_scale[0];
		scale[1] = screen_scale[1];
	}
	else if (!depth && surface_is_shadow_map(surface))
	{
		scale[0] = (float)halo_shadow_map_scale();
		scale[1] = scale[0];
	}
	for (entry = *render_target_bucket(surface->Data); entry; entry = entry->next_in_bucket)
	{
		if (entry->target.data == surface->Data && entry->target.width == width &&
			entry->target.height == height && entry->target.depth == depth &&
			entry->target.scale[0] == scale[0] && entry->target.scale[1] == scale[1])
		{
			return render_target_remember(surface, screen, entry);
		}
	}
	entry = calloc(1, sizeof(*entry));
	entry->target.data = surface->Data;
	entry->target.width = width;
	entry->target.height = height;
	entry->target.depth = depth;
	entry->target.scale[0] = scale[0];
	entry->target.scale[1] = scale[1];
	entry->target.gl_width = (unsigned long)(width * scale[0] + 0.5f);
	entry->target.gl_height = (unsigned long)(height * scale[1] + 0.5f);
	glGenTextures(1, &entry->target.texture);
	glBindTexture(GL_TEXTURE_2D, entry->target.texture);
	glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAX_LEVEL, 0);
	if (depth)
		glTexImage2D(GL_TEXTURE_2D, 0, GL_DEPTH24_STENCIL8, (GLsizei)entry->target.gl_width,
			(GLsizei)entry->target.gl_height, 0, GL_DEPTH_STENCIL, GL_UNSIGNED_INT_24_8, NULL);
	else
		glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, (GLsizei)entry->target.gl_width, (GLsizei)entry->target.gl_height,
			0, GL_BGRA, GL_UNSIGNED_BYTE, NULL);
	entry->screen_buffer = surface->Data == (depth ? device.depth_buffer.Data : device.back_buffer.Data);
	xgpu_gl_state_invalidate();
	entry->next = render_targets;
	render_targets = entry;
	entry->next_in_bucket = *render_target_bucket(entry->target.data);
	*render_target_bucket(entry->target.data) = entry;
	return entry;
}

struct xgpu_render_target *xgpu_render_target_find(unsigned long data)
{
	struct render_target_entry *entry, *best = NULL;

	for (entry = *render_target_bucket(data); entry; entry = entry->next_in_bucket)
	{
		if (entry->target.data == data && !entry->target.depth && (!best || entry->last_rendered > best->last_rendered))
			best = entry;
	}
#ifdef _WIN32
	/* (the back buffer about to be sampled: its picture so far) */
	if (best)
		back_buffer_used(best, FALSE);
#endif
	return best ? &best->target : NULL;
}

/* the framebuffer of these textures, or with renderbuffers, of these
multisampled renderbuffers (render_target_multisample) */
static GLuint framebuffer_find(GLuint color, GLuint depth, BOOL renderbuffers)
{
	struct framebuffer_entry *entry, **link;
	GLenum draw_buffer = color ? GL_COLOR_ATTACHMENT0 : GL_NONE;

	/* (found, it moves to the front: each draw asks again for the one
	the draw before it did) */
	for (link = &framebuffers; (entry = *link) != NULL; link = &entry->next)
	{
		if (entry->color == color && entry->depth == depth && entry->renderbuffers == renderbuffers)
		{
			*link = entry->next;
			entry->next = framebuffers;
			framebuffers = entry;
			return entry->framebuffer;
		}
	}
	entry = calloc(1, sizeof(*entry));
	entry->color = color;
	entry->depth = depth;
	entry->renderbuffers = renderbuffers;
	glGenFramebuffers(1, &entry->framebuffer);
	glBindFramebuffer(GL_FRAMEBUFFER, entry->framebuffer);
	if (renderbuffers)
	{
		if (color)
			glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, color);
		if (depth)
			glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_STENCIL_ATTACHMENT, GL_RENDERBUFFER, depth);
	}
	else
	{
		if (color)
			glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, color, 0);
		if (depth)
			glFramebufferTexture2D(GL_FRAMEBUFFER, GL_DEPTH_STENCIL_ATTACHMENT, GL_TEXTURE_2D, depth, 0);
	}
	glDrawBuffers(1, &draw_buffer);
	if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE)
		platform_log("framebuffer %u/%u%s is incomplete", color, depth, renderbuffers ? " (multisampled)" : "");
	xgpu_gl_state_invalidate();
	entry->next = framebuffers;
	framebuffers = entry;
	return entry->framebuffer;
}

static GLuint framebuffer_get(GLuint color, GLuint depth)
{
	return framebuffer_find(color, depth, FALSE);
}

#ifdef _WIN32
/* the framebuffers of a texture about to be deleted, deleted and no longer
found (a texture made later may be given its name) */
static void framebuffers_forget(GLuint texture)
{
	struct framebuffer_entry *entry, **link = &framebuffers;
	BOOL deleted = FALSE;

	while ((entry = *link) != NULL)
	{
		if (!entry->renderbuffers && (entry->color == texture || entry->depth == texture))
		{
			*link = entry->next;
			glDeleteFramebuffers(1, &entry->framebuffer);
			free(entry);
			deleted = TRUE;
		}
		else
			link = &entry->next;
	}
	/* (a framebuffer bound when deleted leaves 0 bound) */
	if (deleted)
		xgpu_gl_state_invalidate();
}
#endif

/* ---------- multisampling

With display.anti_aliasing's multisampling, the back buffer and its depth
buffer are drawn into multisampled renderbuffers, and so is any target drawn
together with one of them (the mirror's view goes to the secondary target
with the back buffer's depth buffer): a framebuffer's attachments are all
multisampled or none is, so that of a target's texture and its renderbuffer
only one has pixels drawn since the other had them. The renderbuffer's
pixels are resolved into the texture before anything reads the texture (a
draw's textures, the display blit), and the texture's are put into the
renderbuffer when it is made, or made again for other samples. Nothing
samples a depth buffer as a texture (the game's copy of the depth buffer's
memory is a target of its own), so a depth buffer is resolved only when it
stops being multisampled. */

/* the samples a pixel of the bound targets: their renderbuffers' (or 1) */
static int target_samples = 1;

/* the multisampled pixels of a target drawn into since into its texture */
static void render_target_resolve(struct xgpu_render_target *target)
{
	GLuint read, draw;

	if (!target->unresolved)
		return;
	target->unresolved = FALSE;
	/* (both found first: making a framebuffer binds it) */
	read = target->depth ? framebuffer_find(0, target->multisample, TRUE) :
		framebuffer_find(target->multisample, 0, TRUE);
	draw = target->depth ? framebuffer_get(0, target->texture) : framebuffer_get(target->texture, 0);
	glBindFramebuffer(GL_READ_FRAMEBUFFER, read);
	glBindFramebuffer(GL_DRAW_FRAMEBUFFER, draw);
	glDisable(GL_SCISSOR_TEST);
	glBlitFramebuffer(0, 0, (GLint)target->gl_width, (GLint)target->gl_height,
		0, 0, (GLint)target->gl_width, (GLint)target->gl_height,
		target->depth ? GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT : GL_COLOR_BUFFER_BIT, GL_NEAREST);
	xgpu_gl_state_invalidate();
}

/* a target's renderbuffer with these samples a pixel (0: none, its storage
a pixel, the renderbuffer kept for the framebuffers made of it): its pixels
resolved into its texture first, and the texture's put into the new
storage */
static void render_target_multisample(struct xgpu_render_target *target, int samples)
{
	GLuint draw;

	if (target->samples == samples)
		return;
	render_target_resolve(target);
	if (!target->multisample)
		glGenRenderbuffers(1, &target->multisample);
	glBindRenderbuffer(GL_RENDERBUFFER, target->multisample);
	glRenderbufferStorageMultisample(GL_RENDERBUFFER, samples, target->depth ? GL_DEPTH24_STENCIL8 : GL_RGBA8,
		samples ? (GLsizei)target->gl_width : 1, samples ? (GLsizei)target->gl_height : 1);
	glBindRenderbuffer(GL_RENDERBUFFER, 0);
	target->samples = samples;
	if (!samples)
		return;
	draw = target->depth ? framebuffer_find(0, target->multisample, TRUE) :
		framebuffer_find(target->multisample, 0, TRUE);
#ifdef HALO_ANDROID
	/* (ES blits into no multisampled framebuffer: it is cleared instead. A
	change of the setting is taken up between frames, and the frame clears
	the screen's targets before it draws) */
	glBindFramebuffer(GL_FRAMEBUFFER, draw);
	glDisable(GL_SCISSOR_TEST);
	glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
	glDepthMask(GL_TRUE);
	glStencilMask(0xff);
	glClearColor(0.0f, 0.0f, 0.0f, 0.0f);
	glClearDepth(1.0f);
	glClearStencil(0);
	glClear(target->depth ? GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT : GL_COLOR_BUFFER_BIT);
#else
	{
		GLuint read = target->depth ? framebuffer_get(0, target->texture) : framebuffer_get(target->texture, 0);

		glBindFramebuffer(GL_READ_FRAMEBUFFER, read);
		glBindFramebuffer(GL_DRAW_FRAMEBUFFER, draw);
		glDisable(GL_SCISSOR_TEST);
		glBlitFramebuffer(0, 0, (GLint)target->gl_width, (GLint)target->gl_height,
			0, 0, (GLint)target->gl_width, (GLint)target->gl_height,
			target->depth ? GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT : GL_COLOR_BUFFER_BIT, GL_NEAREST);
	}
#endif
	xgpu_gl_state_invalidate();
}

/* counts draws and clears into render targets (xgpu_render_target.written) */
static unsigned long render_target_write_serial;

/* the pixels per unit of the bound targets (render_target_get) */
static float target_scale[2] = { 1.0f, 1.0f };

/* the pixel edge of a coordinate in a target's units, at its scale:
floorf's, without its call (on 32-bit x86 it saves and restores the FPU's
rounding, several times a draw) */
static GLint scaled_pixel(float coordinate, float scale)
{
	float value = coordinate * scale + 0.5f;
	GLint pixel = (GLint)value;

	/* (the conversion is toward zero: a negative value with a fraction
	rounds down one more) */
	if ((float)pixel > value)
		pixel--;
	return pixel;
}

/* ... in the bound targets' units */
static GLint target_pixel(float coordinate, int axis)
{
	return scaled_pixel(coordinate, target_scale[axis]);
}

/* binds the framebuffer for the current targets; returns FALSE if there is
nothing to draw into */
static BOOL overlay_target(void);
static GLenum blend_equation(DWORD operation);
static BOOL overlay_multiply_draw(void);

#ifdef _WIN32
/* bind_targets called by a clear, which says itself whether it uses the
back buffer's picture so far (D3DDevice_Clear, back_buffer_used) */
static BOOL bind_targets_clearing;
#endif

static BOOL bind_targets(BOOL *has_depth)
{
	struct render_target_entry *color = render_target_get(device.render_target);
	struct render_target_entry *depth = render_target_get(device.depth_stencil);
	int samples;

	if (depth && !depth->target.depth)
		depth = NULL;
	if (!color && !depth)
		return FALSE;
	if (color)
	{
		color->last_rendered = device.frame + 1;
		color->target.written = ++render_target_write_serial;
	}
	/* viewports and clears are in the targets' units (render_target_get) */
	target_scale[0] = color ? color->target.scale[0] : depth->target.scale[0];
	target_scale[1] = color ? color->target.scale[1] : depth->target.scale[1];
	/* with multisampling, multisampled where either is a screen buffer or
	is multisampled already */
	samples = anti_aliasing() == _anti_aliasing_msaa ? anti_aliasing_samples : 0;
	if (samples && !((color && (color->screen_buffer || color->target.samples)) ||
		(depth && (depth->screen_buffer || depth->target.samples))))
	{
		samples = 0;
	}
#ifdef _WIN32
	/* the back buffer drawn into a slot: a draw uses its picture so far, and
	so does a change of its samples (render_target_multisample reads its
	texture) */
	if (color && (!bind_targets_clearing || color->target.samples != samples))
		back_buffer_used(color, FALSE);
#endif
	if (color)
		render_target_multisample(&color->target, samples);
	if (depth)
		render_target_multisample(&depth->target, samples);
	if (samples)
	{
		state_framebuffer(framebuffer_find(color ? color->target.multisample : 0,
			depth ? depth->target.multisample : 0, TRUE));
		if (color)
			color->target.unresolved = TRUE;
		if (depth)
			depth->target.unresolved = TRUE;
		target_samples = samples;
	}
	else
	{
		GLuint color_texture = color ? color->target.texture : 0;

		state_framebuffer(framebuffer_get(color_texture, depth ? depth->target.texture : 0));
		target_samples = 1;
	}
	*has_depth = depth != NULL;
	return TRUE;
}

/* ---------- device creation */

static void gl_initialize(void)
{
	GLint major = 0, minor = 0;
	int index;

	glGetIntegerv(GL_MAJOR_VERSION, &major);
	glGetIntegerv(GL_MINOR_VERSION, &minor);
#ifdef HALO_ANDROID
	{
		BOOL es32 = major > 3 || (major == 3 && minor >= 2);

		/* clip control is emulated in the vertex shader (nv2a_vsh.c) */
		xgpu_capabilities.copy_image = es32 || host_gl_has_extension("GL_EXT_copy_image") ||
			host_gl_has_extension("GL_OES_copy_image");
		xgpu_capabilities.border_clamp = es32 || host_gl_has_extension("GL_EXT_texture_border_clamp") ||
			host_gl_has_extension("GL_OES_texture_border_clamp");
		xgpu_capabilities.anisotropy = host_gl_has_extension("GL_EXT_texture_filter_anisotropic");
		xgpu_capabilities.base_vertex = es32;
		xgpu_capabilities.shading_language = major > 3 || (major == 3 && minor >= 1) ? "310 es" : "300 es";
		if (major > 3 || (major == 3 && minor >= 1))
		{
			GLint counters = 0;

			glGetIntegerv(GL_MAX_FRAGMENT_ATOMIC_COUNTERS, &counters);
			xgpu_capabilities.atomic_counters = counters > 0;
		}
		xgpu_capabilities.s3tc = host_gl_has_extension("GL_EXT_texture_compression_s3tc") ||
			(host_gl_has_extension("GL_EXT_texture_compression_dxt1") &&
			host_gl_has_extension("GL_ANGLE_texture_compression_dxt3") &&
			host_gl_has_extension("GL_ANGLE_texture_compression_dxt5"));
		platform_log("OpenGL ES %d.%d: copy image %d, border clamp %d, anisotropy %d, S3TC %d, sample counting %d",
			(int)major, (int)minor, xgpu_capabilities.copy_image, xgpu_capabilities.border_clamp,
			xgpu_capabilities.anisotropy, xgpu_capabilities.s3tc, xgpu_capabilities.atomic_counters);
	}
#else
	if (config_boolean("debug.gl_debug"))
	{
		glEnable(GL_DEBUG_OUTPUT);
		glEnable(GL_DEBUG_OUTPUT_SYNCHRONOUS);
		glDebugMessageCallback(gl_debug_callback, NULL);
	}
	glClipControl(GL_UPPER_LEFT, GL_ZERO_TO_ONE);
	glEnable(GL_PROGRAM_POINT_SIZE);
#endif
	glGenVertexArrays(1, &device.vertex_array);
	glBindVertexArray(device.vertex_array);
#ifdef HALO_ANDROID
	{
		int ring;

		glGenBuffers(STREAM_BUFFER_RING, device.stream_buffers);
		glGenBuffers(STREAM_BUFFER_RING, device.index_buffers);
		for (ring = 0; ring < STREAM_BUFFER_RING; ring++)
		{
			glBindBuffer(GL_ARRAY_BUFFER, device.stream_buffers[ring]);
			glBufferData(GL_ARRAY_BUFFER, STREAM_BUFFER_SIZE, NULL, GL_STREAM_DRAW);
			glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, device.index_buffers[ring]);
			glBufferData(GL_ELEMENT_ARRAY_BUFFER, INDEX_BUFFER_SIZE, NULL, GL_STREAM_DRAW);
		}
		device.stream_buffer = device.stream_buffers[0];
		device.index_buffer = device.index_buffers[0];
	}
#endif
#ifndef HALO_ANDROID
	glGenBuffers(1, &device.stream_buffer);
	glBindBuffer(GL_ARRAY_BUFFER, device.stream_buffer);
	glBufferData(GL_ARRAY_BUFFER, STREAM_BUFFER_SIZE, NULL, GL_STREAM_DRAW);
	glGenBuffers(1, &device.index_buffer);
	glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, device.index_buffer);
	glBufferData(GL_ELEMENT_ARRAY_BUFFER, INDEX_BUFFER_SIZE, NULL, GL_STREAM_DRAW);
#endif
	glGenSamplers(D3DTSS_MAXSTAGES, device.samplers);
	glGenQueries(VISIBILITY_TEST_SLOTS, device.queries);
	glGenQueries(1, &device.scratch_query);
#ifndef HALO_ANDROID
	glGenBuffers(1, &device.visibility_results_buffer);
	glBindBuffer(GL_QUERY_BUFFER, device.visibility_results_buffer);
	glBufferStorage(GL_QUERY_BUFFER, VISIBILITY_TEST_SLOTS * sizeof(GLuint), NULL,
		GL_MAP_READ_BIT | GL_MAP_PERSISTENT_BIT | GL_MAP_COHERENT_BIT);
	device.visibility_results = glMapBufferRange(GL_QUERY_BUFFER, 0, VISIBILITY_TEST_SLOTS * sizeof(GLuint),
		GL_MAP_READ_BIT | GL_MAP_PERSISTENT_BIT | GL_MAP_COHERENT_BIT);
	if (device.visibility_results)
	{
		glGenQueries(VISIBILITY_TEST_SLOTS, device.visibility_batches[0].queries);
		glGenQueries(VISIBILITY_TEST_SLOTS, device.visibility_batches[1].queries);
	}
	else
		platform_log("cannot map the visibility test results; tests wait for the GPU");
	/* (unbound: a query read into a bound query buffer takes its pointer
	for an offset into it) */
	glBindBuffer(GL_QUERY_BUFFER, 0);
	{
		long every = config_integer("debug.gpu_flush_draws");
		const char *renderer = (const char *)glGetString(GL_RENDERER);

		if (every < 0)
			every = renderer && strstr(renderer, "Mesa Intel") ? 3 : 0;
		if (every > 0)
		{
			device.flush_every = (unsigned long)every;
			platform_log("GPU: a pipeline flush every %ld draws", every);
		}
	}
#endif
#ifdef HALO_ANDROID
	if (xgpu_capabilities.atomic_counters)
	{
		int ring;

		glGenBuffers(1, &device.visibility_counters);
		glBindBuffer(GL_ATOMIC_COUNTER_BUFFER, device.visibility_counters);
		glBufferData(GL_ATOMIC_COUNTER_BUFFER, VISIBILITY_TEST_SLOTS * sizeof(GLuint), NULL, GL_DYNAMIC_DRAW);
		glBindBuffer(GL_ATOMIC_COUNTER_BUFFER, 0);
		glGenBuffers(STREAM_BUFFER_RING, device.counter_snapshots);
		for (ring = 0; ring < STREAM_BUFFER_RING; ring++)
		{
			glBindBuffer(GL_COPY_WRITE_BUFFER, device.counter_snapshots[ring]);
			glBufferData(GL_COPY_WRITE_BUFFER, VISIBILITY_TEST_SLOTS * sizeof(GLuint), NULL, GL_STREAM_READ);
		}
		glBindBuffer(GL_COPY_WRITE_BUFFER, 0);
	}
#endif
	for (index = 0; index < XGPU_VERTEX_ATTRIBUTE_COUNT; index++)
	{
		device.attributes[index][3] = 1.0f;
		glVertexAttrib4fv(index, device.attributes[index]);
	}
	memory_watch_initialize();
	debug_settings.skip_vertex_shaders = config_string("debug.gpu_skip_vertex_shaders");
	debug_settings.dump_shaders = *config_string("debug.gpu_dump_shaders") ?
		config_string("debug.gpu_dump_shaders") : NULL;
	debug_settings.statistics = config_boolean("debug.gpu_stats");
	{
		GLint renderbuffer_size = 0;

		glGetIntegerv(GL_MAX_SAMPLES, &anti_aliasing_maximum_samples);
		glGetIntegerv(GL_MAX_TEXTURE_SIZE, &maximum_target_size);
		glGetIntegerv(GL_MAX_RENDERBUFFER_SIZE, &renderbuffer_size);
		if (renderbuffer_size < maximum_target_size)
			maximum_target_size = renderbuffer_size;
	}
	xgpu_gl_state_invalidate();
	device.gl_ready = TRUE;
	if (anti_aliasing_value < 0)
		anti_aliasing_read();
	else
		anti_aliasing_prepare();
}

/* what display.anti_aliasing's value needs of the GL context, once there is
one: multisampling's samples, at most the GPU's, and the passes' programs,
built as the value is chosen rather than in the middle of a frame (SMAA's
are large) */
static void anti_aliasing_prepare(void)
{
	int mode;

	if (!device.gl_ready || anti_aliasing_value < 0)
		return;
	mode = anti_aliasing_values[anti_aliasing_value].mode;
	anti_aliasing_samples = anti_aliasing_values[anti_aliasing_value].samples;
	if (anti_aliasing_samples > anti_aliasing_maximum_samples)
	{
		platform_log("anti-aliasing: the GPU has at most %d samples a pixel", (int)anti_aliasing_maximum_samples);
		anti_aliasing_samples = anti_aliasing_maximum_samples < 2 ? 0 : anti_aliasing_maximum_samples;
	}
	if ((mode == _anti_aliasing_fxaa || mode == _anti_aliasing_smaa) && !xgpu_post_prepare(mode == _anti_aliasing_smaa))
		platform_log("anti-aliasing: its programs do not build, so the 3D view is not antialiased");
	xgpu_gl_state_invalidate();
}

Direct3D *WINAPI Direct3DCreate8(UINT sdk_version)
{
	(void)sdk_version;
	return (Direct3D *)1;
}

void WINAPI Direct3D_SetPushBufferSize(DWORD push_buffer_size, DWORD segment_count)
{
	(void)push_buffer_size;
	(void)segment_count;
}

/* each vertex constant register's serial is the value constants_serial took
when the register last changed; a program's registers are current up to
the serial it recorded when it last uploaded them. The serials are 64-bit:
the count rises with every register a draw changes (a skinned model changes
up to 132), and 32 bits wrapped within minutes at a high frame rate, after
which every program's next draw found none of its registers changed and
drew with what it last uploaded (another object's node matrices: vertices
flung across the screen for a frame). */
static unsigned long long constant_serials[XGPU_VERTEX_CONSTANT_COUNT];
static unsigned long long constants_serial;
/* the register each of the latest serials changed, so a program that is
only a little behind finds its changed registers without a full scan */
#define CONSTANT_LOG_SIZE 1024
static unsigned char constant_log[CONSTANT_LOG_SIZE];
/* the registers changed since the last upload (to any program): the
smallest and largest, and the serial that upload was current to. A program
current to that serial needs them, and nothing in the log. The serial is
64-bit as the others are (cut to 32, it matched a program left at an old
serial, which then took only the checkpoint's registers). */
static unsigned long long constants_checkpoint_serial;
static unsigned long constants_checkpoint_first = XGPU_VERTEX_CONSTANT_COUNT, constants_checkpoint_last;

static void constants_store(unsigned long first, const void *data, unsigned long count)
{
	const float (*values)[4] = data;
	unsigned long index;

	for (index = 0; index < count; index++)
	{
		if (memcmp(device.constants[first + index], values[index], sizeof(device.constants[0])))
		{
			memcpy(device.constants[first + index], values[index], sizeof(device.constants[0]));
			constant_serials[first + index] = ++constants_serial;
			constant_log[constants_serial % CONSTANT_LOG_SIZE] = (unsigned char)(first + index);
			if (constants_checkpoint_first > first + index)
				constants_checkpoint_first = first + index;
			if (constants_checkpoint_last < first + index)
				constants_checkpoint_last = first + index;
		}
	}
}

static void viewport_update_constants(void)
{
	/* Direct3D's reserved constants c[-38] and c[-37] map clip space to
	the screen; zscale is the depth buffer's range */
	float zscale = 16777215.0f;
	unsigned long width, height;
	BOOL depth;

	if (device.depth_stencil)
	{
		struct xgpu_texture_description description;

		xgpu_texture_describe(device.depth_stencil->Format, device.depth_stencil->Size, &description);
		if (description.format == D3DFMT_D16 || description.format == D3DFMT_LIN_D16 ||
			description.format == D3DFMT_F16 || description.format == D3DFMT_LIN_F16)
		{
			zscale = 65535.0f;
		}
	}
	(void)width; (void)height; (void)depth;
	device.viewport_scale[0] = device.viewport.Width * 0.5f;
	device.viewport_scale[1] = -(float)device.viewport.Height * 0.5f;
	device.viewport_scale[2] = zscale * (device.viewport.MaxZ - device.viewport.MinZ);
	device.viewport_scale[3] = 0.0f;
	device.viewport_offset[0] = device.viewport.X + device.viewport.Width * 0.5f;
	device.viewport_offset[1] = device.viewport.Y + device.viewport.Height * 0.5f;
	device.viewport_offset[2] = zscale * device.viewport.MinZ;
	device.viewport_offset[3] = 0.0f;
	if (!(device.shader_constant_mode & D3DSCM_NORESERVEDCONSTANTS))
	{
		constants_store(XGPU_VERTEX_CONSTANT_BIAS - 38, device.viewport_scale, 1);
		constants_store(XGPU_VERTEX_CONSTANT_BIAS - 37, device.viewport_offset, 1);
	}
}

HRESULT WINAPI Direct3D_CreateDevice(UINT adapter, D3DDEVTYPE device_type, void *unused, DWORD behavior_flags,
	D3DPRESENT_PARAMETERS *presentation_parameters, D3DDevice **returned_device)
{
	unsigned long width, height;
	int index;

	(void)adapter;
	(void)device_type;
	(void)unused;
	(void)behavior_flags;
	if (!device.created)
	{
		memset(&device, 0, sizeof(device));
		if (presentation_parameters)
			device.presentation = *presentation_parameters;
		width = device.presentation.BackBufferWidth ? device.presentation.BackBufferWidth : 640;
		height = device.presentation.BackBufferHeight ? device.presentation.BackBufferHeight : 480;
#ifdef HALO_ANDROID
		d3d8_surface_initialize(&device.back_buffer, D3DFMT_LIN_A8R8G8B8, width, height);
		d3d8_surface_initialize(&device.depth_buffer, D3DFMT_LIN_D24S8, width, height);
#else
		/* room for the widest screen, which F11 can switch to (the screen's
		width, above) */
		d3d8_surface_initialize(&device.back_buffer, D3DFMT_LIN_A8R8G8B8, SCREEN_MAXIMUM_WIDTH, height);
		d3d8_surface_initialize(&device.depth_buffer, D3DFMT_LIN_D24S8, SCREEN_MAXIMUM_WIDTH, height);
		d3d8_surface_resize(&device.back_buffer, D3DFMT_LIN_A8R8G8B8, width, height);
		d3d8_surface_resize(&device.depth_buffer, D3DFMT_LIN_D24S8, width, height);
#endif
		device.render_target = &device.back_buffer;
		device.depth_stencil = &device.depth_buffer;
		for (index = 0; index < D3DTS_MAX; index++)
		{
			device.transforms[index]._11 = 1.0f;
			device.transforms[index]._22 = 1.0f;
			device.transforms[index]._33 = 1.0f;
			device.transforms[index]._44 = 1.0f;
		}
		device.viewport.Width = width;
		device.viewport.Height = height;
		device.viewport.MaxZ = 1.0f;
		device.next_vertex_shader_id = 1;
		D3D__RenderState[D3DRS_ZENABLE] = TRUE;
		D3D__RenderState[D3DRS_ZWRITEENABLE] = TRUE;
		D3D__RenderState[D3DRS_ZFUNC] = D3DCMP_LESSEQUAL;
		D3D__RenderState[D3DRS_COLORWRITEENABLE] = D3DCOLORWRITEENABLE_ALL;
		D3D__RenderState[D3DRS_SRCBLEND] = D3DBLEND_ONE;
		D3D__RenderState[D3DRS_DESTBLEND] = D3DBLEND_ZERO;
		D3D__RenderState[D3DRS_BLENDOP] = D3DBLENDOP_ADD;
		D3D__RenderState[D3DRS_CULLMODE] = D3DCULL_CCW;
		D3D__RenderState[D3DRS_FRONTFACE] = D3DFRONT_CW;
		D3D__RenderState[D3DRS_FILLMODE] = D3DFILL_SOLID;
		D3D__RenderState[D3DRS_ALPHAFUNC] = D3DCMP_ALWAYS;
		D3D__RenderState[D3DRS_STENCILFUNC] = D3DCMP_ALWAYS;
		D3D__RenderState[D3DRS_STENCILMASK] = 0xff;
		D3D__RenderState[D3DRS_STENCILWRITEMASK] = 0xff;
		D3D__RenderState[D3DRS_STENCILFAIL] = D3DSTENCILOP_KEEP;
		D3D__RenderState[D3DRS_STENCILZFAIL] = D3DSTENCILOP_KEEP;
		D3D__RenderState[D3DRS_STENCILPASS] = D3DSTENCILOP_KEEP;
		for (index = 0; index < D3DTSS_MAXSTAGES; index++)
		{
			D3D__TextureState[index][D3DTSS_ADDRESSU] = D3DTADDRESS_WRAP;
			D3D__TextureState[index][D3DTSS_ADDRESSV] = D3DTADDRESS_WRAP;
			D3D__TextureState[index][D3DTSS_ADDRESSW] = D3DTADDRESS_WRAP;
			D3D__TextureState[index][D3DTSS_MAGFILTER] = D3DTEXF_POINT;
			D3D__TextureState[index][D3DTSS_MINFILTER] = D3DTEXF_POINT;
			D3D__TextureState[index][D3DTSS_MAXANISOTROPY] = 1;
		}
		viewport_update_constants();

		if (!config_boolean("debug.null_renderer") && platform_video_initialize(width, height))
			gl_initialize();
		else
			platform_log("Direct3D: running without a window (nothing is displayed)");
		device.created = TRUE;
	}
	*returned_device = device_pointer();
	return S_OK;
}

/* ---------- the menus' pointer */

#ifdef HALO_ANDROID
int halo_ui_pointer_update(int menus_active, struct halo_ui_pointer *pointer)
{
	(void)pointer;
	platform_menus_set_active(menus_active != 0);
	return 0;
}

int halo_scoreboard_pointer_update(int offered, struct halo_ui_pointer *pointer)
{
	(void)offered;
	(void)pointer;
	return -1;
}
#else
/* a point in the window, as SDL reports it, in the menus' coordinates: the
inverse of the letterboxed display blit at presentation, the screen's
width and the menus' centering (halo_screen_ui_offset); or, not centered,
the screen's (the game's drawing: the scoreboard's). While a viewer shows
the game's picture, the point is in its picture's space instead
(platform_video_pointer_space), the back buffer letterboxed in it alike. */
static void ui_point_from_window_on(float window_x, float window_y, int centered, short *x, short *y)
{
	struct render_target_entry *back_buffer = render_target_get(&device.back_buffer);
	int window_width, window_height, pixel_width, pixel_height, width, height, left, top;
	float screen_x, screen_y;

	*x = *y = -1;
	if (!back_buffer)
		return;
	/* (the window's sizes, or both a viewer's picture's: the space the
	bridge's pointer is a fraction of, laid out as the game draws at it) */
	platform_video_pointer_space(&window_width, &window_height, &pixel_width, &pixel_height);
	if (window_width <= 0 || window_height <= 0)
		return;
	width = pixel_width;
	height = (int)((long)pixel_width * back_buffer->target.gl_height / back_buffer->target.gl_width);
	if (height > pixel_height)
	{
		height = pixel_height;
		width = (int)((long)pixel_height * back_buffer->target.gl_width / back_buffer->target.gl_height);
	}
	left = (pixel_width - width) / 2;
	top = (pixel_height - height) / 2;
	screen_x = (window_x * pixel_width / window_width - left) * (float)back_buffer->target.width / (float)width;
	screen_y = (window_y * pixel_height / window_height - top) * (float)back_buffer->target.height / (float)height;
	*x = (short)floorf(screen_x - (centered ? (float)(halo_screen_width() - 640) / 2.0f : 0.0f));
	*y = (short)floorf(screen_y);
}

static void ui_point_from_window(float window_x, float window_y, short *x, short *y)
{
	ui_point_from_window_on(window_x, window_y, TRUE, x, y);
}

int halo_scoreboard_pointer_update(int offered, struct halo_ui_pointer *pointer)
{
	struct platform_ui_pointer state;

	memset(pointer, 0, sizeof(*pointer));
	if (!platform_scoreboard_pointer(offered != 0, &state) || !device.gl_ready)
		return 0;
	ui_point_from_window_on(state.x, state.y, FALSE, &pointer->x, &pointer->y);
	ui_point_from_window_on(state.click_x, state.click_y, FALSE, &pointer->click_x, &pointer->click_y);
	pointer->moved = state.moved != FALSE;
	pointer->left_clicks = (unsigned char)(state.left_clicks < 255 ? state.left_clicks : 255);
	return 1;
}

int halo_ui_pointer_update(int menus_active, struct halo_ui_pointer *pointer)
{
	struct platform_ui_pointer state;

	platform_menus_set_active(menus_active != 0);
	platform_ui_pointer_set_active(menus_active != 0);
	if (!menus_active || !device.gl_ready || !platform_ui_pointer_read(&state))
		return 0;
	memset(pointer, 0, sizeof(*pointer));
	ui_point_from_window(state.x, state.y, &pointer->x, &pointer->y);
	ui_point_from_window(state.click_x, state.click_y, &pointer->click_x, &pointer->click_y);
	pointer->moved = state.moved != FALSE;
	pointer->left_clicks = (unsigned char)(state.left_clicks < 255 ? state.left_clicks : 255);
	pointer->right_clicks = (unsigned char)(state.right_clicks < 255 ? state.right_clicks : 255);
	pointer->wheel_steps = (signed char)(state.wheel_steps < -8 ? -8 : state.wheel_steps > 8 ? 8 : state.wheel_steps);
	return 1;
}
#endif

/* takes up the display's shape and resolution, or the window's, if they
have changed; between frames, since the game's layout and the targets must
agree for a whole frame. Returns the width the game draws. */
long halo_screen_commit(void)
{
	long width;
	float scale[2];

	/* (display.anti_aliasing, as Settings or config.toml has it now:
	supersampling changes the scale below) */
	anti_aliasing_read();
	/* display.shadow_resolution, if it has changed: the maps' entries at
	the old scale stay (render_target_get), but are no longer found */
	if (shadow_scale && shadow_scale_read_at != config_changes())
	{
		long shadow = shadow_scale_choose();

		shadow_scale_read_at = config_changes();
		if (shadow != shadow_scale)
		{
			platform_log("shadow maps: %ldx%ld", SHADOW_MAP_SIZE * shadow, SHADOW_MAP_SIZE * shadow);
			shadow_scale = shadow;
			memset(recent_render_targets, 0, sizeof(recent_render_targets));
		}
	}
	if (!screen_width)
		return halo_screen_width();
	screen_mode_choose(&width, scale);
	if (width != screen_width || scale[0] != screen_scale[0] || scale[1] != screen_scale[1])
	{
		platform_log("screen: %ldx%d drawn at %.0fx%.0f", width, SCREEN_HEIGHT,
			width * scale[0], SCREEN_HEIGHT * scale[1]);
		screen_width = width;
		screen_scale[0] = scale[0];
		screen_scale[1] = scale[1];
#ifndef HALO_ANDROID
		if (device.created)
		{
			device.presentation.BackBufferWidth = (UINT)width;
			d3d8_surface_resize(&device.back_buffer, D3DFMT_LIN_A8R8G8B8, (unsigned long)width, SCREEN_HEIGHT);
			d3d8_surface_resize(&device.depth_buffer, D3DFMT_LIN_D24S8, (unsigned long)width, SCREEN_HEIGHT);
		}
#endif
	}
	return screen_width;
}

ULONG WINAPI D3DDevice_Release(void)
{
	return 1;
}

void WINAPI D3DDevice_GetDeviceCaps(D3DCAPS8 *caps)
{
	memset(caps, 0, sizeof(*caps));
	caps->DeviceType = D3DDEVTYPE_HAL;
	caps->MaxTextureWidth = 4096;
	caps->MaxTextureHeight = 4096;
	caps->MaxVolumeExtent = 512;
	caps->MaxTextureRepeat = 8192;
	caps->MaxTextureAspectRatio = 4096;
	caps->MaxAnisotropy = 4;
	caps->MaxTextureBlendStages = 4;
	caps->MaxSimultaneousTextures = 4;
	caps->MaxActiveLights = 8;
	caps->MaxVertexBlendMatrices = 4;
	caps->MaxPointSize = 64.0f;
	caps->MaxPrimitiveCount = 0xfffff;
	caps->MaxVertexIndex = 0xffff;
	caps->MaxStreams = 16;
	caps->MaxStreamStride = 255;
	caps->VertexShaderVersion = D3DVS_VERSION(1, 1);
	caps->MaxVertexShaderConst = 192;
	caps->PixelShaderVersion = D3DPS_VERSION(1, 1);
	caps->MaxPixelShaderValue = 1.0f;
}

void WINAPI D3DDevice_GetBackBuffer(INT back_buffer, D3DBACKBUFFER_TYPE type, D3DSurface **result)
{
	(void)back_buffer;
	(void)type;
	/* like Direct3D, the caller gets a reference it must release */
	device.back_buffer.Common++;
	*result = &device.back_buffer;
}

HRESULT WINAPI D3DDevice_GetDepthStencilSurface(D3DSurface **result)
{
	*result = device.depth_stencil;
	if (!*result)
		return D3DERR_NOTFOUND;
	(*result)->Common++;
	return S_OK;
}

static BOOL trace_frame(void);

void WINAPI D3DDevice_SetRenderTarget(D3DSurface *render_target, D3DSurface *depth_stencil)
{
	if (trace_frame())
		platform_log("set render target %08lx depth %08lx", render_target ? (unsigned long)render_target->Data : 0,
			depth_stencil ? (unsigned long)depth_stencil->Data : 0);
	stats.target_changes++;
	if (render_target)
		device.render_target = render_target;
	device.depth_stencil = depth_stencil;
	/* like Direct3D, reset the viewport to the whole new target */
	if (device.render_target)
	{
		unsigned long width, height;
		BOOL depth;

		surface_dimensions(device.render_target, &width, &height, &depth);
		device.viewport.X = 0;
		device.viewport.Y = 0;
		device.viewport.Width = width;
		device.viewport.Height = height;
		device.viewport.MinZ = 0.0f;
		device.viewport.MaxZ = 1.0f;
	}
	viewport_update_constants();
}

void WINAPI D3DDevice_SetViewport(CONST D3DVIEWPORT8 *viewport)
{
	device.viewport = *viewport;
	viewport_update_constants();
}

void WINAPI D3DDevice_SetTransform(D3DTRANSFORMSTATETYPE state, CONST D3DMATRIX *matrix)
{
	if ((unsigned long)state < D3DTS_MAX)
		device.transforms[state] = *matrix;
}

void WINAPI D3DDevice_GetTransform(D3DTRANSFORMSTATETYPE state, D3DMATRIX *matrix)
{
	if ((unsigned long)state < D3DTS_MAX)
		*matrix = device.transforms[state];
}

void WINAPI D3DDevice_SetFlickerFilter(DWORD filter) { (void)filter; }
void WINAPI D3DDevice_SetSoftDisplayFilter(BOOL enable) { (void)enable; }

void WINAPI D3DDevice_SetShaderConstantMode(D3DSHADERCONSTANTMODE mode)
{
	device.shader_constant_mode = mode;
	viewport_update_constants();
}

/* ---------- GPU synchronisation: GL keeps its own ordering */

BOOL WINAPI D3DDevice_IsBusy(void)
{
	return FALSE;
}

void WINAPI D3DDevice_KickPushBuffer(void)
{
	if (device.gl_ready)
		glFlush();
}

void WINAPI D3DDevice_InsertCallback(D3DCALLBACKTYPE type, D3DCALLBACK callback, DWORD context)
{
	(void)type;
	/* the "GPU" reaches the callback immediately */
	if (callback)
		callback(context);
}

/* ---------- visibility (occlusion) tests */

void WINAPI D3DDevice_BeginVisibilityTest(void)
{
	if (!device.gl_ready || device.visibility_test_active)
		return;
	/* the query object is chosen when the test ends; use a scratch one */
	device.visibility_test_active = TRUE;
#ifdef HALO_ANDROID
	if (xgpu_capabilities.atomic_counters)
	{
		const GLuint zero = 0;

		device.counter_next = (device.counter_next + 1) % VISIBILITY_TEST_SLOTS;
		device.counter_active = device.counter_next;
		glBindBuffer(GL_ATOMIC_COUNTER_BUFFER, device.visibility_counters);
		host_gl_buffer_write(GL_ATOMIC_COUNTER_BUFFER, (unsigned int)(device.counter_active * sizeof(GLuint)),
			sizeof(zero), &zero);
		glBindBuffer(GL_ATOMIC_COUNTER_BUFFER, 0);
		return;
	}
#else
	if (device.visibility_results)
	{
		unsigned long count = device.visibility_batches[device.visibility_batch].count;

		/* the batch's next query, or (with the batch full) a scratch one
		whose count is dropped */
		device.active_query = count < VISIBILITY_TEST_SLOTS ?
			device.visibility_batches[device.visibility_batch].queries[count] : device.scratch_query;
		glBeginQuery(VISIBILITY_QUERY, device.active_query);
		return;
	}
#endif
	glBeginQuery(VISIBILITY_QUERY, device.scratch_query);
}

HRESULT WINAPI D3DDevice_EndVisibilityTest(DWORD index)
{
	GLuint scratch;

	if (!device.gl_ready || !device.visibility_test_active)
		return S_OK;
	device.visibility_test_active = FALSE;
	index %= VISIBILITY_TEST_SLOTS;
#ifdef HALO_ANDROID
	if (xgpu_capabilities.atomic_counters)
	{
		unsigned long *count = &device.ring_test_count[device.buffer_ring];

		/* (a slot tested twice in a frame is listed twice: the later
		counter, resolved after, wins) */
		if (*count < VISIBILITY_TEST_SLOTS)
		{
			device.ring_tests[device.buffer_ring][*count][0] = (unsigned short)index;
			device.ring_tests[device.buffer_ring][*count][1] = (unsigned short)device.counter_active;
			(*count)++;
		}
		device.query_pending[index] = TRUE;
		return S_OK;
	}
#endif
	glEndQuery(VISIBILITY_QUERY);
	/* the target's samples to a game pixel (its pixels, by its samples a
	pixel with multisampling): the result is a count of the game's pixels
	(visibility_unscaled), which the game divides by its own test's area
	(lens flares, rasterizer_lights.c), a split-screen window's or the
	screen's alike */
	device.query_area[index] = target_scale[0] * target_scale[1] * (float)target_samples;
#ifndef HALO_ANDROID
	if (device.visibility_results)
	{
		/* the GPU copies the count into the slot at the next frame's end
		(visibility_copy_batch) */
		unsigned long *count = &device.visibility_batches[device.visibility_batch].count;

		if (*count < VISIBILITY_TEST_SLOTS)
		{
			device.visibility_batches[device.visibility_batch].slots[(*count)++] = (unsigned short)index;
			device.query_pending[index] = TRUE;
		}
		return S_OK;
	}
#endif
	/* swap the scratch query into the requested slot */
	scratch = device.scratch_query;
	device.scratch_query = device.queries[index];
	device.queries[index] = scratch;
	device.query_pending[index] = TRUE;
	device.visibility_unread[index] = TRUE;
	return S_OK;
}

#ifndef HALO_ANDROID
/* a count of pixels in the game's pixels */
static GLuint visibility_unscaled(GLuint samples, DWORD index)
{
	float area = device.query_area[index];

	return area > 1.0f ? (GLuint)(samples / area + 0.5f) : samples;
}

#endif
HRESULT WINAPI D3DDevice_GetVisibilityTestResult(DWORD index, UINT *result, ULONGLONG *time_stamp)
{
	GLuint available = 0, samples = 0;

	if (time_stamp)
		*time_stamp = 0;
	index %= VISIBILITY_TEST_SLOTS;
	if (!device.gl_ready || !device.query_pending[index])
	{
		if (result)
			*result = 0;
		return S_OK;
	}
#ifdef HALO_ANDROID
	if (xgpu_capabilities.atomic_counters)
	{
		/* the latest count the GPU has finished (counter_snapshots) */
		if (result)
			*result = device.visibility_latest[index];
		return S_OK;
	}
#endif
#ifndef HALO_ANDROID
	if (device.visibility_results)
	{
		/* the latest count the GPU has written: from this test, or while
		the GPU is still behind, from the slot's earlier ones */
		if (result)
			*result = visibility_unscaled(device.visibility_results[index], index);
		return S_OK;
	}
#endif
	/* the latest count known: from this test, or while the GPU is still
	behind, from the slot's earlier ones */
	if (device.visibility_unread[index])
	{
		glGetQueryObjectuiv(device.queries[index], GL_QUERY_RESULT_AVAILABLE, &available);
		if (available)
		{
			glGetQueryObjectuiv(device.queries[index], GL_QUERY_RESULT, &samples);
#ifdef HALO_ANDROID
			/* ES only says whether any sample passed. The game divides the
			count by the test's area (lens flare brightness,
			rasterizer_lights.c): report more than any test covers, well
			below what would overflow there. */
			if (samples)
				samples = VISIBILITY_ALL_SAMPLES;
#else
			samples = visibility_unscaled(samples, index);
#endif
			device.visibility_known[index] = samples;
			device.visibility_unread[index] = FALSE;
		}
	}
	if (result)
		*result = device.visibility_known[index];
	return S_OK;
}

/* ---------- render and texture stage state */

void D3DFASTCALL D3DDevice_SetRenderState_Simple(DWORD method, DWORD value)
{
	/* callers also store the value in D3D__RenderState themselves */
	(void)method;
	(void)value;
}

void D3DFASTCALL D3DDevice_SetRenderState_Deferred(D3DRENDERSTATETYPE state, DWORD value)
{
	if ((unsigned long)state < D3DRS_MAX)
		D3D__RenderState[state] = value;
}

void WINAPI D3DDevice_SetRenderState_ZBias(DWORD value);

void WINAPI D3DDevice_SetRenderStateNotInline(D3DRENDERSTATETYPE state, DWORD value)
{
	if (state == D3DRS_ZBIAS)
		D3DDevice_SetRenderState_ZBias(value);
	else if ((unsigned long)state < D3DRS_MAX)
		D3D__RenderState[state] = value;
}

/* As the Xbox's D3D8 does it: a z bias is a polygon offset of -bias depth
units plus -bias/4 times the polygon's depth slope, enabled for every fill
mode. Without the slope term, decals (biased by 8) fight with the surface
under them wherever it is seen at an angle. */
void WINAPI D3DDevice_SetRenderState_ZBias(DWORD value)
{
	float offset = -(float)value;
	float slope = offset * 0.25f;
	DWORD enable = value != 0;

	memcpy(&D3D__RenderState[D3DRS_POLYGONOFFSETZSLOPESCALE], &slope, sizeof(slope));
	memcpy(&D3D__RenderState[D3DRS_POLYGONOFFSETZOFFSET], &offset, sizeof(offset));
	D3D__RenderState[D3DRS_POINTOFFSETENABLE] = enable;
	D3D__RenderState[D3DRS_WIREFRAMEOFFSETENABLE] = enable;
	D3D__RenderState[D3DRS_SOLIDOFFSETENABLE] = enable;
	D3D__RenderState[D3DRS_ZBIAS] = value;
}

#define COMPLEX_RENDER_STATE(name, state) \
	void WINAPI D3DDevice_SetRenderState_##name(DWORD value) { D3D__RenderState[state] = value; }

COMPLEX_RENDER_STATE(PSTextureModes, D3DRS_PSTEXTUREMODES)
COMPLEX_RENDER_STATE(VertexBlend, D3DRS_VERTEXBLEND)
COMPLEX_RENDER_STATE(FogColor, D3DRS_FOGCOLOR)
COMPLEX_RENDER_STATE(FillMode, D3DRS_FILLMODE)
COMPLEX_RENDER_STATE(BackFillMode, D3DRS_BACKFILLMODE)
COMPLEX_RENDER_STATE(TwoSidedLighting, D3DRS_TWOSIDEDLIGHTING)
COMPLEX_RENDER_STATE(NormalizeNormals, D3DRS_NORMALIZENORMALS)
COMPLEX_RENDER_STATE(ZEnable, D3DRS_ZENABLE)
COMPLEX_RENDER_STATE(StencilEnable, D3DRS_STENCILENABLE)
COMPLEX_RENDER_STATE(StencilFail, D3DRS_STENCILFAIL)
COMPLEX_RENDER_STATE(FrontFace, D3DRS_FRONTFACE)
COMPLEX_RENDER_STATE(CullMode, D3DRS_CULLMODE)
COMPLEX_RENDER_STATE(TextureFactor, D3DRS_TEXTUREFACTOR)
COMPLEX_RENDER_STATE(LogicOp, D3DRS_LOGICOP)
COMPLEX_RENDER_STATE(EdgeAntiAlias, D3DRS_EDGEANTIALIAS)
COMPLEX_RENDER_STATE(MultiSampleAntiAlias, D3DRS_MULTISAMPLEANTIALIAS)
COMPLEX_RENDER_STATE(MultiSampleMask, D3DRS_MULTISAMPLEMASK)
COMPLEX_RENDER_STATE(MultiSampleType, D3DRS_MULTISAMPLETYPE)
COMPLEX_RENDER_STATE(ShadowFunc, D3DRS_SHADOWFUNC)
COMPLEX_RENDER_STATE(LineWidth, D3DRS_LINEWIDTH)
COMPLEX_RENDER_STATE(Dxt1NoiseEnable, D3DRS_DXT1NOISEENABLE)
COMPLEX_RENDER_STATE(YuvEnable, D3DRS_YUVENABLE)
COMPLEX_RENDER_STATE(OcclusionCullEnable, D3DRS_OCCLUSIONCULLENABLE)
COMPLEX_RENDER_STATE(StencilCullEnable, D3DRS_STENCILCULLENABLE)
COMPLEX_RENDER_STATE(RopZCmpAlwaysRead, D3DRS_ROPZCMPALWAYSREAD)
COMPLEX_RENDER_STATE(RopZRead, D3DRS_ROPZREAD)
COMPLEX_RENDER_STATE(DoNotCullUncompressed, D3DRS_DONOTCULLUNCOMPRESSED)

void D3DFASTCALL D3DDevice_SetTextureState_Deferred(DWORD stage, D3DTEXTURESTAGESTATETYPE type, DWORD value)
{
	if (stage < D3DTSS_MAXSTAGES && (unsigned long)type < D3DTSS_MAX)
		D3D__TextureState[stage][type] = value;
}

void WINAPI D3DDevice_SetTextureState_TexCoordIndex(DWORD stage, DWORD value)
{
	if (stage < D3DTSS_MAXSTAGES)
		D3D__TextureState[stage][D3DTSS_TEXCOORDINDEX] = value;
}

void WINAPI D3DDevice_SetTextureState_BorderColor(DWORD stage, DWORD value)
{
	if (stage < D3DTSS_MAXSTAGES)
		D3D__TextureState[stage][D3DTSS_BORDERCOLOR] = value;
}

void WINAPI D3DDevice_SetTextureState_ColorKeyColor(DWORD stage, DWORD value)
{
	if (stage < D3DTSS_MAXSTAGES)
		D3D__TextureState[stage][D3DTSS_COLORKEYCOLOR] = value;
}

void WINAPI D3DDevice_SetTextureState_BumpEnv(DWORD stage, D3DTEXTURESTAGESTATETYPE type, DWORD value)
{
	if (stage < D3DTSS_MAXSTAGES && (unsigned long)type < D3DTSS_MAX)
		D3D__TextureState[stage][type] = value;
}

void WINAPI D3DDevice_SetTexture(DWORD stage, D3DBaseTexture *texture)
{
	if (stage < D3DTSS_MAXSTAGES)
		device.textures[stage] = texture;
}

void WINAPI D3DDevice_SetPalette(DWORD stage, D3DPalette *palette)
{
	if (stage < D3DTSS_MAXSTAGES)
		device.palettes[stage] = palette;
}

void WINAPI D3DDevice_SetPixelShaderProgram(D3DPIXELSHADERDEF *definition)
{
	/* the definition's members are the pixel shader render states */
	if (!definition)
		return;
	memcpy(&D3D__RenderState[D3DRS_PSALPHAINPUTS0], definition->PSAlphaInputs, sizeof(definition->PSAlphaInputs));
	D3D__RenderState[D3DRS_PSFINALCOMBINERINPUTSABCD] = definition->PSFinalCombinerInputsABCD;
	D3D__RenderState[D3DRS_PSFINALCOMBINERINPUTSEFG] = definition->PSFinalCombinerInputsEFG;
	memcpy(&D3D__RenderState[D3DRS_PSCONSTANT0_0], definition->PSConstant0, sizeof(definition->PSConstant0));
	memcpy(&D3D__RenderState[D3DRS_PSCONSTANT1_0], definition->PSConstant1, sizeof(definition->PSConstant1));
	memcpy(&D3D__RenderState[D3DRS_PSALPHAOUTPUTS0], definition->PSAlphaOutputs, sizeof(definition->PSAlphaOutputs));
	memcpy(&D3D__RenderState[D3DRS_PSRGBINPUTS0], definition->PSRGBInputs, sizeof(definition->PSRGBInputs));
	D3D__RenderState[D3DRS_PSCOMPAREMODE] = definition->PSCompareMode;
	D3D__RenderState[D3DRS_PSFINALCOMBINERCONSTANT0] = definition->PSFinalCombinerConstant0;
	D3D__RenderState[D3DRS_PSFINALCOMBINERCONSTANT1] = definition->PSFinalCombinerConstant1;
	memcpy(&D3D__RenderState[D3DRS_PSRGBOUTPUTS0], definition->PSRGBOutputs, sizeof(definition->PSRGBOutputs));
	D3D__RenderState[D3DRS_PSCOMBINERCOUNT] = definition->PSCombinerCount;
	D3D__RenderState[D3DRS_PSTEXTUREMODES] = definition->PSTextureModes;
	D3D__RenderState[D3DRS_PSDOTMAPPING] = definition->PSDotMapping;
	D3D__RenderState[D3DRS_PSINPUTTEXTURE] = definition->PSInputTexture;
}

/* ---------- vertex shaders */

static unsigned long vertex_type_bytes(unsigned long type)
{
	switch (type)
	{
	case D3DVSDT_FLOAT1: return 4;
	case D3DVSDT_FLOAT2: return 8;
	case D3DVSDT_FLOAT3: return 12;
	case D3DVSDT_FLOAT4: return 16;
	case D3DVSDT_D3DCOLOR: return 4;
	case D3DVSDT_SHORT1: return 2;
	case D3DVSDT_SHORT2: return 4;
	case D3DVSDT_SHORT3: return 6;
	case D3DVSDT_SHORT4: return 8;
	case D3DVSDT_NORMSHORT1: return 2;
	case D3DVSDT_NORMSHORT2: return 4;
	case D3DVSDT_NORMSHORT3: return 6;
	case D3DVSDT_NORMSHORT4: return 8;
	case D3DVSDT_NORMPACKED3: return 4;
	case D3DVSDT_PBYTE1: return 1;
	case D3DVSDT_PBYTE2: return 2;
	case D3DVSDT_PBYTE3: return 3;
	case D3DVSDT_PBYTE4: return 4;
	case D3DVSDT_FLOAT2H: return 12;
	default: return 0;
	}
}

static void parse_declaration(struct vertex_shader_object *object, const DWORD *declaration)
{
	unsigned long stream = 0;
	unsigned long offsets[16] = { 0 };

	for (; declaration && *declaration != D3DVSD_END(); declaration++)
	{
		DWORD token = *declaration;
		unsigned long token_type = (token & D3DVSD_TOKENTYPEMASK) >> D3DVSD_TOKENTYPESHIFT;

		switch (token_type)
		{
		case D3DVSD_TOKEN_STREAM:
			stream = token & D3DVSD_STREAMNUMBERMASK;
			break;
		case D3DVSD_TOKEN_STREAMDATA:
			if (token & D3DVSD_DATALOADTYPEMASK)
			{
				/* skip: the count is in dwords, or in bytes with bit 27 */
				unsigned long count = (token & D3DVSD_SKIPCOUNTMASK) >> D3DVSD_SKIPCOUNTSHIFT;

				offsets[stream] += (token & 0x08000000) ? count : count * 4;
			}
			else if (object->element_count < XGPU_VERTEX_ATTRIBUTE_COUNT)
			{
				struct vertex_element *element = &object->elements[object->element_count++];

				element->reg = (unsigned char)(token & D3DVSD_VERTEXREGMASK);
				element->stream = (unsigned char)stream;
				element->type = (unsigned char)((token & D3DVSD_DATATYPEMASK) >> D3DVSD_DATATYPESHIFT);
				element->bytes = (unsigned char)vertex_type_bytes(element->type);
				element->offset = (unsigned short)offsets[stream];
				offsets[stream] += element->bytes;
				if (element->type == D3DVSDT_NORMPACKED3)
					object->packed_mask |= 1UL << element->reg;
			}
			break;
		case D3DVSD_TOKEN_CONSTMEM:
			declaration += ((token & D3DVSD_CONSTCOUNTMASK) >> D3DVSD_CONSTCOUNTSHIFT) * 4;
			break;
		case D3DVSD_TOKEN_EXT:
			declaration += (token & D3DVSD_EXTCOUNTMASK) >> D3DVSD_EXTCOUNTSHIFT;
			break;
		default:
			break;
		}
	}
}

HRESULT WINAPI D3DDevice_CreateVertexShader(CONST DWORD *declaration, CONST DWORD *function, DWORD *handle, DWORD usage)
{
	struct vertex_shader_object *object = calloc(1, sizeof(*object));

	(void)usage;
	if (!object)
		return E_OUTOFMEMORY;
	object->signature = VERTEX_SHADER_SIGNATURE;
	object->id = device.next_vertex_shader_id++;
	if (function)
	{
		/* header: program type in the low word, instruction count in the high */
		object->instruction_count = function[0] >> 16;
		object->instructions = malloc(object->instruction_count * 4 * sizeof(DWORD));
		memcpy(object->instructions, function + 1, object->instruction_count * 4 * sizeof(DWORD));
	}
	parse_declaration(object, declaration);
	/* odd values are FVF codes; programmable shader handles are even */
	*handle = (DWORD)object;
	return S_OK;
}

static struct vertex_shader_object *vertex_shader_from_handle(DWORD handle)
{
	struct vertex_shader_object *object = (struct vertex_shader_object *)handle;

	if (!handle || (handle & 1) || object->signature != VERTEX_SHADER_SIGNATURE)
		return NULL;
	return object;
}

/* the game names its model lighting programs as it creates them
(rasterizer_xbox_vertex_shaders_initialize.c), so that their draws can be lit
for each pixel (display.per_pixel_lighting); one whose lighting is not as
the pixel shader computes it stays lit for each vertex */
void halo_vertex_shader_lighting(unsigned long handle)
{
	struct vertex_shader_object *object = vertex_shader_from_handle((DWORD)handle);

	if (!object || !object->instructions)
		return;
	if (!nv2a_vertex_shader_lighting(object->instructions, object->instruction_count, &object->lighting))
	{
		memset(&object->lighting, 0, sizeof(object->lighting));
		platform_log("GPU: vertex shader %lu is not lit as the pixel shader would light it: lit for each vertex",
			object->id);
	}
}

void WINAPI D3DDevice_DeleteVertexShader(DWORD handle)
{
	/* programs stay cached; the object is small */
	(void)handle;
}

void WINAPI D3DDevice_SetVertexShader(DWORD handle)
{
	struct vertex_shader_object *object = vertex_shader_from_handle(handle);

	if (object)
	{
		device.vertex_shader = object;
		device.program_address = 0;
		device.program_slots[0] = object;
	}
}

void WINAPI D3DDevice_LoadVertexShader(DWORD handle, DWORD address)
{
	if (address < VERTEX_PROGRAM_SLOTS)
		device.program_slots[address] = vertex_shader_from_handle(handle);
}

void WINAPI D3DDevice_SelectVertexShader(DWORD handle, DWORD address)
{
	struct vertex_shader_object *object = vertex_shader_from_handle(handle);

	if (object)
		device.vertex_shader = object;
	if (address < VERTEX_PROGRAM_SLOTS)
		device.program_address = address;
}

void WINAPI D3DDevice_GetVertexShaderSize(DWORD handle, UINT *size)
{
	struct vertex_shader_object *object = vertex_shader_from_handle(handle);

	*size = object ? object->instruction_count : 0;
}

void WINAPI D3DDevice_SetVertexShaderConstant(INT reg, CONST void *constant_data, DWORD constant_count)
{
	long first = reg + XGPU_VERTEX_CONSTANT_BIAS;

	if (first < 0 || first >= XGPU_VERTEX_CONSTANT_COUNT)
		return;
	if (first + (long)constant_count > XGPU_VERTEX_CONSTANT_COUNT)
		constant_count = XGPU_VERTEX_CONSTANT_COUNT - first;
	constants_store((unsigned long)first, constant_data, constant_count);
}

/* the program that runs: the one loaded at the selected address, else the
current shader's own */
static struct vertex_shader_object *current_program(void)
{
	struct vertex_shader_object *program = device.program_slots[device.program_address];

	return program ? program : device.vertex_shader;
}

/* ---------- program cache */

/* size is a multiple of 4 */
static unsigned long hash_words(const void *data, unsigned long size)
{
	const DWORD *words = data;
	unsigned long hash = 2166136261UL;

	for (size /= 4; size; size--)
		hash = (hash ^ *words++) * 16777619UL;
	return hash;
}

/* lit: the shader that hands the lighting's normal and position on
(vertex_shader_object lit_shader) */
static GLuint vertex_shader_get(struct vertex_shader_object *program, BOOL immediate, BOOL lit)
{
	int variant = immediate ? 1 : 0;
	GLuint *shader = lit ? &program->lit_shader[variant] : &program->shader[variant];
	unsigned char tried = (unsigned char)(1 << (variant + (lit ? 2 : 0)));

	if (!*shader && !(program->shaders_tried & tried))
	{
		char *source = nv2a_vertex_shader_to_glsl(program->instructions, program->instruction_count,
			immediate ? 0 : device.vertex_shader->packed_mask, lit ? &program->lighting : NULL);

		program->shaders_tried |= tried;
		*shader = xgpu_compile_shader(GL_VERTEX_SHADER, source, "vertex");
		if (debug_settings.dump_shaders)
		{
			char path[512];
			FILE *file;

			snprintf(path, sizeof(path), "%s/vs%03lu_%d%s.glsl", debug_settings.dump_shaders, program->id, variant,
				lit ? "_lit" : "");
			if ((file = fopen(path, "w")) != NULL)
			{
				fputs(source, file);
				fclose(file);
			}
		}
		free(source);
	}
	return *shader;
}

typedef char pixel_shader_key_size_assert[sizeof(struct nv2a_pixel_shader_key) % 4 == 0 ? 1 : -1];

static GLuint fragment_shader_get(const struct nv2a_pixel_shader_key *key)
{
	/* consecutive draws mostly use one of a few pixel shaders (an object's
	parts take turns) */
#define RECENT_FRAGMENT_COUNT 4
	static struct fragment_entry *recent[RECENT_FRAGMENT_COUNT];
	static unsigned long recent_next;
	unsigned long hash, index;
	struct fragment_entry **bucket;
	struct fragment_entry *entry;
	char *source;

	for (index = 0; index < RECENT_FRAGMENT_COUNT; index++)
	{
		if (recent[index] && !memcmp(&recent[index]->key, key, sizeof(*key)))
			return recent[index]->shader;
	}
	hash = hash_words(key, sizeof(*key));
	bucket = &fragment_buckets[hash % FRAGMENT_BUCKETS];
	for (entry = *bucket; entry; entry = entry->next)
	{
		if (entry->hash == hash && !memcmp(&entry->key, key, sizeof(*key)))
		{
			recent[recent_next++ % RECENT_FRAGMENT_COUNT] = entry;
			return entry->shader;
		}
	}
	entry = calloc(1, sizeof(*entry));
	entry->hash = hash;
	entry->key = *key;
	source = nv2a_pixel_shader_to_glsl(key);
	entry->shader = xgpu_compile_shader(GL_FRAGMENT_SHADER, source, "pixel");
	if (debug_settings.dump_shaders)
	{
		char path[512];
		FILE *file;

		snprintf(path, sizeof(path), "%s/ps_%08lx.glsl", debug_settings.dump_shaders, hash);
		if ((file = fopen(path, "w")) != NULL)
		{
			fputs(source, file);
			fclose(file);
		}
	}
	free(source);
	entry->next = *bucket;
	*bucket = entry;
	recent[recent_next++ % RECENT_FRAGMENT_COUNT] = entry;
	return entry->shader;
}

static struct program_entry *program_get(GLuint vertex_shader, GLuint fragment_shader)
{
	static struct program_entry *last;
	unsigned long hash = (vertex_shader * 2654435761UL) ^ fragment_shader;
	struct program_entry **bucket = &program_buckets[hash % PROGRAM_BUCKETS];
	struct program_entry *entry;
	int stage;

	if (last && last->vertex_shader == vertex_shader && last->fragment_shader == fragment_shader)
		return last;
	for (entry = *bucket; entry; entry = entry->next)
	{
		if (entry->vertex_shader == vertex_shader && entry->fragment_shader == fragment_shader)
		{
			if (!entry->program)
				return NULL;
			last = entry;
			return entry;
		}
	}
	entry = calloc(1, sizeof(*entry));
	entry->vertex_shader = vertex_shader;
	entry->fragment_shader = fragment_shader;
	memset(&entry->uniforms, 0xff, sizeof(entry->uniforms));
	entry->next = *bucket;
	*bucket = entry;
	if (!vertex_shader || !fragment_shader)
		return NULL;

	entry->program = xgpu_link_program(vertex_shader, fragment_shader, "shader");
	if (!entry->program)
		return NULL;
	state_program(entry->program);
	entry->constants = glGetUniformLocation(entry->program, "c");
	entry->constant_count = XGPU_VERTEX_CONSTANT_COUNT;
	if (entry->constants >= 0)
	{
		unsigned long index;

		/* c[i] is usually at c's location plus i, and the compiler may
		drop registers past the last one the program reads */
		entry->constants_consecutive = TRUE;
		for (index = 1; index < XGPU_VERTEX_CONSTANT_COUNT; index++)
		{
			char name[16];
			GLint location;

			snprintf(name, sizeof(name), "c[%lu]", index);
			location = glGetUniformLocation(entry->program, name);
			if (location < 0)
			{
				entry->constant_count = index;
				break;
			}
			if (location != entry->constants + (GLint)index)
			{
				entry->constants_consecutive = FALSE;
				entry->constant_count = XGPU_VERTEX_CONSTANT_COUNT;
				break;
			}
		}
	}
	entry->viewport_scale = glGetUniformLocation(entry->program, "viewport_scale");
	entry->viewport_offset = glGetUniformLocation(entry->program, "viewport_offset");
	entry->point_size = glGetUniformLocation(entry->program, "point_size");
	entry->ps_c0 = glGetUniformLocation(entry->program, "ps_c0");
	entry->ps_c1 = glGetUniformLocation(entry->program, "ps_c1");
	entry->ps_final_c0 = glGetUniformLocation(entry->program, "ps_final_c0");
	entry->ps_final_c1 = glGetUniformLocation(entry->program, "ps_final_c1");
	entry->fog_color = glGetUniformLocation(entry->program, "fog_color");
	entry->fog_parameters = glGetUniformLocation(entry->program, "fog_parameters");
	entry->alpha_reference = glGetUniformLocation(entry->program, "alpha_reference");
	entry->bump_matrix = glGetUniformLocation(entry->program, "bump_matrix");
	entry->bump_luminance = glGetUniformLocation(entry->program, "bump_luminance");
	entry->texture_scale = glGetUniformLocation(entry->program, "texture_scale");
	entry->texture_lod_bias = glGetUniformLocation(entry->program, "texture_lod_bias");
	entry->screen_offset = glGetUniformLocation(entry->program, "screen_offset");
	entry->model_lights = glGetUniformLocation(entry->program, "model_lights");
	for (stage = 0; stage < D3DTSS_MAXSTAGES; stage++)
	{
		char name[8];

		snprintf(name, sizeof(name), "tex%d", stage);
		glUniform1i(glGetUniformLocation(entry->program, name), stage);
	}
	last = entry;
	return entry;
}

/* ---------- per-draw state */

static unsigned long stage_texture_mode(int stage)
{
	return (D3D__RenderState[D3DRS_PSTEXTUREMODES] >> (5 * stage)) & 0x1f;
}

static GLenum address_mode(DWORD mode)
{
	switch (mode)
	{
	case D3DTADDRESS_MIRROR: return GL_MIRRORED_REPEAT;
	case D3DTADDRESS_CLAMP: return GL_CLAMP_TO_EDGE;
#ifdef HALO_ANDROID
	case D3DTADDRESS_BORDER: return xgpu_capabilities.border_clamp ? GL_CLAMP_TO_BORDER : GL_CLAMP_TO_EDGE;
#else
	case D3DTADDRESS_BORDER: return GL_CLAMP_TO_BORDER;
#endif
	case D3DTADDRESS_CLAMPTOEDGE: return GL_CLAMP_TO_EDGE;
	default: return GL_REPEAT;
	}
}

/* ---------- sampler objects

A sampler object for each sampler state the game uses, made once: a draw
binds the one its state needs, rather than changing a sampler's parameters,
which costs a GL call each, and on Zink a new Vulkan sampler. The game uses
a few dozen states. */

#define SAMPLER_STATE_WORDS 11
#define SAMPLER_CACHE_SIZE 512

static struct
{
	DWORD inputs[SAMPLER_STATE_WORDS];
	GLuint sampler;
} sampler_cache[SAMPLER_CACHE_SIZE];
static unsigned long sampler_cache_count;

/* a sampler's parameters from its state (configure_sampler's inputs) */
static void sampler_parameters(GLuint sampler, const DWORD *inputs)
{
	DWORD min_filter = inputs[0], mip_filter = inputs[1], mag_filter = inputs[2];
	DWORD lod_bias = inputs[6], maximum_mip_level = inputs[7], anisotropy = inputs[8];
	GLenum minification;
	float border[4];

	if (min_filter == D3DTEXF_POINT)
		minification = mip_filter == D3DTEXF_NONE ? GL_NEAREST :
			mip_filter == D3DTEXF_POINT ? GL_NEAREST_MIPMAP_NEAREST : GL_NEAREST_MIPMAP_LINEAR;
	else
		minification = mip_filter == D3DTEXF_NONE ? GL_LINEAR :
			mip_filter == D3DTEXF_POINT ? GL_LINEAR_MIPMAP_NEAREST : GL_LINEAR_MIPMAP_LINEAR;
	glSamplerParameteri(sampler, GL_TEXTURE_MIN_FILTER, (GLint)minification);
	glSamplerParameteri(sampler, GL_TEXTURE_MAG_FILTER, mag_filter == D3DTEXF_POINT ? GL_NEAREST : GL_LINEAR);
	glSamplerParameteri(sampler, GL_TEXTURE_WRAP_S, (GLint)address_mode(inputs[3]));
	glSamplerParameteri(sampler, GL_TEXTURE_WRAP_T, (GLint)address_mode(inputs[4]));
	glSamplerParameteri(sampler, GL_TEXTURE_WRAP_R, (GLint)address_mode(inputs[5]));
#ifdef HALO_ANDROID
	/* ES has no sampler LOD bias; the pixel shader applies it
	(texture_lod_bias) */
	(void)lod_bias;
	glSamplerParameterf(sampler, GL_TEXTURE_MIN_LOD, (float)maximum_mip_level);
	if (xgpu_capabilities.anisotropy)
		glSamplerParameterf(sampler, GL_TEXTURE_MAX_ANISOTROPY_EXT,
			(min_filter == D3DTEXF_ANISOTROPIC && anisotropy > 1) ? (float)anisotropy : 1.0f);
	if (xgpu_capabilities.border_clamp)
	{
		color_to_vec4(inputs[9], border);
		glSamplerParameterfv(sampler, GL_TEXTURE_BORDER_COLOR, border);
	}
#else
	glSamplerParameterf(sampler, GL_TEXTURE_LOD_BIAS, dword_to_float(lod_bias));
	glSamplerParameterf(sampler, GL_TEXTURE_MIN_LOD, (float)maximum_mip_level);
	glSamplerParameterf(sampler, GL_TEXTURE_MAX_ANISOTROPY,
		(min_filter == D3DTEXF_ANISOTROPIC && anisotropy > 1) ? (float)anisotropy : 1.0f);
	color_to_vec4(inputs[9], border);
	glSamplerParameterfv(sampler, GL_TEXTURE_BORDER_COLOR, border);
#endif
}

/* the sampler object of a sampler state, made the first time; with the
cache full (never seen), the stage's own sampler set to it */
static GLuint sampler_get(int stage, const DWORD *inputs)
{
	unsigned long hash = 2166136261UL, index, probe;
	GLuint sampler;

	for (index = 0; index < SAMPLER_STATE_WORDS; index++)
		hash = (hash ^ inputs[index]) * 16777619UL;
	for (probe = 0; probe < SAMPLER_CACHE_SIZE; probe++)
	{
		index = (hash + probe) % SAMPLER_CACHE_SIZE;
		if (!sampler_cache[index].sampler)
			break;
		if (!memcmp(sampler_cache[index].inputs, inputs, sizeof(sampler_cache[index].inputs)))
			return sampler_cache[index].sampler;
	}
	if (probe == SAMPLER_CACHE_SIZE || sampler_cache_count >= SAMPLER_CACHE_SIZE * 3 / 4)
	{
		sampler_parameters(device.samplers[stage], inputs);
		return device.samplers[stage];
	}
	glGenSamplers(1, &sampler);
	sampler_parameters(sampler, inputs);
	memcpy(sampler_cache[index].inputs, inputs, sizeof(sampler_cache[index].inputs));
	sampler_cache[index].sampler = sampler;
	sampler_cache_count++;
	return sampler;
}

/* hires: a high-res HUD texture (hud_hires.h), drawn smaller than it is, so
filtered and from its mip levels whatever the game asks: the HUD's meters are
point sampled for one player, to keep the Xbox bitmaps' texels sharp */
static void configure_sampler(int stage, BOOL mipmapped, BOOL hires)
{
	/* the texture stage state each stage's sampler was last chosen by */
	static DWORD configured[D3DTSS_MAXSTAGES][SAMPLER_STATE_WORDS];
	static GLuint configured_sampler[D3DTSS_MAXSTAGES];
	DWORD *state = D3D__TextureState[stage];
	DWORD inputs[SAMPLER_STATE_WORDS];

	inputs[0] = hires ? D3DTEXF_LINEAR : state[D3DTSS_MINFILTER];
	inputs[1] = hires ? D3DTEXF_LINEAR : mipmapped ? state[D3DTSS_MIPFILTER] : D3DTEXF_NONE;
	inputs[2] = hires ? D3DTEXF_LINEAR : state[D3DTSS_MAGFILTER];
	inputs[3] = state[D3DTSS_ADDRESSU];
	inputs[4] = state[D3DTSS_ADDRESSV];
	inputs[5] = state[D3DTSS_ADDRESSW];
	inputs[6] = hires ? 0 : state[D3DTSS_MIPMAPLODBIAS];
	inputs[7] = hires ? 0 : state[D3DTSS_MAXMIPLEVEL];
	inputs[8] = state[D3DTSS_MAXANISOTROPY];
	inputs[9] = state[D3DTSS_BORDERCOLOR];
	inputs[10] = hires;
	if (!configured_sampler[stage] || memcmp(configured[stage], inputs, sizeof(inputs)))
	{
		memcpy(configured[stage], inputs, sizeof(inputs));
		configured_sampler[stage] = sampler_get(stage, inputs);
	}
	state_sampler(stage, configured_sampler[stage]);
}


/* ---------- render targets sampled with their mip chain

The game renders some textures one mip level at a time, each level being a
surface of its own (the water's ripple map). Sampling such a texture needs
every level in one GL texture, so the levels' render targets are copied into
a mipmapped composite. Each draw of the water binds it, some maps (a30) more
than once a frame, so the copy (and the mipmaps of the levels the game did not
render) is redone only once a level's target has been drawn into since the
last one. */

#define MIP_COMPOSITE_LEVELS 16

struct mip_composite
{
	struct mip_composite *next;
	unsigned long data, width, height, levels;
	GLuint texture;
	/* the levels last copied, and each one's target's texture and written
	serial then */
	unsigned long rendered_levels;
	GLuint level_sources[MIP_COMPOSITE_LEVELS];
	unsigned long level_written[MIP_COMPOSITE_LEVELS];
};

static struct mip_composite *mip_composites;

#ifdef HALO_ANDROID
static GLuint framebuffer_get(GLuint color, GLuint depth);

/* glCopyImageSubData for ES 3.0/3.1 contexts without the extension */
static void copy_level_by_blit(GLuint source, GLuint destination, GLint level, GLsizei width, GLsizei height)
{
	static GLuint draw_framebuffer;

	if (!draw_framebuffer)
		glGenFramebuffers(1, &draw_framebuffer);
	glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer_get(source, 0));
	glBindFramebuffer(GL_DRAW_FRAMEBUFFER, draw_framebuffer);
	glFramebufferTexture2D(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, destination, level);
	glDisable(GL_SCISSOR_TEST);
	glBlitFramebuffer(0, 0, width, height, 0, 0, width, height, GL_COLOR_BUFFER_BIT, GL_NEAREST);
	glBindFramebuffer(GL_FRAMEBUFFER, 0);
	/* the blit bypasses the cached state, so the next draw must re-apply it */
	xgpu_gl_state_invalidate();
}
#endif

static GLuint mip_composite_get(const struct xgpu_texture_description *description, unsigned long data)
{
	struct mip_composite *composite;
	struct xgpu_render_target *targets[MIP_COMPOSITE_LEVELS];
	unsigned long level, rendered_levels = 0;
	BOOL changed;

	for (composite = mip_composites; composite; composite = composite->next)
	{
		if (composite->data == data && composite->width == description->width &&
			composite->height == description->height && composite->levels == description->levels)
		{
			break;
		}
	}
	if (!composite)
	{
		composite = calloc(1, sizeof(*composite));
		composite->data = data;
		composite->width = description->width;
		composite->height = description->height;
		composite->levels = description->levels;
		glGenTextures(1, &composite->texture);
		glBindTexture(GL_TEXTURE_2D, composite->texture);
		glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, 0);
		glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAX_LEVEL, (GLint)description->levels - 1);
		for (level = 0; level < description->levels; level++)
		{
			GLsizei width = (GLsizei)(description->width >> level ? description->width >> level : 1);
			GLsizei height = (GLsizei)(description->height >> level ? description->height >> level : 1);

			glTexImage2D(GL_TEXTURE_2D, (GLint)level, GL_RGBA8, width, height, 0, GL_BGRA, GL_UNSIGNED_BYTE, NULL);
		}
		composite->rendered_levels = ~0UL;
		composite->next = mip_composites;
		mip_composites = composite;
	}
	for (level = 0; level < description->levels && level < MIP_COMPOSITE_LEVELS; level++)
	{
		unsigned long width = description->width >> level ? description->width >> level : 1;
		unsigned long height = description->height >> level ? description->height >> level : 1;
		struct xgpu_render_target *target =
			xgpu_render_target_find(data + xgpu_texture_level_offset(description, level));

		if (!target || target->width != width || target->height != height ||
			target->gl_width != width || target->gl_height != height)
			break;
		targets[level] = target;
		rendered_levels++;
	}
	changed = rendered_levels != composite->rendered_levels;
	for (level = 0; level < rendered_levels && !changed; level++)
	{
		changed = targets[level]->texture != composite->level_sources[level] ||
			targets[level]->written != composite->level_written[level];
	}
	if (!changed)
		return composite->texture;
	composite->rendered_levels = rendered_levels;
	for (level = 0; level < rendered_levels; level++)
	{
		struct xgpu_render_target *target = targets[level];
		GLsizei width = (GLsizei)target->width, height = (GLsizei)target->height;

		composite->level_sources[level] = target->texture;
		composite->level_written[level] = target->written;
		render_target_resolve(target);
#ifdef HALO_ANDROID
		if (!xgpu_capabilities.copy_image)
		{
			copy_level_by_blit(target->texture, composite->texture, (GLint)level, width, height);
		}
		else
#endif
		glCopyImageSubData(target->texture, GL_TEXTURE_2D, 0, 0, 0, 0,
			composite->texture, GL_TEXTURE_2D, (GLint)level, 0, 0, 0, width, height, 1);
	}
	glBindTexture(GL_TEXTURE_2D, composite->texture);
	/* levels the game did not render come from the ones it did */
	if (rendered_levels < description->levels)
	{
		glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, rendered_levels ? (GLint)rendered_levels - 1 : 0);
		glGenerateMipmap(GL_TEXTURE_2D);
		glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_BASE_LEVEL, 0);
	}
	xgpu_gl_state_invalidate();
	return composite->texture;
}

static void bind_textures(struct nv2a_pixel_shader_key *key, float texture_scale[4][4])
{
	/* Bind only after resolving every stage, since texture uploads can
	overwrite the active unit's binding. */
	GLenum gl_targets[D3DTSS_MAXSTAGES];
	GLuint gl_textures[D3DTSS_MAXSTAGES];
	int stage;

	for (stage = 0; stage < D3DTSS_MAXSTAGES; stage++)
	{
		D3DBaseTexture *texture = device.textures[stage];
		unsigned long mode = stage_texture_mode(stage);

		texture_scale[stage][0] = texture_scale[stage][1] = 1.0f;
		texture_scale[stage][2] = texture_scale[stage][3] = 1.0f;
		if (!texture || !texture->Data || mode == 0 || mode == 0x04 || mode == 0x05 || mode == 0x11)
		{
			gl_targets[stage] = GL_TEXTURE_2D;
			gl_textures[stage] = 0;
			key->sampler_type[stage] = mode == 0x11 ? _xgpu_sampler_2d : _xgpu_sampler_none;
			continue;
		}
		{
			struct xgpu_render_target *target = xgpu_render_target_find(texture->Data);
			struct xgpu_texture_description description;
			GLenum gl_target;
			GLuint gl_texture;

			if (target)
			{
				/* (multisampled: its pixels drawn since, resolved) */
				render_target_resolve(target);
				xgpu_texture_describe(texture->Format, texture->Size, &description);
				gl_texture = target->texture;
				gl_target = GL_TEXTURE_2D;
				if (description.linear)
				{
					texture_scale[stage][0] = 1.0f / (float)target->width;
					texture_scale[stage][1] = 1.0f / (float)target->height;
				}
				if (!description.linear && !description.cube_map && description.levels > 1 &&
					target->width == description.width && target->height == description.height)
					gl_texture = mip_composite_get(&description, texture->Data);
				else
					description.levels = 1;
			}
			else
			{
				const D3DCOLOR *palette = device.palettes[stage] && device.palettes[stage]->Data ?
					(const D3DCOLOR *)PLATFORM_PHYSICAL_TO_VIRTUAL(device.palettes[stage]->Data) : NULL;

				gl_texture = xgpu_texture_get((const DWORD *)texture, palette, &gl_target, &description);
				if (description.linear)
				{
					texture_scale[stage][0] = 1.0f / (float)description.width;
					texture_scale[stage][1] = 1.0f / (float)description.height;
				}
			}
			gl_targets[stage] = gl_target;
			gl_textures[stage] = gl_texture;
			configure_sampler(stage, description.levels > 1, description.hires);
			if (stage == 0)
			{
				key->coverage_alpha = description.hires_coverage != FALSE;
				key->point_threshold = description.hires_point_threshold != FALSE;
			}
			key->sampler_type[stage] = gl_target == GL_TEXTURE_CUBE_MAP ? _xgpu_sampler_cube :
				gl_target == GL_TEXTURE_3D ? _xgpu_sampler_3d : _xgpu_sampler_2d;
		}
	}
#ifdef HALO_ANDROID
	for (stage = 0; stage < D3DTSS_MAXSTAGES; stage++)
		state_texture(stage, gl_targets[stage], gl_textures[stage]);
#else
	{
		/* the units whose texture changes, bound in one call (GL 4.4's
		multi-bind) rather than selecting and binding each unit; binding no
		texture unbinds all of the unit's targets */
		int first = -1, last = -1;

		for (stage = 0; stage < D3DTSS_MAXSTAGES; stage++)
		{
			if (gl_state.textures[stage][texture_slot(gl_targets[stage])] != gl_textures[stage])
			{
				if (first < 0)
					first = stage;
				last = stage;
			}
		}
		if (first >= 0)
		{
			glBindTextures((GLuint)first, (GLsizei)(last - first + 1), &gl_textures[first]);
			for (stage = first; stage <= last; stage++)
			{
				if (gl_textures[stage])
					gl_state.textures[stage][texture_slot(gl_targets[stage])] = gl_textures[stage];
				else
					memset(gl_state.textures[stage], 0, sizeof(gl_state.textures[stage]));
			}
		}
	}
#endif
}

static GLenum stencil_operation(DWORD operation)
{
	/* Xbox stencil operations are the GL enumerants, plus 0 for ZERO */
	return operation ? (GLenum)operation : GL_ZERO;
}

/* ---------- the Bevy bridge's overlay */

/* With game.bevy_bridge_overlay on, a Bevy renderer draws the opaque world
and this draws the rest over it (port/linux/game/bevy_bridge.c): the opaque
world only into the depth buffer (render.c brackets it with
halo_screen_overlay_world), everything after it over a clear screen. The
back buffer's alpha becomes what covers the world: blends that replace what
is under them add their coverage, additive blends leave it, so the picture is
premultiplied. Present shares it. */

#ifndef HALO_ANDROID
#include "../game/bevy_bridge_protocol.h"
#include "../game/frame_parts.h"

unsigned char bevy_bridge_overlay_enabled(void);
unsigned char *bevy_bridge_overlay_begin(unsigned long width, unsigned long height);
void bevy_bridge_overlay_commit(void);
/* (protocol 56: the overlay's shared textures, bevy_bridge.h) */
void bevy_bridge_overlay_mark_shared(unsigned long serial, unsigned long slot);
unsigned char bevy_bridge_overlay_shared_set(unsigned long known, struct bevy_bridge_overlay_shared *set);
void bevy_bridge_overlay_shared_answer(unsigned long serial, unsigned char imported);
unsigned long bevy_bridge_overlay_shared_held(void);
/* (the overlay shared with nothing drawn into it this frame: no pixels) */
void bevy_bridge_overlay_mark_empty(void);
/* (the last committed overlay's pixels if drawn and of that size, else NULL) */
unsigned char const *bevy_bridge_overlay_last(unsigned long width, unsigned long height);
unsigned char bevy_bridge_overlay_viewer(unsigned long *looked, unsigned long *interval);
unsigned char bevy_bridge_frame_timing_hold(unsigned long *map_loads);
unsigned long bevy_bridge_frame_trace(unsigned long *tick, float *fraction);
/* source/game/game_time.c (for the frame timing line's tick) */
unsigned char game_time_initialized(void);
long game_time_get(void);
#else
/* (HALO_FRAME_PARTS_LOG: not on Android) */
void frame_parts_mark(int part);
void frame_parts_mark(int part) { (void)part; }
unsigned long long frame_parts_clock(void);
unsigned long long frame_parts_clock(void) { return 0; }
void frame_parts_section(char const *name, unsigned long long started);
void frame_parts_section(char const *name, unsigned long long started) { (void)name; (void)started; }
#endif

/* -1 until first asked */
static int overlay_mode = -1;
/* drawing the opaque world: depth only */
static BOOL overlay_world;
/* drawing the first-person weapon, whose transparent parts (the rifle's
ammo counter) it draws with it: those still go to the overlay */
static BOOL overlay_first_person;
/* whether anything has drawn colour into the overlay since it was last
shared (with the renderer drawing all of it, most frames nothing is: then
it is shared empty, without reading it back) */
static BOOL overlay_drawn;
/* the draw being prepared writes nothing into the overlay
(apply_raster_state, draw_skipped) */
static BOOL overlay_noop;

/* HALO_BEVY_DRAW_LOG: the GL draws a frame, those left out as writing
nothing, the frame's GPU time, and how the overlays went (through a shared
texture, and of those drawn into it in place, the frames that carried the
picture before into it; as pixels, and of those for want of a free shared
texture), once every DRAW_LOG_FRAMES frames */
#define DRAW_LOG_FRAMES 300
#define DRAW_LOG_QUERIES 4
static int draw_log_on = -1;
static struct
{
	unsigned long draws, skipped, frames, timed;
	double gpu_ms;
	unsigned long overlay_slot, overlay_pixels, overlay_no_slot;
	unsigned long overlay_in_place, overlay_carried;
#ifndef HALO_ANDROID
	/* GL_TIME_ELAPSED queries, a frame each, read once they say they are
	available */
	GLuint queries[DRAW_LOG_QUERIES];
	BOOL pending[DRAW_LOG_QUERIES];
	unsigned long next;
	BOOL active;
#endif
} draw_log;

static BOOL overlay_enabled(void)
{
#ifndef HALO_ANDROID
	if (overlay_mode < 0)
		overlay_mode = bevy_bridge_overlay_enabled() ? 1 : 0;
	return overlay_mode > 0;
#else
	return FALSE;
#endif
}

/* drawing (or clearing) the overlay: the back buffer, with the mode on */
static BOOL overlay_target(void)
{
	return overlay_enabled() && device.render_target && device.render_target->Data == device.back_buffer.Data;
}

/* The blends that multiply what is under them (decals darkening, or at twice
brightening, the world) have nothing under them in the overlay, which starts
clear: the renderer draws all of those itself, its decals and transparent
surfaces (protocol 44 dropped the multiply picture the game once shared), so
any that would reach the overlay are left out. */

/* whether this draw's blend multiplies what is under it (the world's
picture), drawing over the overlay */
static BOOL overlay_multiply_draw(void)
{
	DWORD *rs = D3D__RenderState;
	GLenum source = (GLenum)rs[D3DRS_SRCBLEND];
	GLenum destination = (GLenum)rs[D3DRS_DESTBLEND];

	if (!overlay_target() || overlay_world || !rs[D3DRS_ALPHABLENDENABLE] ||
		blend_equation(rs[D3DRS_BLENDOP]) != GL_FUNC_ADD)
	{
		return FALSE;
	}
	return (source == GL_DST_COLOR && destination == GL_ZERO) ||
		(source == GL_ZERO && destination == GL_SRC_COLOR) ||
		(source == GL_DST_COLOR && destination == GL_SRC_COLOR);
}

/* render.c: around the opaque world's passes */
void halo_screen_overlay_world(unsigned char world)
{
	/* (HALO_BEVY_OVERLAY_DEBUG_WORLD: the world drawn too, to compare) */
	static int debug_world = -1;

	if (debug_world < 0)
		debug_world = getenv("HALO_BEVY_OVERLAY_DEBUG_WORLD") != NULL;
	overlay_world = world && overlay_enabled() && !debug_world;
}

/* render_objects.c: around the first-person weapon */
void halo_screen_overlay_first_person(unsigned char first_person)
{
	overlay_first_person = first_person && overlay_enabled();
}

/* render.c: whether its passes that only finish the opaque world's picture
(the fog screen, anti-aliasing) are skipped */
unsigned char halo_screen_overlay(void)
{
	return overlay_enabled() ? 1 : 0;
}

/* render.c: whether the objects' shadows are drawn. With the overlay, their
maps (the shadow targets, which nothing else samples) feed only their
projection onto the world, inside the world's depth-only bracket, which
writes nothing there (depth equal, no depth write, the colour masked); the
lighting each object's shadow reads its cache for was refreshed by
render_objects in the same scene, so asking again changes nothing.
(HALO_BEVY_OVERLAY_SHADOWS=1: drawn all the same, as they are with
HALO_BEVY_OVERLAY_DEBUG_WORLD, which draws the world's colour) */
unsigned char halo_screen_overlay_shadows(void)
{
	static int drawn = -1;

	if (drawn < 0)
	{
		const char *value = getenv("HALO_BEVY_OVERLAY_SHADOWS");

		drawn = (value && atoi(value) != 0) || getenv("HALO_BEVY_OVERLAY_DEBUG_WORLD") != NULL;
	}
	return !overlay_enabled() || drawn ? 1 : 0;
}

/* each draw entry point's last word before its glDraw*: with the overlay, a
draw onto it that writes no colour, depth or stencil, and that no visibility
test counts (a query or, on Android, the shaders' atomic counter), changes
nothing and is left out (HALO_BEVY_OVERLAY_NOOP_DRAWS=1: drawn all the
same); the state work before it is done either way, so the state caches
stay as they were */
static BOOL draw_skipped(void)
{
	static int noop_draws = -1;

	if (noop_draws < 0)
	{
		const char *value = getenv("HALO_BEVY_OVERLAY_NOOP_DRAWS");

		noop_draws = !(value && atoi(value) != 0);
	}
	if (overlay_noop && noop_draws && !device.visibility_test_active)
	{
		draw_log.skipped++;
		return TRUE;
	}
	draw_log.draws++;
	return FALSE;
}

static GLenum blend_equation(DWORD operation)
{
	switch (operation)
	{
	case D3DBLENDOP_SUBTRACT: return GL_FUNC_SUBTRACT;
	case D3DBLENDOP_REVSUBTRACT:
	case D3DBLENDOP_REVSUBTRACTSIGNED: return GL_FUNC_REVERSE_SUBTRACT;
	case D3DBLENDOP_MIN: return GL_MIN;
	case D3DBLENDOP_MAX: return GL_MAX;
	default: return GL_FUNC_ADD;
	}
}

static void apply_raster_state(BOOL has_depth)
{
	DWORD *rs = D3D__RenderState;
	DWORD write = rs[D3DRS_COLORWRITEENABLE];
	GLint viewport[4];
	GLint scissor[4];
	float depth_range[2];
	unsigned char color_mask;
	BOOL depth_test = has_depth && rs[D3DRS_ZENABLE];
	BOOL overlay;

	viewport[0] = target_pixel((float)device.viewport.X, 0);
	viewport[1] = target_pixel((float)device.viewport.Y, 1);
	viewport[2] = target_pixel((float)(device.viewport.X + device.viewport.Width), 0) - viewport[0];
	viewport[3] = target_pixel((float)(device.viewport.Y + device.viewport.Height), 1) - viewport[1];
	if (memcmp(gl_state.viewport, viewport, sizeof(viewport)))
	{
		memcpy(gl_state.viewport, viewport, sizeof(viewport));
		glViewport(viewport[0], viewport[1], viewport[2], viewport[3]);
	}
	/* the game never issues a scissor rectangle, and the NV2A scissor register
	defaults to the viewport, so fragment clipping follows the viewport: this is
	what keeps a split-screen window's geometry from bleeding across the divider */
	/* (glScissor takes the corner and the size, as glViewport does) */
	memcpy(scissor, viewport, sizeof(scissor));
	if (memcmp(gl_state.scissor, scissor, sizeof(scissor)))
	{
		memcpy(gl_state.scissor, scissor, sizeof(scissor));
		glScissor(scissor[0], scissor[1], scissor[2], scissor[3]);
	}
	state_enable(&gl_state.scissor_test, GL_SCISSOR_TEST, scissor[2] > 0 && scissor[3] > 0);
	depth_range[0] = device.viewport.MinZ;
	depth_range[1] = device.viewport.MaxZ;
	if (memcmp(gl_state.depth_range, depth_range, sizeof(depth_range)))
	{
		memcpy(gl_state.depth_range, depth_range, sizeof(depth_range));
		glDepthRange(depth_range[0], depth_range[1]);
	}

	state_enable(&gl_state.depth_test, GL_DEPTH_TEST, depth_test);
	if (depth_test)
	{
		GLenum function = rs[D3DRS_ZFUNC] ? (GLenum)rs[D3DRS_ZFUNC] : GL_NEVER;

		if (gl_state.depth_function != function)
		{
			gl_state.depth_function = function;
			glDepthFunc(function);
		}
	}
	{
		unsigned char mask = depth_test && rs[D3DRS_ZWRITEENABLE] ? 1 : 0;

		if (gl_state.depth_mask != mask)
		{
			gl_state.depth_mask = mask;
			glDepthMask(mask ? GL_TRUE : GL_FALSE);
		}
	}

	state_enable(&gl_state.stencil_test, GL_STENCIL_TEST, has_depth && rs[D3DRS_STENCILENABLE]);
	if (has_depth && rs[D3DRS_STENCILENABLE])
	{
		GLenum function = rs[D3DRS_STENCILFUNC] ? (GLenum)rs[D3DRS_STENCILFUNC] : GL_NEVER;
		GLenum operations[3];

		if (gl_state.stencil_function != function || gl_state.stencil_reference != (GLint)rs[D3DRS_STENCILREF] ||
			gl_state.stencil_value_mask != rs[D3DRS_STENCILMASK])
		{
			gl_state.stencil_function = function;
			gl_state.stencil_reference = (GLint)rs[D3DRS_STENCILREF];
			gl_state.stencil_value_mask = rs[D3DRS_STENCILMASK];
			glStencilFunc(function, (GLint)rs[D3DRS_STENCILREF], rs[D3DRS_STENCILMASK]);
		}
		operations[0] = stencil_operation(rs[D3DRS_STENCILFAIL]);
		operations[1] = stencil_operation(rs[D3DRS_STENCILZFAIL]);
		operations[2] = stencil_operation(rs[D3DRS_STENCILPASS]);
		if (memcmp(gl_state.stencil_operations, operations, sizeof(operations)))
		{
			memcpy(gl_state.stencil_operations, operations, sizeof(operations));
			glStencilOp(operations[0], operations[1], operations[2]);
		}
		if (gl_state.stencil_write_mask != rs[D3DRS_STENCILWRITEMASK])
		{
			gl_state.stencil_write_mask = rs[D3DRS_STENCILWRITEMASK];
			glStencilMask(rs[D3DRS_STENCILWRITEMASK]);
		}
	}

	overlay = overlay_target();
	if (overlay)
	{
		/* the world: depth only; after it, every colour write also writes
		coverage, and alpha-only passes (which build masks over the world's
		picture) are left out */
		BOOL world = overlay_world && !(overlay_first_person && rs[D3DRS_ALPHABLENDENABLE]);

		if (world || !(write & (D3DCOLORWRITEENABLE_RED | D3DCOLORWRITEENABLE_GREEN | D3DCOLORWRITEENABLE_BLUE)) ||
			overlay_multiply_draw())
		{
			write = 0;
		}
		else
		{
			write |= D3DCOLORWRITEENABLE_ALPHA;
			overlay_drawn = TRUE;
		}
	}
	state_enable(&gl_state.blend, GL_BLEND, rs[D3DRS_ALPHABLENDENABLE] != 0);
	if (rs[D3DRS_ALPHABLENDENABLE] && overlay)
	{
		GLenum equation = blend_equation(rs[D3DRS_BLENDOP]);
		GLenum source = (GLenum)rs[D3DRS_SRCBLEND];
		GLenum destination = (GLenum)rs[D3DRS_DESTBLEND];
		/* (coverage: kept, for blends that add to or multiply what is under
		them) */
		GLenum alpha_source = GL_ZERO, alpha_destination = GL_ONE;
		float blend_color[4];

		if (equation == GL_FUNC_ADD && (destination == GL_ONE_MINUS_SRC_ALPHA ||
			(destination == GL_ZERO && source != GL_ZERO && source != GL_DST_COLOR)))
		{
			alpha_source = GL_ONE;
			alpha_destination = destination;
		}
		glBlendFuncSeparate(source, destination, alpha_source, alpha_destination);
		glBlendEquationSeparate(equation, GL_FUNC_ADD);
		/* (set again when the overlay is not drawn) */
		gl_state.blend_source = gl_state.blend_destination = gl_state.blend_equation = (GLenum)~0U;
		color_to_vec4(rs[D3DRS_BLENDCOLOR], blend_color);
		if (memcmp(gl_state.blend_color, blend_color, sizeof(blend_color)))
		{
			memcpy(gl_state.blend_color, blend_color, sizeof(blend_color));
			glBlendColor(blend_color[0], blend_color[1], blend_color[2], blend_color[3]);
		}
	}
	else if (rs[D3DRS_ALPHABLENDENABLE])
	{
		GLenum equation = blend_equation(rs[D3DRS_BLENDOP]);
		float blend_color[4];

		if (gl_state.blend_source != (GLenum)rs[D3DRS_SRCBLEND] ||
			gl_state.blend_destination != (GLenum)rs[D3DRS_DESTBLEND])
		{
			gl_state.blend_source = (GLenum)rs[D3DRS_SRCBLEND];
			gl_state.blend_destination = (GLenum)rs[D3DRS_DESTBLEND];
			glBlendFunc(gl_state.blend_source, gl_state.blend_destination);
		}
		if (gl_state.blend_equation != equation)
		{
			gl_state.blend_equation = equation;
			glBlendEquation(equation);
		}
		color_to_vec4(rs[D3DRS_BLENDCOLOR], blend_color);
		if (memcmp(gl_state.blend_color, blend_color, sizeof(blend_color)))
		{
			memcpy(gl_state.blend_color, blend_color, sizeof(blend_color));
			glBlendColor(blend_color[0], blend_color[1], blend_color[2], blend_color[3]);
		}
	}
	color_mask = (unsigned char)(((write & D3DCOLORWRITEENABLE_RED) ? 1 : 0) | ((write & D3DCOLORWRITEENABLE_GREEN) ? 2 : 0) |
		((write & D3DCOLORWRITEENABLE_BLUE) ? 4 : 0) | ((write & D3DCOLORWRITEENABLE_ALPHA) ? 8 : 0));
	if (gl_state.color_mask != color_mask)
	{
		gl_state.color_mask = color_mask;
		glColorMask((color_mask & 1) != 0, (color_mask & 2) != 0, (color_mask & 4) != 0, (color_mask & 8) != 0);
	}
	/* into the overlay, nothing written: no colour, no depth (its test off
	or its writes), no stencil (its test off, a write mask of 0, or all
	three operations keeping), for draw_skipped */
	overlay_noop = overlay && !write && !gl_state.depth_mask &&
		!(gl_state.stencil_test && gl_state.stencil_write_mask &&
			(gl_state.stencil_operations[0] != GL_KEEP || gl_state.stencil_operations[1] != GL_KEEP ||
			gl_state.stencil_operations[2] != GL_KEEP));

	/* the cull mode names the winding to discard; FRONTFACE names the
	front winding */
	state_enable(&gl_state.cull_face, GL_CULL_FACE, rs[D3DRS_CULLMODE] != D3DCULL_NONE);
	if (rs[D3DRS_CULLMODE] != D3DCULL_NONE)
	{
#ifdef HALO_ANDROID
		/* the vertex shader flips y in clip space, which (unlike desktop
		GL's upper-left clip origin) also flips the winding */
		GLenum front_face = rs[D3DRS_FRONTFACE] == D3DFRONT_CCW ? GL_CW : GL_CCW;
#else
		GLenum front_face = rs[D3DRS_FRONTFACE] == D3DFRONT_CCW ? GL_CCW : GL_CW;
#endif
		GLenum cull_mode = rs[D3DRS_CULLMODE] == rs[D3DRS_FRONTFACE] ? GL_FRONT : GL_BACK;

		if (gl_state.front_face != front_face)
		{
			gl_state.front_face = front_face;
			glFrontFace(front_face);
		}
		if (gl_state.cull_mode != cull_mode)
		{
			gl_state.cull_mode = cull_mode;
			glCullFace(cull_mode);
		}
	}
#ifndef HALO_ANDROID
	/* ES draws filled polygons only (wireframe is a debug mode) */
	{
		GLenum polygon_mode = rs[D3DRS_FILLMODE] == D3DFILL_WIREFRAME ? GL_LINE :
			rs[D3DRS_FILLMODE] == D3DFILL_POINT ? GL_POINT : GL_FILL;

		if (gl_state.polygon_mode != polygon_mode)
		{
			gl_state.polygon_mode = polygon_mode;
			glPolygonMode(GL_FRONT_AND_BACK, polygon_mode);
		}
	}
#endif

	/* D3DRS_ZBIAS is expressed in these states (D3DDevice_SetRenderState_ZBias) */
	state_enable(&gl_state.offset_fill, GL_POLYGON_OFFSET_FILL, rs[D3DRS_SOLIDOFFSETENABLE] != 0);
#ifndef HALO_ANDROID
	state_enable(&gl_state.offset_line, GL_POLYGON_OFFSET_LINE, rs[D3DRS_SOLIDOFFSETENABLE] != 0);
#endif
	if (rs[D3DRS_SOLIDOFFSETENABLE])
	{
		float offset[2];

		offset[0] = dword_to_float(rs[D3DRS_POLYGONOFFSETZSLOPESCALE]);
		offset[1] = dword_to_float(rs[D3DRS_POLYGONOFFSETZOFFSET]);
		if (memcmp(gl_state.polygon_offset, offset, sizeof(offset)))
		{
			memcpy(gl_state.polygon_offset, offset, sizeof(offset));
			glPolygonOffset(offset[0], offset[1]);
		}
	}
}

#ifdef HALO_ANDROID
/* ES has no debug callback in 3.0; debug.gl_debug polls glGetError around
each draw instead, reporting each distinct error a few times */
static void gl_check_errors(const char *where)
{
	static int enabled = -1;
	static unsigned long reports;
	GLenum error;

	if (enabled < 0)
		enabled = config_boolean("debug.gl_debug");
	if (!enabled)
		return;
	while ((error = glGetError()) != GL_NO_ERROR)
	{
		if (reports++ < 200)
			platform_log("GL error %04x at %s (frame %lu)", (unsigned)error, where, device.frame);
	}
}
#else
#define gl_check_errors(where) ((void)0)
#endif

/* the uniforms of the latest draws, converted from these inputs; the serial
counts the conversions */
#define DRAW_UNIFORM_INPUT_COUNT (4 + 4 + 16 + 1 + 16 + 2 + 4 + 1 + 1 + 7 * D3DTSS_MAXSTAGES)

static DWORD draw_uniform_inputs[DRAW_UNIFORM_INPUT_COUNT];
static struct draw_uniforms draw_uniforms;
static unsigned long draw_uniforms_serial;

/* sets a program's uniform unless it already holds value */
static void uniform_vec4(GLint location, float *shadow, const float *value, int count)
{
	if (location < 0 || !memcmp(shadow, value, (size_t)count * 4 * sizeof(float)))
		return;
	memcpy(shadow, value, (size_t)count * 4 * sizeof(float));
	glUniform4fv(location, count, value);
}

static void uniform_float(GLint location, float *shadow, float value)
{
	if (location < 0 || !memcmp(shadow, &value, sizeof(value)))
		return;
	*shadow = value;
	glUniform1f(location, value);
}

/* Intel's graphics with Mesa's driver can hang the GPU in a long run of
draws with no pipeline flush between them, which the game's effects make
(hundreds of small draws in a row): the command streamer stops at a draw,
and the reset that follows takes the desktop's other programs with it.
Intel's workaround for a hang of this kind on their DG2 graphics
(Wa_16014538804) is a flush at least every 3 draws, which Mesa does not
apply to the others. A memory barrier is one (and only that: nothing
here writes images). */
static void draw_flush(void)
{
#ifndef HALO_ANDROID
	if (device.flush_every && ++device.flush_draws >= device.flush_every)
	{
		device.flush_draws = 0;
		glMemoryBarrier(GL_SHADER_IMAGE_ACCESS_BARRIER_BIT);
	}
#endif
}

/* display.per_pixel_lighting: the model lighting programs' draws are lit for
each pixel (nv2a_psh.c model_lighting), from shaders of their own; read
again when a setting changes */
static BOOL per_pixel_lighting(void)
{
	static unsigned long read_at = (unsigned long)-1;
	static BOOL enabled;

	if (read_at != config_changes())
	{
		read_at = config_changes();
		enabled = config_boolean("display.per_pixel_lighting") != 0;
	}
	return enabled;
}

/* the vertex constant register of each of the per-pixel lighting's
(XGPU_MODEL_LIGHT_COUNT) */
static unsigned long model_light_register(int light)
{
	return (unsigned long)(XGPU_VERTEX_CONSTANT_BIAS + (light ? -80 + light : -82));
}

static struct program_entry *prepare_draw(BOOL immediate)
{
	struct vertex_shader_object *program = current_program();
	struct nv2a_pixel_shader_key key;
	struct program_entry *entry;
	struct draw_uniforms uniforms;
	BOOL has_depth = FALSE;
	int stage;

	if (!device.gl_ready || !program || !device.vertex_shader || !program->instructions)
	{
		stats.skipped_no_program++;
		return NULL;
	}
	{
		const char *skip = debug_settings.skip_vertex_shaders;

		while (skip && *skip)
		{
			if ((unsigned long)atol(skip) == program->id)
				return NULL;
			skip = strchr(skip, ',');
			if (skip)
				skip++;
		}
	}
	memset(&key, 0, sizeof(key));
	memcpy(key.combiner_state, D3D__RenderState, sizeof(key.combiner_state));
	/* constants are uniforms, not part of the program */
	memset(&key.combiner_state[D3DRS_PSCONSTANT0_0], 0, 16 * sizeof(DWORD));
	key.combiner_state[D3DRS_PSFINALCOMBINERCONSTANT0] = 0;
	key.combiner_state[D3DRS_PSFINALCOMBINERCONSTANT1] = 0;
	key.texture_modes = D3D__RenderState[D3DRS_PSTEXTUREMODES];
	/* the textures before the targets: a render target the draw samples
	has its multisampled pixels resolved by a blit (render_target_resolve),
	which binds framebuffers of its own, and the back buffer can be both
	sampled and drawn into */
	bind_textures(&key, uniforms.texture_scale);
	if (!bind_targets(&has_depth))
	{
		stats.skipped_no_target++;
		return NULL;
	}
	apply_raster_state(has_depth);
	for (stage = 0; stage < D3DTSS_MAXSTAGES; stage++)
	{
		key.alpha_kill[stage] = D3D__TextureState[stage][D3DTSS_ALPHAKILL] == D3DTALPHAKILL_ENABLE;
		key.color_sign[stage] = (unsigned char)((D3D__TextureState[stage][D3DTSS_COLORSIGN] >> 28) & 0xf);
	}
	/* (only with the meter's blend: hud_hires.h, nv2a_pixel_shader_key) */
	key.coverage_alpha = key.coverage_alpha && D3D__RenderState[D3DRS_ALPHABLENDENABLE] &&
		D3D__RenderState[D3DRS_SRCBLEND] == D3DBLEND_CONSTANTCOLOR &&
		D3D__RenderState[D3DRS_DESTBLEND] == D3DBLEND_SRCALPHA;
	key.point_threshold = key.point_threshold && key.coverage_alpha;
	key.alpha_test_function = D3D__RenderState[D3DRS_ALPHATESTENABLE] ? D3D__RenderState[D3DRS_ALPHAFUNC] : 0;
#ifndef HALO_ANDROID
	/* (gl_SampleMask: ES has it only from 3.2) */
	if (target_samples > 1 && key.alpha_test_function && !D3D__RenderState[D3DRS_ALPHABLENDENABLE])
		key.alpha_test_samples = (unsigned char)target_samples;
#endif
	key.fog_enable = D3D__RenderState[D3DRS_FOGENABLE] != 0;
	key.fog_table_mode = (unsigned char)D3D__RenderState[D3DRS_FOGTABLEMODE];
#ifdef HALO_ANDROID
	key.count_samples = device.visibility_test_active && xgpu_capabilities.atomic_counters;
#endif

	entry = NULL;
	if (program->lighting.lights && !program->lighting_failed && per_pixel_lighting())
	{
		key.per_pixel_lighting = (unsigned char)program->lighting.lights;
		entry = program_get(vertex_shader_get(program, immediate, TRUE), fragment_shader_get(&key));
		if (!entry)
		{
			/* drawn as the vertex shader lights it instead (not at all,
			were it to fail too) */
			platform_log("GPU: vertex shader %lu cannot be lit for each pixel here (refer to the shader log above): "
				"lit for each vertex", program->id);
			program->lighting_failed = TRUE;
			key.per_pixel_lighting = 0;
		}
	}
	if (!entry)
		entry = program_get(vertex_shader_get(program, immediate, FALSE), fragment_shader_get(&key));
	if (!entry)
	{
		stats.skipped_link++;
		gl_check_errors("program");
		return NULL;
	}
	gl_check_errors("state");
	if (immediate)
		stats.immediate_draws++;
	else
		stats.draws++;
	draw_flush();
	state_program(entry->program);
#ifdef HALO_ANDROID
	if (key.count_samples)
		glBindBufferRange(GL_ATOMIC_COUNTER_BUFFER, 0, device.visibility_counters,
			(GLintptr)(device.counter_active * sizeof(GLuint)), sizeof(GLuint));
#endif

	if (entry->constants >= 0 && entry->constants_serial != constants_serial)
	{
		unsigned long first = entry->constant_count, last = 0, index;

		if (entry->constants_serial == constants_checkpoint_serial &&
			constants_checkpoint_last < entry->constant_count)
		{
			if (constants_checkpoint_first <= constants_checkpoint_last)
			{
				first = constants_checkpoint_first;
				last = constants_checkpoint_last;
			}
		}
		else if (constants_serial - entry->constants_serial <= XGPU_VERTEX_CONSTANT_COUNT)
		{
			unsigned long long serial;

			for (serial = entry->constants_serial + 1; serial <= constants_serial; serial++)
			{
				index = constant_log[serial % CONSTANT_LOG_SIZE];
				if (index >= entry->constant_count)
					continue;
				if (first > index)
					first = index;
				if (last < index)
					last = index;
			}
		}
		else
		{
			for (index = 0; index < entry->constant_count; index++)
			{
				if (constant_serials[index] > entry->constants_serial)
				{
					if (first > index)
						first = index;
					last = index;
				}
			}
		}
		if (first < entry->constant_count)
		{
			if (entry->constants_consecutive)
				glUniform4fv(entry->constants + (GLint)first, (GLsizei)(last - first + 1), device.constants[first]);
			else
				glUniform4fv(entry->constants, XGPU_VERTEX_CONSTANT_COUNT, &device.constants[0][0]);
		}
		entry->constants_serial = constants_serial;
		constants_checkpoint_serial = constants_serial;
		constants_checkpoint_first = XGPU_VERTEX_CONSTANT_COUNT;
		constants_checkpoint_last = 0;
	}
	/* the lights of a draw lit for each pixel, from the same registers, when
	any of them changed since the program last had them */
	if (entry->model_lights >= 0 && entry->model_lights_serial != constants_serial)
	{
		int light;

		for (light = 0; light < XGPU_MODEL_LIGHT_COUNT; light++)
		{
			if (constant_serials[model_light_register(light)] > entry->model_lights_serial)
				break;
		}
		if (light < XGPU_MODEL_LIGHT_COUNT)
		{
			float lights[XGPU_MODEL_LIGHT_COUNT][4];

			for (light = 0; light < XGPU_MODEL_LIGHT_COUNT; light++)
				memcpy(lights[light], device.constants[model_light_register(light)], sizeof(lights[0]));
			glUniform4fv(entry->model_lights, XGPU_MODEL_LIGHT_COUNT, lights[0]);
		}
		entry->model_lights_serial = constants_serial;
	}

	/* the state the other uniforms come from: most draws share it with the
	draw before them, and so share its uniforms */
	{
		DWORD inputs[DRAW_UNIFORM_INPUT_COUNT];
		unsigned long count = 0;

		memcpy(&inputs[count], device.viewport_scale, sizeof(device.viewport_scale));
		count += 4;
		memcpy(&inputs[count], device.viewport_offset, sizeof(device.viewport_offset));
		count += 4;
		memcpy(&inputs[count], uniforms.texture_scale, sizeof(uniforms.texture_scale));
		count += 16;
		inputs[count++] = D3D__RenderState[D3DRS_POINTSIZE];
		for (stage = 0; stage < 8; stage++)
		{
			inputs[count++] = D3D__RenderState[D3DRS_PSCONSTANT0_0 + stage];
			inputs[count++] = D3D__RenderState[D3DRS_PSCONSTANT1_0 + stage];
		}
		inputs[count++] = D3D__RenderState[D3DRS_PSFINALCOMBINERCONSTANT0];
		inputs[count++] = D3D__RenderState[D3DRS_PSFINALCOMBINERCONSTANT1];
		inputs[count++] = D3D__RenderState[D3DRS_FOGCOLOR];
		inputs[count++] = D3D__RenderState[D3DRS_FOGSTART];
		inputs[count++] = D3D__RenderState[D3DRS_FOGEND];
		inputs[count++] = D3D__RenderState[D3DRS_FOGDENSITY];
		inputs[count++] = D3D__RenderState[D3DRS_ALPHAREF];
		inputs[count++] = (DWORD)UI_OFFSET;
		for (stage = 0; stage < D3DTSS_MAXSTAGES; stage++)
		{
			DWORD *state = D3D__TextureState[stage];

			inputs[count++] = state[D3DTSS_BUMPENVMAT00];
			inputs[count++] = state[D3DTSS_BUMPENVMAT01];
			inputs[count++] = state[D3DTSS_BUMPENVMAT10];
			inputs[count++] = state[D3DTSS_BUMPENVMAT11];
			inputs[count++] = state[D3DTSS_BUMPENVLSCALE];
			inputs[count++] = state[D3DTSS_BUMPENVLOFFSET];
			inputs[count++] = state[D3DTSS_MIPMAPLODBIAS];
		}
		if (!draw_uniforms_serial || memcmp(inputs, draw_uniform_inputs, sizeof(inputs)))
		{
			struct draw_uniforms *converted = &draw_uniforms;

			memcpy(draw_uniform_inputs, inputs, sizeof(inputs));
			draw_uniforms_serial++;
			memcpy(converted->viewport_scale, device.viewport_scale, sizeof(converted->viewport_scale));
			memcpy(converted->viewport_offset, device.viewport_offset, sizeof(converted->viewport_offset));
			memcpy(converted->texture_scale, uniforms.texture_scale, sizeof(converted->texture_scale));
			converted->point_size = D3D__RenderState[D3DRS_POINTSIZE] ?
				dword_to_float(D3D__RenderState[D3DRS_POINTSIZE]) : 1.0f;
			for (stage = 0; stage < 8; stage++)
			{
				color_to_vec4(D3D__RenderState[D3DRS_PSCONSTANT0_0 + stage], converted->ps_c0[stage]);
				color_to_vec4(D3D__RenderState[D3DRS_PSCONSTANT1_0 + stage], converted->ps_c1[stage]);
			}
			color_to_vec4(D3D__RenderState[D3DRS_PSFINALCOMBINERCONSTANT0], converted->ps_final_c0);
			color_to_vec4(D3D__RenderState[D3DRS_PSFINALCOMBINERCONSTANT1], converted->ps_final_c1);
			color_to_vec4(D3D__RenderState[D3DRS_FOGCOLOR], converted->fog_color);
			converted->fog_parameters[0] = dword_to_float(D3D__RenderState[D3DRS_FOGSTART]);
			converted->fog_parameters[1] = dword_to_float(D3D__RenderState[D3DRS_FOGEND]);
			converted->fog_parameters[2] = dword_to_float(D3D__RenderState[D3DRS_FOGDENSITY]);
			converted->fog_parameters[3] = 0.0f;
			converted->alpha_reference = (float)(D3D__RenderState[D3DRS_ALPHAREF] & 0xff);
			for (stage = 0; stage < D3DTSS_MAXSTAGES; stage++)
			{
				DWORD *state = D3D__TextureState[stage];

				converted->bump_matrix[stage][0] = dword_to_float(state[D3DTSS_BUMPENVMAT00]);
				converted->bump_matrix[stage][1] = dword_to_float(state[D3DTSS_BUMPENVMAT01]);
				converted->bump_matrix[stage][2] = dword_to_float(state[D3DTSS_BUMPENVMAT10]);
				converted->bump_matrix[stage][3] = dword_to_float(state[D3DTSS_BUMPENVMAT11]);
				converted->bump_luminance[stage][0] = dword_to_float(state[D3DTSS_BUMPENVLSCALE]);
				converted->bump_luminance[stage][1] = dword_to_float(state[D3DTSS_BUMPENVLOFFSET]);
				converted->bump_luminance[stage][2] = converted->bump_luminance[stage][3] = 0.0f;
				converted->texture_lod_bias[stage] = dword_to_float(state[D3DTSS_MIPMAPLODBIAS]);
			}
			converted->screen_offset = (float)UI_OFFSET;
		}
	}
	/* and a program that has had them since needs none of them */
	if (entry->uniforms_serial == draw_uniforms_serial)
		return entry;
	entry->uniforms_serial = draw_uniforms_serial;
	uniform_vec4(entry->viewport_scale, entry->uniforms.viewport_scale, draw_uniforms.viewport_scale, 1);
	uniform_vec4(entry->viewport_offset, entry->uniforms.viewport_offset, draw_uniforms.viewport_offset, 1);
	uniform_float(entry->point_size, &entry->uniforms.point_size, draw_uniforms.point_size);
	uniform_vec4(entry->ps_c0, entry->uniforms.ps_c0[0], draw_uniforms.ps_c0[0], 8);
	uniform_vec4(entry->ps_c1, entry->uniforms.ps_c1[0], draw_uniforms.ps_c1[0], 8);
	uniform_vec4(entry->ps_final_c0, entry->uniforms.ps_final_c0, draw_uniforms.ps_final_c0, 1);
	uniform_vec4(entry->ps_final_c1, entry->uniforms.ps_final_c1, draw_uniforms.ps_final_c1, 1);
	uniform_vec4(entry->fog_color, entry->uniforms.fog_color, draw_uniforms.fog_color, 1);
	uniform_vec4(entry->fog_parameters, entry->uniforms.fog_parameters, draw_uniforms.fog_parameters, 1);
	uniform_float(entry->alpha_reference, &entry->uniforms.alpha_reference, draw_uniforms.alpha_reference);
	uniform_vec4(entry->bump_matrix, entry->uniforms.bump_matrix[0], draw_uniforms.bump_matrix[0], 4);
	uniform_vec4(entry->bump_luminance, entry->uniforms.bump_luminance[0], draw_uniforms.bump_luminance[0], 4);
	uniform_vec4(entry->texture_scale, entry->uniforms.texture_scale[0], draw_uniforms.texture_scale[0], 4);
	uniform_float(entry->screen_offset, &entry->uniforms.screen_offset, draw_uniforms.screen_offset);
	uniform_vec4(entry->texture_lod_bias, entry->uniforms.texture_lod_bias, draw_uniforms.texture_lod_bias, 1);
	return entry;
}

/* ---------- tracing (debug.gpu_trace_frame) */

static BOOL trace_frame(void)
{
	static long frame = -2;

	if (frame == -2)
		frame = config_integer("debug.gpu_trace_frame");
	return frame >= 0 && device.frame == (unsigned long)frame;
}

static void trace_draw(const char *kind, D3DPRIMITIVETYPE type, unsigned long count, const float *first_vertex)
{
	struct vertex_shader_object *program = current_program();
	DWORD *rs = D3D__RenderState;

	if (!trace_frame())
		return;
	platform_log("%s type %d count %lu vs %lu (decl %lu) vp %lu,%lu %lux%lu z%.2f-%.2f zen %lu zw %lu zf %lx blend %lu %lx/%lx cull %lx cw %08lx tm %05lx cc %lx fin %08lx/%08lx at %lu/%lx",
		kind, type, count, program ? program->id : 0, device.vertex_shader ? device.vertex_shader->id : 0,
		device.viewport.X, device.viewport.Y, device.viewport.Width, device.viewport.Height,
		device.viewport.MinZ, device.viewport.MaxZ, rs[D3DRS_ZENABLE], rs[D3DRS_ZWRITEENABLE], rs[D3DRS_ZFUNC],
		rs[D3DRS_ALPHABLENDENABLE], rs[D3DRS_SRCBLEND], rs[D3DRS_DESTBLEND], rs[D3DRS_CULLMODE],
		rs[D3DRS_COLORWRITEENABLE], rs[D3DRS_PSTEXTUREMODES], rs[D3DRS_PSCOMBINERCOUNT],
		rs[D3DRS_PSFINALCOMBINERINPUTSABCD], rs[D3DRS_PSFINALCOMBINERINPUTSEFG],
		rs[D3DRS_ALPHATESTENABLE], rs[D3DRS_ALPHAFUNC]);
	{
		int stage;

		for (stage = 0; stage < D3DTSS_MAXSTAGES; stage++)
		{
			D3DBaseTexture *texture = device.textures[stage];
			struct xgpu_texture_description description;

			if (!texture || !((D3D__RenderState[D3DRS_PSTEXTUREMODES] >> (5 * stage)) & 0x1f))
				continue;
			xgpu_texture_describe(texture->Format, texture->Size, &description);
			platform_log("    t%d: data %08lx format %08lx size %08lx -> fmt %02lx %lux%lux%lu levels %lu linear %d cube %d rt %d min %lu mip %lu bias %g maxmip %lu",
				stage, texture->Data, texture->Format, texture->Size, description.format, description.width,
				description.height, description.depth, description.levels, description.linear, description.cube_map,
				xgpu_render_target_find(texture->Data) != NULL, D3D__TextureState[stage][D3DTSS_MINFILTER],
				D3D__TextureState[stage][D3DTSS_MIPFILTER], dword_to_float(D3D__TextureState[stage][D3DTSS_MIPMAPLODBIAS]),
				D3D__TextureState[stage][D3DTSS_MAXMIPLEVEL]);
		}
	}
	platform_log("    offset enable %lu slope %g offset %g zbias %ld stencil %lu func %lx ref %lx mask %lx write %lx ops %lx/%lx/%lx",
		rs[D3DRS_SOLIDOFFSETENABLE], dword_to_float(rs[D3DRS_POLYGONOFFSETZSLOPESCALE]),
		dword_to_float(rs[D3DRS_POLYGONOFFSETZOFFSET]), (long)rs[D3DRS_ZBIAS], rs[D3DRS_STENCILENABLE],
		rs[D3DRS_STENCILFUNC], rs[D3DRS_STENCILREF], rs[D3DRS_STENCILMASK], rs[D3DRS_STENCILWRITEMASK],
		rs[D3DRS_STENCILFAIL], rs[D3DRS_STENCILZFAIL], rs[D3DRS_STENCILPASS]);
	if (config_boolean("debug.gpu_trace_constants"))
	{
		int constant;

		for (constant = 0; constant < XGPU_VERTEX_CONSTANT_COUNT; constant++)
		{
			const float *value = device.constants[constant];

			if (value[0] || value[1] || value[2] || value[3])
				platform_log("    c[%d] = %g %g %g %g", constant, value[0], value[1], value[2], value[3]);
		}
	}
	if (device.vertex_shader)
	{
		unsigned long index;

		for (index = 0; index < device.vertex_shader->element_count; index++)
		{
			const struct vertex_element *element = &device.vertex_shader->elements[index];

			platform_log("    decl v%lu: stream %lu offset %lu type %02lx", (unsigned long)element->reg,
				(unsigned long)element->stream, (unsigned long)element->offset, (unsigned long)element->type);
		}
		for (index = 0; index < XGPU_VERTEX_ATTRIBUTE_COUNT; index++)
		{
			const float *value = device.attributes[index];

			if (value[0] || value[1] || value[2] || value[3] != 1.0f)
				platform_log("    current v%lu = %g %g %g %g", index, value[0], value[1], value[2], value[3]);
		}
	}
	if (first_vertex)
	{
		int reg;

		for (reg = 0; reg < XGPU_VERTEX_ATTRIBUTE_COUNT; reg++)
		{
			const float *v = first_vertex + reg * 4;

			if (v[0] || v[1] || v[2] || v[3] != 1.0f)
				platform_log("    v%d = %g %g %g %g", reg, v[0], v[1], v[2], v[3]);
		}
	}
}


/* Mesa's GL thread queues a glBufferSubData of up to 8 KB; a larger one
first waits for everything queued before it to have run. The same bytes in
pieces are queued (all but the largest, as a map loads, which would be
thousands; Android's GL has no such thread). */
#define BUFFER_UPLOAD_PIECE 4096
#define BUFFER_UPLOAD_PIECES_MAXIMUM 16

static void buffer_upload(GLenum target, unsigned long offset, unsigned long size, const void *data)
{
#ifndef HALO_ANDROID
	if (size <= BUFFER_UPLOAD_PIECE * BUFFER_UPLOAD_PIECES_MAXIMUM)
	{
		const unsigned char *bytes = data;

		while (size)
		{
			unsigned long piece = size < BUFFER_UPLOAD_PIECE ? size : BUFFER_UPLOAD_PIECE;

			glBufferSubData(target, (GLintptr)offset, (GLsizeiptr)piece, bytes);
			offset += piece;
			bytes += piece;
			size -= piece;
		}
		return;
	}
#endif
	glBufferSubData(target, (GLintptr)offset, (GLsizeiptr)size, data);
}

/* ---------- the contiguous window in GL buffers

Vertex and index buffers live in the Xbox's contiguous memory, where most
never change once loaded. The mirror keeps a copy of that memory in GL
buffers (one per segment, created when first needed) and uploads a page
only when it is first drawn from or after the game has written it: pages
are write-protected once uploaded, as cached textures are (memory_watch.c).
Pages the game rewrites frame after frame (dynamic vertices) would fault on
every write; after a few such rewrites a page counts as volatile for a
while, and draws that use it stream their data as before. */

#define MIRROR_SEGMENT_SIZE 0x400000UL
#define MIRROR_SEGMENT_COUNT (PLATFORM_CONTIGUOUS_SIZE / MIRROR_SEGMENT_SIZE)
#define MIRROR_PAGE_SIZE 0x1000UL
#define MIRROR_PAGE_COUNT (PLATFORM_CONTIGUOUS_SIZE / MIRROR_PAGE_SIZE)
/* rewrites no more than this many frames apart ... */
#define MIRROR_REWRITE_FRAMES 2
/* ... this many times in a row make a page volatile ... */
#define MIRROR_VOLATILE_REWRITES 4
/* ... for this many frames */
#define MIRROR_VOLATILE_FRAMES 600

enum
{
	_mirror_page_absent,
	_mirror_page_present,
	_mirror_page_volatile
};

static struct
{
	GLuint buffers[MIRROR_SEGMENT_COUNT];
	unsigned char state[MIRROR_PAGE_COUNT];
	unsigned char rewrites[MIRROR_PAGE_COUNT];
	/* the page's memory_watch generation when it was uploaded */
	unsigned long generation[MIRROR_PAGE_COUNT];
	unsigned long rewritten_frame[MIRROR_PAGE_COUNT];
#ifdef HALO_ANDROID
	/* device.frame at the segment's latest glBufferSubData */
	unsigned long subdata_frame[MIRROR_SEGMENT_COUNT];
#endif
} mirror;

/* uploads the pages of [first, last) that are absent or stale; FALSE if one
of them turns out to be volatile */
static BOOL mirror_refresh(unsigned long first, unsigned long last)
{
	unsigned long page, run;
	BOOL volatile_page = FALSE;
	unsigned char stale[256];
	unsigned long count = last - first;

	if (count > sizeof(stale))
	{
		/* a range this long is refreshed in pieces */
		for (page = first; page < last; page += sizeof(stale))
		{
			if (!mirror_refresh(page, page + sizeof(stale) < last ? page + sizeof(stale) : last))
				return FALSE;
		}
		return TRUE;
	}
	for (page = first; page < last; page++)
	{
		BOOL written = mirror.state[page] == _mirror_page_present &&
			memory_watch_generation(PLATFORM_CONTIGUOUS_BASE + page * MIRROR_PAGE_SIZE, MIRROR_PAGE_SIZE) >
			mirror.generation[page];

		stale[page - first] = mirror.state[page] != _mirror_page_present || written;
		if (written)
		{
			if (device.frame - mirror.rewritten_frame[page] <= MIRROR_REWRITE_FRAMES)
				mirror.rewrites[page]++;
			else
				mirror.rewrites[page] = 1;
			mirror.rewritten_frame[page] = device.frame;
			if (mirror.rewrites[page] >= MIRROR_VOLATILE_REWRITES)
			{
				mirror.state[page] = _mirror_page_volatile;
				volatile_page = TRUE;
			}
		}
	}
	if (volatile_page)
		return FALSE;
	for (page = first; page < last; page = run)
	{
		unsigned long segment = page * MIRROR_PAGE_SIZE / MIRROR_SEGMENT_SIZE;
		unsigned long address, size;
		/* no queued draw can read pages uploaded for the first time */
		BOOL unused = TRUE;

		if (!stale[page - first])
		{
			run = page + 1;
			continue;
		}
		for (run = page; run < last && stale[run - first]; run++)
		{
			if (mirror.state[run] != _mirror_page_present)
			{
				mirror.rewrites[run] = 0;
				mirror.rewritten_frame[run] = device.frame;
			}
			else
			{
				unused = FALSE;
			}
		}
		address = PLATFORM_CONTIGUOUS_BASE + page * MIRROR_PAGE_SIZE;
		size = (run - page) * MIRROR_PAGE_SIZE;
		/* protect first, so a write racing with the upload is noticed */
		memory_watch_protect(address, size);
		for (; page < run; page++)
		{
			mirror.generation[page] = memory_watch_generation(PLATFORM_CONTIGUOUS_BASE + page * MIRROR_PAGE_SIZE,
				MIRROR_PAGE_SIZE);
			mirror.state[page] = _mirror_page_present;
		}
		if (!mirror.buffers[segment])
		{
			glGenBuffers(1, &mirror.buffers[segment]);
			glBindBuffer(GL_COPY_WRITE_BUFFER, mirror.buffers[segment]);
			glBufferData(GL_COPY_WRITE_BUFFER, MIRROR_SEGMENT_SIZE, NULL, GL_DYNAMIC_DRAW);
#ifdef HALO_ANDROID
			/* (no glBufferSubData yet: as if long enough ago) */
			mirror.subdata_frame[segment] = device.frame - STREAM_BUFFER_RING;
#endif
		}
		glBindBuffer(GL_COPY_WRITE_BUFFER, mirror.buffers[segment]);
#ifdef HALO_ANDROID
		/* Mali copies the whole buffer for a glBufferSubData that queued
		draws might read (see STREAM_BUFFER_RING); unused pages can be
		written without waiting for them. Not while such a copy may be
		pending: it gives the buffer new storage at once but fills it on
		the GPU's timeline, over what was written into it meanwhile (a level
		loaded after another drew some of the earlier level's vertices).
		The GPU is done with a frame's work STREAM_BUFFER_RING frames on */
		if (unused && device.frame - mirror.subdata_frame[segment] >= STREAM_BUFFER_RING)
		{
			host_gl_buffer_write(GL_COPY_WRITE_BUFFER,
				(unsigned int)(address - PLATFORM_CONTIGUOUS_BASE - segment * MIRROR_SEGMENT_SIZE),
				(unsigned int)size, (const void *)address);
			continue;
		}
		mirror.subdata_frame[segment] = device.frame;
#else
		(void)unused;
#endif
		buffer_upload(GL_COPY_WRITE_BUFFER, address - PLATFORM_CONTIGUOUS_BASE - segment * MIRROR_SEGMENT_SIZE, size,
			(const void *)address);
	}
	return TRUE;
}

/* makes [address, address + size) current in the mirror, giving the buffer
that holds it, the range's offset in that buffer and the newest upload
generation of its pages (which changes whenever its contents do); FALSE if
the range is outside the window, spans two segments or is volatile */
static BOOL mirror_range(unsigned long address, unsigned long size, GLuint *buffer, unsigned long *offset,
	unsigned long *generation)
{
	unsigned long start = address - PLATFORM_CONTIGUOUS_BASE;
	unsigned long segment, first, last, page, oldest = ~0UL, newest = 0;
	BOOL present = TRUE;

	if (!size || address < PLATFORM_CONTIGUOUS_BASE || start + size > PLATFORM_CONTIGUOUS_SIZE)
		return FALSE;
	segment = start / MIRROR_SEGMENT_SIZE;
	if ((start + size - 1) / MIRROR_SEGMENT_SIZE != segment)
		return FALSE;
	first = start / MIRROR_PAGE_SIZE;
	last = (start + size - 1) / MIRROR_PAGE_SIZE + 1;
	for (page = first; page < last; page++)
	{
		if (mirror.state[page] == _mirror_page_volatile)
		{
			if (device.frame - mirror.rewritten_frame[page] < MIRROR_VOLATILE_FRAMES)
				return FALSE;
			mirror.state[page] = _mirror_page_absent;
		}
		if (mirror.state[page] != _mirror_page_present)
		{
			present = FALSE;
		}
		else
		{
			if (mirror.generation[page] < oldest)
				oldest = mirror.generation[page];
			if (mirror.generation[page] > newest)
				newest = mirror.generation[page];
		}
	}
	if (!present || memory_watch_generation(address, size) > oldest)
	{
		if (!mirror_refresh(first, last))
			return FALSE;
		for (newest = 0, page = first; page < last; page++)
		{
			if (mirror.generation[page] > newest)
				newest = mirror.generation[page];
		}
	}
	*buffer = mirror.buffers[segment];
	*offset = start - segment * MIRROR_SEGMENT_SIZE;
	if (generation)
		*generation = newest;
	stats.mirrored_bytes += size;
	return TRUE;
}

/* the smallest and largest index of an index range the mirror holds: the
same ranges are drawn frame after frame */
#define INDEX_RANGE_SLOTS 4096

static struct
{
	unsigned long address;
	unsigned long count;
	unsigned long generation;
	WORD minimum;
	WORD maximum;
} index_ranges[INDEX_RANGE_SLOTS];

static void index_extent(const WORD *indices, unsigned long count, unsigned long generation, BOOL cached,
	unsigned long *minimum, unsigned long *maximum)
{
	unsigned long slot = (((unsigned long)indices >> 1) ^ (count * 2654435761UL)) % INDEX_RANGE_SLOTS;
	unsigned long index, low = 0xffff, high = 0;

	if (cached && index_ranges[slot].address == (unsigned long)indices && index_ranges[slot].count == count &&
		index_ranges[slot].generation == generation)
	{
		*minimum = index_ranges[slot].minimum;
		*maximum = index_ranges[slot].maximum;
		return;
	}
	for (index = 0; index < count; index++)
	{
		if (indices[index] < low)
			low = indices[index];
		if (indices[index] > high)
			high = indices[index];
	}
	if (cached)
	{
		index_ranges[slot].address = (unsigned long)indices;
		index_ranges[slot].count = count;
		index_ranges[slot].generation = generation;
		index_ranges[slot].minimum = (WORD)low;
		index_ranges[slot].maximum = (WORD)high;
	}
	*minimum = low;
	*maximum = high;
}

/* ---------- vertex data */

/* makes room for size bytes of uploads, orphaning the stream buffer if it
is full. A draw reserves room for all of its streams at once: orphaning
between two of them would leave the attributes already pointed at the
buffer reading its new, empty storage. */
static void stream_reserve(unsigned long size)
{
	if (device.stream_offset + size > STREAM_BUFFER_SIZE)
	{
		/* orphan the buffer and start again */
		state_array_buffer(device.stream_buffer);
		glBufferData(GL_ARRAY_BUFFER, STREAM_BUFFER_SIZE, NULL, GL_STREAM_DRAW);
		device.stream_offset = 0;
	}
}

static unsigned long stream_upload(const void *data, unsigned long size)
{
	unsigned long offset;
	/* (as index_upload: the vertices' own bytes, in room rounded up to 16) */
	unsigned long length = size;

	size = (size + 15) & ~15UL;
	stream_reserve(size);
	offset = device.stream_offset;
	state_array_buffer(device.stream_buffer);
#ifdef HALO_ANDROID
	host_gl_buffer_write(GL_ARRAY_BUFFER, (unsigned int)offset, (unsigned int)length, data);
#else
	buffer_upload(GL_ARRAY_BUFFER, offset, length, data);
#endif
	device.stream_offset += size;
	return offset;
}

#ifdef HALO_ANDROID
/* stream_upload, with the D3DCOLOR elements of the stream turned from BGRA
into the RGBA byte order ES reads */
static unsigned long stream_upload_swizzled(const struct vertex_shader_object *declaration, unsigned long stream,
	const unsigned char *data, unsigned long size, unsigned long stride)
{
	static unsigned char *scratch;
	static unsigned long scratch_size;
	unsigned long offsets[XGPU_VERTEX_ATTRIBUTE_COUNT];
	unsigned long count = 0, index, vertex;

	for (index = 0; index < declaration->element_count; index++)
	{
		const struct vertex_element *element = &declaration->elements[index];

		if (element->stream == stream && element->type == D3DVSDT_D3DCOLOR)
			offsets[count++] = element->offset;
	}
	if (!count || !stride)
		return stream_upload(data, size);
	if (scratch_size < size)
	{
		free(scratch);
		scratch_size = size + 65536;
		scratch = malloc(scratch_size);
	}
	memcpy(scratch, data, size);
	for (vertex = 0; vertex + stride <= size; vertex += stride)
	{
		for (index = 0; index < count; index++)
		{
			unsigned char *color = scratch + vertex + offsets[index];
			unsigned char blue = color[0];

			color[0] = color[2];
			color[2] = blue;
		}
	}
	return stream_upload(scratch, size);
}
#endif

static unsigned long index_upload(const void *data, unsigned long size)
{
	unsigned long offset;
	/* (the indices' own bytes are written; the room they take is rounded up
	to 16, for the next ones' alignment: rounding what was read too read
	past the caller's indices) */
	unsigned long length = size;

	size = (size + 15) & ~15UL;
	state_element_array_buffer(device.index_buffer);
	if (device.index_offset + size > INDEX_BUFFER_SIZE)
	{
		glBufferData(GL_ELEMENT_ARRAY_BUFFER, INDEX_BUFFER_SIZE, NULL, GL_STREAM_DRAW);
		device.index_offset = 0;
	}
	offset = device.index_offset;
#ifdef HALO_ANDROID
	host_gl_buffer_write(GL_ELEMENT_ARRAY_BUFFER, (unsigned int)offset, (unsigned int)length, data);
#else
	buffer_upload(GL_ELEMENT_ARRAY_BUFFER, offset, length, data);
#endif
	device.index_offset += size;
	return offset;
}

static void attribute_format(const struct vertex_element *element, GLint *size, GLenum *type, GLboolean *normalized)
{
	*normalized = GL_FALSE;
	switch (element->type)
	{
	case D3DVSDT_FLOAT1: *size = 1; *type = GL_FLOAT; break;
	case D3DVSDT_FLOAT2: *size = 2; *type = GL_FLOAT; break;
	case D3DVSDT_FLOAT3: case D3DVSDT_FLOAT2H: *size = 3; *type = GL_FLOAT; break;
	case D3DVSDT_FLOAT4: *size = 4; *type = GL_FLOAT; break;
#ifdef HALO_ANDROID
	/* ES has no BGRA attributes: stream_upload_swizzled swaps the bytes */
	case D3DVSDT_D3DCOLOR: *size = 4; *type = GL_UNSIGNED_BYTE; *normalized = GL_TRUE; break;
#else
	case D3DVSDT_D3DCOLOR: *size = GL_BGRA; *type = GL_UNSIGNED_BYTE; *normalized = GL_TRUE; break;
#endif
	case D3DVSDT_SHORT1: *size = 1; *type = GL_SHORT; break;
	case D3DVSDT_SHORT2: *size = 2; *type = GL_SHORT; break;
	case D3DVSDT_SHORT3: *size = 3; *type = GL_SHORT; break;
	case D3DVSDT_SHORT4: *size = 4; *type = GL_SHORT; break;
	case D3DVSDT_NORMSHORT1: *size = 1; *type = GL_SHORT; *normalized = GL_TRUE; break;
	case D3DVSDT_NORMSHORT2: *size = 2; *type = GL_SHORT; *normalized = GL_TRUE; break;
	case D3DVSDT_NORMSHORT3: *size = 3; *type = GL_SHORT; *normalized = GL_TRUE; break;
	case D3DVSDT_NORMSHORT4: *size = 4; *type = GL_SHORT; *normalized = GL_TRUE; break;
	case D3DVSDT_PBYTE1: *size = 1; *type = GL_UNSIGNED_BYTE; *normalized = GL_TRUE; break;
	case D3DVSDT_PBYTE2: *size = 2; *type = GL_UNSIGNED_BYTE; *normalized = GL_TRUE; break;
	case D3DVSDT_PBYTE3: *size = 3; *type = GL_UNSIGNED_BYTE; *normalized = GL_TRUE; break;
	case D3DVSDT_PBYTE4: *size = 4; *type = GL_UNSIGNED_BYTE; *normalized = GL_TRUE; break;
	default: *size = 4; *type = GL_FLOAT; break;
	}
}

/* upload vertices [first, first + count) of every stream the declaration
uses and point the attributes at them; attribute data then starts at
vertex 0 of the uploaded range */
#ifdef HALO_ANDROID
/* ES has no BGRA attributes, so a stream with colours is swizzled as it is
uploaded (stream_upload_swizzled) and cannot come from the mirror */
static BOOL stream_has_colors(const struct vertex_shader_object *declaration, unsigned long stream)
{
	unsigned long index;

	for (index = 0; index < declaration->element_count; index++)
	{
		if (declaration->elements[index].stream == stream && declaration->elements[index].type == D3DVSDT_D3DCOLOR)
			return TRUE;
	}
	return FALSE;
}
#endif

static void setup_streams(unsigned long first, unsigned long count)
{
	struct vertex_shader_object *declaration = device.vertex_shader;
	GLuint stream_buffers[16];
	unsigned long stream_offsets[16];
	BOOL placed[16] = { FALSE };
	BOOL enabled[XGPU_VERTEX_ATTRIBUTE_COUNT] = { FALSE };
	unsigned long index, total = 0;
#ifndef HALO_ANDROID
	struct vertex_layout layout;
	unsigned long streams_used = 0;

	/* (zeroed: layouts are compared and hashed whole) */
	memset(&layout, 0, sizeof(layout));
#endif

	/* the mirror first; then one reservation for everything streamed */
	for (index = 0; index < declaration->element_count; index++)
	{
		const struct vertex_element *element = &declaration->elements[index];
		unsigned long stream = element->stream;
		unsigned long stride = device.streams[stream].stride;
		unsigned long bytes = stride ? stride * count : 64;
		unsigned long base;

		if (!device.streams[stream].data || element->type == D3DVSDT_NONE || placed[stream])
			continue;
		placed[stream] = TRUE;
		stream_buffers[stream] = 0;
		base = (unsigned long)PLATFORM_PHYSICAL_TO_VIRTUAL(device.streams[stream].data) + first * stride;
#ifdef HALO_ANDROID
		if (!stream_has_colors(declaration, stream))
#endif
		if (mirror_range(base, bytes, &stream_buffers[stream], &stream_offsets[stream], NULL))
			continue;
		stream_buffers[stream] = 0;
		total += (bytes + 15) & ~15UL;
	}
	stream_reserve(total);
	for (index = 0; index < declaration->element_count; index++)
	{
		const struct vertex_element *element = &declaration->elements[index];
		unsigned long stream = element->stream;
		unsigned long stride = device.streams[stream].stride;
		GLint size;
		GLenum type;
		GLboolean normalized;

		if (!device.streams[stream].data || element->type == D3DVSDT_NONE)
			continue;
		if (!stream_buffers[stream])
		{
			const unsigned char *base = PLATFORM_PHYSICAL_TO_VIRTUAL(device.streams[stream].data);
			unsigned long bytes = stride ? stride * count : 64;

#ifdef HALO_ANDROID
			stream_offsets[stream] = stream_upload_swizzled(declaration, stream, base + first * stride, bytes, stride);
#else
			stream_offsets[stream] = stream_upload(base + first * stride, bytes);
#endif
			stream_buffers[stream] = device.stream_buffer;
			stats.streamed_bytes += bytes;
		}
#ifdef HALO_ANDROID
		if (element->type == D3DVSDT_NORMPACKED3)
		{
			state_attribute_stream(element->reg, (GLuint)stream, stream_buffers[stream], 1, GL_UNSIGNED_INT, GL_FALSE,
				TRUE, (GLsizei)stride, stream_offsets[stream], element->offset);
		}
		else
		{
			attribute_format(element, &size, &type, &normalized);
			state_attribute_stream(element->reg, (GLuint)stream, stream_buffers[stream], size, type, normalized,
				FALSE, (GLsizei)stride, stream_offsets[stream], element->offset);
		}
#else
		if (element->type == D3DVSDT_NORMPACKED3)
		{
			layout_attribute(&layout, element->reg, (GLuint)stream, 1, GL_UNSIGNED_INT, GL_FALSE, TRUE, element->offset);
		}
		else
		{
			attribute_format(element, &size, &type, &normalized);
			layout_attribute(&layout, element->reg, (GLuint)stream, size, type, normalized, FALSE, element->offset);
		}
		streams_used |= 1UL << stream;
#endif
		enabled[element->reg] = TRUE;
	}
#ifndef HALO_ANDROID
	/* (the layout follows from the declaration and the streams it has, so
	the same two have the same vertex array: no need to look it up) */
	if (!declaration->vertex_array || declaration->vertex_array_streams != streams_used)
	{
		declaration->vertex_array = vertex_array_get(&layout);
		declaration->vertex_array_streams = streams_used;
	}
	state_vertex_array(declaration->vertex_array);
	for (index = 0; index < 16; index++)
	{
		if (streams_used & (1UL << index))
			state_vertex_buffer((GLuint)index, stream_buffers[index], stream_offsets[index],
				(GLsizei)device.streams[index].stride);
	}
#endif
	for (index = 0; index < XGPU_VERTEX_ATTRIBUTE_COUNT; index++)
	{
		if (!enabled[index])
			state_attribute_value(index, declaration->packed_mask & (1UL << index) ? NULL : device.attributes[index]);
	}
}

static GLenum primitive_mode(D3DPRIMITIVETYPE type)
{
	switch (type)
	{
	case D3DPT_POINTLIST: return GL_POINTS;
	case D3DPT_LINELIST: return GL_LINES;
	case D3DPT_LINELOOP: return GL_LINE_LOOP;
	case D3DPT_LINESTRIP: return GL_LINE_STRIP;
	case D3DPT_TRIANGLESTRIP:
	case D3DPT_QUADSTRIP: return GL_TRIANGLE_STRIP;
	case D3DPT_TRIANGLEFAN:
	case D3DPT_POLYGON: return GL_TRIANGLE_FAN;
	default: return GL_TRIANGLES;
	}
}

/* quads become two triangles each */
static WORD *quad_indices(const WORD *indices, unsigned long count, unsigned long *out_count)
{
	unsigned long quads = count / 4;
	WORD *result = malloc(quads * 6 * sizeof(WORD) + 2);
	unsigned long quad;

	for (quad = 0; quad < quads; quad++)
	{
		WORD v0 = indices ? indices[quad * 4] : (WORD)(quad * 4);
		WORD v1 = indices ? indices[quad * 4 + 1] : (WORD)(quad * 4 + 1);
		WORD v2 = indices ? indices[quad * 4 + 2] : (WORD)(quad * 4 + 2);
		WORD v3 = indices ? indices[quad * 4 + 3] : (WORD)(quad * 4 + 3);

		result[quad * 6 + 0] = v0;
		result[quad * 6 + 1] = v1;
		result[quad * 6 + 2] = v2;
		result[quad * 6 + 3] = v0;
		result[quad * 6 + 4] = v2;
		result[quad * 6 + 5] = v3;
	}
	*out_count = quads * 6;
	return result;
}

void WINAPI D3DDevice_SetStreamSource(UINT stream_number, D3DVertexBuffer *stream_data, UINT stride)
{
	if (stream_number >= 16)
		return;
	device.streams[stream_number].data = stream_data ? stream_data->Data : 0;
	device.streams[stream_number].stride = stride;
}

void WINAPI D3DDevice_SetIndices(D3DIndexBuffer *index_data, UINT base_vertex_index)
{
	device.base_vertex_index = base_vertex_index;
	D3D__IndexData = index_data ? (WORD *)index_data->Data : NULL;
}

void WINAPI D3DDevice_DrawVertices(D3DPRIMITIVETYPE primitive_type, UINT start_vertex, UINT vertex_count)
{
	if (!vertex_count || !prepare_draw(FALSE))
		return;
	trace_draw("draw", primitive_type, vertex_count, NULL);
	setup_streams(start_vertex, vertex_count);
	if (draw_skipped())
		return;
	if (primitive_type == D3DPT_QUADLIST)
	{
		unsigned long count;
		WORD *indices = quad_indices(NULL, vertex_count, &count);

		glDrawElements(GL_TRIANGLES, (GLsizei)count, GL_UNSIGNED_SHORT,
			(const void *)index_upload(indices, count * sizeof(WORD)));
		free(indices);
	}
	else
	{
		glDrawArrays(primitive_mode(primitive_type), 0, (GLsizei)vertex_count);
	}
	gl_check_errors("draw");
}

void WINAPI D3DDevice_DrawIndexedVertices(D3DPRIMITIVETYPE primitive_type, UINT vertex_count, CONST WORD *index_data)
{
	unsigned long minimum, maximum, index, count, generation = 0, index_offset = 0;
	WORD *indices = NULL;
	const WORD *source = index_data;
	GLuint index_buffer = 0;
	BOOL mirrored;

	if (!vertex_count || !index_data || !prepare_draw(FALSE))
		return;
	/* quads are drawn as triangles, from indices made for the draw */
	mirrored = primitive_type != D3DPT_QUADLIST &&
#ifdef HALO_ANDROID
		xgpu_capabilities.base_vertex &&
#endif
		mirror_range((unsigned long)index_data, vertex_count * sizeof(WORD), &index_buffer, &index_offset, &generation);
	index_extent(index_data, vertex_count, generation, mirrored, &minimum, &maximum);
	trace_draw("indexed", primitive_type, vertex_count, NULL);
	/* (the streams from the base vertex on: index i is vertex base + i) */
	setup_streams(device.base_vertex_index + minimum, maximum - minimum + 1);
	if (mirrored)
	{
		/* the attributes start at vertex minimum */
		state_element_array_buffer(index_buffer);
		if (!draw_skipped())
			glDrawElementsBaseVertex(primitive_mode(primitive_type), (GLsizei)vertex_count, GL_UNSIGNED_SHORT,
				(const void *)index_offset, -(GLint)minimum);
		return;
	}
	/* (the indices are streamed for the draw alone) */
	if (draw_skipped())
		return;
	stats.streamed_bytes += vertex_count * sizeof(WORD);
	count = vertex_count;
	if (primitive_type == D3DPT_QUADLIST)
	{
		indices = quad_indices(index_data, vertex_count, &count);
		source = indices;
	}
#ifdef HALO_ANDROID
	if (!xgpu_capabilities.base_vertex)
	{
		/* the indices are copied anyway: rebase them */
		WORD *rebased = malloc(count * sizeof(WORD) + 2);

		for (index = 0; index < count; index++)
			rebased[index] = (WORD)(source[index] - minimum);
		glDrawElements(primitive_mode(primitive_type), (GLsizei)count, GL_UNSIGNED_SHORT,
			(const void *)index_upload(rebased, count * sizeof(WORD)));
		free(rebased);
		free(indices);
		return;
	}
#endif
	(void)index;
	glDrawElementsBaseVertex(primitive_mode(primitive_type), (GLsizei)count, GL_UNSIGNED_SHORT,
		(const void *)index_upload(source, count * sizeof(WORD)), -(GLint)minimum);
	free(indices);
}

/* ---------- immediate mode */

void WINAPI D3DDevice_Begin(D3DPRIMITIVETYPE primitive_type)
{
	device.immediate_active = TRUE;
	device.immediate_type = primitive_type;
	device.immediate_count = 0;
}

static void immediate_emit(void)
{
	unsigned long floats = XGPU_VERTEX_ATTRIBUTE_COUNT * 4;

	if (device.immediate_count == device.immediate_capacity)
	{
		device.immediate_capacity = device.immediate_capacity ? device.immediate_capacity * 2 : 256;
		device.immediate_vertices = realloc(device.immediate_vertices,
			device.immediate_capacity * floats * sizeof(float));
	}
	memcpy(device.immediate_vertices + device.immediate_count * floats, device.attributes, floats * sizeof(float));
	device.immediate_count++;
}

void WINAPI D3DDevice_End(void)
{
	unsigned long stride = XGPU_VERTEX_ATTRIBUTE_COUNT * 4 * sizeof(float);
	unsigned long offset, index, count = device.immediate_count;
	D3DPRIMITIVETYPE type = device.immediate_type;

	device.immediate_active = FALSE;
	if (!count || !prepare_draw(TRUE))
		return;
	trace_draw("immediate", type, count, device.immediate_vertices);
	offset = stream_upload(device.immediate_vertices, count * stride);
#ifdef HALO_ANDROID
	for (index = 0; index < XGPU_VERTEX_ATTRIBUTE_COUNT; index++)
	{
		state_attribute_stream(index, 0, device.stream_buffer, 4, GL_FLOAT, GL_FALSE, FALSE, (GLsizei)stride,
			offset, index * 4 * sizeof(float));
	}
#else
	{
		/* every attribute four floats, one after another */
		static struct vertex_array_entry *immediate_array;

		if (!immediate_array)
		{
			struct vertex_layout layout;

			memset(&layout, 0, sizeof(layout));
			for (index = 0; index < XGPU_VERTEX_ATTRIBUTE_COUNT; index++)
				layout_attribute(&layout, index, 0, 4, GL_FLOAT, GL_FALSE, FALSE, index * 4 * sizeof(float));
			immediate_array = vertex_array_get(&layout);
		}
		state_vertex_array(immediate_array);
		state_vertex_buffer(0, device.stream_buffer, offset, (GLsizei)stride);
	}
#endif
	if (draw_skipped())
		return;
	if (type == D3DPT_QUADLIST)
	{
		unsigned long index_count;
		WORD *indices = quad_indices(NULL, count, &index_count);

		glDrawElements(GL_TRIANGLES, (GLsizei)index_count, GL_UNSIGNED_SHORT,
			(const void *)index_upload(indices, index_count * sizeof(WORD)));
		free(indices);
	}
	else
	{
		glDrawArrays(primitive_mode(type), 0, (GLsizei)count);
	}
	gl_check_errors("immediate draw");
}

static void set_attribute(INT reg, float a, float b, float c, float d)
{
	BOOL emit = FALSE;

	if (reg == D3DVSDE_VERTEX)
	{
		reg = 0;
		emit = TRUE;
	}
	if (reg < 0 || reg >= XGPU_VERTEX_ATTRIBUTE_COUNT)
		return;
	device.attributes[reg][0] = a;
	device.attributes[reg][1] = b;
	device.attributes[reg][2] = c;
	device.attributes[reg][3] = d;
	/* like the hardware, writing register 0 completes a vertex */
	if (device.immediate_active && (emit || reg == 0))
		immediate_emit();
}

void WINAPI D3DDevice_SetVertexData2f(INT reg, FLOAT a, FLOAT b)
{
	set_attribute(reg, a, b, 0.0f, 1.0f);
}

void WINAPI D3DDevice_SetVertexData4f(INT reg, FLOAT a, FLOAT b, FLOAT c, FLOAT d)
{
	set_attribute(reg, a, b, c, d);
}

void WINAPI D3DDevice_SetVertexData2s(INT reg, SHORT a, SHORT b)
{
	set_attribute(reg, (float)a, (float)b, 0.0f, 1.0f);
}

void WINAPI D3DDevice_SetVertexData4ub(INT reg, BYTE a, BYTE b, BYTE c, BYTE d)
{
	set_attribute(reg, a / 255.0f, b / 255.0f, c / 255.0f, d / 255.0f);
}

void WINAPI D3DDevice_SetVertexDataColor(INT reg, D3DCOLOR color)
{
	float value[4];

	color_to_vec4(color, value);
	set_attribute(reg, value[0], value[1], value[2], value[3]);
}

/* ---------- clearing */

#ifdef _WIN32
/* a clear of the bound colour target within these pixel bounds, about to be
made: the back buffer drawn into a slot used (back_buffer_used), and cleared
whole when the bounds hold all of it and every channel is cleared */
static void clear_used(BOOL every_channel, GLint x0, GLint y0, GLint x1, GLint y1)
{
	struct render_target_entry *target;

	if (!back_buffer_redirect.carry)
		return;
	target = render_target_get(device.render_target);
	if (target)
	{
		back_buffer_used(target, every_channel && x0 <= 0 && y0 <= 0 && x1 >= (GLint)target->target.gl_width &&
			y1 >= (GLint)target->target.gl_height);
	}
}
#endif

void WINAPI D3DDevice_Clear(DWORD count, CONST D3DRECT *rectangles, DWORD flags, D3DCOLOR color, float z, DWORD stencil)
{
	float rgba[4];
	GLbitfield mask = 0;
	BOOL has_depth = FALSE, bound, every_channel = FALSE;
	DWORD index;

	if (!device.gl_ready)
		return;
#ifdef _WIN32
	bind_targets_clearing = TRUE;
#endif
	bound = bind_targets(&has_depth);
#ifdef _WIN32
	bind_targets_clearing = FALSE;
#endif
	if (!bound)
		return;
	if (trace_frame())
		platform_log("clear flags %lx color %08lx z %g count %lu target %08lx depth %08lx", (unsigned long)flags,
			(unsigned long)color, z, (unsigned long)count,
			device.render_target ? (unsigned long)device.render_target->Data : 0,
			device.depth_stencil ? (unsigned long)device.depth_stencil->Data : 0);
	stats.clears++;
	color_to_vec4(color, rgba);
	if ((flags & D3DCLEAR_TARGET) && overlay_target())
	{
		/* the overlay: clear to nothing covering the world; alpha-only
		clears (the fog screen's) left out */
		if (flags & (D3DCLEAR_TARGET_R | D3DCLEAR_TARGET_G | D3DCLEAR_TARGET_B))
		{
			glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
			glClearColor(0.0f, 0.0f, 0.0f, 0.0f);
			mask |= GL_COLOR_BUFFER_BIT;
			every_channel = TRUE;
		}
	}
	else if (flags & D3DCLEAR_TARGET)
	{
		/* the Xbox clears the channels named (D3DCLEAR_TARGET_R, _G, _B, _A):
		the fog screen clears only alpha, leaving the picture under the fog */
		glColorMask((flags & D3DCLEAR_TARGET_R) != 0, (flags & D3DCLEAR_TARGET_G) != 0,
			(flags & D3DCLEAR_TARGET_B) != 0, (flags & D3DCLEAR_TARGET_A) != 0);
		glClearColor(rgba[0], rgba[1], rgba[2], rgba[3]);
		mask |= GL_COLOR_BUFFER_BIT;
		every_channel = (flags & (D3DCLEAR_TARGET_R | D3DCLEAR_TARGET_G | D3DCLEAR_TARGET_B | D3DCLEAR_TARGET_A)) ==
			(D3DCLEAR_TARGET_R | D3DCLEAR_TARGET_G | D3DCLEAR_TARGET_B | D3DCLEAR_TARGET_A);
	}
	if (has_depth && (flags & D3DCLEAR_ZBUFFER))
	{
		glDepthMask(GL_TRUE);
		glClearDepth(z);
		mask |= GL_DEPTH_BUFFER_BIT;
	}
	if (has_depth && (flags & D3DCLEAR_STENCIL))
	{
		glStencilMask(0xff);
		glClearStencil((GLint)stencil);
		mask |= GL_STENCIL_BUFFER_BIT;
	}
	if (!mask)
		return;
	if (!count || !rectangles)
	{
		/* the NV2A clips a viewport-less clear to the viewport, which is what
		keeps a split-screen window's clear from wiping the other window */
		GLint x0 = target_pixel((float)device.viewport.X, 0);
		GLint y0 = target_pixel((float)device.viewport.Y, 1);
		GLint x1 = target_pixel((float)(device.viewport.X + device.viewport.Width), 0);
		GLint y1 = target_pixel((float)(device.viewport.Y + device.viewport.Height), 1);

#ifdef _WIN32
		if (mask & GL_COLOR_BUFFER_BIT)
			clear_used(every_channel, x0, y0, x1, y1);
#endif
		glEnable(GL_SCISSOR_TEST);
		glScissor(x0, y0, x1 - x0, y1 - y0);
		glClear(mask);
		glDisable(GL_SCISSOR_TEST);
		xgpu_gl_state_invalidate();
		return;
	}
	glEnable(GL_SCISSOR_TEST);
	for (index = 0; index < count; index++)
	{
		INT left = rectangles[index].x1 > device.viewport.X ? rectangles[index].x1 : device.viewport.X;
		INT top = rectangles[index].y1 > device.viewport.Y ? rectangles[index].y1 : device.viewport.Y;
		INT right = rectangles[index].x2 < device.viewport.X + device.viewport.Width ?
			rectangles[index].x2 : device.viewport.X + device.viewport.Width;
		INT bottom = rectangles[index].y2 < device.viewport.Y + device.viewport.Height ?
			rectangles[index].y2 : device.viewport.Y + device.viewport.Height;
		GLint x0, y0, x1, y1;

		if (left >= right || top >= bottom)
			continue;
		x0 = target_pixel((float)(left + UI_OFFSET), 0);
		y0 = target_pixel((float)top, 1);
		x1 = target_pixel((float)(right + UI_OFFSET), 0);
		y1 = target_pixel((float)bottom, 1);
#ifdef _WIN32
		/* (the first rectangle decides: one that holds less than all of
		the target carries the picture before, whatever the others hold) */
		if (mask & GL_COLOR_BUFFER_BIT)
			clear_used(every_channel, x0, y0, x1, y1);
#endif
		glScissor(x0, y0, x1 - x0, y1 - y0);
		glClear(mask);
	}
	glDisable(GL_SCISSOR_TEST);
	xgpu_gl_state_invalidate();
}

/* ---------- the anti-aliasing passes */

/* display.anti_aliasing's pass over a window's 3D view, before the HUD and
menus are drawn over it (source/render/render.c); the window's bounds in the
game's units of the screen */
void halo_screen_anti_alias(short x0, short y0, short x1, short y1)
{
	struct render_target_entry *target;
	GLint corners[4];
	int mode = anti_aliasing();

	if (!device.gl_ready || (mode != _anti_aliasing_fxaa && mode != _anti_aliasing_smaa))
		return;
	/* (the primary target's view: the back buffer's) */
	target = render_target_get(&device.back_buffer);
	if (!target)
		return;
#ifdef _WIN32
	/* (drawn into a slot: the pass reads the picture so far) */
	back_buffer_used(target, FALSE);
#endif
	/* (no longer multisampled, if it was before the setting changed) */
	render_target_multisample(&target->target, 0);
	corners[0] = scaled_pixel(x0, target->target.scale[0]);
	corners[1] = scaled_pixel(y0, target->target.scale[1]);
	corners[2] = scaled_pixel(x1, target->target.scale[0]);
	corners[3] = scaled_pixel(y1, target->target.scale[1]);
	xgpu_post_anti_alias(mode == _anti_aliasing_smaa, framebuffer_get(target->target.texture, 0),
		target->target.gl_width, target->target.gl_height, corners);
	glBindVertexArray(device.vertex_array);
	xgpu_gl_state_invalidate();
}

/* ---------- presentation */

#ifndef HALO_ANDROID
/* the screenshot key's PNG (controls.screenshot; the Android guest has none
of the SDL calls it takes) */
static void write_key_screenshot(struct render_target_entry *target)
{
	char directory[512], path[640], timestamp[32], filename[64];
	SDL_Time now;
	SDL_DateTime date;
	SDL_Surface *surface = NULL;
	unsigned int collision;
	unsigned long width = target->target.gl_width, height = target->target.gl_height;
	GLint framebuffer, draw_framebuffer, pack_buffer, alignment, row_length, skip_rows, skip_pixels;
	GLenum error;
	unsigned long row, column;

	if (snprintf(directory, sizeof(directory), "%s/screenshots", platform_data_root()) >= (int)sizeof(directory))
	{
		SDL_SetError("Screenshot directory path is too long");
		goto failed;
	}
	if (!SDL_CreateDirectory(directory) || !SDL_GetCurrentTime(&now) || !SDL_TimeToDateTime(now, &date, true))
		goto failed;
	snprintf(timestamp, sizeof(timestamp), "%04d-%02d-%02d_%02d.%02d.%02d",
		date.year, date.month, date.day, date.hour, date.minute, date.second);
	for (collision = 0; collision < 1000; collision++)
	{
		if (collision)
			snprintf(filename, sizeof(filename), "%s_%u.png", timestamp, collision + 1);
		else
			snprintf(filename, sizeof(filename), "%s.png", timestamp);
		snprintf(path, sizeof(path), "%s/%s", directory, filename);
		if (!SDL_GetPathInfo(path, NULL))
			break;
	}
	if (collision == 1000)
	{
		SDL_SetError("Too many screenshots with the same timestamp");
		goto failed;
	}
	if (!width || !height || width > INT_MAX / 4 || height > INT_MAX)
	{
		SDL_SetError("Invalid screenshot dimensions");
		goto failed;
	}
	surface = SDL_CreateSurface((int)width, (int)height, SDL_PIXELFORMAT_BGRA32);
	if (!surface)
		goto failed;

	/* Read the render target before the display blit's vertical flip. Its
	row zero is the top of the image. Preserve the caller's readback state. */
	glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &framebuffer);
	glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &draw_framebuffer);
	glGetIntegerv(GL_PIXEL_PACK_BUFFER_BINDING, &pack_buffer);
	glGetIntegerv(GL_PACK_ALIGNMENT, &alignment);
	glGetIntegerv(GL_PACK_ROW_LENGTH, &row_length);
	glGetIntegerv(GL_PACK_SKIP_ROWS, &skip_rows);
	glGetIntegerv(GL_PACK_SKIP_PIXELS, &skip_pixels);
	glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer_get(target->target.texture, 0));
	glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
	glPixelStorei(GL_PACK_ALIGNMENT, 4);
	glPixelStorei(GL_PACK_ROW_LENGTH, surface->pitch / 4);
	glPixelStorei(GL_PACK_SKIP_ROWS, 0);
	glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
	glReadPixels(0, 0, (GLsizei)width, (GLsizei)height, GL_BGRA, GL_UNSIGNED_BYTE, surface->pixels);
	error = glGetError();
	glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer);
	glBindFramebuffer(GL_DRAW_FRAMEBUFFER, draw_framebuffer);
	glBindBuffer(GL_PIXEL_PACK_BUFFER, pack_buffer);
	glPixelStorei(GL_PACK_ALIGNMENT, alignment);
	glPixelStorei(GL_PACK_ROW_LENGTH, row_length);
	glPixelStorei(GL_PACK_SKIP_ROWS, skip_rows);
	glPixelStorei(GL_PACK_SKIP_PIXELS, skip_pixels);
	if (error != GL_NO_ERROR)
	{
		SDL_SetError("OpenGL screenshot readback failed (%04x)", (unsigned)error);
		goto failed;
	}
	/* Destination alpha is scratch data in the game, not transparency. */
	for (row = 0; row < height; row++)
	{
		unsigned char *pixels = (unsigned char *)surface->pixels + (size_t)row * surface->pitch;

		for (column = 0; column < width; column++)
			pixels[column * 4 + 3] = 0xff;
	}
	if (!SDL_SavePNG(surface, path))
		goto failed;
	SDL_DestroySurface(surface);
	console_printf(FALSE, "Saved screenshot as %s", filename);
	return;

failed:
	console_printf(FALSE, "Screenshot failed: %.180s", SDL_GetError());
	if (surface)
		SDL_DestroySurface(surface);
}

#endif
static void write_screenshot(struct render_target_entry *target)
{
	const char *directory = *config_string("debug.screenshot_directory") ?
		config_string("debug.screenshot_directory") : NULL;
	unsigned long width = target->target.gl_width, height = target->target.gl_height;
	unsigned char *pixels;
	char path[512];
	FILE *file;
	unsigned long row;
	unsigned char header[54] = { 'B', 'M' };
	unsigned long image_size = width * height * 4;

	if (!directory)
		return;
	pixels = malloc(image_size);
	glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer_get(target->target.texture, 0));
	glReadPixels(0, 0, (GLsizei)width, (GLsizei)height, GL_BGRA, GL_UNSIGNED_BYTE, pixels);
	/* the display ignores destination alpha, which the game uses as scratch;
	image viewers would show it as transparency */
	for (row = 0; row < width * height; row++)
	{
#ifdef HALO_ANDROID
		unsigned char red = pixels[row * 4];

		pixels[row * 4] = pixels[row * 4 + 2];
		pixels[row * 4 + 2] = red;
#endif
		pixels[row * 4 + 3] = 0xff;
	}
	snprintf(path, sizeof(path), "%s/frame%05lu.bmp", directory, device.frame);
	file = fopen(path, "wb");
	if (file)
	{
		*(unsigned int *)(header + 2) = (unsigned int)(54 + image_size);
		*(unsigned int *)(header + 10) = 54;
		*(unsigned int *)(header + 14) = 40;
		*(int *)(header + 18) = (int)width;
		*(int *)(header + 22) = -(int)height; /* rows from the top, as read */
		*(unsigned short *)(header + 26) = 1;
		*(unsigned short *)(header + 28) = 32;
		*(unsigned int *)(header + 34) = (unsigned int)image_size;
		fwrite(header, 1, sizeof(header), file);
		for (row = 0; row < height; row++)
			fwrite(pixels + row * width * 4, 1, width * 4, file);
		fclose(file);
	}
	free(pixels);
}

#ifndef HALO_ANDROID
/* the GPU copies the counts of the previous frame's tests into their slots
(given by name: Mesa's GL thread waits for everything before a
glGetQueryObjectuiv, even one into a bound buffer). A copy right after each
test stopped the GPU until that test's draws were through, hundreds of times
a frame in The Library; a frame later the draws are long done, so the copies
do not wait. */
static void visibility_copy_batch(void)
{
	unsigned long i;

	if (!device.visibility_results)
		return;
	/* this frame's tests wait for the next present */
	device.visibility_batch ^= 1;
	for (i = 0; i < device.visibility_batches[device.visibility_batch].count; i++)
	{
		glGetQueryBufferObjectuiv(device.visibility_batches[device.visibility_batch].queries[i],
			device.visibility_results_buffer, GL_QUERY_RESULT,
			(GLintptr)(device.visibility_batches[device.visibility_batch].slots[i] * sizeof(GLuint)));
	}
	device.visibility_batches[device.visibility_batch].count = 0;
}

#endif

#ifndef HALO_ANDROID
/* The overlay's pacing: the viewer says when it last looked for an overlay
and how often it looks (bevy_bridge_overlay_viewer), and each frame starts
just soon enough to be shared before its next look. Drawn as often as the
display allowed, most frames were never shown and took GPU time from the
viewer's ray tracing (about a tenth of its GPU time, 2026-10-23). */
static Uint64 overlay_frame_started;
/* how long a frame takes from its start until its overlay is shared
(nanoseconds): any longer frame at once, a shorter one slowly */
static Uint64 overlay_frame_time;

/* the performance counter in microseconds, as the viewer reads it */
static unsigned long overlay_microseconds(void)
{
	Uint64 counter = SDL_GetPerformanceCounter();
	Uint64 frequency = SDL_GetPerformanceFrequency();

	return (unsigned long)((counter / frequency) * 1000000 + (counter % frequency) * 1000000 / frequency);
}

/* when the last overlay was shared (overlay_microseconds) */
static unsigned long overlay_shared_at;

static void overlay_shared(void)
{
	Uint64 took;

	overlay_shared_at = overlay_microseconds();
	if (!overlay_frame_started)
		return;
	took = SDL_GetTicksNS() - overlay_frame_started;
	/* (a hitch, such as a load, is forgotten within a few frames) */
	if (took > 50000000)
		took = 50000000;
	/* A frame far longer than the estimate (a hitch: a file written, a
	sound loaded) raises it to twice the estimate and a millisecond at most:
	taken whole, one frame of 11 ms against frames of 3 put the lead over
	the viewer's interval and turned the pacing off for 7 to 40 frames,
	which came back to back at 1 to 3 ms and were shown unevenly, a frame
	twice and then two steps at once: the Warthog seen to jump for a few
	frames (9 December 2026, docs/delta-time-plan.md). A longer load lasting
	several frames still raises it within a few (doubling each frame).
	HALO_BEVY_PACE_HITCH_CAP=0: the old, taken whole. */
	{
		static int cap = -1;

		if (cap < 0)
		{
			const char *value = getenv("HALO_BEVY_PACE_HITCH_CAP");

			cap = !(value && strcmp(value, "0") == 0);
		}
		if (cap && overlay_frame_time && took > 2 * overlay_frame_time + 1000000)
			took = 2 * overlay_frame_time + 1000000;
	}
	overlay_frame_time = took > overlay_frame_time ? took : overlay_frame_time - (overlay_frame_time - took) / 16;
}

/* whether the last overlay_pace waited (the frame timing's) */
static BOOL overlay_pace_waited;
/* the last overlay_pace's numbers (the frame trace's): the viewer's look
and interval, the lead and the wait, microseconds */
static unsigned long overlay_pace_looked, overlay_pace_interval, overlay_pace_lead;
static long overlay_pace_wait;

/* after a present: waits for the next frame's start */
static void overlay_pace(void)
{
	/* (and a little more, for the viewer's own timing) */
	const unsigned long margin = 2500;
	static int log = -1;
	static unsigned long frames;
	static Uint64 waited;
	unsigned long looked, interval, now, lead, next;
	long wait;
	int step;

	overlay_pace_waited = FALSE;
	overlay_pace_wait = 0;
	if (bevy_bridge_overlay_viewer(&looked, &interval) && interval <= 100000)
	{
		now = overlay_microseconds();
		lead = (unsigned long)(overlay_frame_time / 1000) + margin;
		overlay_pace_looked = looked;
		overlay_pace_interval = interval;
		overlay_pace_lead = lead;
		/* (not when the viewer has stopped looking: loading, or gone; nor
		when a frame takes longer than the viewer's: then frames come as fast
		as they can, and waiting would leave out every other look) */
		if ((long)(now - looked) >= 0 && now - looked < 100000 && lead < interval)
		{
			next = looked + interval;
			for (step = 0; step < 8 && (long)(next - lead - now) < 0; step++)
				next += interval;
			wait = (long)(next - lead - now);
			if (wait > 0 && wait <= (long)interval)
			{
				SDL_DelayPrecise((Uint64)wait * 1000);
				waited += (Uint64)wait;
				overlay_pace_waited = TRUE;
				overlay_pace_wait = wait;
			}
		}
		/* (HALO_BEVY_PACE_LOG: the pacing every 300 frames) */
		if (log < 0)
			log = getenv("HALO_BEVY_PACE_LOG") != NULL;
		if (log && ++frames == 300)
		{
			platform_log("overlay pacing: the viewer looks every %lu us; frames take %lu us; waited %lu us a frame",
				interval, (unsigned long)(overlay_frame_time / 1000), (unsigned long)(waited / frames));
			frames = 0;
			waited = 0;
		}
	}
	overlay_frame_started = SDL_GetTicksNS();
}

/* The frame timing: with the overlay on (the game run by the viewer), how
the time between frames was spent, over windows of 5 s, and a line in the
log for a window whose frames came under 0.9 of the rate the viewer looks
at them (once its looks are recent, not while the game held its ticks at a
load, nor in the window of a map load or the one after it); with
HALO_FRAME_TIMING_LOG=1, a line for every window, overlay or not. A frame
runs from the end of one present's pacing to the end of the next's; the
share is the overlay's readback and hand-over, the swap SDL_GL_SwapWindow,
the cap display.max_fps's wait after it, the pace wait overlay_pace's, and
the work the rest: the game's ticks and drawing. (The 13 November play on
b40 had the game's frames at a steady 60 a second against the viewer's 85
looks, which nothing in the log could explain.) */
#define FRAME_TIMING_WINDOW_NANOSECONDS 5000000000ULL

struct frame_timing_part
{
	Uint64 total;
	Uint64 longest;
};

static struct
{
	int enabled; /* -1 until first asked */
	int every_window;
	Uint64 window_started;
	Uint64 frame_started; /* 0 before the first frame */
	Uint64 share; /* this frame's, until it ends */
	unsigned long frames;
	unsigned long paced_frames;
	struct frame_timing_part frame, work, share_part, swap, cap, pace;
	BOOL held;
	BOOL loaded;
	BOOL after_load;
	BOOL map_loads_known;
	unsigned long map_loads;
} frame_timing = { -1 };

static BOOL frame_timing_on(void)
{
	if (frame_timing.enabled < 0)
	{
		const char *value = getenv("HALO_FRAME_TIMING_LOG");

		frame_timing.every_window = value && *value && strcmp(value, "0") != 0;
		frame_timing.enabled = frame_timing.every_window || overlay_enabled();
	}
	return frame_timing.enabled > 0;
}

/* the clock for the frame timing, or 0 when it is off */
static Uint64 frame_timing_now(void)
{
	return frame_timing_on() ? SDL_GetTicksNS() : 0;
}

static void frame_timing_add(struct frame_timing_part *part, Uint64 nanoseconds)
{
	part->total += nanoseconds;
	if (nanoseconds > part->longest)
		part->longest = nanoseconds;
}

static double frame_timing_mean(struct frame_timing_part const *part)
{
	return frame_timing.frames ? (double)part->total / (double)frame_timing.frames / 1e6 : 0.0;
}

static double frame_timing_longest(struct frame_timing_part const *part)
{
	return (double)part->longest / 1e6;
}

/* a window's end: its line, if it is to have one, and the next begun */
static void frame_timing_window(Uint64 now)
{
	double seconds = (double)(now - frame_timing.window_started) / 1e9;
	double rate = seconds > 0.0 ? (double)frame_timing.frames / seconds : 0.0;
	double looks = 0.0;
	unsigned long looked, interval;
	BOOL viewer_looking = FALSE, slow;

	if (bevy_bridge_overlay_viewer(&looked, &interval) && interval)
	{
		looks = 1e6 / (double)interval;
		viewer_looking = overlay_microseconds() - looked < 1000000;
	}
	slow = viewer_looking && rate < 0.9 * looks &&
		!frame_timing.held && !frame_timing.loaded && !frame_timing.after_load;
	if (frame_timing.frames && (slow || frame_timing.every_window))
	{
		const char *no_vsync = getenv("HALO_NO_VSYNC");
		int swap_interval;
		float refresh_rate;
		Uint64 cap_interval;

		platform_video_pacing(&swap_interval, &refresh_rate, &cap_interval);
		platform_log("frame timing: %.1f frames/s against the viewer's %.1f looks/s%s over %.1f s at tick %ld: "
			"frame %.2f ms (longest %.2f), work %.2f (%.2f), share %.2f (%.2f), swap %.2f (%.2f), "
			"cap %.2f (%.2f), pace wait %.2f (%.2f), %lu%% of frames paced; "
			"swap interval %d, display %.1f Hz, vsync %s%s%s, max_fps %ld (cap %.2f ms), interpolation %s%s%s%s",
			rate, looks, viewer_looking ? "" : " (not looking now)", seconds,
			game_time_initialized() ? game_time_get() : -1L,
			frame_timing_mean(&frame_timing.frame), frame_timing_longest(&frame_timing.frame),
			frame_timing_mean(&frame_timing.work), frame_timing_longest(&frame_timing.work),
			frame_timing_mean(&frame_timing.share_part), frame_timing_longest(&frame_timing.share_part),
			frame_timing_mean(&frame_timing.swap), frame_timing_longest(&frame_timing.swap),
			frame_timing_mean(&frame_timing.cap), frame_timing_longest(&frame_timing.cap),
			frame_timing_mean(&frame_timing.pace), frame_timing_longest(&frame_timing.pace),
			frame_timing.paced_frames * 100 / frame_timing.frames,
			swap_interval, (double)refresh_rate,
			config_boolean("display.vsync") ? "on" : "off",
			no_vsync && *no_vsync ? " (HALO_NO_VSYNC set)" : "",
			config_boolean("game.bevy_bridge_unsynced") ? " (the viewer's: game.bevy_bridge_unsynced)" : "",
			config_integer("display.max_fps"), (double)cap_interval / 1e6,
			halo_interpolation_enabled() ? "on" : "off",
			frame_timing.held ? "; held at a load" : "",
			frame_timing.loaded ? "; a map loaded" : "",
			frame_timing.after_load ? "; the first window after a load" : "");
	}
	frame_timing.after_load = frame_timing.loaded;
	frame_timing.held = FALSE;
	frame_timing.loaded = FALSE;
	frame_timing.frames = 0;
	frame_timing.paced_frames = 0;
	memset(&frame_timing.frame, 0, sizeof(frame_timing.frame));
	memset(&frame_timing.work, 0, sizeof(frame_timing.work));
	memset(&frame_timing.share_part, 0, sizeof(frame_timing.share_part));
	memset(&frame_timing.swap, 0, sizeof(frame_timing.swap));
	memset(&frame_timing.cap, 0, sizeof(frame_timing.cap));
	memset(&frame_timing.pace, 0, sizeof(frame_timing.pace));
	frame_timing.window_started = now;
}

/* which picture the last overlay_share shared (the frame trace's): 0 this
frame's, 1 or 2 one that many frames old, 9 the last committed one again, -1
the empty overlay or one read back at once */
static int overlay_share_late = -1;

/* HALO_FRAME_TRACE=<path>: a line a frame in that file, at the frame's end
(microseconds of the performance counter, as the viewer's trace reads it):
the frame's index, tick and interpolation fraction, when its overlay was
shared, when its swap began and ended, when its pacing ended (the next
frame's start), the pacing's numbers, and at the end `late`, which picture
the overlay shared (overlay_share_late: 0 this frame's, 1 or 2 one that many
frames old, 9 a repeat of the last one shared, -1 empty or read back at
once) */
static void frame_trace(Uint64 swap_started, Uint64 swap_ended)
{
	static int enabled = -1;
	static FILE *file;
	unsigned long index, tick, now;
	float fraction;
	Uint64 now_ns;

	if (enabled < 0)
	{
		const char *path = getenv("HALO_FRAME_TRACE");

		enabled = path && *path && (file = fopen(path, "w")) != NULL;
		if (enabled)
			setvbuf(file, NULL, _IOFBF, 1 << 16);
	}
	if (!enabled)
		return;
	now = overlay_microseconds();
	now_ns = SDL_GetTicksNS();
	index = bevy_bridge_frame_trace(&tick, &fraction);
	fprintf(file, "G %lu %lu %.4f shared %lu swap %ld %ld end %lu looked %lu interval %lu lead %lu wait %ld late %d\n",
		index, tick, (double)fraction, overlay_shared_at,
		swap_started ? (long)((now_ns - swap_started) / 1000) : -1,
		swap_ended ? (long)((now_ns - swap_ended) / 1000) : -1,
		now, overlay_pace_looked, overlay_pace_interval, overlay_pace_lead, overlay_pace_wait,
		overlay_share_late);
}

/* HALO_FRAME_PARTS_LOG=<path>: where a frame's time went (the Warthog's
jumps of 9 December 2026: a game frame of 73 ms left the overlay's pacing
off for a tenth of a second). main.c and render.c mark the end of each part
(bevy_bridge.h's _frame_part_*); a part not reached in a frame counts 0,
its time going to the next part marked. A line in that file for each frame
whose work (every part but the start and the present) is over HALO_FRAME_PARTS_LOG_MS
(default 8; 0 for every frame): `F <performance counter at the frame's end,
microseconds, as HALO_FRAME_TRACE's> <frame index> <tick> <fraction> work
<ms> present <ms>` and each part's milliseconds by name; and every 5 s a
`S` line: the frames, the work's mean and longest, and how many were over. */
static struct
{
	int enabled; /* -1 until first asked */
	FILE *file;
	double threshold_ms;
	Uint64 last; /* the last mark */
	Uint64 parts[NUMBER_OF_FRAME_PARTS];
	BOOL started;
	Uint64 window_started;
	unsigned long window_frames, window_over;
	double window_work, window_longest;
	struct
	{
		char const *name;
		Uint64 total;
		unsigned long count;
	} sections[48];
	int section_count;
} frame_parts = { -1 };

unsigned long long frame_parts_clock(void)
{
	return frame_parts.enabled > 0 ? SDL_GetTicksNS() : 0;
}

void frame_parts_section(char const *name, unsigned long long started)
{
	Uint64 now;
	int index;

	if (frame_parts.enabled <= 0 || !started)
		return;
	now = SDL_GetTicksNS();
	for (index = 0; index < frame_parts.section_count; index++)
	{
		if (frame_parts.sections[index].name == name || strcmp(frame_parts.sections[index].name, name) == 0)
			break;
	}
	if (index == frame_parts.section_count)
	{
		if (index == (int)(sizeof(frame_parts.sections) / sizeof(frame_parts.sections[0])))
			return;
		frame_parts.sections[index].name = name;
		frame_parts.sections[index].total = 0;
		frame_parts.sections[index].count = 0;
		frame_parts.section_count++;
	}
	frame_parts.sections[index].total += now - (Uint64)started;
	frame_parts.sections[index].count++;
}

static void frame_parts_write(void)
{
	static char const *const names[NUMBER_OF_FRAME_PARTS] =
	{
		"start", "input", "simulation", "camera", "sound", "draw", "export", "render", "present"
	};
	double work = 0.0;
	unsigned long tick, index;
	float fraction;
	int part;

	for (part = _frame_part_input; part < _frame_part_present; part++)
		work += (double)frame_parts.parts[part] / 1e6;
	/* (the time from the last present to the frame's start, `start`, is
	listed but not work: it is main.c's 10 ms sleep a frame while the viewer
	holds a new map's ticks) */
	frame_parts.window_frames++;
	frame_parts.window_work += work;
	if (work > frame_parts.window_longest)
		frame_parts.window_longest = work;
	if (work > frame_parts.threshold_ms)
	{
		frame_parts.window_over++;
		index = bevy_bridge_frame_trace(&tick, &fraction);
		fprintf(frame_parts.file, "F %lu %lu %lu %.4f work %.3f present %.3f", overlay_microseconds(), index, tick,
			(double)fraction, work, (double)frame_parts.parts[_frame_part_present] / 1e6);
		for (part = 0; part < _frame_part_present; part++)
			fprintf(frame_parts.file, " %s %.3f", names[part], (double)frame_parts.parts[part] / 1e6);
		/* (the sections of 0.05 ms or more, with their calls) */
		fputs(" |", frame_parts.file);
		for (part = 0; part < frame_parts.section_count; part++)
		{
			if (frame_parts.sections[part].total >= 50000)
				fprintf(frame_parts.file, " %s %.3f/%lu", frame_parts.sections[part].name,
					(double)frame_parts.sections[part].total / 1e6, frame_parts.sections[part].count);
		}
		fputc('\n', frame_parts.file);
	}
	if (frame_parts.last - frame_parts.window_started >= 5000000000ULL)
	{
		if (frame_parts.window_frames)
			fprintf(frame_parts.file, "S %lu frames %lu work mean %.3f longest %.3f over %lu\n", overlay_microseconds(),
				frame_parts.window_frames, frame_parts.window_work / (double)frame_parts.window_frames,
				frame_parts.window_longest, frame_parts.window_over);
		fflush(frame_parts.file);
		frame_parts.window_started = frame_parts.last;
		frame_parts.window_frames = 0;
		frame_parts.window_over = 0;
		frame_parts.window_work = 0.0;
		frame_parts.window_longest = 0.0;
	}
}

void frame_parts_mark(int part)
{
	Uint64 now;

	if (frame_parts.enabled < 0)
	{
		const char *path = getenv("HALO_FRAME_PARTS_LOG");
		const char *threshold = getenv("HALO_FRAME_PARTS_LOG_MS");

		frame_parts.enabled = path && *path && (frame_parts.file = fopen(path, "w")) != NULL;
		frame_parts.threshold_ms = threshold && *threshold ? atof(threshold) : 8.0;
		if (frame_parts.enabled)
			setvbuf(frame_parts.file, NULL, _IOFBF, 1 << 16);
	}
	/* (testing: HALO_BEVY_PACE_TEST_HITCH=<ms>,<seconds>: a frame every
	that many seconds made that much longer at its drawing's end, a hitch
	for the overlay's pacing to meet: HALO_BEVY_PACE_HITCH_CAP) */
	if (part == _frame_part_render)
	{
		static int test = -1;
		static double test_ms, test_seconds;
		static Uint64 test_last;

		if (test < 0)
		{
			const char *value = getenv("HALO_BEVY_PACE_TEST_HITCH");

			test = value && sscanf(value, "%lf,%lf", &test_ms, &test_seconds) == 2 && test_ms > 0.0 && test_seconds > 0.0;
		}
		if (test)
		{
			Uint64 clock = SDL_GetTicksNS();

			if (!test_last)
				test_last = clock;
			else if ((double)(clock - test_last) >= test_seconds * 1e9)
			{
				test_last = clock;
				SDL_DelayPrecise((Uint64)(test_ms * 1e6));
			}
		}
	}
	if (!frame_parts.enabled || part < 0 || part >= NUMBER_OF_FRAME_PARTS)
		return;
	now = SDL_GetTicksNS();
	if (part == _frame_part_start)
	{
		if (frame_parts.started)
			frame_parts_write();
		else
			frame_parts.window_started = now;
		memset(frame_parts.parts, 0, sizeof(frame_parts.parts));
		frame_parts.section_count = 0;
		frame_parts.started = TRUE;
	}
	if (frame_parts.started && frame_parts.last)
		frame_parts.parts[part] += now - frame_parts.last;
	frame_parts.last = now;
}

/* a frame's end, after the present's swap (begun and ended at the times
given, 0 with the timing off) and pacing */
static void frame_timing_frame(Uint64 swap_started, Uint64 swap_ended)
{
	Uint64 now, cap, swap, pace, share, used;
	unsigned long map_loads;

	if (!swap_started)
		return;
	now = SDL_GetTicksNS();
	cap = platform_video_cap_delay();
	swap = swap_ended - swap_started;
	swap = swap > cap ? swap - cap : 0;
	pace = now - swap_ended;
	share = frame_timing.share;
	frame_timing.share = 0;
	if (bevy_bridge_frame_timing_hold(&map_loads))
		frame_timing.held = TRUE;
	if (frame_timing.map_loads_known && map_loads != frame_timing.map_loads)
		frame_timing.loaded = TRUE;
	frame_timing.map_loads = map_loads;
	frame_timing.map_loads_known = TRUE;
	if (!frame_timing.frame_started)
	{
		frame_timing.frame_started = now;
		frame_timing.window_started = now;
		return;
	}
	frame_timing_add(&frame_timing.frame, now - frame_timing.frame_started);
	used = share + swap + cap + pace;
	frame_timing_add(&frame_timing.work, now - frame_timing.frame_started > used ?
		now - frame_timing.frame_started - used : 0);
	frame_timing_add(&frame_timing.share_part, share);
	frame_timing_add(&frame_timing.swap, swap);
	frame_timing_add(&frame_timing.cap, cap);
	frame_timing_add(&frame_timing.pace, pace);
	frame_timing.frames++;
	if (overlay_pace_waited)
		frame_timing.paced_frames++;
	frame_timing.frame_started = now;
	if (now - frame_timing.window_started >= FRAME_TIMING_WINDOW_NANOSECONDS)
		frame_timing_window(now);
}


/* The overlay is read back without stalling on the GPU. Read straight into
the shared memory, glReadPixels waits for everything drawn before it, and
with the viewer's ray tracing on the same GPU that took 2 ms a frame on
average at 2560x1440 and stalled 6 to 13 ms on 2 to 4% of frames, each stall
making the viewer show a game frame twice and then skip one (stutter whenever
anything is in the overlay). So each frame's picture goes into one of a few
pixel pack buffers with a fence after it, and by default the frame waits up
to 4 ms (HALO_BEVY_OVERLAY_WAIT, microseconds, 4000) for its own picture;
with the realtime GPU priority (sdl_platform.c platform_gpu_priority) it
comes in under 3 and every frame shares its own. A frame whose read back is
later than that shares the newest finished older picture, else the picture
last shared again, and only with nothing to show at all (the first drawn
frame) does it wait for its own however long. HALO_BEVY_OVERLAY_WAIT=0 never
waits: always the frame before's, measured, so overlay content such as
grass trails the world by a game frame. An empty overlay
frees every buffer, so no older picture comes back after it, and a buffer is
only ever a source while it is newer than the picture last shared.
HALO_BEVY_OVERLAY_SYNC=1 the old synchronous read. The GL context is
made once (platform_video_initialize) and never made again, so the buffers
live as long as the game. */
#define OVERLAY_PACK_SLOTS 3

struct overlay_pack_slot
{
	GLuint buffer;
	/* bytes allocated */
	unsigned long size;
	/* the picture's size */
	unsigned long width, height;
	/* NULL: free */
	GLsync fence;
	/* the order the read backs were started in */
	unsigned long serial;
};

static struct overlay_pack_slot overlay_pack_slots[OVERLAY_PACK_SLOTS];
static unsigned long overlay_pack_serial;

static void overlay_pack_free(struct overlay_pack_slot *slot)
{
	if (slot->fence)
	{
		glDeleteSync(slot->fence);
		slot->fence = NULL;
	}
}

static void overlay_pack_free_all(void)
{
	int i;

	for (i = 0; i < OVERLAY_PACK_SLOTS; i++)
		overlay_pack_free(&overlay_pack_slots[i]);
}

/* frees the slot started at serial and every one older */
static void overlay_pack_free_through(unsigned long serial)
{
	int i;

	for (i = 0; i < OVERLAY_PACK_SLOTS; i++)
	{
		if (overlay_pack_slots[i].fence && overlay_pack_slots[i].serial <= serial)
			overlay_pack_free(&overlay_pack_slots[i]);
	}
}

/* whether the slot's read back is done within the timeout (nanoseconds) */
static BOOL overlay_pack_done(struct overlay_pack_slot *slot, GLbitfield flags, GLuint64 timeout)
{
	GLenum result = glClientWaitSync(slot->fence, flags, timeout);

	return result == GL_ALREADY_SIGNALED || result == GL_CONDITION_SATISFIED;
}

/* waits for the slot's read back however long it takes; FALSE on failure */
static BOOL overlay_pack_wait(struct overlay_pack_slot *slot)
{
	GLenum result;

	do
		result = glClientWaitSync(slot->fence, GL_SYNC_FLUSH_COMMANDS_BIT, 100000000);
	while (result == GL_TIMEOUT_EXPIRED);
	return result == GL_ALREADY_SIGNALED || result == GL_CONDITION_SATISFIED;
}

/* copies the slot's picture into pixels (leaves the slot's buffer bound to
GL_PIXEL_PACK_BUFFER); FALSE if it cannot be mapped */
static BOOL overlay_pack_copy(struct overlay_pack_slot *slot, unsigned char *pixels)
{
	void *mapped;

	glBindBuffer(GL_PIXEL_PACK_BUFFER, slot->buffer);
	mapped = glMapBufferRange(GL_PIXEL_PACK_BUFFER, 0, (GLsizeiptr)slot->size, GL_MAP_READ_BIT);
	if (!mapped)
		return FALSE;
	memcpy(pixels, mapped, slot->size);
	return glUnmapBuffer(GL_PIXEL_PACK_BUFFER) == GL_TRUE;
}

/* how long a frame waits for its own overlay (HALO_BEVY_OVERLAY_WAIT,
microseconds, 4000 by default, 0 to 20000) */
static unsigned long overlay_wait_microseconds(void)
{
	static long wait = -1;

	if (wait < 0)
	{
		const char *value = getenv("HALO_BEVY_OVERLAY_WAIT");

		wait = value && *value ? atol(value) : 4000;
		wait = wait < 0 ? 0 : wait > 20000 ? 20000 : wait;
	}
	return (unsigned long)wait;
}

/* the picture in the bound read framebuffer into pixels, which the overlay
shares, through the slots (the pack state set up: alignment 4, row length
0; leaves GL_PIXEL_PACK_BUFFER bound to something the caller restores) */
static void overlay_share_async(unsigned long width, unsigned long height, unsigned char *pixels)
{
	unsigned long wait = overlay_wait_microseconds();
	struct overlay_pack_slot *slot = NULL, *source = NULL, *candidate;
	unsigned long size = width * height * 4;
	unsigned char const *last;
	int i;

	/* a picture of another size is never a source */
	for (i = 0; i < OVERLAY_PACK_SLOTS; i++)
	{
		candidate = &overlay_pack_slots[i];
		if (candidate->fence && (candidate->width != width || candidate->height != height))
			overlay_pack_free(candidate);
	}
	/* a free slot, else the oldest pending one */
	for (i = 0; i < OVERLAY_PACK_SLOTS; i++)
	{
		candidate = &overlay_pack_slots[i];
		if (!candidate->fence)
		{
			slot = candidate;
			break;
		}
		if (!slot || candidate->serial < slot->serial)
			slot = candidate;
	}
	overlay_pack_free(slot);
	if (!slot->buffer)
		glGenBuffers(1, &slot->buffer);
	glBindBuffer(GL_PIXEL_PACK_BUFFER, slot->buffer);
	if (slot->size != size)
	{
		glBufferData(GL_PIXEL_PACK_BUFFER, (GLsizeiptr)size, NULL, GL_STREAM_READ);
		slot->size = size;
	}
	/* (row 0 of the render target is the top of the picture, as the
	overlay's is) */
	glReadPixels(0, 0, (GLsizei)width, (GLsizei)height, GL_RGBA, GL_UNSIGNED_BYTE, (void *)0);
	slot->fence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
	slot->width = width;
	slot->height = height;
	slot->serial = ++overlay_pack_serial;
	glFlush();
	if (slot->fence)
	{
		/* this frame's, else the newest older one done */
		if (overlay_pack_done(slot, GL_SYNC_FLUSH_COMMANDS_BIT, (GLuint64)wait * 1000))
			source = slot;
		else
		{
			for (i = 0; i < OVERLAY_PACK_SLOTS; i++)
			{
				candidate = &overlay_pack_slots[i];
				if (candidate != slot && candidate->fence && (!source || candidate->serial > source->serial) &&
					overlay_pack_done(candidate, 0, 0))
				{
					source = candidate;
				}
			}
		}
		if (source)
		{
			BOOL copied = overlay_pack_copy(source, pixels);

			overlay_pack_free_through(source->serial);
			if (copied)
			{
				overlay_share_late = (int)(slot->serial - source->serial);
				return;
			}
		}
		/* the picture last shared again */
		last = bevy_bridge_overlay_last(width, height);
		if (last)
		{
			memcpy(pixels, last, size);
			overlay_share_late = 9;
			return;
		}
		/* nothing to show: this frame's, however long it takes */
		if (slot->fence && overlay_pack_wait(slot) && overlay_pack_copy(slot, pixels))
		{
			overlay_pack_free_through(slot->serial);
			overlay_share_late = 0;
			return;
		}
	}
	/* (no fence or no map: at once, as HALO_BEVY_OVERLAY_SYNC; nothing
	pending is then newer than what is shared) */
	overlay_pack_free_all();
	glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
	glReadPixels(0, 0, (GLsizei)width, (GLsizei)height, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
	overlay_share_late = -1;
}

#ifdef _WIN32
/* The overlay through textures both sides hold (protocol 56,
bevy_bridge_protocol.h struct bevy_bridge_overlay_shared): the viewer makes
BEVY_BRIDGE_OVERLAY_SHARED_SLOTS textures of the overlay's size in Vulkan and
duplicates their memory's handles into this process; they are imported here
(GL_EXT_memory_object_win32) and each frame's picture is copied into one on
the GPU and named in the overlay's header, in place of the read back, the
copy into the shared memory and the viewer's upload (0.65 ms a frame at
2560x1440 in b40's corridor, docs/overlay-sharing.md). There is no semaphore
between the two APIs: the copy's fence says the picture is complete before
it is named, and the viewer's mask of the slots it may still be drawing from
(held) keeps every copy off them, nor does a copy go into either of the last
two slots named, whose headers the viewer may have read without yet saying
so. A frame waits for its copy as overlay_share_async waits for its read
back. Whenever a slot cannot be had (no set, a set of another size, every
slot held) the frame goes the old way. HALO_BEVY_OVERLAY_SHARED=0 imports
nothing (each set refused, the pixels as before);
HALO_BEVY_OVERLAY_SHARED_CHECK=1 fills with magenta, before each copy, every
slot the rule says the viewer is not drawing from (the copy's own among
them), so a picture drawn from one of those shows magenta: a tear detector
for the held rule. =2 breaks the rule to show the detector can fail: the
slots held and the last two named are filled too. =3 fills nothing and
leaves the copy out (a slot is named with whatever it held): what the copy
costs, by the frame's time without it.

Without the copy (HALO_BEVY_OVERLAY_SHARED_DRAW=1; not the default, the copy
measured at 0.025 ms of the game's GPU time a frame at 2560x1440 and
nothing of the viewer's frame, docs/overlay-sharing.md): each slot also has a GL_RGBA8 view of its texture
(glTextureView, the same bytes as the copy's), and at the end of each
present, after the share, the swap and the pace, a slot for the next frame
is chosen by the copy's rule (overlay_slots_redirect: not held, not one of
the last two named; one with no picture waiting to be named first, else the
oldest waiting, which is then never named) and the back buffer's texture
becomes its view, so the frame is drawn straight into it and at its end
there is only the fence, the flush, the wait and the naming
(overlay_slots_share). A slot drawn into has no fence until its frame ends,
so it is never named for an older picture while it is drawn into. With its
own texture the back buffer kept whatever a frame did not draw over; drawn
into another slot each frame, a frame starts from the picture of the frame
before unless its first use of the back buffer clears all of it
(back_buffer_used, a copy counted as carried). Whenever no slot is free
then, no set of the back buffer's size is imported or the views could not
be made, the back buffer has its own texture back and the frame goes by the
copy; it has it back too before any set is deleted
(overlay_slots_unredirect). Without HALO_BEVY_OVERLAY_SHARED_DRAW=1 no frame
is drawn into a slot: the copy alone. With the check, the fill is made as the
next frame's slot is chosen, that slot among those filled, so a frame that
neither clears nor carries shows magenta. */
void platform_handle_close(unsigned long handle);

struct overlay_slot
{
	GLuint memory;
	GLuint texture;
	/* the texture as GL_RGBA8 (0 none), which the back buffer is drawn
	into */
	GLuint view;
	/* the copy's fence while the picture in it is newer than the one last
	shared and may yet be shared, else NULL */
	GLsync fence;
	/* the order the copies were started in */
	unsigned long serial;
};

static struct
{
	/* -1 until first asked, 0 off (the switch, or the driver lacks the
	extensions), 1 on */
	int enabled;
	/* HALO_BEVY_OVERLAY_SHARED_CHECK */
	int check;
	/* the last set looked at, imported or refused; the one imported (0
	none) and its size */
	unsigned long seen;
	unsigned long imported;
	unsigned long width, height;
	struct overlay_slot slots[BEVY_BRIDGE_OVERLAY_SHARED_SLOTS];
	unsigned long copies;
	/* the last two slots named, the latest first (-1 none), and whether the
	latest may be named again (not after an empty overlay) */
	int published[2];
	BOOL republish;
	BOOL no_slot_logged;
	/* HALO_BEVY_OVERLAY_SHARED_DRAW (0 unless it is set and not 0); whether
	the set's views were made; the set whose first frame drawn in place was
	logged; the reasons for not drawing in place logged (a bit each) */
	int draw;
	BOOL views;
	unsigned long drawn_logged;
	unsigned int draw_refusals_logged;
} overlay_slots = { -1 };

static BOOL overlay_slots_on(void)
{
	if (overlay_slots.enabled < 0)
	{
		const char *value = getenv("HALO_BEVY_OVERLAY_SHARED");
		const char *check = getenv("HALO_BEVY_OVERLAY_SHARED_CHECK");

		const char *draw = getenv("HALO_BEVY_OVERLAY_SHARED_DRAW");

		overlay_slots.check = check ? atoi(check) : 0;
		overlay_slots.draw = draw && *draw && strcmp(draw, "0") != 0;
		overlay_slots.published[0] = overlay_slots.published[1] = -1;
		if (value && strcmp(value, "0") == 0)
			overlay_slots.enabled = 0;
		else if (!glCreateTextures || !glCreateMemoryObjectsEXT || !glDeleteMemoryObjectsEXT ||
			!glMemoryObjectParameterivEXT || !glImportMemoryWin32HandleEXT || !glTextureStorageMem2DEXT ||
			!SDL_GL_ExtensionSupported("GL_EXT_memory_object") ||
			!SDL_GL_ExtensionSupported("GL_EXT_memory_object_win32"))
		{
			platform_log("overlay: shared textures unavailable: the driver lacks GL_EXT_memory_object_win32");
			overlay_slots.enabled = 0;
		}
		else
			overlay_slots.enabled = 1;
	}
	return overlay_slots.enabled > 0;
}

/* the pictures copied and not shared are passed over: none is shared
after what was shared since (an empty overlay, or a frame of pixels) */
static void overlay_slots_pass(void)
{
	int i;

	for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
	{
		if (overlay_slots.slots[i].fence)
		{
			glDeleteSync(overlay_slots.slots[i].fence);
			overlay_slots.slots[i].fence = NULL;
		}
	}
	overlay_slots.republish = FALSE;
}

/* the back buffer's own texture back, holding the picture it would have
had: the slot's it was drawn into, or with that frame's picture not yet
carried, the one before */
static void overlay_slots_unredirect(void)
{
	struct render_target_entry *entry = back_buffer_redirect.entry;
	GLuint source;

	if (!entry)
		return;
	source = back_buffer_redirect.carry ? back_buffer_redirect.previous : entry->target.texture;
	if (source && source != back_buffer_redirect.own)
	{
		glCopyImageSubData(source, GL_TEXTURE_2D, 0, 0, 0, 0, back_buffer_redirect.own, GL_TEXTURE_2D, 0, 0, 0, 0,
			(GLsizei)entry->target.gl_width, (GLsizei)entry->target.gl_height, 1);
	}
	entry->target.texture = back_buffer_redirect.own;
	back_buffer_redirect.entry = NULL;
	back_buffer_redirect.carry = FALSE;
	xgpu_gl_state_invalidate();
}

/* a reason the back buffer is not drawn into a slot, logged once */
static void overlay_slots_draw_refused(unsigned int reason, const char *text)
{
	if (overlay_slots.draw_refusals_logged & reason)
		return;
	overlay_slots.draw_refusals_logged |= reason;
	platform_log("overlay: not drawn into the shared textures: %s", text);
}

/* the set imported, if any, deleted (GL keeps what a copy in flight uses
until it is done), the back buffer given its own texture back first and
the views' framebuffers deleted with them */
static void overlay_slots_release(void)
{
	int i;

	overlay_slots_unredirect();
	overlay_slots_pass();
	for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
	{
		struct overlay_slot *slot = &overlay_slots.slots[i];

		if (slot->view)
		{
			framebuffers_forget(slot->view);
			glDeleteTextures(1, &slot->view);
		}
		slot->view = 0;
		if (slot->texture)
			glDeleteTextures(1, &slot->texture);
		if (slot->memory)
			glDeleteMemoryObjectsEXT(1, &slot->memory);
		slot->texture = 0;
		slot->memory = 0;
	}
	overlay_slots.imported = 0;
	overlay_slots.views = FALSE;
	overlay_slots.published[0] = overlay_slots.published[1] = -1;
}

/* the set's textures imported; the GL error (GL_NO_ERROR on success, and
GL_INVALID_VALUE for an object not made) */
static GLenum overlay_slots_import(struct bevy_bridge_overlay_shared const *set)
{
	GLuint64 size = (GLuint64)set->allocation_size_low | (GLuint64)set->allocation_size_high << 32;
	GLenum type = set->handle_type == BEVY_BRIDGE_OVERLAY_HANDLE_D3D11 ?
		GL_HANDLE_TYPE_D3D11_IMAGE_EXT : GL_HANDLE_TYPE_OPAQUE_WIN32_EXT;
	GLenum error = GL_NO_ERROR;
	int i;

	/* (errors left from before are not this one's) */
	for (i = 0; i < 16 && glGetError() != GL_NO_ERROR; i++)
		;
	for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS && error == GL_NO_ERROR; i++)
	{
		struct overlay_slot *slot = &overlay_slots.slots[i];
		GLint dedicated = GL_TRUE;

		glCreateMemoryObjectsEXT(1, &slot->memory);
		if (set->dedicated)
			glMemoryObjectParameterivEXT(slot->memory, GL_DEDICATED_MEMORY_OBJECT_EXT, &dedicated);
		glImportMemoryWin32HandleEXT(slot->memory, size, type, (void *)(ULONG_PTR)set->handles[i]);
		glCreateTextures(GL_TEXTURE_2D, 1, &slot->texture);
		/* (the viewer's image is R8G8B8A8_SRGB: the bytes are the picture's
		as the overlay shares them, display-encoded) */
		glTextureStorageMem2DEXT(slot->texture, 1, GL_SRGB8_ALPHA8, (GLsizei)set->width, (GLsizei)set->height,
			slot->memory, 0);
		error = glGetError();
		if (error == GL_NO_ERROR && (!slot->memory || !slot->texture))
			error = GL_INVALID_VALUE;
	}
	return error;
}

/* the set's GL_RGBA8 views made (HALO_BEVY_OVERLAY_SHARED_DRAW=1), for the
back buffer to be drawn into; none without the switch, and none, with the
reason logged, if one cannot be made */
static void overlay_slots_make_views(void)
{
	GLenum error = GL_NO_ERROR;
	int i;

	overlay_slots.views = FALSE;
	if (!overlay_slots.draw)
		return;
	if (!glTextureView)
	{
		overlay_slots_draw_refused(2, "the driver lacks glTextureView");
		return;
	}
	for (i = 0; i < 16 && glGetError() != GL_NO_ERROR; i++)
		;
	for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS && error == GL_NO_ERROR; i++)
	{
		struct overlay_slot *slot = &overlay_slots.slots[i];

		/* (a name never bound: glTextureView gives it its target) */
		glGenTextures(1, &slot->view);
		glTextureView(slot->view, GL_TEXTURE_2D, slot->texture, GL_RGBA8, 0, 1, 0, 1);
		error = glGetError();
		if (error == GL_NO_ERROR && !slot->view)
			error = GL_INVALID_VALUE;
	}
	if (error != GL_NO_ERROR)
	{
		char text[96];

		for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
		{
			if (overlay_slots.slots[i].view)
				glDeleteTextures(1, &overlay_slots.slots[i].view);
			overlay_slots.slots[i].view = 0;
		}
		snprintf(text, sizeof(text), "no GL_RGBA8 view of a slot (GL error 0x%04x)", (unsigned int)error);
		overlay_slots_draw_refused(4, text);
		return;
	}
	overlay_slots.views = TRUE;
}

/* a new set from the viewer imported (or refused) and its handles closed;
TRUE while a set of this size is imported */
static BOOL overlay_slots_ready(unsigned long width, unsigned long height)
{
	struct bevy_bridge_overlay_shared set;

	if (bevy_bridge_overlay_shared_set(overlay_slots.seen, &set))
	{
		const char *reason = NULL;
		GLenum error = GL_NO_ERROR;
		int i;

		overlay_slots.seen = set.serial;
		overlay_slots_release();
		if (!overlay_slots_on())
			reason = "off";
		else if (set.handle_type != BEVY_BRIDGE_OVERLAY_HANDLE_OPAQUE_WIN32 &&
			set.handle_type != BEVY_BRIDGE_OVERLAY_HANDLE_D3D11)
		{
			reason = "an unknown kind of handle";
		}
		else if (!set.width || !set.height || set.width > 16384 || set.height > 16384)
			reason = "an impossible size";
		else if ((error = overlay_slots_import(&set)) != GL_NO_ERROR)
			reason = "the import failed";
		/* (the GL does not take the handles: they are closed whatever
		happened) */
		for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
			platform_handle_close(set.handles[i]);
		if (reason)
		{
			overlay_slots_release();
			if (overlay_slots.enabled != 0 || error != GL_NO_ERROR)
				platform_log("overlay: shared textures refused, serial %lu: %s (GL error 0x%04x)", set.serial, reason,
					(unsigned int)error);
		}
		else
		{
			overlay_slots.imported = set.serial;
			overlay_slots.width = set.width;
			overlay_slots.height = set.height;
			overlay_slots.no_slot_logged = FALSE;
			platform_log("overlay: shared textures imported, %d slots of %lux%lu, serial %lu (%s handles%s)",
				BEVY_BRIDGE_OVERLAY_SHARED_SLOTS, set.width, set.height, set.serial,
				set.handle_type == BEVY_BRIDGE_OVERLAY_HANDLE_D3D11 ? "D3D11" : "opaque",
				set.dedicated ? ", dedicated" : "");
			overlay_slots_make_views();
		}
		bevy_bridge_overlay_shared_answer(set.serial, reason == NULL);
	}
	return overlay_slots.imported && overlay_slots.width == width && overlay_slots.height == height;
}

/* whether the slot's copy is done within the timeout (nanoseconds) */
static BOOL overlay_slot_done(struct overlay_slot *slot, GLbitfield flags, GLuint64 timeout)
{
	GLenum result = glClientWaitSync(slot->fence, flags, timeout);

	return result == GL_ALREADY_SIGNALED || result == GL_CONDITION_SATISFIED;
}

/* the slot whose view the target is drawn into, else -1 */
static int overlay_slots_drawn_into(struct render_target_entry *target)
{
	int i;

	if (back_buffer_redirect.entry != target)
		return -1;
	for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
	{
		if (overlay_slots.slots[i].view && overlay_slots.slots[i].view == target->target.texture)
			return i;
	}
	return -1;
}

/* the target's picture shared through a slot (bevy_bridge_overlay_begin
called, the set ready at this size): drawn into one already
(overlay_slots_redirect), that one, else copied into a free one; FALSE when
no slot is free or the picture could not be waited for, and the pixels are
then shared as before */
static BOOL overlay_slots_share(struct render_target_entry *target, unsigned long width, unsigned long height)
{
	static const GLubyte magenta[4] = { 255, 0, 255, 255 };
	unsigned long held = bevy_bridge_overlay_shared_held();
	unsigned long wait = overlay_wait_microseconds();
	struct overlay_slot *slot, *candidate;
	int i, index = overlay_slots_drawn_into(target), source = -1;

	/* drawn into a slot: chosen by the rule below as the frame began, and
	without a fence since, so no choice, no fill and no copy */
	if (index >= 0)
	{
		slot = &overlay_slots.slots[index];
		if (slot->fence)
		{
			glDeleteSync(slot->fence);
			slot->fence = NULL;
		}
		goto fence;
	}
	/* a slot the viewer is not drawing from and not one of the last two
	named; a free one first, else the oldest one copied and not shared */
	for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
	{
		candidate = &overlay_slots.slots[i];
		if (((held >> i) & 1) || i == overlay_slots.published[0] || i == overlay_slots.published[1])
			continue;
		if (!candidate->fence)
		{
			index = i;
			break;
		}
		if (index < 0 || candidate->serial < overlay_slots.slots[index].serial)
			index = i;
	}
	if (index < 0)
	{
		draw_log.overlay_no_slot++;
		if (!overlay_slots.no_slot_logged)
		{
			platform_log("overlay: no shared texture free (held 0x%02lx), a frame of pixels", held);
			overlay_slots.no_slot_logged = TRUE;
		}
		return FALSE;
	}
	slot = &overlay_slots.slots[index];
	if (slot->fence)
	{
		glDeleteSync(slot->fence);
		slot->fence = NULL;
	}
	if (overlay_slots.check && overlay_slots.check < 3 && glClearTexImage)
	{
		/* (a copy done and not yet shared is left: it may be named next) */
		for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
		{
			candidate = &overlay_slots.slots[i];
			if (i != index && candidate->fence)
				continue;
			if (i != index && overlay_slots.check < 2 &&
				(((held >> i) & 1) || i == overlay_slots.published[0] || i == overlay_slots.published[1]))
			{
				continue;
			}
			glClearTexImage(candidate->texture, 0, GL_RGBA, GL_UNSIGNED_BYTE, magenta);
		}
		glFlush();
	}
	/* texel for texel: the target's GL_RGBA8 and the slot's GL_SRGB8_ALPHA8
	are of one size class, so the bytes go as they are, row 0 (the top of
	the picture) to row 0, the bytes glReadPixels read */
	if (overlay_slots.check != 3)
	{
		glCopyImageSubData(target->target.texture, GL_TEXTURE_2D, 0, 0, 0, 0,
			slot->texture, GL_TEXTURE_2D, 0, 0, 0, 0, (GLsizei)width, (GLsizei)height, 1);
	}
fence:
	slot->fence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
	slot->serial = ++overlay_slots.copies;
	glFlush();
	if (!slot->fence)
	{
		/* (no fence: this frame's once the GL is done) */
		glFinish();
		source = index;
		overlay_share_late = -1;
	}
	/* this frame's, else the newest older one done, else the one last
	named again, else this frame's however long it takes */
	else if (overlay_slot_done(slot, GL_SYNC_FLUSH_COMMANDS_BIT, (GLuint64)wait * 1000))
	{
		source = index;
		overlay_share_late = 0;
	}
	else
	{
		for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
		{
			candidate = &overlay_slots.slots[i];
			if (i != index && candidate->fence &&
				(source < 0 || candidate->serial > overlay_slots.slots[source].serial) &&
				overlay_slot_done(candidate, 0, 0))
			{
				source = i;
			}
		}
		if (source >= 0)
			overlay_share_late = (int)(slot->serial - overlay_slots.slots[source].serial);
		else if (overlay_slots.republish && overlay_slots.published[0] >= 0)
		{
			bevy_bridge_overlay_mark_shared(overlay_slots.imported, (unsigned long)overlay_slots.published[0]);
			overlay_share_late = 9;
			overlay_pack_free_all();
			return TRUE;
		}
		else
		{
			GLenum result;

			do
				result = glClientWaitSync(slot->fence, GL_SYNC_FLUSH_COMMANDS_BIT, 100000000);
			while (result == GL_TIMEOUT_EXPIRED);
			if (result != GL_ALREADY_SIGNALED && result != GL_CONDITION_SATISFIED)
			{
				overlay_slots_pass();
				return FALSE;
			}
			source = index;
			overlay_share_late = 0;
		}
	}
	/* the source and every older copy are no longer to be shared */
	for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
	{
		candidate = &overlay_slots.slots[i];
		if (candidate->fence && (i == source || candidate->serial <= overlay_slots.slots[source].serial))
		{
			glDeleteSync(candidate->fence);
			candidate->fence = NULL;
		}
	}
	if (overlay_slots.published[0] != source)
	{
		overlay_slots.published[1] = overlay_slots.published[0];
		overlay_slots.published[0] = source;
	}
	overlay_slots.republish = TRUE;
	bevy_bridge_overlay_mark_shared(overlay_slots.imported, (unsigned long)source);
	/* (no picture read back before this one is shared after it) */
	overlay_pack_free_all();
	return TRUE;
}

/* the slot the next frame is drawn into, its view made the back buffer's
texture, chosen at the end of a present (after the share, the swap and the
pace) by overlay_slots_share's rule: the one drawn into kept while it has
no fence and is neither held nor one of the last two named (its frame
shared empty, or as pixels), else one neither held nor one of the last two
named, one with no fence first, else the oldest with one, whose fence is
deleted so that its picture is never named; with none, no set of the back
buffer's size or no views, the back buffer has its own texture back. The
present's xgpu_gl_state_invalidate after it has the next draw bind the
framebuffer of the new texture. */
static void overlay_slots_redirect(struct render_target_entry *back_buffer)
{
	static const GLubyte magenta[4] = { 255, 0, 255, 255 };
	unsigned long held;
	struct overlay_slot *slot, *candidate;
	int i, current, index = -1;
	GLuint previous;

	if (!back_buffer)
		return;
	/* (another back buffer since: the screen's size changed) */
	if (back_buffer_redirect.entry && back_buffer_redirect.entry != back_buffer)
		overlay_slots_unredirect();
	if (!overlay_slots.imported || !overlay_slots.views || back_buffer->target.depth ||
		overlay_slots.width != back_buffer->target.gl_width || overlay_slots.height != back_buffer->target.gl_height)
	{
		overlay_slots_unredirect();
		return;
	}
	held = bevy_bridge_overlay_shared_held();
	current = overlay_slots_drawn_into(back_buffer);
	if (current >= 0 && !overlay_slots.slots[current].fence && !((held >> current) & 1) &&
		current != overlay_slots.published[0] && current != overlay_slots.published[1])
	{
		index = current;
	}
	else
	{
		for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
		{
			candidate = &overlay_slots.slots[i];
			if (((held >> i) & 1) || i == overlay_slots.published[0] || i == overlay_slots.published[1])
				continue;
			if (!candidate->fence)
			{
				index = i;
				break;
			}
			if (index < 0 || candidate->serial < overlay_slots.slots[index].serial)
				index = i;
		}
	}
	if (index < 0)
	{
		overlay_slots_draw_refused(8, "no shared texture free as a frame began (it is drawn into the back buffer's "
			"own and copied, now and then)");
		overlay_slots_unredirect();
		return;
	}
	slot = &overlay_slots.slots[index];
	if (slot->fence)
	{
		glDeleteSync(slot->fence);
		slot->fence = NULL;
	}
	if (overlay_slots.check && overlay_slots.check < 3 && glClearTexImage)
	{
		/* (the frame's own slot among those filled, unless it is kept: it
		holds the picture the frame starts from; one with a picture that
		may be named next is left) */
		for (i = 0; i < BEVY_BRIDGE_OVERLAY_SHARED_SLOTS; i++)
		{
			candidate = &overlay_slots.slots[i];
			if (i == index ? index == current : candidate->fence != NULL)
				continue;
			if (i != index && overlay_slots.check < 2 &&
				(((held >> i) & 1) || i == overlay_slots.published[0] || i == overlay_slots.published[1]))
			{
				continue;
			}
			glClearTexImage(candidate->texture, 0, GL_RGBA, GL_UNSIGNED_BYTE, magenta);
		}
		glFlush();
	}
	previous = back_buffer->target.texture;
	if (!back_buffer_redirect.entry)
	{
		back_buffer_redirect.entry = back_buffer;
		back_buffer_redirect.own = previous;
	}
	back_buffer->target.texture = slot->view;
	back_buffer_redirect.previous = previous;
	back_buffer_redirect.carry = previous != slot->view;
}
#endif

#endif
/* the back buffer, which the overlay is, shared with the Bevy renderer */
static void overlay_share(struct render_target_entry *target)
{
#ifndef HALO_ANDROID
	static int sync = -1;
	GLint framebuffer, pack_buffer, alignment, row_length;
	unsigned long width = target->target.gl_width;
	unsigned long height = target->target.gl_height;
	unsigned char *pixels = bevy_bridge_overlay_begin(width, height);

	if (!pixels)
		return;
#ifdef _WIN32
	/* (a new set of shared textures is imported whatever this frame shares,
	so the first drawn frame after it does not wait for the import) */
	BOOL slots_ready = overlay_slots_ready(width, height);
#endif
	/* nothing drawn into it: shared empty, not read back
	(HALO_BEVY_OVERLAY_ALWAYS: read back all the same), and no picture
	still being read back or copied is shared after it */
	{
		static int always = -1;

		if (always < 0)
			always = getenv("HALO_BEVY_OVERLAY_ALWAYS") != NULL;
		if (!overlay_drawn && !always)
		{
			overlay_pack_free_all();
#ifdef _WIN32
			overlay_slots_pass();
#endif
			overlay_share_late = -1;
			bevy_bridge_overlay_mark_empty();
			bevy_bridge_overlay_commit();
			overlay_shared();
			return;
		}
		overlay_drawn = FALSE;
	}
#ifdef _WIN32
	if (slots_ready)
	{
		BOOL in_place = overlay_slots_drawn_into(target) >= 0;

		if (overlay_slots_share(target, width, height))
		{
			draw_log.overlay_slot++;
			if (in_place)
			{
				draw_log.overlay_in_place++;
				if (overlay_slots.drawn_logged != overlay_slots.imported)
				{
					overlay_slots.drawn_logged = overlay_slots.imported;
					platform_log("overlay: drawn into the shared textures, serial %lu (rgba8 views)",
						overlay_slots.imported);
				}
			}
			bevy_bridge_overlay_commit();
			overlay_shared();
			return;
		}
	}
	/* (no copy shared after these pixels) */
	overlay_slots_pass();
#endif
	draw_log.overlay_pixels++;
	if (sync < 0)
	{
		const char *value = getenv("HALO_BEVY_OVERLAY_SYNC");

		sync = value && atoi(value) != 0;
	}
	glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &framebuffer);
	glGetIntegerv(GL_PIXEL_PACK_BUFFER_BINDING, &pack_buffer);
	glGetIntegerv(GL_PACK_ALIGNMENT, &alignment);
	glGetIntegerv(GL_PACK_ROW_LENGTH, &row_length);
	glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer_get(target->target.texture, 0));
	glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
	glPixelStorei(GL_PACK_ALIGNMENT, 4);
	glPixelStorei(GL_PACK_ROW_LENGTH, 0);
	if (sync)
	{
		/* (row 0 of the render target is the top of the picture, as the
		overlay's is) */
		glReadPixels(0, 0, (GLsizei)width, (GLsizei)height, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
		overlay_share_late = -1;
	}
	else
		overlay_share_async(width, height, pixels);
	glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer);
	glBindBuffer(GL_PIXEL_PACK_BUFFER, pack_buffer);
	glPixelStorei(GL_PACK_ALIGNMENT, alignment);
	glPixelStorei(GL_PACK_ROW_LENGTH, row_length);
	bevy_bridge_overlay_commit();
	overlay_shared();
#else
	(void)target;
#endif
}

/* HALO_BEVY_HIDDEN_PRESENT: with the overlay on and the window hidden
(debug.hidden_window), what Present does with the window nobody sees: 0
clears it, draws the back buffer into it and swaps (the first); 1 only
swaps (the default until 17 November); 2, the default, flushes in place of
the swap, the frame's pacing kept (platform_video_swap_paced) */
static int hidden_present(void)
{
	static int mode = -1;

	if (!overlay_enabled())
		return 0;
	if (mode < 0)
	{
		const char *value = getenv("HALO_BEVY_HIDDEN_PRESENT");

		mode = value && *value ? atoi(value) : 2;
		if (mode < 0 || mode > 2)
			mode = 2;
		if (!config_boolean("debug.hidden_window"))
			mode = 0;
	}
	return mode;
}

/* HALO_BEVY_DRAW_LOG's part of each present: before the swap the frame's
timer query ends and those whose results are in are read (never waited
for), after it the next frame's begins (GL_TIME_ELAPSED, which no other
query here uses: the visibility tests' are VISIBILITY_QUERY); every
DRAW_LOG_FRAMES frames, one line */
static void draw_log_present(BOOL swapped)
{
#ifndef HALO_ANDROID
	unsigned long index;
#endif

	if (draw_log_on < 0)
	{
		const char *value = getenv("HALO_BEVY_DRAW_LOG");

		draw_log_on = value && atoi(value) != 0;
		draw_log.draws = draw_log.skipped = 0;
	}
	if (!draw_log_on)
		return;
#ifndef HALO_ANDROID
	if (swapped)
	{
		if (!draw_log.queries[0])
			glGenQueries(DRAW_LOG_QUERIES, draw_log.queries);
		/* (a query still unread DRAW_LOG_QUERIES frames on is given up) */
		draw_log.pending[draw_log.next] = FALSE;
		glBeginQuery(GL_TIME_ELAPSED, draw_log.queries[draw_log.next]);
		draw_log.active = TRUE;
		return;
	}
	if (draw_log.active)
	{
		glEndQuery(GL_TIME_ELAPSED);
		draw_log.pending[draw_log.next] = TRUE;
		draw_log.next = (draw_log.next + 1) % DRAW_LOG_QUERIES;
		draw_log.active = FALSE;
	}
	for (index = 0; index < DRAW_LOG_QUERIES; index++)
	{
		GLuint available = 0;
		GLuint64 elapsed = 0;

		if (!draw_log.pending[index])
			continue;
		glGetQueryObjectuiv(draw_log.queries[index], GL_QUERY_RESULT_AVAILABLE, &available);
		if (!available)
			continue;
		glGetQueryObjectui64v(draw_log.queries[index], GL_QUERY_RESULT, &elapsed);
		draw_log.pending[index] = FALSE;
		draw_log.gpu_ms += (double)elapsed / 1.0e6;
		draw_log.timed++;
	}
#else
	if (swapped)
		return;
#endif
	if (++draw_log.frames >= DRAW_LOG_FRAMES)
	{
#ifdef _WIN32
		draw_log.overlay_carried = back_buffer_redirect.carries;
		back_buffer_redirect.carries = 0;
#endif
		platform_log("draw log: %.1f GL draws and %.1f left out as writing nothing a frame; GPU %.3f ms a frame "
			"(%lu of %lu frames timed); overlays %lu by shared texture (%lu drawn in place, %lu carried), %lu by "
			"pixels (%lu of them for want of a free shared texture)",
			(double)draw_log.draws / (double)draw_log.frames, (double)draw_log.skipped / (double)draw_log.frames,
			draw_log.timed ? draw_log.gpu_ms / (double)draw_log.timed : 0.0, draw_log.timed, draw_log.frames,
			draw_log.overlay_slot, draw_log.overlay_in_place, draw_log.overlay_carried, draw_log.overlay_pixels,
			draw_log.overlay_no_slot);
		draw_log.draws = draw_log.skipped = draw_log.frames = draw_log.timed = 0;
		draw_log.overlay_slot = draw_log.overlay_pixels = draw_log.overlay_no_slot = 0;
		draw_log.overlay_in_place = draw_log.overlay_carried = 0;
		draw_log.gpu_ms = 0.0;
	}
}

void WINAPI D3DDevice_Present(CONST RECT *source_rectangle, CONST RECT *destination_rectangle,
	void *unused, void *unused2)
{
	static long screenshot_every = -1;

	(void)source_rectangle;
	(void)destination_rectangle;
	(void)unused;
	(void)unused2;
	if (screenshot_every < 0)
		screenshot_every = config_integer("debug.screenshot_every");

	if (device.gl_ready)
	{
		struct render_target_entry *back_buffer = render_target_get(&device.back_buffer);
		int window_width, window_height, width, height, x, y, hidden;
#ifndef HALO_ANDROID
		Uint64 share_started, swap_started, swap_ended;
#endif

		if (trace_frame())
			platform_log("present back buffer %08lx texture %u", (unsigned long)device.back_buffer.Data,
				back_buffer->target.texture);
#ifdef _WIN32
		/* drawn into a slot and not used since: the picture before is the
		frame's, unless a multisampled one is about to be resolved over all
		of it */
		back_buffer_used(back_buffer, back_buffer->target.unresolved);
#endif
		render_target_resolve(&back_buffer->target);
#ifndef HALO_ANDROID
		visibility_copy_batch();
#endif
		if (overlay_enabled())
		{
#ifndef HALO_ANDROID
			share_started = frame_timing_now();
#endif
			overlay_share(back_buffer);
#ifndef HALO_ANDROID
			if (share_started)
				frame_timing.share = SDL_GetTicksNS() - share_started;
#endif
		}
		if (screenshot_every > 0 && device.frame % (unsigned long)screenshot_every == 0)
			write_screenshot(back_buffer);
#ifndef HALO_ANDROID
		if (platform_screenshot_take_request())
			write_key_screenshot(back_buffer);
#endif

		/* (the screenshots above read the back buffer's texture, not the
		window) */
		hidden = hidden_present();
		if (!hidden)
		{
			platform_video_drawable_size(&window_width, &window_height);
			/* letterbox to the back buffer's aspect ratio */
			width = window_width;
			height = (int)((long)window_width * back_buffer->target.gl_height / back_buffer->target.gl_width);
			if (height > window_height)
			{
				height = window_height;
				width = (int)((long)window_height * back_buffer->target.gl_width / back_buffer->target.gl_height);
			}
			x = (window_width - width) / 2;
			y = (window_height - height) / 2;
			glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0);
			glDisable(GL_SCISSOR_TEST);
			glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
			glClearColor(0.0f, 0.0f, 0.0f, 1.0f);
			glClear(GL_COLOR_BUFFER_BIT);
			glBindFramebuffer(GL_READ_FRAMEBUFFER, framebuffer_get(back_buffer->target.texture, 0));
			/* row 0 of the render target is the top of the picture */
			glBlitFramebuffer(0, 0, (GLint)back_buffer->target.gl_width, (GLint)back_buffer->target.gl_height,
				x, y + height, x + width, y, GL_COLOR_BUFFER_BIT, GL_LINEAR);
		}
		draw_log_present(FALSE);
#ifndef HALO_ANDROID
		swap_started = frame_timing_now();
#endif
		if (hidden < 2)
			platform_video_swap();
		else
		{
			/* (the frame's work sent on as a swap would have) */
			glFlush();
			platform_video_swap_paced(0);
		}
#ifndef HALO_ANDROID
		swap_ended = swap_started ? SDL_GetTicksNS() : 0;
		if (overlay_enabled())
		{
			overlay_pace();
#ifdef _WIN32
			/* (as late as can be: the next frame is drawn into the slot
			chosen now) */
			overlay_slots_redirect(back_buffer);
#endif
		}
		frame_trace(swap_started, swap_ended);
		frame_timing_frame(swap_started, swap_ended);
#endif
		draw_log_present(TRUE);
		xgpu_gl_state_invalidate();
		memory_watch_begin_frame();
		xgpu_texture_cache_begin_frame();
#ifdef HALO_ANDROID
		if (xgpu_capabilities.atomic_counters)
		{
			/* this frame's counts, for when the GPU is done with it (the
			barrier makes the shaders' counter writes visible to the copy,
			which ES 3.1 does not promise without one) */
			glMemoryBarrier(GL_BUFFER_UPDATE_BARRIER_BIT);
			glBindBuffer(GL_COPY_READ_BUFFER, device.visibility_counters);
			glBindBuffer(GL_COPY_WRITE_BUFFER, device.counter_snapshots[device.buffer_ring]);
			glCopyBufferSubData(GL_COPY_READ_BUFFER, GL_COPY_WRITE_BUFFER, 0, 0,
				VISIBILITY_TEST_SLOTS * sizeof(GLuint));
			glBindBuffer(GL_COPY_READ_BUFFER, 0);
			glBindBuffer(GL_COPY_WRITE_BUFFER, 0);
		}
		host_gl_fence_frame((unsigned int)device.buffer_ring);
		device.buffer_ring = (device.buffer_ring + 1) % STREAM_BUFFER_RING;
		host_gl_wait_frame((unsigned int)device.buffer_ring);
		if (xgpu_capabilities.atomic_counters && device.ring_test_count[device.buffer_ring])
		{
			unsigned long ring = device.buffer_ring;
			unsigned long test;

			/* the GPU has passed that frame's fence: its copy is complete,
			and the slot is free for this frame's tests */
			host_gl_read_buffer(device.counter_snapshots[ring], 0, VISIBILITY_TEST_SLOTS * sizeof(GLuint),
				device.counter_values);
			for (test = 0; test < device.ring_test_count[ring]; test++)
			{
				device.visibility_latest[device.ring_tests[ring][test][0]] =
					device.counter_values[device.ring_tests[ring][test][1]];
			}
			device.ring_test_count[ring] = 0;
		}
		device.stream_buffer = device.stream_buffers[device.buffer_ring];
		device.index_buffer = device.index_buffers[device.buffer_ring];
		device.stream_offset = 0;
		device.index_offset = 0;
#else
		device.stream_offset = STREAM_BUFFER_SIZE; /* orphan next frame */
		device.index_offset = INDEX_BUFFER_SIZE;
#endif
	}
	device.frame++;
	stats.presents++;
	if (debug_settings.statistics && device.frame % 60 == 0)
	{
		platform_log("frame %lu: %lu draws, %lu immediate, %lu clears, %lu target changes; skipped %lu no program, %lu no target, %lu link; "
			"%lu KB mirrored, %lu KB streamed",
			device.frame, stats.draws / stats.presents, stats.immediate_draws / stats.presents, stats.clears / stats.presents,
			stats.target_changes / stats.presents, stats.skipped_no_program, stats.skipped_no_target, stats.skipped_link,
			stats.mirrored_bytes / stats.presents / 1024, stats.streamed_bytes / stats.presents / 1024);
		memset(&stats, 0, sizeof(stats));
	}
	platform_pump_events();

	pthread_mutex_lock(&vertical_blank_lock);
	/* the Xbox keeps at most two frames queued behind its 60 Hz display;
	with interpolation, frames come at the real display's rate instead,
	paced by vsync (platform_video_swap) */
	if (halo_interpolation_enabled())
	{
		flip_count++;
	}
	else
	{
		while (pending_flips >= 2)
			pthread_cond_wait(&vertical_blank_condition, &vertical_blank_lock);
		pending_flips++;
	}
	pthread_mutex_unlock(&vertical_blank_lock);
}

HRESULT WINAPI D3DDevice_PersistDisplay(void)
{
	return S_OK;
}
