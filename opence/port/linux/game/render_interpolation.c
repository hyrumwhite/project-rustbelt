/*
RENDER_INTERPOLATION.C

Frames between the game's 30 Hz ticks, for the native ports (port/linux,
port/android, port/windows; see port/linux/README.md, "Frame rate").

The game simulates in 30 Hz ticks and originally drew one frame per tick.
The ports draw at the display's refresh rate instead, and every frame shows
the world between the last two ticks: after each tick the camera, every
object's node matrices and the first-person weapon's pose are kept, and a
frame blends the previous and the latest by how far the game clock has run
into the next tick. That puts what is drawn one tick (33 ms) behind the
simulation, the usual price of interpolation. (A Catmull-Rom spline would
also need the tick after the pair it spans: two ticks behind.)

Rotations are blended as quaternions (normalised lerp, taking the shorter
way round), positions and scales linearly. Anything that moves further than
a tick of motion plausibly allows (teleports, respawns, camera cuts) snaps
instead of sweeping across the world, and so does a pose whose nodes moved
too far for one tick: two snapshots of different poses (a model swapped,
another weapon's skeleton, a pose left from seconds before) blended node by
node stretch vertices across the screen.

Particles, contrails and other effects already move every frame
(game_frame), so they need nothing here.

An object the distributed netcode moves to where the host has it
(port/linux/game/network_objects.c) is drawn gliding there over a few ticks
rather than jumping: its snapshots move with it, and the difference is drawn
on top of it, whole until the next tick and fading from then on (no more than
a few world units of it: further is a jump). A local player's view glides so
with their unit, and with what it rides.
*/

#include "cseries.h"
#include "math/real_math.h"
#include "objects/objects.h"
#include "camera/camera_scripting.h"
#include "camera/director.h"
#include "camera/observer.h"
#include "cutscene/cinematics.h"
#include "game/players.h"
#include "render/render_cameras.h"
#include "units/units.h"
#include "units/bipeds.h"
#include "delta_time.h"

/* port/linux/src/port_config.c */
int config_boolean(const char *name);
unsigned long config_changes(void);
/* port/linux/src/xbox_kernel.c */
void platform_log(char const *format, ...);

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* ---------- constants */

/* (by absolute index: the object array's all) */
#define MAXIMUM_INTERPOLATED_OBJECTS MAXIMUM_OBJECTS_PER_MAP
#define MAXIMUM_INTERPOLATED_NODES 64

/* world units (10 feet each) a node may move in one tick before it snaps:
well beyond any vehicle, short of any teleport */
#define OBJECT_SNAP_DISTANCE 10.0f
/* ... a node may move in the object's root node's frame in one tick before
the pose is taken for a new one, not blended to: further than any limb or
part of a model moves in 33 ms (37 m/s), short of the game changing a pose
at once (an actor waking from dormancy, a model swapped), which blended
sweeps the vertices through poses it never had. (In the root's frame, so
that the whole object turning moves nothing: measured in the world, a fast
turn swung the head and weapon far enough to snap, and characters moved
like robots.) */
#define NODE_SNAP_DISTANCE 0.4f
/* ... a first-person node may move relative to the camera */
#define FIRST_PERSON_SNAP_DISTANCE 0.25f
/* a correction's difference left drawn after each tick (of 1) */
#define CORRECTION_DECAY 0.6f
/* ... and small enough to be none */
#define CORRECTION_NEGLIGIBLE 0.001f
/* ... or so large that it is no glide but a jump (corrections come one on
another: their sum is drawn): past the largest a client's own unit or
vehicle is corrected by (3 and 4 world units), short of a snap */
#define CORRECTION_MAXIMUM 8.0f
/* A camera cut: a turn no player or scripted camera makes in 33 ms, or a
step out of line with the camera's own motion, longer than the distance
below and more than the factor times the camera's previous step (held to the
maximum below, so that no step over twice it is ever blended; none before
the first step). A fixed distance alone took fast flights for cuts: The
Maw's intro camera flies 2.5 to 3.5 world units a tick for hundreds of
ticks, and snapped tick after tick, or every other tick, standing still
between. The previous step is each new one, cut or not, so that the step
after a cut is judged by the cut's (and blended) and a flight speeding up
past the distance snaps for one tick at most. (HALO_CAMERA_CUT_DISTANCE_ONLY=1
the old rule, the distance and the turn alone; HALO_CAMERA_CUT_LOG=1 a line
for each cut and each step over the distance let through.) */
#define CAMERA_CUT_DISTANCE 3.0f
#define CAMERA_CUT_COSINE 0.5f
#define CAMERA_CUT_STEP_FACTOR 2.0f
#define CAMERA_CUT_REFERENCE_MAXIMUM 8.0f

/* ---------- structures */

struct interpolation_quaternion
{
	real i, j, k, w;
};

/* a node's rotation: whether its basis is one a quaternion can hold, and
that quaternion */
struct interpolation_rotation
{
	struct interpolation_quaternion quaternion;
	boolean is_rotation;
};

struct interpolated_object
{
	long object_index; /* NONE when unused */
	long tick; /* the tick of the latest snapshot */
	short node_count;
	short node_capacity;
	boolean has_previous;
	byte latest; /* which snapshot is the latest */
	long blended_frame;
	/* the node whose move made the blend drawn snap to the latest (0 the
	root's), NONE when it was blended: the interpolation trace's
	(render_interpolation_object_trace) */
	short snap_node;
	/* where it is drawn from where it is: a correction fading, and those
	since the last tick, drawn whole until the next begins to fade them */
	real_vector3d correction;
	real_vector3d correction_pending;
	/* [0] and [1]: the two snapshots, [2]: the blend drawn this frame */
	real_matrix4x3 *nodes;
	/* ... the two snapshots' rotations, found when first blended */
	struct interpolation_rotation *rotations;
	boolean rotations_valid[2];
	/* its position at the latest snapshot (delta time's continuous player,
	render_interpolation_continuous_offset) */
	real_point3d snapshot_position;
	/* ... and its forward and up then (delta time's animation system: a
	biped turned between ticks, render_interpolation_body_turn) */
	real_vector3d snapshot_forward;
	real_vector3d snapshot_up;
	/* ... whether a continuous object was seen moved from it between ticks
	(by its steps), and the same of the snapshot before (render_interpolation
	_ahead_pose: one moved on the tick alone is blended) */
	boolean stepped;
	boolean previous_stepped;
	/* delta time's animation system: the next tick's pose worked out ahead
	after the latest snapshot (objects.c's object_animation_ahead), in
	nodes' fourth place, its rotations in rotations' third, and the tick it
	was made after (NONE: none); and the position at the snapshot before
	(a root that moved on the tick alone is blended as before) */
	long ahead_tick;
	boolean ahead_rotations_valid;
	/* the way it was last drawn, for the trace: 'a' between the latest and
	the ahead, 'o' the latest moved by a continuous offset, 'b' blended */
	char way;
	real_point3d previous_snapshot_position;
	/* ... and its forward and up then (the vehicles' guess,
	render_interpolation_animated_root) */
	real_vector3d previous_snapshot_forward;
	real_vector3d previous_snapshot_up;
	/* delta time's aim system: the tick's pose as the frame's input points a
	local player's unit (render_interpolation_local_facing), in nodes' fifth
	place, its rotations in rotations' fourth, and the tick it was made in
	(NONE: none; drawn in place of the latest) */
	long now_tick;
	boolean now_rotations_valid;
	/* delta time's functions system: the function values and change
	colours at the latest snapshot and the next tick's, worked out ahead
	(render_interpolation_store_values), the tick they were worked out after
	(NONE: none); and a vehicle's ahead values' count its ahead pose was last
	made from (render_interpolation_frame_aheads) */
	real latest_values[NUMBER_OF_OUTGOING_OBJECT_FUNCTIONS];
	real ahead_values[NUMBER_OF_OUTGOING_OBJECT_FUNCTIONS];
	real_rgb_color latest_colors[NUMBER_OF_OBJECT_CHANGE_COLORS];
	real_rgb_color ahead_colors[NUMBER_OF_OBJECT_CHANGE_COLORS];
	long values_tick;
	unsigned long vehicle_serial;
	long vehicle_serial_tick;
	/* delta time's animation system: a unit's mouth aperture at the latest
	snapshot and at the one before (render_interpolation_mouths) */
	real mouth_aperture;
	real previous_mouth_aperture;
	/* delta time's vehicles (render_interpolation_vehicle_guesses): the tick
	whose ahead pose a frame drew between ticks; whether that ahead was kept
	at the snapshot after it (nodes' seventh place); the tick whose frames
	start from it, moved onto the root's latest place (nodes' sixth place,
	its rotations in rotations' fifth; NONE: none) */
	long ahead_drawn_tick;
	boolean snapshot_ahead_kept;
	long guess_tick;
	boolean guess_rotations_valid;
	/* (its parent at the latest snapshot, and the tick whose snapshot found
	it changed after a frame drawn between ticks: render_interpolation_seat_spread) */
	long snapshot_parent_index;
	long parent_changed_tick;
	/* (the phase the pose last drawn was drawn at, and with a seat changed the
	phase that pose stands at a tick before: render_interpolation_seat_spread;
	the pose itself in nodes' sixth place) */
	real drawn_fraction;
	real seat_from_phase;
};

struct interpolated_camera
{
	long tick;
	boolean valid;
	boolean has_previous;
	struct observer_result previous;
	struct observer_result latest;
	struct observer_result blended;
	/* the length of the step before the latest, in world units a tick (0
	when there was none), and whether latest is a cut from previous, judged
	when the latest was taken */
	real step_reference;
	boolean cut;
	/* its player's unit (or what it rides) corrected: as an object's */
	real_vector3d correction;
	real_vector3d correction_pending;
};

struct interpolated_first_person
{
	long tick;
	short node_count;
	boolean has_previous;
	real_matrix4x3 previous[MAXIMUM_INTERPOLATED_NODES];
	real_matrix4x3 latest[MAXIMUM_INTERPOLATED_NODES];
};

/* ---------- globals */

static struct interpolated_object *interpolated_objects;
static struct interpolated_camera interpolated_cameras[MAXIMUM_LOCAL_PLAYERS];
static struct interpolated_first_person interpolated_first_person[MAXIMUM_LOCAL_PLAYERS];
static long interpolation_tick;
static long interpolation_frame;
static boolean interpolation_rendering;
static real interpolation_fraction = 1.0f;

/* ---------- blending */

static real lerp(real a, real b, real t)
{
	return a + (b - a) * t;
}

static void point_lerp(real_point3d const *a, real_point3d const *b, real t, real_point3d *result)
{
	result->x = lerp(a->x, b->x, t);
	result->y = lerp(a->y, b->y, t);
	result->z = lerp(a->z, b->z, t);
}

static real vector_length(real_vector3d const *v)
{
	return (real)sqrt(v->i * v->i + v->j * v->j + v->k * v->k);
}

static void vector_nlerp(real_vector3d const *a, real_vector3d const *b, real t, real_vector3d *result)
{
	real length;

	result->i = lerp(a->i, b->i, t);
	result->j = lerp(a->j, b->j, t);
	result->k = lerp(a->k, b->k, t);
	length = vector_length(result);
	if (length > 1e-6f)
	{
		result->i /= length;
		result->j /= length;
		result->k /= length;
	}
	else
	{
		*result = *b;
	}
}

/* an orthonormal right-handed basis, which a quaternion can represent */
static boolean basis_is_rotation(real_matrix4x3 const *matrix)
{
	real_vector3d cross;
	real determinant;

	if (fabs(vector_length(&matrix->forward) - 1.0f) > 1e-2f ||
		fabs(vector_length(&matrix->left) - 1.0f) > 1e-2f ||
		fabs(vector_length(&matrix->up) - 1.0f) > 1e-2f)
	{
		return FALSE;
	}
	cross.i = matrix->forward.j * matrix->left.k - matrix->forward.k * matrix->left.j;
	cross.j = matrix->forward.k * matrix->left.i - matrix->forward.i * matrix->left.k;
	cross.k = matrix->forward.i * matrix->left.j - matrix->forward.j * matrix->left.i;
	determinant = cross.i * matrix->up.i + cross.j * matrix->up.j + cross.k * matrix->up.k;
	return determinant > 0.5f;
}

/* the basis vectors are the matrix's columns (x forward, y left, z up) */
static void quaternion_from_basis(real_matrix4x3 const *matrix, struct interpolation_quaternion *q)
{
	real m00 = matrix->forward.i, m10 = matrix->forward.j, m20 = matrix->forward.k;
	real m01 = matrix->left.i, m11 = matrix->left.j, m21 = matrix->left.k;
	real m02 = matrix->up.i, m12 = matrix->up.j, m22 = matrix->up.k;
	real trace = m00 + m11 + m22;
	real s;

	if (trace > 0.0f)
	{
		s = 0.5f / (real)sqrt(trace + 1.0f);
		q->w = 0.25f / s;
		q->i = (m21 - m12) * s;
		q->j = (m02 - m20) * s;
		q->k = (m10 - m01) * s;
	}
	else if (m00 > m11 && m00 > m22)
	{
		s = 2.0f * (real)sqrt(1.0f + m00 - m11 - m22);
		q->w = (m21 - m12) / s;
		q->i = 0.25f * s;
		q->j = (m01 + m10) / s;
		q->k = (m02 + m20) / s;
	}
	else if (m11 > m22)
	{
		s = 2.0f * (real)sqrt(1.0f + m11 - m00 - m22);
		q->w = (m02 - m20) / s;
		q->i = (m01 + m10) / s;
		q->j = 0.25f * s;
		q->k = (m12 + m21) / s;
	}
	else
	{
		s = 2.0f * (real)sqrt(1.0f + m22 - m00 - m11);
		q->w = (m10 - m01) / s;
		q->i = (m02 + m20) / s;
		q->j = (m12 + m21) / s;
		q->k = 0.25f * s;
	}
}

