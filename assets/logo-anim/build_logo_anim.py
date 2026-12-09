"""Build and render the 4-second animated pemba logo in Blender (Eevee).

Usage (Blender 5.x):

    blender -b --factory-startup -P assets/logo-anim/build_logo_anim.py -- \
        --out <output-dir> [--mode preview|full] [--aspect 16x9|square|both]
        [--frames 20,60,110] [--svg assets/pemba-logo.svg] [--save-blend]

    preview  renders stills of --frames on the off-white background, per aspect.
    full     renders every frame on the off-white background per aspect and encodes
             pemba-logo-<aspect>.mp4 with ffmpeg (when it is on PATH). The 16x9
             build also renders a transparent RGBA PNG sequence for the website.

Aspects: 16x9 is 1920x1080 with the wordmark beside the bat; square is 1080x1080
with the camera reframed and the wordmark moved below the bat.

The SVG is read directly rather than through Blender's SVG importer: it only
uses absolute M/L/C/Z commands (it was traced with potrace), and parsing it
here keeps the build independent of which import add-ons a Blender install has.
Renders go to --out; keep them out of the repository.
"""

import argparse
import math
import os
import re
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET

import bpy
from mathutils import Matrix, Vector

FPS = 30
FRAMES = 120  # 4 s
PREVIEW_FRAMES = (20, 60, 110)

PX = 0.01  # metres per SVG pixel
TEAL, ORANGE, CREAM = "#17414D", "#C8642A", "#F3EEDC"
# What the camera sees behind the logo in the MP4s: a warm off-white a shade
# darker than the cream, so the cream wing lines keep an edge where they meet
# the silhouette.
BACKGROUND = "#EDE3CE"
# The world that *lights* the logo stays dark whatever the camera sees, so the
# brand colours render the same on every background.
AMBIENT = "#0D1215"

# Keyhole glow per background: (colour, peak emission, falloff, coverage gain).
# On a light background the hole shows the backdrop until the glow starts, so
# the glow there is a saturated orange that turns fully opaque early in the
# ramp; a soft, partly transparent bloom would read as a pale smudge.
GLOW_STYLES = {
    "transparent": ("#FFB25C", 14.0, 0.6, 1.0),
    "cream": ("#FF7A1A", 1.7, 0.2, 4.0),
}
GLOW = GLOW_STYLES["transparent"][0]  # point light colour

# resolution, fraction of the frame the logo fills at the end of the push-in,
# and whether the wordmark sits below the bat.
ASPECTS = {
    "16x9": ((1920, 1080), 0.70, False),
    "square": ((1080, 1080), 0.74, True),
}
STACKED_WORDMARK_SCALE = 0.8
STACKED_GAP_PX = 55

# Point the bat swings from: midway between the two sets of claws, at the
# underside of the branch (SVG pixels).
PIVOT_PX = (247.0, 78.0)


def parse_args():
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    here = os.path.dirname(os.path.abspath(__file__))
    p = argparse.ArgumentParser(prog="build_logo_anim.py")
    p.add_argument("--out", required=True, help="output directory (outside the repo)")
    p.add_argument("--mode", choices=("preview", "full"), default="preview")
    p.add_argument("--aspect", choices=(*ASPECTS, "both"), default="both")
    p.add_argument("--frames", default=",".join(map(str, PREVIEW_FRAMES)), help="preview frames")
    p.add_argument("--svg", default=os.path.join(here, "..", "pemba-logo.svg"))
    p.add_argument("--save-blend", action="store_true", help="also save the .blend to --out")
    return p.parse_args(argv)


# --------------------------------------------------------------------------- SVG


def parse_svg(path):
    """Return {path id: [subpath, ...]}, each subpath a list of segments.

    A segment is (p0, c1, c2, p1) in SVG pixels; straight lines get handles at
    thirds so they stay straight as Bezier curves.
    """
    ns = {"svg": "http://www.w3.org/2000/svg"}
    tree = ET.parse(path)
    out = {}
    for el in tree.getroot().iterfind(".//svg:path", ns):
        out[el.get("id")] = split_path(el.get("d"))
    return out


