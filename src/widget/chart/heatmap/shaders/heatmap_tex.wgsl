// Camera/Params + shared helpers come from common.wgsl

struct VertexInput {
    @location(0) local_pos: vec2<f32>,
};

struct VertexOutput {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(1) @binding(0)
var heatmap_rg: texture_2d<u32>;

// Five-stop spectra for the single-scale colour modes, t in [0, 1].
fn spectrum(stops: array<vec3<f32>, 5>, t: f32) -> vec3<f32> {
    let x = clamp(t, 0.0, 1.0) * 4.0;
    let i = min(u32(floor(x)), 3u);
    return mix(stops[i], stops[i + 1u], x - f32(i));
}

// Bookmap-style: thin liquidity stays dark navy, walls go cyan -> yellow -> orange-red.
fn thermal(t: f32) -> vec3<f32> {
    return spectrum(array<vec3<f32>, 5>(
        vec3<f32>(0.02, 0.06, 0.16),
        vec3<f32>(0.04, 0.24, 0.52),
        vec3<f32>(0.10, 0.70, 0.84),
        vec3<f32>(1.00, 0.84, 0.20),
        vec3<f32>(1.00, 0.34, 0.10),
    ), t);
}

fn ember(t: f32) -> vec3<f32> {
    return spectrum(array<vec3<f32>, 5>(
        vec3<f32>(0.16, 0.03, 0.06),
        vec3<f32>(0.55, 0.05, 0.13),
        vec3<f32>(0.94, 0.19, 0.25),
        vec3<f32>(1.00, 0.55, 0.25),
        vec3<f32>(1.00, 0.93, 0.80),
    ), t);
}

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    out.pos = vec4<f32>(input.local_pos * 2.0, 0.0, 1.0);
    out.uv = input.local_pos + vec2<f32>(0.5, 0.5);
    return out;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let viewport = camera.b.xy;

    let screen_xy = input.uv * viewport;
    let world = screen_to_world(screen_xy);

    if (world.x > 0.0) {
        return vec4<f32>(0.0);
    }

    let col_w = max(params.grid.x, 1e-12);
    let row_h = max(params.grid.y, 1e-12);
    let steps_per = max(params.grid.z, 1.0);
    let steps_per_i = max(i32(round(steps_per)), 1);

    let tex_w_u = u32(params.heatmap_tex.x);
    let tex_h_u = u32(params.heatmap_tex.y);
    if (tex_w_u < 1u || tex_h_u < 1u) {
        return vec4<f32>(0.0);
    }

    let steps_at_y = i32(floor((-world.y) / max(row_h, 1e-12)));
    // floor division: `/` rounds towards zero and would make the bin at the base price twice as high
    let y_bin_rel = i32(floor(f32(steps_at_y) / f32(steps_per_i)));
    let y_start_bin = i32(params.heatmap_map.y);
    let yi = y_bin_rel - y_start_bin;
    if (yi < 0 || u32(yi) >= tex_h_u) {
        return vec4<f32>(0.0);
    }

    let latest_bucket_rel = i32(params.heatmap_map.x);
    let render_rel = i32(floor(params.origin.x + (world.x / col_w)));

    var bucket_rel_from_latest = render_rel - latest_bucket_rel;
    bucket_rel_from_latest = min(bucket_rel_from_latest, 0);

    let oldest = -i32(tex_w_u) + 1;
    if (bucket_rel_from_latest < oldest) {
        return vec4<f32>(0.0);
    }

    let latest_x_ring = i32(u32(params.heatmap_map.w));
    let tex_w_mask = i32(u32(params.heatmap_tex.z));
    let xi = (latest_x_ring + bucket_rel_from_latest) & tex_w_mask;

    let inv_qty_scale = params.heatmap_tex.w;

    let v = textureLoad(heatmap_rg, vec2<i32>(xi, yi), 0);
    let bid_qty = f32(v.x) * inv_qty_scale;
    let ask_qty = f32(v.y) * inv_qty_scale;

    let max_depth = max(params.depth.x, 1e-12);
    let alpha_min = params.depth.y;
    let alpha_max = params.depth.z;

    let bid_t = clamp(bid_qty / max_depth, 0.0, 1.0);
    let ask_t = clamp(ask_qty / max_depth, 0.0, 1.0);

    let fade = fade_factor(world.x);
    let mode = params.depth.w;

    if (mode > 0.5) {
        // Single spectrum: the larger side at this cell decides the colour. As in Bookmap,
        // ordinary liquidity stays dark blue and only the walls reach yellow / orange: a gamma
        // over 1 keeps mid-sized levels low on the scale.
        // Thin liquidity is not drawn at all (black background, as in Bookmap); above the
        // cutoff the scale restarts at blue.
        let raw = max(bid_t, ask_t);
        // lower cutoff and contrast from the heatmap settings
        let floor_t = clamp(params.grid.w, 0.0, 0.9);
        let gamma = clamp(params.heatmap_map.z, 0.4, 3.0);
        if (max(bid_qty, ask_qty) <= 0.0 || raw < floor_t) {
            return vec4<f32>(0.0);
        }
        let t = 0.12 + 0.88 * pow((raw - floor_t) / (1.0 - floor_t), gamma);
        var rgb = thermal(t);
        if (mode > 1.5) {
            rgb = ember(t);
        }
        let a1 = alpha_min + (alpha_max - alpha_min) * (0.55 + 0.45 * t);
        return vec4<f32>(rgb * a1 * fade, a1 * fade);
    }

    let side_floor = clamp(params.grid.w, 0.0, 0.9);
    let side_gamma = clamp(params.heatmap_map.z, 0.4, 3.0);
    let bid_s = pow(clamp((bid_t - side_floor) / (1.0 - side_floor), 0.0, 1.0), side_gamma);
    let ask_s = pow(clamp((ask_t - side_floor) / (1.0 - side_floor), 0.0, 1.0), side_gamma);
    let bid_a = select(0.0, alpha_min + bid_s * (alpha_max - alpha_min), bid_qty > 0.0 && bid_t >= side_floor);
    let ask_a = select(0.0, alpha_min + ask_s * (alpha_max - alpha_min), ask_qty > 0.0 && ask_t >= side_floor);

    var c = params.ask_rgb.xyz * ask_a;
    var a = ask_a;

    c = c + (1.0 - a) * params.bid_rgb.xyz * bid_a;
    a = a + (1.0 - a) * bid_a;

    return vec4<f32>(c * fade, a * fade);
}