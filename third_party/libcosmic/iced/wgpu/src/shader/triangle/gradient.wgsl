struct GradientVertexInput {
    @location(0) v_pos: vec2<f32>,
    @location(1) @interpolate(flat) colors_1: vec4<u32>,
    @location(2) @interpolate(flat) colors_2: vec4<u32>,
    @location(3) @interpolate(flat) colors_3: vec4<u32>,
    @location(4) @interpolate(flat) colors_4: vec4<u32>,
    @location(5) @interpolate(flat) offsets: vec4<u32>,
    @location(6) direction: vec4<f32>,
}

struct GradientVertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) raw_position: vec2<f32>,
    @location(1) @interpolate(flat) colors_1: vec4<u32>,
    @location(2) @interpolate(flat) colors_2: vec4<u32>,
    @location(3) @interpolate(flat) colors_3: vec4<u32>,
    @location(4) @interpolate(flat) colors_4: vec4<u32>,
    @location(5) @interpolate(flat) offsets: vec4<u32>,
    @location(6) direction: vec4<f32>,
}

@vertex
fn gradient_vs_main(input: GradientVertexInput) -> GradientVertexOutput {
    var output: GradientVertexOutput;

    output.position = globals.transform * vec4<f32>(input.v_pos, 0.0, 1.0);
    output.raw_position = input.v_pos;
    output.colors_1 = input.colors_1;
    output.colors_2 = input.colors_2;
    output.colors_3 = input.colors_3;
    output.colors_4 = input.colors_4;
    output.offsets = input.offsets;
    output.direction = input.direction;

    return output;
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

    var last_index = 7;
    // The first stop past the end, without indexing by a variable: checked
    // from the last stop down, so the first one found is the one that stays.
    if (offsets_2.w >= 1.0) {
        last_index = 7;
    }
    if (offsets_2.z >= 1.0) {
        last_index = 6;
    }
    if (offsets_2.y >= 1.0) {
        last_index = 5;
    }
    if (offsets_2.x >= 1.0) {
        last_index = 4;
    }
    if (offsets_1.w >= 1.0) {
        last_index = 3;
    }
    if (offsets_1.z >= 1.0) {
        last_index = 2;
    }
    if (offsets_1.y >= 1.0) {
        last_index = 1;
    }
    if (offsets_1.x >= 1.0) {
        last_index = 0;
    }

    return gradient(input.raw_position, input.direction, colors, offsets, last_index);
}

fn random(coords: vec2<f32>) -> f32 {
    return fract(sin(dot(coords, vec2(12.9898,78.233))) * 43758.5453);
}