def split_path(d):
    tokens = re.findall(r"[MLCZ]|-?\d+(?:\.\d+)?", d)
    subpaths, segs, cur, start = [], [], None, None
    i = 0

    def num():
        nonlocal i
        v = (float(tokens[i]), float(tokens[i + 1]))
        i += 2
        return v

    while i < len(tokens):
        cmd = tokens[i]
        i += 1
        if cmd == "M":
            cur = start = num()
            segs = []
        elif cmd == "L":
            p1 = num()
            segs.append((cur, lerp(cur, p1, 1 / 3), lerp(cur, p1, 2 / 3), p1))
            cur = p1
        elif cmd == "C":
            c1, c2, p1 = num(), num(), num()
            segs.append((cur, c1, c2, p1))
            cur = p1
        elif cmd == "Z":
            if dist(cur, start) > 1e-6:
                segs.append((cur, lerp(cur, start, 1 / 3), lerp(cur, start, 2 / 3), start))
            subpaths.append(segs)
            cur = start
    return subpaths


def lerp(a, b, t):
    return (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t)


def dist(a, b):
    return math.hypot(a[0] - b[0], a[1] - b[1])


def bbox(subpaths):
    xs = [p[0] for sp in subpaths for seg in sp for p in seg]
    ys = [p[1] for sp in subpaths for seg in sp for p in seg]
    return min(xs), min(ys), max(xs), max(ys)


def to_world(p):
    return Vector((p[0] * PX, -p[1] * PX, 0.0))


# ---------------------------------------------------------------------- geometry


def make_shape(name, subpaths, mat, z, depth, bevel, origin_px=None, grow=0.0):
    """Extruded, bevelled mesh object from closed Bezier subpaths.

    The bevel would otherwise fatten every shape by its depth, so the outline is
    offset inwards by the same amount to keep the traced silhouette.
    """
    cu = bpy.data.curves.new(name, "CURVE")
    cu.dimensions = "2D"
    cu.fill_mode = "BOTH"
    cu.extrude = depth
    cu.bevel_depth = bevel
    cu.bevel_resolution = 3
    cu.offset = grow - bevel
    cu.resolution_u = 12
    for segs in subpaths:
        sp = cu.splines.new("BEZIER")
        sp.bezier_points.add(len(segs) - 1)
        for k, (p0, c1, _c2, _p1) in enumerate(segs):
            bp = sp.bezier_points[k]
            bp.co = to_world(p0)
            bp.handle_right_type = bp.handle_left_type = "FREE"
            bp.handle_right = to_world(c1)
            bp.handle_left = to_world(segs[k - 1][2])  # previous segment's c2
        sp.use_cyclic_u = True
    tmp = bpy.data.objects.new(name + "_curve", cu)
    bpy.context.scene.collection.objects.link(tmp)
    deps = bpy.context.evaluated_depsgraph_get()
    mesh = bpy.data.meshes.new_from_object(tmp.evaluated_get(deps))
    bpy.data.objects.remove(tmp)
    bpy.data.curves.remove(cu)

    mesh.shade_smooth()
    mesh.set_sharp_from_angle(angle=math.radians(35))
    origin = to_world(origin_px) if origin_px else Vector()
    mesh.transform(Matrix.Translation(-origin))
    mesh.materials.append(mat)
    ob = bpy.data.objects.new(name, mesh)
    ob.location = origin + Vector((0, 0, z))
    bpy.context.scene.collection.objects.link(ob)
    return ob


def centre(subpaths):
    x0, y0, x1, y1 = bbox(subpaths)
    return ((x0 + x1) / 2, (y0 + y1) / 2)


# --------------------------------------------------------------------- materials


def srgb_to_linear(hex_colour, alpha=1.0):
    h = hex_colour.lstrip("#")
    out = []
    for k in range(3):
        c = int(h[2 * k : 2 * k + 2], 16) / 255
        out.append(c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4)
    return (*out, alpha)