static void basis_from_quaternion(struct interpolation_quaternion const *q, real_matrix4x3 *matrix)
{
	real ii = q->i * q->i, jj = q->j * q->j, kk = q->k * q->k;
	real ij = q->i * q->j, ik = q->i * q->k, jk = q->j * q->k;
	real wi = q->w * q->i, wj = q->w * q->j, wk = q->w * q->k;

	matrix->forward.i = 1.0f - 2.0f * (jj + kk);
	matrix->forward.j = 2.0f * (ij + wk);
	matrix->forward.k = 2.0f * (ik - wj);
	matrix->left.i = 2.0f * (ij - wk);
	matrix->left.j = 1.0f - 2.0f * (ii + kk);
	matrix->left.k = 2.0f * (jk + wi);
	matrix->up.i = 2.0f * (ik + wj);
	matrix->up.j = 2.0f * (jk - wi);
	matrix->up.k = 1.0f - 2.0f * (ii + jj);
}

static void rotation_from_matrix(real_matrix4x3 const *matrix, struct interpolation_rotation *rotation)
{
	rotation->is_rotation = basis_is_rotation(matrix);
	if (rotation->is_rotation)
		quaternion_from_basis(matrix, &rotation->quaternion);
}

/* a matrix a fraction t of the way from a to b, their rotations found */
static void matrix_blend_rotations(
	real_matrix4x3 const *a,
	real_matrix4x3 const *b,
	struct interpolation_rotation const *rotation_a,
	struct interpolation_rotation const *rotation_b,
	real t,
	real_matrix4x3 *result)
{
	result->scale = lerp(a->scale, b->scale, t);
	point_lerp(&a->position, &b->position, t, &result->position);
	if (rotation_a->is_rotation && rotation_b->is_rotation)
	{
		struct interpolation_quaternion qa = rotation_a->quaternion, qb = rotation_b->quaternion, q;
		real length;

		/* q and -q are the same rotation: take the shorter way round */
		if (qa.i * qb.i + qa.j * qb.j + qa.k * qb.k + qa.w * qb.w < 0.0f)
		{
			qb.i = -qb.i;
			qb.j = -qb.j;
			qb.k = -qb.k;
			qb.w = -qb.w;
		}
		q.i = lerp(qa.i, qb.i, t);
		q.j = lerp(qa.j, qb.j, t);
		q.k = lerp(qa.k, qb.k, t);
		q.w = lerp(qa.w, qb.w, t);
		length = (real)sqrt(q.i * q.i + q.j * q.j + q.k * q.k + q.w * q.w);
		if (length > 1e-6f)
		{
			q.i /= length;
			q.j /= length;
			q.k /= length;
			q.w /= length;
			basis_from_quaternion(&q, result);
			return;
		}
	}
	/* a basis a quaternion cannot hold (scaled or mirrored): blend it as is */
	result->forward.i = lerp(a->forward.i, b->forward.i, t);
	result->forward.j = lerp(a->forward.j, b->forward.j, t);
	result->forward.k = lerp(a->forward.k, b->forward.k, t);
	result->left.i = lerp(a->left.i, b->left.i, t);
	result->left.j = lerp(a->left.j, b->left.j, t);
	result->left.k = lerp(a->left.k, b->left.k, t);
	result->up.i = lerp(a->up.i, b->up.i, t);
	result->up.j = lerp(a->up.j, b->up.j, t);
	result->up.k = lerp(a->up.k, b->up.k, t);
}

/* the vector's parts' sum, large enough to be a correction (so written that
one not a number is none) */
static boolean correction_significant(real_vector3d const *correction)
{
	return fabs(correction->i) + fabs(correction->j) + fabs(correction->k) >= CORRECTION_NEGLIGIBLE;
}

/* a correction a tick on: what was drawn fades, what came since is drawn
whole from now on, fading from the next */
static void correction_advance(real_vector3d *correction, real_vector3d *pending)
{
	correction->i = correction->i * CORRECTION_DECAY + pending->i;
	correction->j = correction->j * CORRECTION_DECAY + pending->j;
	correction->k = correction->k * CORRECTION_DECAY + pending->k;
	*pending = *global_zero_vector3d;
	if (!correction_significant(correction))
		*correction = *global_zero_vector3d;
}

/* a correction as drawn this frame: fading through the tick as it does tick
to tick, and those since the tick whole */
static void correction_drawn(real_vector3d const *correction, real_vector3d const *pending, real_vector3d *drawn)
{
	real fade = lerp(1.0f, CORRECTION_DECAY, interpolation_fraction);

	drawn->i = correction->i * fade + pending->i;
	drawn->j = correction->j * fade + pending->j;
	drawn->k = correction->k * fade + pending->k;
}

/* a correction added (offset): all of it dropped when the sum is too large
to glide (or not a number) */
static void correction_add(real_vector3d *correction, real_vector3d *pending, real_vector3d const *offset)
{
	real i, j, k;

	pending->i += offset->i;
	pending->j += offset->j;
	pending->k += offset->k;
	i = correction->i + pending->i;
	j = correction->j + pending->j;
	k = correction->k + pending->k;
	if (!(i * i + j * j + k * k <= CORRECTION_MAXIMUM * CORRECTION_MAXIMUM))
	{
		*correction = *global_zero_vector3d;
		*pending = *global_zero_vector3d;
	}
}

static real distance_squared(real_point3d const *a, real_point3d const *b)
{
	real x = a->x - b->x, y = a->y - b->y, z = a->z - b->z;

	return x * x + y * y + z * z;
}

/* ---------- ticks */

/* objects.c's */
boolean object_animation_ahead(long root_index,
	void (*store)(long object_index, real_matrix4x3 const *node_matrices, short node_count));
boolean object_animation_ahead_wanted(long object_index);
boolean scripted_camera_port_animation_pose(real_point3d *position, real_vector3d *forward, real_vector3d *up);
boolean object_functions_ahead(long object_index, void (*store)(long object_index));
boolean object_functions_ahead_wanted(long object_index);
short object_function_blend_kind(long object_index, short function_index);
static void render_interpolation_store_values(long object_index);
static void render_interpolation_mouths(void);

/* delta time's functions system: an object's function values and change
colours as the next tick makes them, worked out ahead (objects.c's
object_animation_ahead or object_functions_ahead, the datum as that tick
leaves it while this runs): kept with its latest snapshot */
static void render_interpolation_store_values(
	long object_index)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	struct interpolated_object *record;
	struct object_datum *object;

	if (!interpolated_objects || absolute_index < 0 || absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS ||
		!game_time_system_continuous(_game_time_system_functions))
	{
		return;
	}
	record = &interpolated_objects[absolute_index];
	if (record->object_index != object_index || record->tick != interpolation_tick)
		return;
	object = object_get(object_index);
	memcpy(record->ahead_values, object->object.outgoing_function_values, sizeof(record->ahead_values));
	memcpy(record->ahead_colors, object->object.outgoing_change_colors, sizeof(record->ahead_colors));
	record->values_tick = interpolation_tick;
}

/* Delta time's vehicles (a10's ending, the report of 15 December 2026: "As
the escape pod exits the ship, I think it does so at 30hz"): a vehicle whose
animation moves its root node (a cinematic's custom animation: x30's lifeboat
flies about 2.5 world units a tick by its root node while the vehicle itself
stands, falling slowly) was drawn still between ticks and jumped the tick's
whole move at each tick, and the camera placed relative to it with it. The
poses worked out again in a frame for a continuous vehicle (the vehicles'
refresh, render_interpolation_vehicle_aheads) were moved back to the tick's
place by the root node, the next tick's against the latest's, which takes
the animation's move of the root node for the vehicle's and undoes it: the
next tick's pose stood where the tick's did. So did the vehicles' guess
(render_interpolation_vehicle_guesses), the kept ahead moved by the root
node's move between snapshots. Both are moved by the vehicle's own frame
(position, forward and up) now: the same for a vehicle whose root node is
fixed to it, and for one whose animation moves it, its move between ticks
kept and drawn by the phase. HALO_DELTA_TIME_ANIMATED_ROOT=0: by the root
node (the old). */
static boolean render_interpolation_animated_root_enabled(void)
{
	static int enabled = -1;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_ANIMATED_ROOT");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	return enabled != 0;
}

/* an object's frame (its position, forward and up) as a matrix */
static void object_frame_matrix(
	real_point3d const *position,
	real_vector3d const *forward,
	real_vector3d const *up,
	real_matrix4x3 *matrix)
{
	matrix->scale = 1.0f;
	matrix->forward = *forward;
	matrix->up = *up;
	cross_product3d(&matrix->up, &matrix->forward, &matrix->left);
	matrix->position = *position;
}

/* Delta time's vehicles (the Warthog's frame jumps, 8 December 2026): a
vehicle and what it carries are drawn between the tick's pose and the next
tick's worked out ahead with the input as it stands (vehicles.c's
vehicle_movement_step; render_interpolation_vehicle_aheads, the local
facing). When the input changes between the last frame before a tick and the
tick (a throttle pressed, let go or reversed), or the tick does what the
ahead copy did not (a rider's action or overlay animation starting), the
tick's pose is not the last ahead drawn, and the drawn pose jumped the
difference in one frame: on bloodgulch at the reverse a wheel's node 13 to 16
thousandths of a unit off its neighbours in a frame, the driver's 10 to 15,
against 2 to 4 on the old drawing, which spreads every change over a tick. So
at each snapshot, for an object whose root is a continuous vehicle and whose
last ahead a frame drew between ticks, that ahead (nodes' seventh place) is
kept, moved with its root from the root's last snapshot to its latest
(nodes' sixth place, its rotations in rotations' fifth); when it is not the
tick's pose, the frames of the tick go from it to the new ahead by the phase
in place of from the tick's pose: the difference spread over the tick. A
change of input in the middle of a tick is still drawn by the phase (the
ahead worked out again). Only after a frame drawn between ticks: a run
stepped a whole tick at a time draws none, and is drawn as before.
HALO_DELTA_TIME_VEHICLE_GUESS=0: from the tick's pose (the old). */
static boolean render_interpolation_vehicle_guess_enabled(void)
{
	static int enabled = -1;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_VEHICLE_GUESS");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	return enabled != 0;
}

static boolean render_interpolation_vehicle_guess_wanted(
	long object_index)
{
	long root_index;

	if (!render_interpolation_vehicle_guess_enabled() ||
		!game_time_system_continuous(_game_time_system_animation) ||
		!game_time_system_continuous(_game_time_system_vehicles))
	{
		return FALSE;
	}
	root_index = object_get_ultimate_parent(object_index);
	return root_index != NONE && object_continuous_system(root_index) == _game_time_system_vehicles &&
		object_moves_continuously(root_index);
}

