struct GradientVertexInput {
    @builtin(vertex_index) vertex_index: u32,
    @location(0) @interpolate(flat) colors_1: vec4<u32>,
    @location(1) @interpolate(flat) colors_2: vec4<u32>,
    @location(2) @interpolate(flat) colors_3: vec4<u32>,
    @location(3) @interpolate(flat) colors_4: vec4<u32>,
    @location(4) @interpolate(flat) offsets: vec4<u32>,
    @location(5) direction: vec4<f32>,
    @location(6) position_and_scale: vec4<f32>,
    @location(7) border_color: vec4<f32>,
    @location(8) border_radius: vec4<f32>,
    @location(9) border_width: f32,
    @location(10) snap: u32,
}

struct GradientVertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(1) @interpolate(flat) colors_1: vec4<u32>,
    @location(2) @interpolate(flat) colors_2: vec4<u32>,
    @location(3) @interpolate(flat) colors_3: vec4<u32>,
    @location(4) @interpolate(flat) colors_4: vec4<u32>,
    @location(5) @interpolate(flat) offsets: vec4<u32>,
    @location(6) direction: vec4<f32>,
    @location(7) position_and_scale: vec4<f32>,
    @location(8) border_color: vec4<f32>,
    @location(9) border_radius: vec4<f32>,
    @location(10) border_width: f32,
}

@vertex
fn gradient_vs_main(input: GradientVertexInput) -> GradientVertexOutput {
    var out: GradientVertexOutput;

    var pos: vec2<f32> = input.position_and_scale.xy * globals.scale;
    var scale: vec2<f32> = input.position_and_scale.zw * globals.scale;

    var pos_snap = vec2<f32>(0.0, 0.0);
    var scale_snap = vec2<f32>(0.0, 0.0);

    if bool(input.snap) {
        pos_snap = round(pos + vec2(0.001, 0.001)) - pos;
        scale_snap = round(pos + scale + vec2(0.001, 0.001)) - pos - pos_snap - scale;
    }

    var min_border_radius = min(input.position_and_scale.z, input.position_and_scale.w) * 0.5;
    var border_radius: vec4<f32> = vec4<f32>(
        min(input.border_radius.x, min_border_radius),
        min(input.border_radius.y, min_border_radius),
        min(input.border_radius.z, min_border_radius),
        min(input.border_radius.w, min_border_radius)
    );

    var transform: mat4x4<f32> = mat4x4<f32>(
        vec4<f32>(scale.x + scale_snap.x + 1.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, scale.y + scale_snap.y + 1.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 1.0, 0.0),
        vec4<f32>(pos + pos_snap - vec2<f32>(0.5, 0.5), 0.0, 1.0)
    );

    out.position = globals.transform * transform * vec4<f32>(vertex_position(input.vertex_index), 0.0, 1.0);
    out.colors_1 = input.colors_1;
    out.colors_2 = input.colors_2;
    out.colors_3 = input.colors_3;
    out.colors_4 = input.colors_4;
    out.offsets = input.offsets;
    out.direction = input.direction * globals.scale;
    out.position_and_scale = vec4<f32>(pos + pos_snap, scale + scale_snap);
    out.border_color = premultiply(input.border_color);
    out.border_radius = border_radius * globals.scale;
    out.border_width = input.border_width * globals.scale;

    return out;
}

fn random(coords: vec2<f32>) -> f32 {
    return fract(sin(dot(coords, vec2(12.9898,78.233))) * 43758.5453);
}

/// One stop of [`gradient`]'s walk (lume): what the loop over the stops did
/// for stop `i`, given the stops it reads, so no array is indexed by a
/// variable. Such an index makes the shader keep both arrays in memory
/// instead of registers, for every pixel; this runs the same steps in the
/// same order, so the colour is the same.
fn gradient_step(
    color: vec4<f32>,
    coord_offset: f32,
    run: bool,
    first_offset: f32,
    first_color: vec4<f32>,
    curr_offset: f32,
    next_offset: f32,
    from_: vec4<f32>,
    to_: vec4<f32>,
    last_offset: f32,
    last_color: vec4<f32>,
) -> vec4<f32> {
    if (!run) {
        return color;
    }

    var stepped = color;

    if (coord_offset <= first_offset) {
        stepped = first_color;
    }

    if (curr_offset <= coord_offset && coord_offset <= next_offset) {
        let factor = smoothstep(curr_offset, next_offset, coord_offset);

        stepped = interpolate_color(from_, to_, factor);
    }

    if (coord_offset >= last_offset) {
        stepped = last_color;
    }

    return stepped;
}