def matte(name, hex_colour, roughness=0.85, emission=0.0):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    bsdf = m.node_tree.nodes["Principled BSDF"]
    bsdf.inputs["Base Color"].default_value = srgb_to_linear(hex_colour)
    bsdf.inputs["Roughness"].default_value = roughness
    bsdf.inputs["Specular IOR Level"].default_value = 0.08
    if emission:
        bsdf.inputs["Emission Color"].default_value = srgb_to_linear(hex_colour)
        bsdf.inputs["Emission Strength"].default_value = emission
    return m


def with_reveal(base, x_from, x_to):
    """Copy of `base` that is cut away to the right of an animated X position.

    Returns (material, value node); keyframe the value node from x_from to x_to.
    """
    m = base.copy()
    m.name = base.name + "_reveal"
    nt = m.node_tree
    bsdf = nt.nodes["Principled BSDF"]
    tc = nt.nodes.new("ShaderNodeTexCoord")
    sep = nt.nodes.new("ShaderNodeSeparateXYZ")
    val = nt.nodes.new("ShaderNodeValue")
    val.outputs[0].default_value = x_from
    cmp = nt.nodes.new("ShaderNodeMath")
    cmp.operation = "LESS_THAN"
    nt.links.new(tc.outputs["Object"], sep.inputs[0])
    nt.links.new(sep.outputs["X"], cmp.inputs[0])
    nt.links.new(val.outputs[0], cmp.inputs[1])
    nt.links.new(cmp.outputs[0], bsdf.inputs["Alpha"])
    m.surface_render_method = "DITHERED"
    return m, val


def glow_material():
    """Warm emissive card that fades out towards its rim.

    Returns (material, level node). Keyframe the level from 0 (card invisible,
    so the keyhole shows the background) to 1 (full glow). Colour, peak and
    falloff are set per background by style_glow().
    """
    m = bpy.data.materials.new("keyhole_glow")
    m.use_nodes = True
    m.surface_render_method = "DITHERED"
    nt = m.node_tree
    nt.nodes.clear()
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    em = nt.nodes.new("ShaderNodeEmission")
    em.name = "glow_emission"
    clear = nt.nodes.new("ShaderNodeBsdfTransparent")
    mix = nt.nodes.new("ShaderNodeMixShader")
    level = nt.nodes.new("ShaderNodeValue")
    level.outputs[0].default_value = 0.0
    strength = nt.nodes.new("ShaderNodeMath")
    strength.operation = "MULTIPLY"
    strength.name = "glow_peak"
    # Generated coords run 0..1 across the card; recentre to -1..1 so the
    # spherical gradient is 1 at the centre and 0 at the rim.
    tc = nt.nodes.new("ShaderNodeTexCoord")
    recentre = nt.nodes.new("ShaderNodeVectorMath")
    recentre.operation = "MULTIPLY_ADD"
    recentre.inputs[1].default_value = (2.0, 2.0, 2.0)
    recentre.inputs[2].default_value = (-1.0, -1.0, -1.0)
    grad = nt.nodes.new("ShaderNodeTexGradient")
    grad.gradient_type = "SPHERICAL"
    falloff = nt.nodes.new("ShaderNodeMapRange")
    falloff.name = "glow_falloff"
    cover = nt.nodes.new("ShaderNodeMath")
    cover.operation = "MULTIPLY"
    gain = nt.nodes.new("ShaderNodeMath")
    gain.name = "glow_gain"
    gain.operation = "MULTIPLY"
    gain.use_clamp = True
    nt.links.new(tc.outputs["Generated"], recentre.inputs[0])
    nt.links.new(recentre.outputs[0], grad.inputs["Vector"])
    nt.links.new(grad.outputs["Fac"], falloff.inputs["Value"])
    nt.links.new(falloff.outputs["Result"], cover.inputs[0])
    nt.links.new(level.outputs[0], cover.inputs[1])
    nt.links.new(level.outputs[0], strength.inputs[0])
    nt.links.new(strength.outputs[0], em.inputs["Strength"])
    nt.links.new(cover.outputs[0], gain.inputs[0])
    nt.links.new(gain.outputs[0], mix.inputs["Fac"])
    nt.links.new(clear.outputs[0], mix.inputs[1])
    nt.links.new(em.outputs[0], mix.inputs[2])
    nt.links.new(mix.outputs[0], out.inputs["Surface"])
    return m, level


