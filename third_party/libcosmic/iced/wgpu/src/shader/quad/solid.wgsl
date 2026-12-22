struct SolidVertexInput {
    @builtin(vertex_index) vertex_index: u32,
    @location(0) color: vec4<f32>,
    @location(1) pos: vec2<f32>,
    @location(2) scale: vec2<f32>,
    @location(3) border_color: vec4<f32>,
    @location(4) border_radius: vec4<f32>,
    @location(5) border_width: f32,
    @location(6) shadow_color: vec4<f32>,
    @location(7) shadow_offset: vec2<f32>,
    @location(8) shadow_blur_radius: f32,
    @location(9) snap: u32,
}

struct SolidVertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) border_color: vec4<f32>,
    @location(2) pos: vec2<f32>,
    @location(3) scale: vec2<f32>,
    @location(4) border_radius: vec4<f32>,
    @location(5) border_width: f32,
    @location(6) shadow_color: vec4<f32>,
    @location(7) shadow_offset: vec2<f32>,
    @location(8) shadow_blur_radius: f32,
}

@vertex
fn solid_vs_main(input: SolidVertexInput) -> SolidVertexOutput {
    var out: SolidVertexOutput;

    var pos: vec2<f32> = (input.pos + min(input.shadow_offset, vec2<f32>(0.0, 0.0)) - input.shadow_blur_radius) * globals.scale;
    var scale: vec2<f32> = (input.scale + vec2<f32>(abs(input.shadow_offset.x), abs(input.shadow_offset.y)) + input.shadow_blur_radius * 2.0) * globals.scale;

    var pos_snap = vec2<f32>(0.0, 0.0);
    var scale_snap = vec2<f32>(0.0, 0.0);

    if (input.snap & 1u) != 0u {
        pos_snap = round(pos + vec2(0.001, 0.001)) - pos;
        scale_snap = round(pos + scale + vec2(0.001, 0.001)) - pos - pos_snap - scale;
    }

    let border_radius = min(input.border_radius, vec4(min(input.scale.x, input.scale.y) / 2.0));

    var transform: mat4x4<f32> = mat4x4<f32>(
        vec4<f32>(scale.x + scale_snap.x + 1.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, scale.y + scale_snap.y + 1.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 1.0, 0.0),
        vec4<f32>(pos + pos_snap - vec2<f32>(0.5, 0.5), 0.0, 1.0)
    );

    let unit = vertex_position(input.vertex_index);
    let region = input.snap >> 1u;
    let to_clip = globals.transform * transform;

    if region == 0u {
        out.position = to_clip * vec4<f32>(unit, 0.0, 1.0);
    } else {
        // lume: a quad with nothing inside (see `quad::Batch::add`) is drawn
        // as four bands around a hole where the shader gives 0 (blending it
        // changes nothing): `region` is the band. The hole's edges are on
        // whole pixels, so the bands meet without a pixel drawn twice or
        // missed; their outer edges are the quad's own, worked out the same
        // way, so the pixels drawn are the quad's but for the hole.
        let outer_min = transform[3].xy;
        let outer_max = transform[3].xy + vec2<f32>(transform[0].x, transform[1].y);
        let shape_min = input.pos * globals.scale + pos_snap;
        let shape_max = shape_min + input.scale * globals.scale + scale_snap;
        let radius = border_radius * globals.scale;
        let inset = max(
            max(max(radius.x, radius.y), max(radius.z, radius.w)),
            input.border_width * globals.scale + 0.5,
        ) + 1.0;
        let hole_min = ceil(shape_min + inset);
        let hole_max = floor(shape_max - inset);
        let has_hole = hole_min.x > outer_min.x && hole_min.y > outer_min.y
            && hole_max.x < outer_max.x && hole_max.y < outer_max.y
            && hole_max.x > hole_min.x && hole_max.y > hole_min.y;

        // In clip space: the quad's corners as the whole quad has them, and
        // the hole's.
        let outer_0 = (to_clip * vec4<f32>(0.0, 0.0, 0.0, 1.0)).xy;
        let outer_1 = (to_clip * vec4<f32>(1.0, 1.0, 0.0, 1.0)).xy;
        let hole_0 = (globals.transform * vec4<f32>(hole_min, 0.0, 1.0)).xy;
        let hole_1 = (globals.transform * vec4<f32>(hole_max, 0.0, 1.0)).xy;

        var band_0 = outer_0;
        var band_1 = outer_1;

        if !has_hole {
            // The top band is all of it, the others are empty.
            if region != 1u {
                band_1 = band_0;
            }
        } else if region == 1u {
            band_1.y = hole_0.y;
        } else if region == 2u {
            band_0.y = hole_1.y;
        } else if region == 3u {
            band_0.y = hole_0.y;
            band_1 = vec2<f32>(hole_0.x, hole_1.y);
        } else {
            band_0 = vec2<f32>(hole_1.x, hole_0.y);
            band_1.y = hole_1.y;
        }

        out.position = vec4<f32>(select(band_0, band_1, unit > vec2<f32>(0.5)), 0.0, 1.0);
    }

    out.color = premultiply(input.color);
    out.border_color = premultiply(input.border_color);
    out.pos = input.pos * globals.scale + pos_snap;
    out.scale = input.scale * globals.scale + scale_snap;
    out.border_radius = border_radius * globals.scale;
    out.border_width = input.border_width * globals.scale;
    out.shadow_color = premultiply(input.shadow_color);
    out.shadow_offset = input.shadow_offset * globals.scale;
    out.shadow_blur_radius = input.shadow_blur_radius * globals.scale;

    return out;
}

@fragment
fn solid_fs_main(
    input: SolidVertexOutput
) -> @location(0) vec4<f32> {
    var mixed_color: vec4<f32> = input.color;

    var dist = rounded_box_sdf(
        -(input.position.xy - input.pos - input.scale * 0.5) * 2.0,
        input.scale,
        input.border_radius * 2.0
    ) / 2.0;

    if (input.border_width > 0.0) {
        mixed_color = mix(
            input.color,
            input.border_color,
            clamp(0.5 + dist + input.border_width, 0.0, 1.0)
        );
    }

    var quad_alpha: f32 = clamp(0.5-dist, 0.0, 1.0);

    let quad_color = mixed_color * quad_alpha;

    if input.shadow_color.a > 0.0 {
        var shadow_dist: f32 = rounded_box_sdf(
            -(input.position.xy - input.pos - input.shadow_offset - input.scale/2.0) * 2.0,
            input.scale,
            input.border_radius * 2.0
        ) / 2.0;
        let shadow_alpha = 1.0 - smoothstep(-input.shadow_blur_radius, input.shadow_blur_radius, max(shadow_dist, 0.0));

        return mix(quad_color, input.shadow_color, (1.0 - quad_alpha) * shadow_alpha);
    } else {
        return quad_color;
    }
}