/// Returns the current interpolated color with a max 8-stop gradient
fn gradient(
    raw_position: vec2<f32>,
    direction: vec4<f32>,
    colors: array<vec4<f32>, 8>,
    offsets: array<f32, 8>,
    last_index: i32
) -> vec4<f32> {
    let start = direction.xy;
    let end = direction.zw;

    let v1 = end - start;
    let v2 = raw_position - start;
    let unit = normalize(v1);
    let coord_offset = dot(unit, v2) / length(v1);

    // The last stop, picked without indexing by a variable (see
    // `gradient_step`); it is only read when some stop is walked.
    var last_offset = offsets[0];
    var last_color = colors[0];
    if (last_index == 1) {
        last_offset = offsets[1];
        last_color = colors[1];
    }
    if (last_index == 2) {
        last_offset = offsets[2];
        last_color = colors[2];
    }
    if (last_index == 3) {
        last_offset = offsets[3];
        last_color = colors[3];
    }
    if (last_index == 4) {
        last_offset = offsets[4];
        last_color = colors[4];
    }
    if (last_index == 5) {
        last_offset = offsets[5];
        last_color = colors[5];
    }
    if (last_index == 6) {
        last_offset = offsets[6];
        last_color = colors[6];
    }
    if (last_index == 7) {
        last_offset = offsets[7];
        last_color = colors[7];
    }

    var color: vec4<f32>;

    let noise_granularity: f32 = 0.3/255.0;

    color = gradient_step(color, coord_offset, 0 < last_index, offsets[0], colors[0], offsets[0], offsets[1], colors[0], colors[1], last_offset, last_color);
    color = gradient_step(color, coord_offset, 1 < last_index, offsets[0], colors[0], offsets[1], offsets[2], colors[1], colors[2], last_offset, last_color);
    color = gradient_step(color, coord_offset, 2 < last_index, offsets[0], colors[0], offsets[2], offsets[3], colors[2], colors[3], last_offset, last_color);
    color = gradient_step(color, coord_offset, 3 < last_index, offsets[0], colors[0], offsets[3], offsets[4], colors[3], colors[4], last_offset, last_color);
    color = gradient_step(color, coord_offset, 4 < last_index, offsets[0], colors[0], offsets[4], offsets[5], colors[4], colors[5], last_offset, last_color);
    color = gradient_step(color, coord_offset, 5 < last_index, offsets[0], colors[0], offsets[5], offsets[6], colors[5], colors[6], last_offset, last_color);
    color = gradient_step(color, coord_offset, 6 < last_index, offsets[0], colors[0], offsets[6], offsets[7], colors[6], colors[7], last_offset, last_color);

    return color + mix(-noise_granularity, noise_granularity, random(raw_position));
}

@fragment
fn gradient_fs_main(input: GradientVertexOutput) -> @location(0) vec4<f32> {
    let colors = array<vec4<f32>, 8>(
        unpack_color(input.colors_1.xy),
        unpack_color(input.colors_1.zw),
        unpack_color(input.colors_2.xy),
        unpack_color(input.colors_2.zw),
        unpack_color(input.colors_3.xy),
        unpack_color(input.colors_3.zw),
        unpack_color(input.colors_4.xy),
        unpack_color(input.colors_4.zw),
    );

    let offsets_1: vec4<f32> = unpack_u32(input.offsets.xy);
    let offsets_2: vec4<f32> = unpack_u32(input.offsets.zw);

    let offsets = array<f32, 8>(
        offsets_1.x,
        offsets_1.y,
        offsets_1.z,
        offsets_1.w,
        offsets_2.x,
        offsets_2.y,
        offsets_2.z,
        offsets_2.w,
    );

    //TODO could just pass this in to the shader but is probably more performant to just check it here
    var last_index = 7;
    // The first stop past the end, without indexing by a variable: checked
    // from the last stop down, so the first one found is the one that stays.
    if (offsets_2.w > 1.0) {
        last_index = 6;
    }
    if (offsets_2.z > 1.0) {
        last_index = 5;
    }
    if (offsets_2.y > 1.0) {
        last_index = 4;
    }
    if (offsets_2.x > 1.0) {
        last_index = 3;
    }
    if (offsets_1.w > 1.0) {
        last_index = 2;
    }
    if (offsets_1.z > 1.0) {
        last_index = 1;
    }
    if (offsets_1.y > 1.0) {
        last_index = 0;
    }
    if (offsets_1.x > 1.0) {
        last_index = -1;
    }

    var mixed_color: vec4<f32> = gradient(input.position.xy, input.direction, colors, offsets, last_index);

    let pos = input.position_and_scale.xy;
    let scale = input.position_and_scale.zw;

    var dist: f32 = rounded_box_sdf(
        -(input.position.xy - pos - scale / 2.0) * 2.0,
        scale,
        input.border_radius * 2.0
    ) / 2.0;

    if (input.border_width > 0.0) {
        mixed_color = mix(
            mixed_color,
            input.border_color,
            clamp(0.5 + dist + input.border_width, 0.0, 1.0)
        );
    }

    return mixed_color * clamp(0.5-dist, 0.0, 1.0);
}