# -------------------------------------------------------------------- animation


def key(target, path, frames_values, index=-1):
    """Keyframe target.path at (frame, value) pairs with eased Bezier keys.

    New keys default to Bezier with auto-clamped handles, which ease in and out
    of every key and never overshoot between keys. That makes each key an
    extreme of the motion, so springs are written as their peaks.
    """
    for f, v in frames_values:
        if index >= 0:
            getattr(target, path)[index] = v
        else:
            setattr(target, path, v)
        target.keyframe_insert(path, index=index, frame=f)


def set_easing_defaults():
    edit = bpy.context.preferences.edit
    edit.keyframe_new_interpolation_type = "BEZIER"
    edit.keyframe_new_handle_type = "AUTO_CLAMPED"


# ------------------------------------------------------------------------ build


def reset():
    """Empty the file so a second aspect builds from scratch."""
    for coll in (
        bpy.data.objects, bpy.data.meshes, bpy.data.curves, bpy.data.materials,
        bpy.data.lights, bpy.data.cameras, bpy.data.worlds, bpy.data.actions,
    ):
        for block in list(coll):
            coll.remove(block)


def build(svg_path, aspect):
    paths = parse_svg(svg_path)
    sc = bpy.context.scene
    reset()
    (res_x, res_y), fill, stacked = ASPECTS[aspect]

    teal = matte("teal", TEAL)
    orange = matte("orange", ORANGE)
    cream = matte("cream", CREAM, roughness=0.6, emission=0.15)

    # Stacking: the teal body is the full bat silhouette; orange and cream sit
    # slightly in front so their faces never z-fight with it.
    depth, bevel = 0.05, 0.008
    z_face, z_eye, z_glint = 0.012, 0.022, 0.03

    # ---- branch (draws in left to right) -----------------------------------
    bx0, _, bx1, _ = bbox(paths["branch"])
    branch_mat, reveal = with_reveal(teal, bx0 * PX - 0.05, bx0 * PX - 0.05)
    claw_mat, claw_reveal = with_reveal(cream, bx0 * PX - 0.05, bx0 * PX - 0.05)
    make_shape("branch", paths["branch"], branch_mat, 0.0, depth, bevel)
    make_shape("claw_lines", paths["claw-lines"], claw_mat, z_face, depth, bevel * 0.25)
    for value in (reveal, claw_reveal):
        key(value.outputs[0], "default_value", [(1, bx0 * PX - 0.05), (16, bx1 * PX + 0.05)])

    # ---- bat (swings from the claws) ----------------------------------------
    pivot = bpy.data.objects.new("bat_pivot", None)
    pivot.location = to_world(PIVOT_PX)
    sc.collection.objects.link(pivot)
    parts = [
        make_shape("body", paths["body"], teal, 0.0, depth, bevel),
        make_shape("wing_edge", paths["wing-edge"], cream, z_face, depth, bevel * 0.5),
    ]

    # Split the face's holes: the two eye holes get an orange plug (so the eye
    # can start shut) and a teal eye on top that squashes open.
    face_sps = paths["face"]
    outer = max(face_sps, key=lambda sp: area(bbox([sp])))
    eye_holes = sorted(
        (sp for sp in face_sps if sp is not outer and 520 < centre([sp])[1] < 580),
        key=lambda sp: centre([sp])[0],
    )
    if len(eye_holes) != 2:
        raise SystemExit(f"expected 2 eye holes in #face, found {len(eye_holes)}")
    parts.append(make_shape("face", face_sps, orange, z_face, depth, bevel))
    glints = sorted(paths["eyes"], key=lambda sp: centre([sp])[0])
    if len(glints) != 2:
        raise SystemExit(f"expected 2 glints in #eyes, found {len(glints)}")
    eyes, glint_obs = [], []
    for side, hole, glint in zip(("l", "r"), eye_holes, glints):
        # Unbevelled and slightly oversized, sitting just proud of the face, so
        # the closed lid shows no seam where it meets the hole's bevel.
        parts.append(make_shape(f"eyelid_{side}", [hole], orange, z_face + bevel + 0.001, depth, 0.0, grow=0.012))
        eye = make_shape(f"eye_{side}", [hole], teal, z_eye, depth, bevel * 0.5, centre([hole]))
        g = make_shape(f"glint_{side}", [glint], cream, z_glint, depth, bevel * 0.25, centre([glint]))
        eyes.append(eye)
        glint_obs.append(g)
        parts += [eye, g]

    # ---- keyhole glow: card + light behind the body, seen only through the hole
    kx0, ky0, kx1, ky1 = 214.0, 210.0, 281.0, 396.0  # keyhole bounds in px
    glow_mat, glow_level = glow_material()
    bpy.ops.mesh.primitive_circle_add(vertices=64, fill_type="NGON", radius=1.0)
    card = bpy.context.active_object
    card.name = "keyhole_glow"
    card.data.materials.append(glow_mat)
    card.location = to_world(((kx0 + kx1) / 2, (ky0 + ky1) / 2 - 5)) + Vector((0, 0, -0.18))
    card.scale = ((kx1 - kx0) * 0.95 * PX, (ky1 - ky0) * 0.68 * PX, 1.0)
    card.visible_shadow = False
    parts.append(card)

    light_data = bpy.data.lights.new("keyhole_light", "POINT")
    light_data.color = srgb_to_linear(GLOW)[:3]
    light_data.shadow_soft_size = 0.25
    light_data.energy = 0.0
    lamp = bpy.data.objects.new("keyhole_light", light_data)
    lamp.location = to_world(((kx0 + kx1) / 2, 300.0)) + Vector((0, 0, -0.12))
    sc.collection.objects.link(lamp)
    parts.append(lamp)

    for ob in parts:
        ob.parent = pivot
        ob.matrix_parent_inverse = pivot.matrix_world.inverted()

    # ---- wordmark: one material per letter so each can fade on its own ------
    letters = []
    for ch in "pemba":
        m = teal.copy()
        m.name = f"teal_{ch}"
        m.surface_render_method = "DITHERED"
        letters.append((make_shape(f"letter_{ch}", paths[f"letter-{ch}"], m, 0.0, depth, bevel), m))

    bat_box = bbox(paths["branch"] + paths["body"] + paths["face"])
    word_box = bbox([sp for ch in "pemba" for sp in paths[f"letter-{ch}"]])
    if stacked:
        # Centre the wordmark under the bat. Letters keep their traced geometry
        # and are placed with a scale-and-offset about the world origin.
        k = STACKED_WORDMARK_SCALE
        old = ((word_box[0] + word_box[2]) / 2, word_box[1])
        new = (PIVOT_PX[0], bat_box[3] + STACKED_GAP_PX)
        offset = to_world(new) - k * to_world(old)
        for ob, _m in letters:
            ob.scale = (k, k, 1.0)
            ob.location = (offset.x, offset.y, 0.0)
        half_w = (word_box[2] - word_box[0]) * k / 2
        word_box = (new[0] - half_w, new[1], new[0] + half_w, new[1] + (word_box[3] - word_box[1]) * k)

    # ---- lighting / world -----------------------------------------------------
    sun_data = bpy.data.lights.new("key", "SUN")
    sun_data.energy = 3.2
    sun_data.angle = math.radians(8)
    sun = bpy.data.objects.new("key", sun_data)
    sun.rotation_euler = (math.radians(18), math.radians(-14), 0)
    sc.collection.objects.link(sun)

    # Camera rays see the cream backdrop; lighting comes from the dark ambient.
    world = bpy.data.worlds.new("bg")
    world.use_nodes = True
    wt = world.node_tree
    ambient = wt.nodes["Background"]
    ambient.inputs["Color"].default_value = srgb_to_linear(AMBIENT)
    backdrop = wt.nodes.new("ShaderNodeBackground")
    backdrop.inputs["Color"].default_value = srgb_to_linear(BACKGROUND)
    path = wt.nodes.new("ShaderNodeLightPath")
    mix = wt.nodes.new("ShaderNodeMixShader")
    wt.links.new(path.outputs["Is Camera Ray"], mix.inputs["Fac"])
    wt.links.new(ambient.outputs[0], mix.inputs[1])
    wt.links.new(backdrop.outputs[0], mix.inputs[2])
    wt.links.new(mix.outputs[0], wt.nodes["World Output"].inputs["Surface"])
    sc.world = world

    # ---- camera: slow push-in, framed to the layout --------------------------
    x0, y0 = min(bat_box[0], word_box[0]), min(bat_box[1], word_box[1])
    x1, y1 = max(bat_box[2], word_box[2]), max(bat_box[3], word_box[3])
    cx, cy = (x0 + x1) / 2 * PX, -(y0 + y1) / 2 * PX
    cam_data = bpy.data.cameras.new("cam")
    cam_data.lens = 85
    cam_data.sensor_fit = "HORIZONTAL"
    cam = bpy.data.objects.new("cam", cam_data)
    sc.collection.objects.link(cam)
    sc.camera = cam
    # Distance at which the layout fills `fill` of the limiting frame dimension.
    view_per_m = cam_data.sensor_width / cam_data.lens
    d_end = max(
        (x1 - x0) * PX / fill / view_per_m,
        (y1 - y0) * PX / fill / (view_per_m * res_y / res_x),
    )
    d_start = d_end * 1.115
    cam.location = (cx, cy, d_start)
    key(cam, "location", [(1, d_start), (FRAMES, d_end)], index=2)
    sc.render.resolution_x, sc.render.resolution_y = res_x, res_y

    animate(pivot, eyes, glint_obs, glow_level, light_data, letters)
    return sc


