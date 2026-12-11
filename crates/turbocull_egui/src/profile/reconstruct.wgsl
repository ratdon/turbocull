@group(0) @binding(0) var<storage, read> input: array<u32>;
@group(0) @binding(1) var output: texture_storage_2d<rgba8unorm, write>;

fn byte(offset: u32) -> f32 {
    return f32((input[offset / 4u] >> ((offset % 4u) * 8u)) & 255u);
}

fn chroma(base: u32, size: vec2u, p: vec2f) -> f32 {
    let pos = clamp(p, vec2f(0.0), vec2f(size - 1u));
    let lo = vec2u(pos);
    let hi = min(lo + 1u, size - 1u);
    let t = fract(pos);
    let a = mix(byte(base + lo.y * size.x + lo.x), byte(base + lo.y * size.x + hi.x), t.x);
    let b = mix(byte(base + hi.y * size.x + lo.x), byte(base + hi.y * size.x + hi.x), t.x);
    return round(mix(a, b, t.y)) - 128.0;
}

fn oriented(p: vec2u, size: vec2u, orientation: u32) -> vec2u {
    let end = size - 1u;
    switch orientation {
        case 2u: { return vec2u(end.x - p.x, p.y); }
        case 3u: { return end - p; }
        case 4u: { return vec2u(p.x, end.y - p.y); }
        case 5u: { return p.yx; }
        case 6u: { return vec2u(end.y - p.y, p.x); }
        case 7u: { return (end - p).yx; }
        case 8u: { return vec2u(p.y, end.x - p.x); }
        default: { return p; }
    }
}

@compute @workgroup_size(16, 8)
fn reconstruct(@builtin(global_invocation_id) gid: vec3u) {
    let size = vec2u(input[0], input[1]);
    let p = gid.xy;
    if any(p >= size) { return; }

    let y = byte(32u + p.y * input[2] + p.x);
    let uv_size = vec2u(input[4], input[5]);
    var rgb = vec3f(y);
    if uv_size.x != 0u {
        let step = vec2f(vec2u(input[6] & 255u, input[6] >> 8u));
        let center = (vec2f(p) + 0.5) / step - 0.5;
        let cb = chroma(input[3], uv_size, center);
        let cr = chroma(input[3] + uv_size.x * uv_size.y, uv_size, center);
        rgb += vec3f(1.402 * cr, -0.344136 * cb - 0.714136 * cr, 1.772 * cb);
    }
    let rgba = vec3u(clamp(round(rgb), vec3f(0.0), vec3f(255.0)));
    let dest = oriented(p, size, input[7]);
    textureStore(output, dest, vec4f(vec3f(rgba) / 255.0, 1.0));
}