/* (at a snapshot: each kept ahead moved onto its root's latest place, and
those the tick did not bear out marked: above) */
static void render_interpolation_vehicle_guesses(void)
{
	struct object_iterator iterator;
	struct object_datum *object;

	object_iterator_new(&iterator, _object_mask_all, 0);
	while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
	{
		long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(iterator.index);
		long root_index, root_absolute_index;
		struct interpolated_object *record;
		struct interpolated_object const *root_record;
		real_matrix4x3 const *kept;
		real_matrix4x3 const *latest;
		real_matrix4x3 *guess;
		real_matrix4x3 inverse, map;
		boolean differs = FALSE;
		short node_index;

		if (absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
			continue;
		record = &interpolated_objects[absolute_index];
		if (record->object_index != iterator.index || record->tick != interpolation_tick || !record->snapshot_ahead_kept)
			continue;
		root_index = object_get_ultimate_parent(iterator.index);
		root_absolute_index = root_index == NONE ? NONE : DATUM_INDEX_TO_ABSOLUTE_INDEX(root_index);
		if (root_absolute_index < 0 || root_absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
			continue;
		root_record = &interpolated_objects[root_absolute_index];
		if (root_record->object_index != root_index || root_record->tick != interpolation_tick ||
			!root_record->snapshot_ahead_kept)
		{
			continue;
		}
		/* (the kept ahead was posed where its root stood at the last tick, the
		root's snapshot before: render_interpolation_ahead_pose) */
		if (render_interpolation_animated_root_enabled())
		{
			/* (by the root's own frame: render_interpolation_animated_root) */
			real_matrix4x3 then, now;

			object_frame_matrix(&root_record->previous_snapshot_position, &root_record->previous_snapshot_forward,
				&root_record->previous_snapshot_up, &then);
			object_frame_matrix(&root_record->snapshot_position, &root_record->snapshot_forward,
				&root_record->snapshot_up, &now);
			matrix4x3_inverse(&then, &inverse);
			matrix4x3_multiply(&now, &inverse, &map);
		}
		else
		{
			matrix4x3_inverse(&root_record->nodes[(root_record->latest ^ 1) * root_record->node_capacity], &inverse);
			matrix4x3_multiply(&root_record->nodes[root_record->latest * root_record->node_capacity], &inverse, &map);
		}
		kept = record->nodes + 6 * record->node_capacity;
		latest = record->nodes + record->latest * record->node_capacity;
		guess = record->nodes + 5 * record->node_capacity;
		for (node_index = 0; node_index < record->node_count; node_index++)
		{
			matrix4x3_multiply(&map, &kept[node_index], &guess[node_index]);
			/* (so written that a guess not a number differs) */
			if (!(distance_squared(&guess[node_index].position, &latest[node_index].position) <= 1e-10f) ||
				!(fabs(guess[node_index].forward.i - latest[node_index].forward.i) +
				fabs(guess[node_index].forward.j - latest[node_index].forward.j) +
				fabs(guess[node_index].forward.k - latest[node_index].forward.k) +
				fabs(guess[node_index].up.i - latest[node_index].up.i) +
				fabs(guess[node_index].up.j - latest[node_index].up.j) +
				fabs(guess[node_index].up.k - latest[node_index].up.k) <= 1e-5f))
			{
				differs = TRUE;
			}
		}
		/* (a guess not a number, or another pose altogether, is not drawn
		from) */
		if (differs && distance_squared(&guess[0].position, &latest[0].position) <= NODE_SNAP_DISTANCE * NODE_SNAP_DISTANCE)
		{
			record->guess_tick = interpolation_tick;
			record->guess_rotations_valid = FALSE;
		}
	}
}

/* an object's next pose, worked out ahead (object_animation_ahead): kept
with its latest snapshot, of as many nodes */
static void render_interpolation_store_ahead(
	long object_index,
	real_matrix4x3 const *node_matrices,
	short node_count)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	struct interpolated_object *record;

	if (!interpolated_objects || absolute_index < 0 || absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
		return;
	record = &interpolated_objects[absolute_index];
	if (record->object_index != object_index || record->tick != interpolation_tick || record->node_count != node_count)
		return;
	memcpy(record->nodes + 3 * record->node_capacity, node_matrices, node_count * sizeof(real_matrix4x3));
	record->ahead_tick = interpolation_tick;
	record->ahead_rotations_valid = FALSE;
	render_interpolation_store_values(object_index);
}

/* Delta time (the Warthog's frame jumps, 8 December 2026; scripts/delta/
hogseat.sh): a unit getting into or out of a seat moves on that tick from the
seat to where its new animation starts (b30's jeep: the player 0.40 world
units, a marine 0.33), and drawn current it jumped there in one frame (419
and 332 thousandths of a unit off its neighbours' motion at 144 frames a
second, 86 to 142 at an entry, against 28 to 39 and 9 to 13 on the old
drawing, which blends from the snapshot before and so spreads it over the
tick). So for the tick after a snapshot that finds an object's parent
changed, after a frame drawn between ticks, its frames go from the pose last
drawn (kept at the snapshot in nodes' sixth place, moved back by what moves
the drawn pose since the tick) to its ahead, from the phase that pose was
drawn at a tick before to the end of the tick: the move spread over the tick,
as the old drawing spreads it, and current again by its end. (From the
snapshot before, the drawing went a tick back first: the pose last drawn was
current.) Not when the two are different poses (nodes further apart in the
root's frame than a tick allows). HALO_DELTA_TIME_SEAT_SPREAD=0: from the
tick's pose (the old). */
static boolean render_interpolation_seat_spread_enabled(void)
{
	static int enabled = -1;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_SEAT_SPREAD");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	return enabled != 0;
}

void render_interpolation_tick(void)
{
	struct object_iterator iterator;
	struct object_datum *object;
	long previous_tick = interpolation_tick++;

	if (!halo_interpolation_enabled())
		return;
	/* the cameras' corrections a tick on, as the objects' (below) */
	{
		short local_player_index;

		for (local_player_index = 0; local_player_index < MAXIMUM_LOCAL_PLAYERS; local_player_index++)
		{
			struct interpolated_camera *camera = &interpolated_cameras[local_player_index];

			if (camera->valid)
				correction_advance(&camera->correction, &camera->correction_pending);
		}
	}
	if (!interpolated_objects)
	{
		long index;

		interpolated_objects = calloc(MAXIMUM_INTERPOLATED_OBJECTS, sizeof(*interpolated_objects));
		if (!interpolated_objects)
			return;
		for (index = 0; index < MAXIMUM_INTERPOLATED_OBJECTS; index++)
			interpolated_objects[index].object_index = NONE;
	}

	object_iterator_new(&iterator, _object_mask_all, 0);
	while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
	{
		long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(iterator.index);
		struct interpolated_object *record;
		short node_count = (short)(object->object.node_matrices.size / (short)sizeof(real_matrix4x3));
		boolean continuing;

		if (absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
			continue;
		record = &interpolated_objects[absolute_index];
		if (node_count <= 0 || node_count > MAXIMUM_INTERPOLATED_NODES)
		{
			record->object_index = NONE;
			continue;
		}
		if (record->node_capacity < node_count)
		{
			/* (the two snapshots, the drawn, the ahead, the now, the guess or a
			seat's pose last drawn, the ahead kept) */
			real_matrix4x3 *nodes = realloc(record->nodes, 7 * node_count * sizeof(real_matrix4x3));
			struct interpolation_rotation *rotations;

			if (!nodes)
			{
				record->object_index = NONE;
				continue;
			}
			record->nodes = nodes;
			rotations = realloc(record->rotations, 5 * node_count * sizeof(struct interpolation_rotation));
			if (!rotations)
			{
				record->object_index = NONE;
				continue;
			}
			record->rotations = rotations;
			record->node_capacity = node_count;
			record->object_index = NONE; /* the old snapshots moved */
		}
		continuing = record->object_index == iterator.index &&
			record->node_count == node_count &&
			record->tick == previous_tick;
		/* (delta time's vehicles: the last ahead a frame drew kept, before
		the next is made: render_interpolation_vehicle_guesses) */
		record->snapshot_ahead_kept = FALSE;
		record->guess_tick = NONE;
		/* (delta time: a seat taken or left, render_interpolation_seat_spread) */
		record->parent_changed_tick = NONE;
		if (continuing && record->snapshot_parent_index != object->object.parent_object_index &&
			record->ahead_drawn_tick == previous_tick && render_interpolation_seat_spread_enabled())
		{
			/* (the pose last drawn, the frame's: kept, and the vehicles' guess
			left out for this tick) */
			memcpy(record->nodes + 5 * record->node_capacity, record->nodes + 2 * record->node_capacity,
				node_count * sizeof(real_matrix4x3));
			record->seat_from_phase = record->drawn_fraction - 1.0f;
			record->parent_changed_tick = interpolation_tick;
		}
		record->snapshot_parent_index = object->object.parent_object_index;
		if (continuing && record->ahead_tick == previous_tick && record->ahead_drawn_tick == previous_tick &&
			record->parent_changed_tick != interpolation_tick && render_interpolation_vehicle_guess_wanted(iterator.index))
		{
			memcpy(record->nodes + 6 * record->node_capacity, record->nodes + 3 * record->node_capacity,
				node_count * sizeof(real_matrix4x3));
			record->snapshot_ahead_kept = TRUE;
		}
		if (continuing)
		{
			record->latest ^= 1;
			correction_advance(&record->correction, &record->correction_pending);
			record->previous_snapshot_position = record->snapshot_position;
			record->previous_snapshot_forward = record->snapshot_forward;
			record->previous_snapshot_up = record->snapshot_up;
			record->previous_stepped = record->stepped;
		}
		else
		{
			record->previous_stepped = FALSE;
			record->correction = *global_zero_vector3d;
			record->correction_pending = *global_zero_vector3d;
		}
		memcpy(
			record->nodes + record->latest * record->node_capacity,
			object_get_node_matrices(iterator.index),
			node_count * sizeof(real_matrix4x3));
		record->rotations_valid[record->latest] = FALSE;
		record->snapshot_position = object->object.position;
		record->snapshot_forward = object->object.forward;
		record->snapshot_up = object->object.up;
		record->stepped = FALSE;
		record->object_index = iterator.index;
		record->node_count = node_count;
		record->tick = interpolation_tick;
		record->has_previous = continuing;
		record->blended_frame = NONE;
		record->ahead_tick = NONE;
		record->now_tick = NONE;
		record->values_tick = NONE;
		{
			real mouth_aperture = TEST_FLAG(_object_mask_unit, object->object.type) ?
				((struct unit_datum *)object)->unit.mouth_aperture : 0.0f;

			record->previous_mouth_aperture = continuing ? record->mouth_aperture : mouth_aperture;
			record->mouth_aperture = mouth_aperture;
		}
		memcpy(record->latest_values, object->object.outgoing_function_values, sizeof(record->latest_values));
		memcpy(record->latest_colors, object->object.outgoing_change_colors, sizeof(record->latest_colors));
	}
	render_interpolation_vehicle_guesses();

	/* delta time's animation system: each root's next pose, and its
	children's, worked out ahead (objects.c) */
	if (game_time_system_continuous(_game_time_system_animation))
	{
		object_iterator_new(&iterator, _object_mask_all, 0);
		while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
		{
			if (object_animation_ahead_wanted(iterator.index))
				object_animation_ahead(iterator.index, render_interpolation_store_ahead);
		}
		/* (a speaking unit's mouth drawn a tick behind: below) */
		render_interpolation_mouths();
	}
	/* delta time's functions system: the function values of an object the
	poses' ahead left out, worked out ahead alone (objects.c) */
	if (game_time_system_continuous(_game_time_system_functions))
	{
		object_iterator_new(&iterator, _object_mask_all, 0);
		while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
		{
			long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(iterator.index);

			if (absolute_index < MAXIMUM_INTERPOLATED_OBJECTS &&
				interpolated_objects[absolute_index].object_index == iterator.index &&
				interpolated_objects[absolute_index].values_tick != interpolation_tick &&
				object_functions_ahead_wanted(iterator.index))
			{
				object_functions_ahead(iterator.index, render_interpolation_store_values);
			}
		}
	}
}

/* a new map (game.c): its objects take the indices of the last one's, and
nothing of theirs is drawn from */
void render_interpolation_reset(void)
{
	long index;

	if (interpolated_objects)
	{
		for (index = 0; index < MAXIMUM_INTERPOLATED_OBJECTS; index++)
			interpolated_objects[index].object_index = NONE;
	}
	memset(interpolated_cameras, 0, sizeof(interpolated_cameras));
	for (index = 0; index < MAXIMUM_LOCAL_PLAYERS; index++)
	{
		interpolated_first_person[index].node_count = 0;
		interpolated_first_person[index].has_previous = FALSE;
	}
}

/* ---------- frames */

/* Delta time's aim system (delta_time.h): a local player's unit is posed
from its aim and look, which its tick takes from the input (players.c), so
that between ticks a seated Chief's head and arms, or a biped's body, turned
with the view on ticks alone. In each frame whose input has turned since the
last, the unit's root is worked out twice more with the unit pointed as the
input points it now (objects.c's object_animation_ahead_frame): the tick's
pose so pointed, drawn in place of the latest, and the next tick's, in place
of the ahead. Both are made where the root stands in the frame and moved back
to where it stood at the tick (by the root's latest node against the one the
frame made), as the poses worked out at the tick are; a continuous vehicle
root is first put where the tick left it for the one and where the next tick
leaves it for the other (vehicles.c's vehicle_ahead_place_enabled). Only the
unit and what it carries are kept. */
static struct
{
	long tick;
	long unit_index;
	real_euler_angles2d facing;
} local_facing_done[MAXIMUM_LOCAL_PLAYERS];
static long local_facing_unit_index;
static boolean local_facing_next;
static boolean local_facing_map_valid;
static real_matrix4x3 local_facing_map;
/* (the vehicles' refresh, below: the move back found from the next tick's
pose, whose root is the latest's) */
static boolean local_facing_map_from_next;

/* vehicles.c's */
unsigned long vehicle_animation_ahead_serial(long vehicle_index);

boolean object_animation_ahead_frame(long root_index,
	void (*store)(long object_index, real_matrix4x3 const *node_matrices, short node_count), boolean next);



static void render_interpolation_store_frame(
	long object_index,
	real_matrix4x3 const *node_matrices,
	short node_count)
{
	long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	struct interpolated_object *record;
	long ancestor_index;
	real_matrix4x3 *nodes;
	short node_index;

	if (absolute_index < 0 || absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
		return;
	record = &interpolated_objects[absolute_index];
	if (record->object_index != object_index || record->tick != interpolation_tick || record->node_count != node_count)
		return;
	/* (the root first: the move from where the frame posed it back to where
	the tick did, from the tick's pose so pointed, whose root is the
	latest's) */
	if ((!local_facing_next || local_facing_map_from_next) &&
		object_get(object_index)->object.parent_object_index == NONE)
	{
		real_matrix4x3 const *latest = record->nodes + record->latest * record->node_capacity;
		real_matrix4x3 inverse;

		/* (the vehicles' refresh: by the vehicle's own frame, where the
		next tick leaves it against where the tick left it, so that what its
		animation moves its root node by is kept: render_interpolation_
		animated_root) */
		if (local_facing_map_from_next && render_interpolation_animated_root_enabled())
		{
			struct object_datum const *root = object_get(object_index);
			real_matrix4x3 then, there;

			object_frame_matrix(&record->snapshot_position, &record->snapshot_forward, &record->snapshot_up, &then);
			object_frame_matrix(&root->object.position, &root->object.forward, &root->object.up, &there);
			matrix4x3_inverse(&there, &inverse);
			matrix4x3_multiply(&then, &inverse, &local_facing_map);
		}
		else
		{
			matrix4x3_inverse(&node_matrices[0], &inverse);
			matrix4x3_multiply(&latest[0], &inverse, &local_facing_map);
		}
		local_facing_map_valid = TRUE;
	}
	if (!local_facing_map_valid)
		return;
	/* (the unit and what it carries alone) */
	for (ancestor_index = object_index; ancestor_index != NONE && ancestor_index != local_facing_unit_index;
		ancestor_index = object_get(ancestor_index)->object.parent_object_index)
	{
	}
	if (ancestor_index == NONE)
		return;
	if (local_facing_next ? record->ahead_tick != interpolation_tick : FALSE)
		return;
	nodes = record->nodes + (local_facing_next ? 3 : 4) * record->node_capacity;
	for (node_index = 0; node_index < node_count; node_index++)
		matrix4x3_multiply(&local_facing_map, &node_matrices[node_index], &nodes[node_index]);
	if (local_facing_next)
	{
		record->ahead_rotations_valid = FALSE;
		render_interpolation_store_values(object_index);
	}
	else
	{
		record->now_tick = interpolation_tick;
		record->now_rotations_valid = FALSE;
	}
	record->blended_frame = NONE;
}

/* Delta time's animation system: a speaking unit's mouth. Its aperture
(units.c's mouth_aperture: the "talk" overlay, scaled) is set by the sound
manager each frame from the line's mouth data, which changes on the line's
ticks, and eased towards none by each tick (unit_update). The tick's pose and
the ahead pose made after it (render_interpolation_tick) both take the
aperture the tick left, so between ticks the mouth was drawn still and jumped
at each tick: drawn at 30 Hz against a body drawn every frame (the fifth
session's report of 6 December 2026, a10's cryo technician "jitters as he
speaks"; at 144 the jaw's turn landed 89% on tick-crossing frames, 21% even).
The next tick's aperture cannot be known at the tick (the sound decides it),
so the mouth is drawn a tick behind, as the old blend drew everything: when
the aperture has changed since the snapshot before, the unit's tick pose is
made again with the aperture of the snapshot before (objects.c's
object_animation_ahead_frame, the datum put back after) and drawn in place of
the latest (nodes' fifth place, as the aim system's), so that between it and
the ahead pose the mouth goes from the last tick's aperture to this one's by
the phase. A local player's unit is left alone (its fifth place is the aim
system's). HALO_DELTA_TIME_MOUTH_BLEND=0: the mouth on the tick (the old). */
static boolean render_interpolation_mouth_blend_enabled(void)
{
	static int enabled = -1;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_MOUTH_BLEND");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	return enabled != 0;
}

static void render_interpolation_mouths(void)
{
	struct object_iterator iterator;
	struct object_datum *object;

	if (!render_interpolation_mouth_blend_enabled() || !interpolated_objects)
		return;
	object_iterator_new(&iterator, _object_mask_unit, 0);
	while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
	{
		long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(iterator.index);
		struct interpolated_object const *record;
		struct unit_datum *unit = (struct unit_datum *)object;
		long root_index;
		real mouth_aperture;

		if (absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
			continue;
		record = &interpolated_objects[absolute_index];
		if (record->object_index != iterator.index || record->tick != interpolation_tick ||
			record->ahead_tick != interpolation_tick || !record->has_previous ||
			record->previous_mouth_aperture == record->mouth_aperture ||
			unit->unit.player_index != NONE)
		{
			continue;
		}
		root_index = object_get_ultimate_parent(iterator.index);
		if (root_index == NONE)
			continue;
		mouth_aperture = unit->unit.mouth_aperture;
		unit->unit.mouth_aperture = record->previous_mouth_aperture;
		local_facing_unit_index = iterator.index;
		local_facing_map_valid = FALSE;
		local_facing_next = FALSE;
		object_animation_ahead_frame(root_index, render_interpolation_store_frame, FALSE);
		unit = unit_get(iterator.index);
		unit->unit.mouth_aperture = mouth_aperture;
		local_facing_map_valid = FALSE;
	}
}

/* Delta time's functions system: a vehicle's wheels, suspension and
steering are posed from values its tick sets (vehicles.c), and the next
tick's are known only once a step between ticks has worked that tick out
ahead (vehicle_movement_step). In each frame whose vehicle's ahead values
have changed, its root is worked out again as the next tick (objects.c's
object_animation_ahead_frame, with those values and the vehicle where that
tick leaves it: vehicles.c's vehicle_ahead_place_enabled), in place of the
ahead made at the tick, moved back to the tick's place by its root. */
static void render_interpolation_vehicle_aheads(void)
{
	struct object_iterator iterator;
	struct object_datum *object;

	if (!game_time_system_continuous(_game_time_system_functions) ||
		!game_time_system_continuous(_game_time_system_vehicles))
	{
		return;
	}
	object_iterator_new(&iterator, _object_mask_vehicle, 0);
	while ((object = (struct object_datum *)object_iterator_next(&iterator)) != NULL)
	{
		long absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(iterator.index);
		struct interpolated_object *record;
		unsigned long serial;

		if (object->object.parent_object_index != NONE || absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
			continue;
		record = &interpolated_objects[absolute_index];
		if (record->object_index != iterator.index || record->tick != interpolation_tick ||
			record->ahead_tick != interpolation_tick)
		{
			continue;
		}
		serial = vehicle_animation_ahead_serial(iterator.index);
		if (!serial || (record->vehicle_serial_tick == interpolation_tick && record->vehicle_serial == serial))
			continue;
		record->vehicle_serial = serial;
		record->vehicle_serial_tick = interpolation_tick;
		local_facing_unit_index = iterator.index;
		local_facing_map_valid = FALSE;
		local_facing_next = TRUE;
		local_facing_map_from_next = TRUE;
		object_animation_ahead_frame(iterator.index, render_interpolation_store_frame, TRUE);
		local_facing_map_from_next = FALSE;
		local_facing_map_valid = FALSE;
	}
}

static void render_interpolation_local_facing(void)
{
	short local_player_index;

	if (!interpolation_rendering || !interpolated_objects)
		return;
	render_interpolation_vehicle_aheads();
	if (!game_time_system_continuous(_game_time_system_aim) ||
		!game_time_system_continuous(_game_time_system_animation))
	{
		return;
	}
	for (local_player_index = 0; local_player_index < MAXIMUM_LOCAL_PLAYERS; local_player_index++)
	{
		long unit_index = player_control_get_unit_index(local_player_index);
		real_euler_angles2d const *facing;
		long root_index;
		long absolute_index;
		struct interpolated_object const *root_record;

		if (unit_index == NONE || !object_try_and_get_and_verify_type(unit_index, _object_mask_unit))
			continue;
		root_index = object_get_ultimate_parent(unit_index);
		absolute_index = root_index == NONE ? NONE : DATUM_INDEX_TO_ABSOLUTE_INDEX(root_index);
		if (absolute_index < 0 || absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
			continue;
		root_record = &interpolated_objects[absolute_index];
		if (root_record->object_index != root_index || root_record->tick != interpolation_tick ||
			root_record->ahead_tick != interpolation_tick)
		{
			continue;
		}
		facing = player_control_get_facing_angles(local_player_index);
		if (!facing ||
			(local_facing_done[local_player_index].tick == interpolation_tick &&
			local_facing_done[local_player_index].unit_index == unit_index &&
			local_facing_done[local_player_index].facing.yaw == facing->yaw &&
			local_facing_done[local_player_index].facing.pitch == facing->pitch))
		{
			continue;
		}
		local_facing_done[local_player_index].tick = interpolation_tick;
		local_facing_done[local_player_index].unit_index = unit_index;
		local_facing_done[local_player_index].facing = *facing;

		local_facing_unit_index = unit_index;
		local_facing_map_valid = FALSE;
		local_facing_next = FALSE;
		if (!object_animation_ahead_frame(root_index, render_interpolation_store_frame, FALSE) ||
			!local_facing_map_valid)
		{
			continue;
		}
		local_facing_next = TRUE;
		object_animation_ahead_frame(root_index, render_interpolation_store_frame, TRUE);
	}
	local_facing_map_valid = FALSE;
}

void render_interpolation_frame_begin(void)
{
	interpolation_rendering = halo_interpolation_enabled();
	interpolation_frame++;
	interpolation_fraction = game_time_get_tick_fraction();
	render_interpolation_local_facing();
}

void render_interpolation_frame_end(void)
{
	interpolation_rendering = FALSE;
}

real render_interpolation_fraction(void)
{
	return interpolation_rendering ? interpolation_fraction : 1.0f;
}

/* Delta time (port/linux/game/delta_time.h): an object that moves every
step (delta_time.c's object_moves_continuously: a player's biped on foot, a
projectile, ...), and what it carries, is drawn where it is now, not blended
a tick behind: its pose as of the last tick moved by how far it has moved
since (its node matrices are made once a tick, its movement every step).
Whether the object is one, and the move. */
static boolean render_interpolation_continuous_offset(
	long object_index,
	real_vector3d *offset)
{
	long root_index = object_get_ultimate_parent(object_index);
	long root_absolute_index;
	struct object_datum *root;
	struct interpolated_object const *root_record;

	if (root_index == NONE)
		return FALSE;
	root = object_get(root_index);
	/* (a player's biped on foot, a projectile, ...: delta_time.c; another
	than a player's still, its velocity none, is blended as before: whatever
	moves it, it is on the tick alone, as a cutscene's animation does an AI's
	biped, which drawn from the latest tick would step at 30 Hz) */
	if (!object_moves_continuously(root_index))
		return FALSE;
	if (object_continuous_system(root_index) != _game_time_system_player &&
		root->object.translational_velocity.i == 0.0f &&
		root->object.translational_velocity.j == 0.0f &&
		root->object.translational_velocity.k == 0.0f)
	{
		return FALSE;
	}
	root_absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(root_index);
	if (root_absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
		return FALSE;
	root_record = &interpolated_objects[root_absolute_index];
	if (root_record->object_index != root_index || root_record->tick != interpolation_tick)
		return FALSE;
	offset->i = root->object.position.x - root_record->snapshot_position.x;
	offset->j = root->object.position.y - root_record->snapshot_position.y;
	offset->k = root->object.position.z - root_record->snapshot_position.z;
	return TRUE;
}

/* Delta time's animation system: a continuous object whose velocity is none
(render_interpolation_continuous_offset leaves it to the blend) but that its
steps moved since the snapshot, as a biped stopping between ticks: drawn
from where it stands, its offset since the snapshot; FALSE for one where the
snapshot left it. So a biped is drawn the same way all through a tick it
stops in, not current until it stops and a tick behind after (the drawn
pose went back and forth). HALO_DELTA_TIME_STILL_STEPPED=0: blended (the
old). */
static boolean render_interpolation_still_stepped_enabled(void)
{
	static int enabled = -1;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_STILL_STEPPED");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	return enabled != 0;
}

static boolean render_interpolation_still_stepped(
	long root_index,
	struct interpolated_object const *root_record,
	real_vector3d *offset)
{
	struct object_datum *root = object_get(root_index);

	if (!render_interpolation_still_stepped_enabled() || !object_moves_continuously(root_index))
		return FALSE;
	offset->i = root->object.position.x - root_record->snapshot_position.x;
	offset->j = root->object.position.y - root_record->snapshot_position.y;
	offset->k = root->object.position.z - root_record->snapshot_position.z;
	return offset->i != 0.0f || offset->j != 0.0f || offset->k != 0.0f;
}

/* Delta time's animation system: an AI's biped (or a body) on foot turned
since the latest snapshot by its steps between ticks, the way a turn on the
spot turns it (bipeds.c's biped_update_moving: the animation's yaw, a
step's share of it every step), which the ahead pose leaves out (it is made
without the steps' movement): `move` set to take a pose made where and as
the biped stood at the snapshot to where and as it stands, FALSE when it has
not turned (the offset alone moves it then). A player's biped is left to the
aim system (its facing in the ahead pose is the frame's input's).
HALO_DELTA_TIME_BODY_TURN=0: none, the turn drawn on the tick (the old). */
static boolean render_interpolation_body_turn(
	long root_index,
	struct interpolated_object const *root_record,
	real_matrix4x3 *move)
{
	static int enabled = -1;
	struct object_datum *root = object_get(root_index);
	real_matrix4x3 then, now, inverse;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_BODY_TURN");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	if (!enabled || root->object.type != _object_type_biped ||
		object_continuous_system(root_index) != _game_time_system_bipeds ||
		unit_get(root_index)->unit.player_index != NONE)
	{
		return FALSE;
	}
	if (root->object.forward.i == root_record->snapshot_forward.i &&
		root->object.forward.j == root_record->snapshot_forward.j &&
		root->object.forward.k == root_record->snapshot_forward.k &&
		root->object.up.i == root_record->snapshot_up.i &&
		root->object.up.j == root_record->snapshot_up.j &&
		root->object.up.k == root_record->snapshot_up.k)
	{
		return FALSE;
	}
	then.scale = 1.0f;
	then.forward = root_record->snapshot_forward;
	then.up = root_record->snapshot_up;
	cross_product3d(&then.up, &then.forward, &then.left);
	then.position = root_record->snapshot_position;
	now.scale = 1.0f;
	now.forward = root->object.forward;
	now.up = root->object.up;
	cross_product3d(&now.up, &now.forward, &now.left);
	now.position = root->object.position;
	matrix4x3_inverse(&then, &inverse);
	matrix4x3_multiply(&now, &inverse, move);
	return TRUE;
}

/* Delta time's animation system: the object drawn between its latest pose
and the next tick's, worked out ahead (render_interpolation_store_ahead), by
the phase: the pose current, not a tick behind. Both are posed where the
object stood at the tick; what moved it since moves the drawn pose with it,
rigidly, by its root's move: a continuous device's or vehicle's (its root
node now against at the tick: they are posed again every step), another
continuous object's offset (above), or none. A root that moved on the tick
alone (none of those) is blended as before. A pose whose node jumped further
than a tick allows (another pose, not this one moving) is the latest's.
NULL for the blend as before. */
/* port: (delta time) a continuous device's root node as drawn. Its ahead
pose (the next tick's, devices.c's device_animation_ahead) blended by the
phase already moves the root node where the device's position moves it (a
lift whose platform is its root node: b40_lift4800, b40_lift1600); carried
then by the root node's whole move since the tick (the steps pose it again
by the phase: devices.c's device_movement_step), it moved twice: drawn at
twice its speed between ticks and put back on each tick. Playtest of 4
December 2026, b40's lift shaft "super jittery": at 144 the platform up to
0.17 units below the rider before each tick, while the rider and the camera
moved evenly. So a device's pose is carried by what is left, from the root
node as blended to the root node as it stands (nothing for a lift; for a
door's panels, the root still, the same as before).
HALO_DELTA_TIME_DEVICE_AHEAD_POSE=1: carried by the whole move (the old) */
static boolean render_interpolation_device_whole_move(void)
{
	static int whole = -1;

	if (whole < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_DEVICE_AHEAD_POSE");

		whole = text && strcmp(text, "1") == 0;
	}
	return whole != 0;
}

static real_matrix4x3 *render_interpolation_ahead_pose(
	long object_index,
	struct interpolated_object *record)
{
	/* (a seat taken or left at the tick: from the pose last drawn,
	render_interpolation_seat_spread) */
	boolean seat = record->parent_changed_tick == interpolation_tick;
	boolean now = record->now_tick == interpolation_tick;
	/* (a vehicle's tick not as guessed: from the guess, render_interpolation_vehicle_guesses) */
	boolean guessed = record->guess_tick == interpolation_tick && render_interpolation_vehicle_guess_enabled();
	real_matrix4x3 const *latest = record->nodes + (guessed ? 5 : now ? 4 : record->latest) * record->node_capacity;
	real_matrix4x3 const *ahead = record->nodes + 3 * record->node_capacity;
	real_matrix4x3 *drawn = record->nodes + 2 * record->node_capacity;
	struct interpolation_rotation *latest_rotations = record->rotations +
		(guessed ? 4 : now ? 3 : record->latest) * record->node_capacity;
	struct interpolation_rotation *ahead_rotations = record->rotations + 2 * record->node_capacity;
	boolean *latest_rotations_valid = guessed ? &record->guess_rotations_valid :
		now ? &record->now_rotations_valid : &record->rotations_valid[record->latest];
	long root_index = object_get_ultimate_parent(object_index);
	long root_absolute_index;
	struct interpolated_object const *root_record;
	real_matrix4x3 move;
	boolean moved = FALSE;
	real_vector3d offset = { 0.0f, 0.0f, 0.0f };
	short node_index;
	boolean snap;
	/* (a device's move from its root node as blended: above) */
	real_matrix4x3 const *device_now = NULL;

	if (record->blended_frame == interpolation_frame)
		return drawn;
	if (root_index == NONE)
		return NULL;
	root_absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(root_index);
	if (root_absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
		return NULL;
	root_record = &interpolated_objects[root_absolute_index];
	if (root_record->object_index != root_index || root_record->tick != interpolation_tick)
		return NULL;

	if ((object_continuous_system(root_index) == _game_time_system_devices ||
		object_continuous_system(root_index) == _game_time_system_vehicles) &&
		object_moves_continuously(root_index))
	{
		/* (as it stands: object_get_node_matrices gives the drawn pose while
		a frame is drawn) */
		real_matrix4x3 const *now = (real_matrix4x3 const *)object_header_block_get(
			root_index, &object_get(root_index)->object.node_matrices);
		real_matrix4x3 const *then = root_record->nodes + root_record->latest * root_record->node_capacity;
		real_matrix4x3 inverse;

		matrix4x3_inverse(&then[0], &inverse);
		matrix4x3_multiply(&now[0], &inverse, &move);
		moved = TRUE;
		if (object_continuous_system(root_index) == _game_time_system_devices &&
			!render_interpolation_device_whole_move())
		{
			device_now = now;
		}
	}
	else if (render_interpolation_continuous_offset(object_index, &offset))
	{
		if (offset.i != 0.0f || offset.j != 0.0f || offset.k != 0.0f)
			((struct interpolated_object *)root_record)->stepped = TRUE;
		/* (an AI's biped turned between ticks: turned with it, above) */
		if (render_interpolation_body_turn(root_index, root_record, &move))
			moved = TRUE;
	}
	else if (render_interpolation_still_stepped(root_index, root_record, &offset))
	{
		/* (a continuous object come to rest between ticks: where it rests;
		HALO_DELTA_TIME_STILL_STEPPED=0 the old) */
		((struct interpolated_object *)root_record)->stepped = TRUE;
		if (render_interpolation_body_turn(root_index, root_record, &move))
			moved = TRUE;
	}
	else
	{
		/* (moved on the tick alone: blended as before; but not one seen
		moved by its steps since the snapshot before, which, drawn from a
		tick behind, would jump back) */
		if (root_record->has_previous &&
			(root_record->previous_snapshot_position.x != root_record->snapshot_position.x ||
			root_record->previous_snapshot_position.y != root_record->snapshot_position.y ||
			root_record->previous_snapshot_position.z != root_record->snapshot_position.z) &&
			!(root_record->previous_stepped && render_interpolation_still_stepped_enabled()))
		{
			return NULL;
		}
		/* (a biped turning on the spot, still: turned with it, above) */
		if (render_interpolation_body_turn(root_index, root_record, &move))
			moved = TRUE;
	}

	/* (so written that a position not a number snaps) */
	snap = !(distance_squared(&latest[0].position, &ahead[0].position) <= OBJECT_SNAP_DISTANCE * OBJECT_SNAP_DISTANCE);
	record->snap_node = snap ? 0 : NONE;
	for (node_index = 1; !snap && node_index < record->node_count; node_index++)
	{
		real_point3d latest_local, ahead_local;

		matrix4x3_inverse_transform_point(&latest[0], &latest[node_index].position, &latest_local);
		matrix4x3_inverse_transform_point(&ahead[0], &ahead[node_index].position, &ahead_local);
		snap = !(distance_squared(&latest_local, &ahead_local) <= NODE_SNAP_DISTANCE * NODE_SNAP_DISTANCE);
		if (snap)
			record->snap_node = node_index;
	}
	/* (a seat taken or left: from the pose last drawn, where it stands now
	before the move below, to the ahead, by the phase from the phase it was
	drawn at a tick before; as before when they are different poses,
	render_interpolation_seat_spread) */
	if (seat && !snap)
	{
		real_matrix4x3 const *last = record->nodes + 5 * record->node_capacity;
		real_matrix4x3 from[MAXIMUM_INTERPOLATED_NODES];
		real_matrix4x3 back;
		real t = (interpolation_fraction - record->seat_from_phase) / (1.0f - record->seat_from_phase);
		boolean other = FALSE;

		if (moved)
			matrix4x3_inverse(&move, &back);
		for (node_index = 0; node_index < record->node_count; node_index++)
		{
			if (moved)
			{
				matrix4x3_multiply(&back, &last[node_index], &from[node_index]);
			}
			else
			{
				from[node_index] = last[node_index];
				from[node_index].position.x -= offset.i;
				from[node_index].position.y -= offset.j;
				from[node_index].position.z -= offset.k;
			}
		}
		/* (the root may move from the seat by what a seat's change moves it,
		up to twice a node's snap; another pose's nodes as the snap above) */
		other = !(distance_squared(&from[0].position, &ahead[0].position) <= NODE_SNAP_DISTANCE * NODE_SNAP_DISTANCE * 4.0f);
		for (node_index = 1; !other && node_index < record->node_count; node_index++)
		{
			real_point3d from_local, ahead_local;

			matrix4x3_inverse_transform_point(&from[0], &from[node_index].position, &from_local);
			matrix4x3_inverse_transform_point(&ahead[0], &ahead[node_index].position, &ahead_local);
			other = !(distance_squared(&from_local, &ahead_local) <= NODE_SNAP_DISTANCE * NODE_SNAP_DISTANCE);
		}
		if (!(t >= 0.0f))
			t = 0.0f;
		else if (t > 1.0f)
			t = 1.0f;
		if (other)
		{
			seat = FALSE;
		}
		else
		{
			if (!record->ahead_rotations_valid)
			{
				for (node_index = 0; node_index < record->node_count; node_index++)
					rotation_from_matrix(&ahead[node_index], &ahead_rotations[node_index]);
				record->ahead_rotations_valid = TRUE;
			}
			for (node_index = 0; node_index < record->node_count; node_index++)
			{
				struct interpolation_rotation from_rotation;

				rotation_from_matrix(&from[node_index], &from_rotation);
				matrix_blend_rotations(&from[node_index], &ahead[node_index], &from_rotation,
					&ahead_rotations[node_index], t, &drawn[node_index]);
			}
		}
	}
	else
	{
		seat = FALSE;
	}
	if (seat)
	{
		/* (drawn above) */
	}
	else if (snap)
	{
		memcpy(drawn, latest, record->node_count * sizeof(real_matrix4x3));
	}
	else
	{
		if (!*latest_rotations_valid)
		{
			for (node_index = 0; node_index < record->node_count; node_index++)
				rotation_from_matrix(&latest[node_index], &latest_rotations[node_index]);
			*latest_rotations_valid = TRUE;
		}
		if (!record->ahead_rotations_valid)
		{
			for (node_index = 0; node_index < record->node_count; node_index++)
				rotation_from_matrix(&ahead[node_index], &ahead_rotations[node_index]);
			record->ahead_rotations_valid = TRUE;
		}
		for (node_index = 0; node_index < record->node_count; node_index++)
		{
			matrix_blend_rotations(&latest[node_index], &ahead[node_index], &latest_rotations[node_index],
				&ahead_rotations[node_index], interpolation_fraction, &drawn[node_index]);
		}
	}
	/* (a device: from its root node as blended to where it stands, above;
	the root's blend, the root's own record's latest and ahead, made here for
	what is attached to it) */
	if (device_now)
	{
		real_matrix4x3 blended_root;
		real_matrix4x3 inverse;

		if (object_index == root_index)
		{
			blended_root = drawn[0];
		}
		else if (root_record->ahead_tick == interpolation_tick)
		{
			real_matrix4x3 const *root_latest = root_record->nodes +
				(root_record->now_tick == interpolation_tick ? 4 : root_record->latest) * root_record->node_capacity;
			real_matrix4x3 const *root_ahead = root_record->nodes + 3 * root_record->node_capacity;
			struct interpolation_rotation latest_rotation, ahead_rotation;

			rotation_from_matrix(&root_latest[0], &latest_rotation);
			rotation_from_matrix(&root_ahead[0], &ahead_rotation);
			matrix_blend_rotations(&root_latest[0], &root_ahead[0], &latest_rotation, &ahead_rotation,
				interpolation_fraction, &blended_root);
		}
		else
		{
			blended_root = root_record->nodes[root_record->latest * root_record->node_capacity];
		}
		matrix4x3_inverse(&blended_root, &inverse);
		matrix4x3_multiply(&device_now[0], &inverse, &move);
	}
	/* (a biped whose tick is kept: the tick's jump from where its steps had
	it spread over the tick after, bipeds.c's biped_drawn_correction_get;
	HALO_DELTA_TIME_BIPED_CORRECTION=0 none) */
	{
		real_vector3d correction;

		if (object_get(root_index)->object.type == _object_type_biped &&
			biped_drawn_correction_get(root_index, interpolation_fraction, &correction))
		{
			if (moved)
			{
				move.position.x += correction.i;
				move.position.y += correction.j;
				move.position.z += correction.k;
			}
			else
			{
				offset.i += correction.i;
				offset.j += correction.j;
				offset.k += correction.k;
			}
		}
	}
	for (node_index = 0; node_index < record->node_count; node_index++)
	{
		if (moved)
		{
			real_matrix4x3 placed;

			matrix4x3_multiply(&move, &drawn[node_index], &placed);
			drawn[node_index] = placed;
		}
		else
		{
			drawn[node_index].position.x += offset.i;
			drawn[node_index].position.y += offset.j;
			drawn[node_index].position.z += offset.k;
		}
	}
	record->way = 'a';
	record->blended_frame = interpolation_frame;
	/* (drawn between ticks from this ahead: kept at the next snapshot, the
	vehicles' guess above) */
	if (interpolation_fraction > 0.0f)
		record->ahead_drawn_tick = interpolation_tick;
	record->drawn_fraction = interpolation_fraction;
	return drawn;
}

/* Delta time (the Warthog's jumps, 9 December 2026; scripts/delta/
hogphase.py): the poses worked out ahead in a frame (objects.c's
object_animation_ahead_frame: the vehicles' refresh, the local facing, the
mouths) asked for the node matrices of the objects they pose, a rider's
parent's seat or turret node (objects.c's object_compute_node_matrices) and
the node an aim is turned against (object_get_orientation), through
object_get_node_matrices, which while a frame is drawn gives the drawn pose
(this file's, blended by the phase), not the datum's that the ahead had just
set. So the next tick's pose of a gunner, a passenger and a driver was hung on
the vehicle as drawn at the frame's phase, part way to that next tick: the
drawn rider went between its tick's pose and a target that itself moved by
the phase, its turn and lean put a phase squared through the tick (b30's jeep
pitching as it gathered speed and as it settled after the throttle was let
go, at 120 frames a second: the gunner's arm up to 3.7 thousandths of a unit
off the straight line between ticks at a phase of 0.25 and 0.5; on the clock
a third or more of the riders' and the driver's motion in a tick's last
quarter). Now while a pose is worked out ahead the datums' own node matrices
are given (and vehicles.c's vehicle_ahead_place_enabled places the vehicle
for it). HALO_DELTA_TIME_VEHICLE_AHEAD_PLACE=0: the drawn ones (the old). */
static boolean render_interpolation_ahead_datums_enabled(void)
{
	static int enabled = -1;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_VEHICLE_AHEAD_PLACE");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	return enabled != 0;
}

real_matrix4x3 *render_interpolation_object_node_matrices(long object_index)
{
	struct interpolated_object *record;
	long absolute_index;
	real_vector3d continuous_offset;

	if (!interpolation_rendering || !interpolated_objects || object_index == NONE)
		return NULL;
	/* (a pose being worked out ahead in a frame is made from the datums as
	the ahead sets them, not from what is drawn: render_interpolation_ahead_datums) */
	if (render_interpolation_ahead_datums_enabled() && delta_time_any_object_ahead())
		return NULL;
	absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	if (absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
		return NULL;
	record = &interpolated_objects[absolute_index];
	/* (delta time's animation system: the pose current, above) */
	if (record->object_index == object_index && record->tick == interpolation_tick &&
		record->ahead_tick == interpolation_tick && game_time_system_continuous(_game_time_system_animation))
	{
		real_matrix4x3 *drawn = render_interpolation_ahead_pose(object_index, record);

		if (drawn)
			return drawn;
	}
	/* (delta time's continuous devices and vehicles, and what is attached to
	one: their poses are made every step they move (devices.c's
	device_movement_step, vehicles.c's vehicle_movement_step), so drawn as
	they stand) */
	{
		long root_index = object_get_ultimate_parent(object_index);

		if (root_index != NONE && (object_continuous_system(root_index) == _game_time_system_devices ||
			object_continuous_system(root_index) == _game_time_system_vehicles) &&
			object_moves_continuously(root_index))
		{
			return NULL;
		}
	}
	/* (delta time's continuous objects, above: the latest pose, moved) */
	if (record->object_index == object_index && record->tick == interpolation_tick &&
		render_interpolation_continuous_offset(object_index, &continuous_offset))
	{
		real_matrix4x3 const *latest = record->nodes + record->latest * record->node_capacity;
		real_matrix4x3 *drawn = record->nodes + 2 * record->node_capacity;
		short node_index;

		if (record->blended_frame != interpolation_frame)
		{
			for (node_index = 0; node_index < record->node_count; node_index++)
			{
				drawn[node_index] = latest[node_index];
				drawn[node_index].position.x += continuous_offset.i;
				drawn[node_index].position.y += continuous_offset.j;
				drawn[node_index].position.z += continuous_offset.k;
			}
			record->snap_node = NONE;
			record->way = 'o';
			record->blended_frame = interpolation_frame;
		}
		return drawn;
	}
	if (record->object_index != object_index || record->tick != interpolation_tick || !record->has_previous)
		return NULL;
	if (record->blended_frame != interpolation_frame)
	{
		real_matrix4x3 const *previous = record->nodes + (record->latest ^ 1) * record->node_capacity;
		real_matrix4x3 const *latest = record->nodes + record->latest * record->node_capacity;
		real_matrix4x3 *blended = record->nodes + 2 * record->node_capacity;
		short node_index;
		/* (so written that a position not a number snaps) */
		boolean snap = !(distance_squared(&previous[0].position, &latest[0].position) <=
			OBJECT_SNAP_DISTANCE * OBJECT_SNAP_DISTANCE);

		record->snap_node = snap ? 0 : NONE;
		/* a node moved further in the root's frame than a tick allows: the
		two snapshots are different poses, not one moving (so written that
		a position not a number snaps) */
		for (node_index = 1; !snap && node_index < record->node_count; node_index++)
		{
			real_point3d previous_local, latest_local;

			matrix4x3_inverse_transform_point(&previous[0], &previous[node_index].position, &previous_local);
			matrix4x3_inverse_transform_point(&latest[0], &latest[node_index].position, &latest_local);
			snap = !(distance_squared(&previous_local, &latest_local) <= NODE_SNAP_DISTANCE * NODE_SNAP_DISTANCE);
			if (snap)
				record->snap_node = node_index;
		}
		if (!snap)
		{
			struct interpolation_rotation *previous_rotations =
				record->rotations + (record->latest ^ 1) * record->node_capacity;
			struct interpolation_rotation *latest_rotations =
				record->rotations + record->latest * record->node_capacity;
			short snapshot;

			/* (each snapshot's rotations found once, not every frame: its
			nodes' positions may move with a correction, their rotations
			never) */
			for (snapshot = 0; snapshot < 2; snapshot++)
			{
				if (!record->rotations_valid[snapshot])
				{
					real_matrix4x3 const *nodes = record->nodes + snapshot * record->node_capacity;
					struct interpolation_rotation *rotations = record->rotations + snapshot * record->node_capacity;

					for (node_index = 0; node_index < record->node_count; node_index++)
						rotation_from_matrix(&nodes[node_index], &rotations[node_index]);
					record->rotations_valid[snapshot] = TRUE;
				}
			}
			for (node_index = 0; node_index < record->node_count; node_index++)
			{
				matrix_blend_rotations(&previous[node_index], &latest[node_index], &previous_rotations[node_index],
					&latest_rotations[node_index], interpolation_fraction, &blended[node_index]);
			}
		}
		if (snap)
			memcpy(blended, latest, record->node_count * sizeof(real_matrix4x3));
		if (correction_significant(&record->correction) || correction_significant(&record->correction_pending))
		{
			real_vector3d drawn;

			correction_drawn(&record->correction, &record->correction_pending, &drawn);
			for (node_index = 0; node_index < record->node_count; node_index++)
			{
				blended[node_index].position.x += drawn.i;
				blended[node_index].position.y += drawn.j;
				blended[node_index].position.z += drawn.k;
			}
		}
		record->way = 'b';
		record->blended_frame = interpolation_frame;
	}
	return record->nodes + 2 * record->node_capacity;
}

/* Delta time's functions system: the object's function values and change
colours drawn this frame, between the latest snapshot's and the next tick's
worked out ahead by the phase (a function that jumps held to the tick's, an
additive one blended the short way round 1: objects.c's
object_function_blend_kind); FALSE (the datum's, the tick's, drawn) when
there are none */
boolean render_interpolation_object_functions(
	long object_index,
	real *values,
	real_rgb_color *colors)
{
	struct interpolated_object const *record;
	long absolute_index;
	real t = interpolation_fraction;
	short index;

	if (!interpolation_rendering || !interpolated_objects || object_index == NONE ||
		!game_time_system_continuous(_game_time_system_functions))
	{
		return FALSE;
	}
	absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	if (absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
		return FALSE;
	record = &interpolated_objects[absolute_index];
	if (record->object_index != object_index || record->tick != interpolation_tick ||
		record->values_tick != interpolation_tick)
	{
		return FALSE;
	}
	for (index = 0; index < NUMBER_OF_OUTGOING_OBJECT_FUNCTIONS; index++)
	{
		real a = record->latest_values[index], b = record->ahead_values[index];

		switch (object_function_blend_kind(object_index, index))
		{
		case 0:
			values[index] = a + (b - a) * t;
			break;
		case 2:
		{
			real difference = b - a;

			if (difference > 0.5f)
				difference -= 1.0f;
			else if (difference < -0.5f)
				difference += 1.0f;
			values[index] = a + difference * t;
			if (values[index] < 0.0f)
				values[index] += 1.0f;
			else if (values[index] >= 1.0f)
				values[index] -= 1.0f;
			break;
		}
		default:
			values[index] = a;
			break;
		}
	}
	for (index = 0; index < NUMBER_OF_OBJECT_CHANGE_COLORS; index++)
	{
		colors[index].red = lerp(record->latest_colors[index].red, record->ahead_colors[index].red, t);
		colors[index].green = lerp(record->latest_colors[index].green, record->ahead_colors[index].green, t);
		colors[index].blue = lerp(record->latest_colors[index].blue, record->ahead_colors[index].blue, t);
	}
	return TRUE;
}

/* For the interpolation trace (bevy_bridge.c, HALO_INTERPOLATION_TRACE): the
object's node matrices drawn this frame, as the function above gives them,
and how they were found, written into state: "blend", "snap:root" or
"snap:node<n>" (the node that moved too far for a tick), or, where the
function above gives none and the latest tick's pose is drawn, "none:" and
the first of its conditions that failed ("rendering", "records", "index",
"object" (the record another object's or none), "tick" (none taken at the
latest tick) or "prev" (none at the tick before, or of other nodes)). */
real_matrix4x3 *render_interpolation_object_trace(long object_index, char *state, short state_size)
{
	real_matrix4x3 *drawn = render_interpolation_object_node_matrices(object_index);
	struct interpolated_object const *record;
	long absolute_index = object_index == NONE ? NONE : DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	char const *why;

	if (drawn)
	{
		record = &interpolated_objects[absolute_index];
		/* (and "ahead" or "ahead:snap:..." for delta time's animation
		system, "offset" for a continuous object's latest pose moved) */
		char const *prefix = record->way == 'a' ? "ahead:" : "";

		if (record->way == 'o')
			snprintf(state, state_size, "offset");
		else if (record->snap_node == NONE)
			snprintf(state, state_size, record->way == 'a' ? "ahead" : "blend");
		else if (record->snap_node == 0)
			snprintf(state, state_size, "%ssnap:root", prefix);
		else
			snprintf(state, state_size, "%ssnap:node%d", prefix, (int)record->snap_node);
		return drawn;
	}
	if (!interpolation_rendering)
		why = "rendering";
	else if (!interpolated_objects)
		why = "records";
	else if (object_index == NONE || absolute_index >= MAXIMUM_INTERPOLATED_OBJECTS)
		why = "index";
	else if (interpolated_objects[absolute_index].object_index != object_index)
		why = "object";
	else if (interpolated_objects[absolute_index].tick != interpolation_tick)
		why = "tick";
	else
		why = "prev";
	snprintf(state, state_size, "none:%s", why);
	return NULL;
}

/* ---------- corrections */

/* the object (and what it carries) moved by the netcode from where it was,
offset from where it is now: drawn from there, gliding */
void render_interpolation_correct_object(long object_index, real_vector3d const *offset)
{
	struct object_datum *object;
	long child_index;
	long absolute_index;

	/* (so written that an offset not a number is none) */
	if (!interpolated_objects || object_index == NONE ||
		!(offset->i * offset->i + offset->j * offset->j + offset->k * offset->k <= OBJECT_SNAP_DISTANCE * OBJECT_SNAP_DISTANCE))
	{
		return;
	}
	absolute_index = DATUM_INDEX_TO_ABSOLUTE_INDEX(object_index);
	if (absolute_index < MAXIMUM_INTERPOLATED_OBJECTS &&
		interpolated_objects[absolute_index].object_index == object_index)
	{
		struct interpolated_object *record = &interpolated_objects[absolute_index];
		short snapshot;
		short node_index;

		/* the snapshots where it would have been, the difference drawn */
		for (snapshot = 0; snapshot < 2; snapshot++)
		{
			real_matrix4x3 *nodes = record->nodes + snapshot * record->node_capacity;

			for (node_index = 0; node_index < record->node_count; node_index++)
			{
				nodes[node_index].position.x -= offset->i;
				nodes[node_index].position.y -= offset->j;
				nodes[node_index].position.z -= offset->k;
			}
		}
		correction_add(&record->correction, &record->correction_pending, offset);
		record->blended_frame = NONE;
	}
	/* a local player's unit (by itself, or with what it rides): its
	first-person view, which the observer poses from it, glides with it */
	{
		short local_player_index;

		for (local_player_index = 0; local_player_index < MAXIMUM_LOCAL_PLAYERS; local_player_index++)
		{
			struct interpolated_camera *camera = &interpolated_cameras[local_player_index];

			if (!camera->valid || player_control_get_unit_index(local_player_index) != object_index)
				continue;
			camera->previous.position.x -= offset->i;
			camera->previous.position.y -= offset->j;
			camera->previous.position.z -= offset->k;
			camera->latest.position.x -= offset->i;
			camera->latest.position.y -= offset->j;
			camera->latest.position.z -= offset->k;
			correction_add(&camera->correction, &camera->correction_pending, offset);
		}
	}
	object = object_get(object_index);
	for (child_index = object->object.first_child_object_index; child_index != NONE;
		child_index = object_get(child_index)->object.next_object_index)
	{
		render_interpolation_correct_object(child_index, offset);
	}
}

/* ---------- camera */

static struct observer_result direct_cameras[MAXIMUM_LOCAL_PLAYERS];

/* For the interpolation trace (render_interpolation_camera_trace): the way
render_interpolation_blended_camera last went for each local player's
camera ("raw": not drawing between ticks, or no observer; "rel": a scripted
camera moved with its object; "first": no snapshot before the latest;
"cut"; "blend"), the frame it went so and the observer's position it was
given. */
static char const *camera_trace_branches[MAXIMUM_LOCAL_PLAYERS];
static long camera_trace_frames[MAXIMUM_LOCAL_PLAYERS];
static real_point3d camera_trace_observer_positions[MAXIMUM_LOCAL_PLAYERS];

static void camera_trace(
	short local_player_index,
	char const *branch,
	struct observer_result const *observer)
{
	camera_trace_branches[local_player_index] = branch;
	camera_trace_frames[local_player_index] = interpolation_frame;
	camera_trace_observer_positions[local_player_index] = observer ? observer->position : *global_origin3d;
}

/* the way the camera of the local player was drawn this frame (above), or
"-" when it was not, and the observer's position it was drawn from */
char const *render_interpolation_camera_trace(
	short local_player_index,
	real_point3d *observer_position)
{
	if (local_player_index < 0 || local_player_index >= MAXIMUM_LOCAL_PLAYERS ||
		!camera_trace_branches[local_player_index] ||
		camera_trace_frames[local_player_index] != interpolation_frame)
	{
		*observer_position = *global_origin3d;
		return "-";
	}
	*observer_position = camera_trace_observer_positions[local_player_index];
	return camera_trace_branches[local_player_index];
}

static struct observer_result const *render_interpolation_blended_camera(
	short local_player_index,
	struct observer_result const *observer);

/* A first-person view is posed from the player's facing, which the input
turns every frame (player_control.c), but the observer keeps it as of the
last tick and the blend above draws it a tick later still. On foot, the view
points where the player aims now (display.direct_camera). In a vehicle's
seat or a cinematic the view is the seat's or the script's: left as it is.
Desktop only: display.direct_camera is not an Android setting, and its
default would otherwise apply there. */
static struct observer_result const *render_interpolation_direct_camera(
	short local_player_index,
	struct observer_result const *observer)
{
#ifdef HALO_ANDROID
	(void)local_player_index;
	return observer;
#else
	static int enabled;
	static unsigned long read_at = (unsigned long)-1;
	struct observer_result *direct;
	long unit_index;

	if (read_at != config_changes())
	{
		read_at = config_changes();
		enabled = config_boolean("display.direct_camera");
	}
	if (!enabled || !observer ||
		director_get_perspective(local_player_index) != _director_perspective_first_person ||
		director_inhibited_facing(local_player_index) ||
		cinematic_in_progress())
	{
		return observer;
	}
	unit_index = player_control_get_unit_index(local_player_index);
	if (unit_index == NONE || object_get(unit_index)->object.parent_object_index != NONE)
		return observer;

	direct = &direct_cameras[local_player_index];
	*direct = *observer;
	player_control_get_facing_direction(local_player_index, &direct->forward);
	observer_up_from_forward(&direct->forward, &direct->up);
	return direct;
#endif
}

/* delta_time.c's: the drawn camera's trace line */
void delta_time_trace_camera(short local_player_index, char const *branch, real_point3d const *position,
	real_vector3d const *forward);

struct observer_result const *render_interpolation_camera(
	short local_player_index,
	struct observer_result const *observer)
{
	struct observer_result const *drawn;
	real_point3d observer_position;

	if (local_player_index < 0 || local_player_index >= MAXIMUM_LOCAL_PLAYERS)
		return observer;
	drawn = render_interpolation_direct_camera(local_player_index,
		render_interpolation_blended_camera(local_player_index, observer));
	if (drawn)
	{
		delta_time_trace_camera(local_player_index,
			render_interpolation_camera_trace(local_player_index, &observer_position), &drawn->position, &drawn->forward);
	}
	return drawn;
}

/* between two of the observer's results: the position, the axes (up kept
square to forward) and the field of view */
static void observer_blend(
	struct observer_result const *a,
	struct observer_result const *b,
	real t,
	struct observer_result *result)
{
	real along, length;

	*result = *b;
	point_lerp(&a->position, &b->position, t, &result->position);
	vector_nlerp(&a->forward, &b->forward, t, &result->forward);
	vector_nlerp(&a->up, &b->up, t, &result->up);
	along = result->up.i * result->forward.i + result->up.j * result->forward.j + result->up.k * result->forward.k;
	result->up.i -= result->forward.i * along;
	result->up.j -= result->forward.j * along;
	result->up.k -= result->forward.k * along;
	length = vector_length(&result->up);
	if (length > 1e-6f)
	{
		result->up.i /= length;
		result->up.j /= length;
		result->up.k /= length;
	}
	else
	{
		result->up = b->up;
	}
	result->field_of_view = lerp(a->field_of_view, b->field_of_view, t);
}

/* whether an environment switch is set (not empty, not "0"), read once */
static boolean camera_cut_switch(char const *name, int *value)
{
	if (*value < 0)
	{
		char const *text = getenv(name);

		*value = text && *text && strcmp(text, "0") != 0;
	}
	return *value != 0;
}

/* Whether the camera's latest snapshot is a cut from its previous, taken
the given ticks apart, and the step's length a tick kept as the reference
for the next (see CAMERA_CUT_DISTANCE; so written that a position or
direction not a number cuts). */
static boolean camera_snapshot_cut(
	struct interpolated_camera *camera,
	real ticks)
{
	static int distance_only = -1;
	static int logging = -1;
	struct observer_result const *a = &camera->previous;
	struct observer_result const *b = &camera->latest;
	real distance = (real)sqrt(distance_squared(&a->position, &b->position));
	real step = distance / ticks;
	real reference = camera->step_reference;
	boolean turned = !(a->forward.i * b->forward.i + a->forward.j * b->forward.j + a->forward.k * b->forward.k >= CAMERA_CUT_COSINE);
	boolean jumped;

	if (!(reference >= 0.0f))
		reference = 0.0f;
	else if (reference > CAMERA_CUT_REFERENCE_MAXIMUM)
		reference = CAMERA_CUT_REFERENCE_MAXIMUM;
	if (camera_cut_switch("HALO_CAMERA_CUT_DISTANCE_ONLY", &distance_only))
	{
		jumped = !(distance <= CAMERA_CUT_DISTANCE);
	}
	else
	{
		jumped = !(step <= CAMERA_CUT_DISTANCE) &&
			!(step <= CAMERA_CUT_STEP_FACTOR * reference);
	}
	if (camera_cut_switch("HALO_CAMERA_CUT_LOG", &logging) && (turned || jumped || !(step <= CAMERA_CUT_DISTANCE)))
	{
		platform_log("render interpolation: camera at tick %ld: %.3f world units a tick, the reference %.3f: %s",
			interpolation_tick, (double)step, (double)reference,
			turned ? "a cut (turn)" : jumped ? "a cut (distance)" : "let through");
	}
	camera->step_reference = step;
	return turned || jumped;
}

/* port: (delta time's cameras system) a scripted first-person camera, a
unit's eyes (camera_set_first_person), placed where the observer has it this
frame, moved with the unit from where it stands to where it is drawn; its
direction (the unit's aim, which turns on the tick) still blended from its
snapshots. Playtest of 4 December 2026, a30's opening, "the camera leaves
the drop pod": the Chief's eyes in intro_pod_2, blended a tick behind, while
the pod, a continuous vehicle, was drawn current, so the camera trailed the
falling pod by up to a tick of its fall, out through its roof.
HALO_DELTA_TIME_FIRST_PERSON_CAMERA_BLEND=1: blended whole (the old) */
static boolean render_interpolation_first_person_camera_blended(void)
{
	static int blended = -1;

	if (blended < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_FIRST_PERSON_CAMERA_BLEND");

		blended = text && strcmp(text, "1") == 0;
	}
	return blended != 0;
}

static struct observer_result const *render_interpolation_first_person_placed(
	short local_player_index,
	struct observer_result const *observer,
	struct observer_result const *blended,
	real_vector3d const *offset,
	struct interpolated_camera *camera)
{
	if (blended != &camera->blended)
		camera->blended = *blended;
	camera->blended.position.x = observer->position.x + offset->i;
	camera->blended.position.y = observer->position.y + offset->j;
	camera->blended.position.z = observer->position.z + offset->k;
	camera_trace(local_player_index, "fp", observer);
	return &camera->blended;
}

/* Delta time's vehicles (the Warthog's frame jumps, 8 December 2026): the
chase camera of a continuous vehicle's seat is drawn where the observer has
it each frame (below), and with it the obstruction check's own unevenness.
Pressed against the ground or a wall, the check's distance goes in steps
(observer.c's observer_check_penetration: on bloodgulch's hard turn 0.04 to
0.08 world units in one frame every few frames, up and down by a few
hundredths between), and observer_ease_press takes every cut at once, so the
drawn camera stepped in by them: 37 to 76 thousandths of a unit off its
neighbours in a frame at 97 to 144 frames a second, against 10 to 18 on the
old drawing, which blends the camera from its snapshots a tick apart and so
spreads each cut over a tick. Here a cut is drawn spread the same way: the
drawn distance falls toward the placed one with a time constant of one tick
(of the observer's time), never stays further in than it, and follows a
release (eased by observer_ease_press) at once. HALO_DELTA_TIME_PRESS_SPREAD=0:
the cut at once (the old). */
real observer_port_last_dtime(void); /* observer.c */
real game_time_step_scale(void); /* game_time.c */
void observer_get_trace(short local_player_index, real *checked_focus_distance, real *focus_distance, real *timer,
	real parameter_timers[], real *raw_focus_distance); /* observer.c */

static struct
{
	long unit_index;
	/* (the interpolation frame it was drawn in, two a game frame: one not
	drawn the game frame before starts again) */
	long frame;
	real distance;
} render_interpolation_press_drawn[MAXIMUM_LOCAL_PLAYERS];

static boolean render_interpolation_press_spread_enabled(void)
{
	static int enabled = -1;

	if (enabled < 0)
	{
		char const *text = getenv("HALO_DELTA_TIME_PRESS_SPREAD");

		enabled = !(text && strcmp(text, "0") == 0);
	}
	return enabled != 0;
}

/* (a camera that follows its vehicle as it stands, placed again with its
cuts spread: above; NULL to draw the observer's own) */
static struct observer_result const *render_interpolation_press_spread(
	short local_player_index,
	long unit_index,
	struct observer_result const *observer,
	struct interpolated_camera *camera)
{
	real placed, own, timer, raw, dtime, drawn;
	real timers[8];

	/* (a run stepped a whole tick at a time, as the 30 Hz game: as before) */
	if (!render_interpolation_press_spread_enabled() || !(game_time_step_scale() < 1.0f))
	{
		render_interpolation_press_drawn[local_player_index].unit_index = NONE;
		return NULL;
	}
	observer_get_trace(local_player_index, &placed, &own, &timer, timers, &raw);
	dtime = observer_port_last_dtime();
	drawn = render_interpolation_press_drawn[local_player_index].distance;
	if (render_interpolation_press_drawn[local_player_index].unit_index != unit_index ||
		interpolation_frame - render_interpolation_press_drawn[local_player_index].frame > 2 || !(drawn > placed) ||
		!(placed >= 0.0f) || !(drawn <= own))
	{
		/* (another seat or camera, a release, no cut, or not a number: the
		placed distance) */
		drawn = placed;
	}
	else if (dtime > 0.0f)
	{
		drawn = placed + (drawn - placed) * (real)exp(-(double)dtime * (double)TICKS_PER_SECOND);
	}
	render_interpolation_press_drawn[local_player_index].unit_index = unit_index;
	render_interpolation_press_drawn[local_player_index].frame = interpolation_frame;
	render_interpolation_press_drawn[local_player_index].distance = drawn;
	if (drawn == placed)
		return NULL;
	camera->blended = *observer;
	camera->blended.position.x -= observer->forward.i * (drawn - placed);
	camera->blended.position.y -= observer->forward.j * (drawn - placed);
	camera->blended.position.z -= observer->forward.k * (drawn - placed);
	return &camera->blended;
}

static struct observer_result const *render_interpolation_blended_camera(
	short local_player_index,
	struct observer_result const *observer)
{
	struct interpolated_camera *camera;
	real t = interpolation_fraction;
	/* (a scripted first-person camera placed now: above) */
	boolean first_person_placed = FALSE;
	real_vector3d first_person_offset = { 0.0f, 0.0f, 0.0f };

	if (!interpolation_rendering || !observer)
	{
		camera_trace(local_player_index, "raw", observer);
		return observer;
	}
	camera = &interpolated_cameras[local_player_index];
	/* Delta time's continuous player (above): on foot, its camera is posed
	from where its biped is now (unit_get_camera_position: the biped's
	origin and crouch, which move every step), as the observer has it this
	frame: not blended a tick behind. (Its snapshots start again after.) */
	{
		long unit_index = player_control_get_unit_index(local_player_index);

		if (unit_index != NONE && object_get(unit_index)->object.type == _object_type_biped &&
			biped_moves_continuously(unit_index) &&
			director_get_perspective(local_player_index) == _director_perspective_first_person)
		{
			camera->valid = FALSE;
			camera_trace(local_player_index, "now", observer);
			return observer;
		}
		/* (and in a continuous vehicle's seat, first person or the chase
		camera: the vehicle is placed every step (vehicles.c's
		vehicle_movement_step), and the observer follows it as it stands) */
		if (unit_index != NONE && director_get_perspective(local_player_index) != _director_perspective_scripted)
		{
			long root_index = object_get_ultimate_parent(unit_index);

			if (root_index != unit_index && root_index != NONE &&
				object_continuous_system(root_index) == _game_time_system_vehicles &&
				object_moves_continuously(root_index))
			{
				/* (its obstruction cuts spread: above) */
				struct observer_result const *spread =
					render_interpolation_press_spread(local_player_index, unit_index, observer, camera);

				camera->valid = FALSE;
				camera_trace(local_player_index, "now", observer);
				return spread ? spread : observer;
			}
		}
	}
	/* A scripted camera that moves with an object (a cinematic's camera
	point relative to a lifepod or dropship, or a unit's eyes in one) is
	placed by the object as it stands after the last tick. Blended from its
	own snapshots (taken at the first frame after each tick, a different
	part of a tick each tick), it did not follow the object as drawn, which
	is blended from the object's snapshots, or steps from tick to tick when
	its pose snaps: it ran up to 2 m ahead of or behind the object, out
	through the lifepod's hull in a30. It is drawn where the observer has
	it, moved with the object from where the object is to where it is
	drawn. (An animated camera has no such object; a scripted first-person
	camera looks along its unit's aim, which turns once a tick, and is
	blended from its snapshots as the player's camera is.) */
	if (director_get_perspective(local_player_index) == _director_perspective_scripted)
	{
		long relative_object_index = scripted_camera_object_relative_to();
		real_matrix4x3 const *drawn;

		if (relative_object_index != NONE &&
			!scripted_camera_object_is_first_person_camera(relative_object_index) &&
			object_try_and_get_and_verify_type(relative_object_index, _object_mask_all) &&
			(drawn = render_interpolation_object_node_matrices(relative_object_index)) != NULL)
		{
			/* (as of the last tick: object_get_node_matrices gives the drawn
			pose while a frame is drawn) */
			real_matrix4x3 const *nodes = (real_matrix4x3 const *)object_header_block_get(
				relative_object_index, &object_get(relative_object_index)->object.node_matrices);

			camera->blended = *observer;
			camera->blended.position.x += drawn[0].position.x - nodes[0].position.x;
			camera->blended.position.y += drawn[0].position.y - nodes[0].position.y;
			camera->blended.position.z += drawn[0].position.z - nodes[0].position.z;
			/* (the snapshots start again after) */
			camera->valid = FALSE;
			camera_trace(local_player_index, "rel", observer);
			return &camera->blended;
		}
		/* (a unit's eyes: placed now, its direction blended, above) */
		if (relative_object_index != NONE &&
			scripted_camera_object_is_first_person_camera(relative_object_index) &&
			game_time_system_continuous(_game_time_system_cameras) &&
			!render_interpolation_first_person_camera_blended() &&
			object_try_and_get_and_verify_type(relative_object_index, _object_mask_all))
		{
			first_person_placed = TRUE;
			if ((drawn = render_interpolation_object_node_matrices(relative_object_index)) != NULL)
			{
				real_matrix4x3 const *nodes = (real_matrix4x3 const *)object_header_block_get(
					relative_object_index, &object_get(relative_object_index)->object.node_matrices);

				first_person_offset.i = drawn[0].position.x - nodes[0].position.x;
				first_person_offset.j = drawn[0].position.y - nodes[0].position.y;
				first_person_offset.k = drawn[0].position.z - nodes[0].position.z;
			}
		}
	}
	/* Delta time's cameras system: a scripted camera is drawn current, not
	blended a tick behind the characters: an animated one, which stands on
	whole frames of its animation (30 a second by its timer, which goes by
	the frame's time), between them by its timer (camera_scripting.c's
	scripted_camera_port_animation_pose); one at a point as below. A cut is
	the camera's own. */
	if (director_get_perspective(local_player_index) == _director_perspective_scripted &&
		game_time_system_continuous(_game_time_system_cameras))
	{
		camera->blended = *observer;
		if (scripted_camera_port_animation_pose(&camera->blended.position, &camera->blended.forward,
			&camera->blended.up))
		{
			camera->valid = FALSE;
			camera_trace(local_player_index, "anim", observer);
			return &camera->blended;
		}
		/* a camera at a point, not placed by an object: as the observer has
		it in the frame (the scripted camera's timer and the observer go by
		the frame's time: on the clock the main menu's camera speed changed
		0.9% frame to frame drawn so, 2.4% blended); one placed by an object
		that the branch above could not follow stays blended (the object
		stands as at the tick) */
		if (scripted_camera_object_relative_to() == NONE)
		{
			camera->valid = FALSE;
			camera_trace(local_player_index, "now", observer);
			return observer;
		}
	}
	/* the observer as it stood after each tick (the first frame drawn
	after the tick) */
	if (!camera->valid || camera->tick != interpolation_tick)
	{
		/* (its correction taken on each tick, render_interpolation_tick) */
		if (!camera->valid)
		{
			camera->correction = *global_zero_vector3d;
			camera->correction_pending = *global_zero_vector3d;
			camera->step_reference = 0.0f;
		}
		camera->has_previous = camera->valid;
		camera->previous = camera->latest;
		camera->latest = *observer;
		/* judged once, by the step a tick (over all the ticks since the
		last snapshot after a long frame), before the snapshots are moved */
		camera->cut = FALSE;
		if (camera->has_previous)
		{
			long ticks = interpolation_tick - camera->tick;

			camera->cut = camera_snapshot_cut(camera, ticks > 1 ? (real)ticks : 1.0f);
		}
		/* Several ticks since the last snapshot (a long frame): the objects
		are drawn between the last two ticks, so the camera's previous is
		where it was a tick ago, as nearly as a steady move from the last
		snapshot tells. (Blended across all the ticks since, the camera
		moved further each frame than the world it is in, out through a
		Pelican's hull for a frame.) A cut stays a cut. */
		if (camera->has_previous && interpolation_tick - camera->tick > 1 &&
			!camera->cut)
		{
			real ticks = (real)(interpolation_tick - camera->tick);
			struct observer_result previous = camera->previous;

			observer_blend(&previous, &camera->latest, (ticks - 1.0f) / ticks, &camera->previous);
		}
		camera->tick = interpolation_tick;
		camera->valid = TRUE;
	}
	if (!camera->has_previous || camera->cut)
	{
		camera_trace(local_player_index, camera->cut ? "cut" : "first", observer);
		if (first_person_placed)
			return render_interpolation_first_person_placed(local_player_index, observer, observer, &first_person_offset, camera);
		return observer;
	}

	observer_blend(&camera->previous, &camera->latest, t, &camera->blended);
	if (correction_significant(&camera->correction) || correction_significant(&camera->correction_pending))
	{
		real_vector3d drawn;

		correction_drawn(&camera->correction, &camera->correction_pending, &drawn);
		camera->blended.position.x += drawn.i;
		camera->blended.position.y += drawn.j;
		camera->blended.position.z += drawn.k;
	}
	camera_trace(local_player_index, "blend", observer);
	if (first_person_placed)
		return render_interpolation_first_person_placed(local_player_index, observer, &camera->blended, &first_person_offset, camera);
	return &camera->blended;
}

/* ---------- first-person weapon */

/* The first-person weapon and hands are posed in world space from the drawn
camera each frame, from animation state that changes once a tick: blend the
pose relative to the camera. */
void render_interpolation_first_person(
	short local_player_index,
	real_matrix4x3 *node_matrices,
	short node_count,
	struct render_camera const *camera)
{
	struct interpolated_first_person *first_person;
	real_matrix4x3 camera_matrix;
	real_matrix4x3 inverse_camera;
	struct interpolation_rotation previous_rotations[MAXIMUM_INTERPOLATED_NODES];
	struct interpolation_rotation latest_rotations[MAXIMUM_INTERPOLATED_NODES];
	short node_index;

	/* (delta time's animation system: posed between the tick's pose and
	the next tick's by first_person_weapons.c, current) */
	if (!interpolation_rendering ||
		local_player_index < 0 || local_player_index >= MAXIMUM_LOCAL_PLAYERS ||
		node_count <= 0 || node_count > MAXIMUM_INTERPOLATED_NODES ||
		game_time_system_continuous(_game_time_system_animation))
	{
		return;
	}
	first_person = &interpolated_first_person[local_player_index];
	matrix4x3_from_point_and_vectors(&camera_matrix, &camera->position, &camera->forward, &camera->up);
	matrix4x3_inverse(&camera_matrix, &inverse_camera);
	if (first_person->tick != interpolation_tick)
	{
		/* the pose drawn last, if that was at the end of the tick just
		before: not one left from before the view was last away from first
		person (zoomed, in a vehicle, dead, in a cinematic), seconds old */
		first_person->has_previous = first_person->tick == interpolation_tick - 1 &&
			first_person->node_count == node_count;
		memcpy(first_person->previous, first_person->latest, sizeof(first_person->previous));
		first_person->tick = interpolation_tick;
	}
	for (node_index = 0; node_index < node_count; node_index++)
		matrix4x3_multiply(&inverse_camera, &node_matrices[node_index], &first_person->latest[node_index]);
	first_person->node_count = node_count;
	if (!first_person->has_previous)
		return;
	/* a node that jumped further in the camera's frame than a tick allows:
	the last pose was another weapon's skeleton (of as many nodes), not this
	one moving (so written that a position not a number snaps) */
	for (node_index = 0; node_index < node_count; node_index++)
	{
		real_matrix4x3 const *previous = &first_person->previous[node_index];
		real_matrix4x3 const *latest = &first_person->latest[node_index];

		if (!(distance_squared(&previous->position, &latest->position) <=
			FIRST_PERSON_SNAP_DISTANCE * FIRST_PERSON_SNAP_DISTANCE))
		{
			return;
		}
		rotation_from_matrix(previous, &previous_rotations[node_index]);
		rotation_from_matrix(latest, &latest_rotations[node_index]);
	}
	for (node_index = 0; node_index < node_count; node_index++)
	{
		real_matrix4x3 blended;

		matrix_blend_rotations(
			&first_person->previous[node_index],
			&first_person->latest[node_index],
			&previous_rotations[node_index],
			&latest_rotations[node_index],
			interpolation_fraction,
			&blended);
		matrix4x3_multiply(&camera_matrix, &blended, &node_matrices[node_index]);
	}
}

/* ---------- time */

/* game time for animated shaders, continuous between ticks: the time of
the frame drawn (a tick behind the simulation, like the objects) */
real render_interpolation_game_time_sec(long ticks)
{
	real time;

	if (!interpolation_rendering)
		return (real)ticks * (1.0f / TICKS_PER_SECOND);
	/* (delta time's cameras system: the objects and the camera drawn are
	current, and so the time: the tick's and the phase since) */
	if (game_time_system_continuous(_game_time_system_cameras))
		return ((real)ticks + interpolation_fraction) * (1.0f / TICKS_PER_SECOND);
	time = ((real)ticks - 1.0f + interpolation_fraction) * (1.0f / TICKS_PER_SECOND);
	return time > 0.0f ? time : 0.0f;
}