def area(b):
    return (b[2] - b[0]) * (b[3] - b[1])


def animate(pivot, eyes, glints, glow_level, light, letters):
    """All timing lives here. Frame 1 is t=0; 30 frames per second."""
    # 0-1.2 s: the bat appears swung up and swings down from the claws, settling
    # in three damped half-swings. It grows out of the claws over the first few
    # frames, timed to the branch reveal passing them.
    deg = math.radians
    key(pivot, "scale", [(5, (0.0, 0.0, 0.0)), (10, (1.0, 1.0, 1.0))])
    key(
        pivot,
        "rotation_euler",
        [
            (5, (0, 0, deg(66))),
            (16, (0, 0, deg(-24))),
            (24, (0, 0, deg(10))),
            (30, (0, 0, deg(-4))),
            (34, (0, 0, deg(1.2))),
            (37, (0, 0, 0)),
            # 3.2-4 s: a very small sway in the hold.
            (97, (0, 0, 0)),
            (108, (0, 0, deg(1.0))),
            (120, (0, 0, deg(-0.6))),
        ],
    )

    # 1.2-2.2 s: keyhole lights up from behind (access granted).
    key(glow_level.outputs[0], "default_value", [(37, 0.0), (52, 1.0), (66, 0.65)])
    key(light, "energy", [(37, 0.0), (52, 60.0), (66, 40.0)])

    # Eyes squash open, glints follow a few frames after they finish.
    for eye in eyes:
        key(eye, "scale", [(40, (1.0, 0.06, 1.0)), (50, (1.0, 1.0, 1.0))])
    for g in glints:
        key(g, "scale", [(54, (0.0, 0.0, 1.0)), (59, (1.0, 1.0, 1.0))])

    # 2.2-3.2 s: wordmark slides in from the right, letters staggered.
    for i, (ob, mat) in enumerate(letters):
        start, end = 67 + 4 * i, 67 + 4 * i + 14
        x = ob.location.x
        key(ob, "location", [(start, x + 2.2), (end, x)], index=0)
        alpha = mat.node_tree.nodes["Principled BSDF"].inputs["Alpha"]
        key(alpha, "default_value", [(start, 0.0), (start + 9, 1.0)])


