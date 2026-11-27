// Camera/Params + shared helpers come from common.wgsl

struct VertexInput {
    @location(0) corner: vec2<f32>,
    @location(1) y_world: f32,
    @location(2) x_bin_rel: i32,
    @location(3) x_frac: f32,
    @location(4) radius_px: f32,
    @location(5) color: vec4<f32>,
    @location(6) buy_frac: f32,
    @location(7) sell_color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) world_x: f32,
    @location(3) radius_px: f32,
    @location(4) sell_color: vec4<f32>,
    @location(5) buy_frac: f32,
};

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    let scale = camera.a.xy;

    let col_w = params.grid.x;
    let now_bucket_rel_f = params.origin.x;

    let x_trade = f32(input.x_bin_rel) + input.x_frac;
    let center_x = bucket_rel_to_world_x(x_trade, now_bucket_rel_f, col_w);
    let center = vec2<f32>(center_x, input.y_world);

    let radius_world = vec2<f32>(
        input.radius_px / max(scale.x, 1e-6),
        input.radius_px / max(scale.y, 1e-6),
    );

    let world_pos = center + input.corner * radius_world;

    var out: VertexOutput;
    out.pos = world_to_clip(world_pos);
    out.local = input.corner;
    out.color = input.color;
    out.world_x = world_pos.x;
    out.radius_px = input.radius_px;
    out.sell_color = input.sell_color;
    out.buy_frac = input.buy_frac;

    return out;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let d_px = length(input.local) * input.radius_px;

    let feather_px = 1.0;
    let r = input.radius_px;
    let inner = max(r - feather_px, 0.0);
    let outer = max(r, 1e-6);

    let a = 1.0 - smoothstep(inner, outer, d_px);
    if (a <= 0.0) {
        discard;
    }

    // one solid 3D ball per bubble, as Bookmap: the side that traded more decides the colour;
    // a sphere lit from the upper left (diffuse + a small specular highlight), dark at the rim
    var c = input.color;
    if (input.buy_frac < 0.5) {
        c = input.sell_color;
    }
    let p = clamp(input.local, vec2<f32>(-1.0), vec2<f32>(1.0));
    let z = sqrt(max(1.0 - dot(p, p), 0.0));
    let n = normalize(vec3<f32>(p.x, p.y, z));
    let light = normalize(vec3<f32>(-0.45, -0.55, 0.70));
    let diffuse = max(dot(n, light), 0.0);
    let half_v = normalize(light + vec3<f32>(0.0, 0.0, 1.0));
    let spec = pow(max(dot(n, half_v), 0.0), 28.0);
    var rgb = c.rgb * (0.30 + 0.85 * diffuse) + vec3<f32>(1.0) * spec * 0.55;
    var alpha = max(c.a, 0.92);
    if (r < 3.0) {
        rgb = c.rgb;
    }
    let fade = fade_factor(input.world_x);
    return vec4<f32>(rgb * alpha * a * fade, alpha * a * fade);
}