# ----------------------------------------------------------------------- render


def setup_render(sc, transparent):
    sc.render.engine = "BLENDER_EEVEE"
    sc.render.resolution_percentage = 100
    sc.render.fps = FPS
    sc.frame_start, sc.frame_end = 1, FRAMES
    sc.render.film_transparent = transparent
    sc.eevee.taa_render_samples = 64
    sc.view_settings.view_transform = "Standard"  # keep brand hex colours exact
    sc.view_settings.look = "None"
    img = sc.render.image_settings
    img.file_format = "PNG"
    img.color_mode = "RGBA" if transparent else "RGB"
    img.color_depth = "8"
    style_glow("transparent" if transparent else "cream")
    setup_bloom(sc)


def style_glow(style):
    colour, peak, falloff, gain = GLOW_STYLES[style]
    nt = bpy.data.materials["keyhole_glow"].node_tree
    nt.nodes["glow_emission"].inputs["Color"].default_value = srgb_to_linear(colour)
    nt.nodes["glow_peak"].inputs[1].default_value = peak
    nt.nodes["glow_falloff"].inputs["From Max"].default_value = falloff
    nt.nodes["glow_gain"].inputs[1].default_value = gain


def setup_bloom(sc):
    """Soft bloom so the keyhole glow spills a little past the hole's edge."""
    tree = bpy.data.node_groups.get("bloom") or bpy.data.node_groups.new("bloom", "CompositorNodeTree")
    tree.nodes.clear()
    if not tree.interface.items_tree:
        tree.interface.new_socket("Image", in_out="OUTPUT", socket_type="NodeSocketColor")
    rl = tree.nodes.new("CompositorNodeRLayers")
    glare = tree.nodes.new("CompositorNodeGlare")
    out = tree.nodes.new("NodeGroupOutput")
    glare.inputs["Type"].default_value = "Bloom"
    glare.inputs["Threshold"].default_value = 1.5
    glare.inputs["Strength"].default_value = 0.6
    glare.inputs["Size"].default_value = 0.6
    tree.links.new(rl.outputs["Image"], glare.inputs["Image"])
    tree.links.new(glare.outputs["Image"], out.inputs[0])
    sc.compositing_node_group = tree


def render_frames(sc, frames, pattern):
    for f in frames:
        sc.frame_set(f)
        sc.render.filepath = pattern % f
        bpy.ops.render.render(write_still=True)


def encode_mp4(frames_dir, mp4):
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        print("ffmpeg not on PATH; skipped", mp4, "- frames are in", frames_dir)
        return
    subprocess.run(
        [
            ffmpeg, "-y", "-loglevel", "error",
            "-framerate", str(FPS), "-start_number", "1",
            "-i", os.path.join(frames_dir, "frame_%04d.png"),
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "16",
            "-preset", "slow", "-movflags", "+faststart",
            mp4,
        ],
        check=True,
    )


def main():
    args = parse_args()
    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)
    aspects = list(ASPECTS) if args.aspect == "both" else [args.aspect]
    all_frames = range(1, FRAMES + 1)

    for aspect in aspects:
        set_easing_defaults()
        sc = build(os.path.abspath(args.svg), aspect)
        if args.save_blend:
            bpy.ops.wm.save_as_mainfile(filepath=os.path.join(out, f"pemba-logo-{aspect}.blend"))

        if args.mode == "preview":
            setup_render(sc, transparent=False)
            frames = [int(f) for f in args.frames.split(",")]
            render_frames(sc, frames, os.path.join(out, f"preview_{aspect}_%03d.png"))
            continue

        cream = os.path.join(out, aspect, "cream")
        os.makedirs(cream, exist_ok=True)
        setup_render(sc, transparent=False)
        render_frames(sc, all_frames, os.path.join(cream, "frame_%04d.png"))
        encode_mp4(cream, os.path.join(out, f"pemba-logo-{aspect}.mp4"))

        if aspect == "16x9":
            alpha = os.path.join(out, aspect, "transparent")
            os.makedirs(alpha, exist_ok=True)
            setup_render(sc, transparent=True)
            render_frames(sc, all_frames, os.path.join(alpha, "frame_%04d.png"))


if __name__ == "__main__":
    main()
