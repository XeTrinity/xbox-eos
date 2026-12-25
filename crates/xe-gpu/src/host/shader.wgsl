// What translated shaders call.

fn mul1(a: f32, b: f32) -> f32 {
    return select(a * b, 0.0, a == 0.0 || b == 0.0);
}

fn mul4(a: vec4f, b: vec4f) -> vec4f {
    return select(a * b, vec4f(), (a == vec4f()) | (b == vec4f()));
}

fn dot4(a: vec4f, b: vec4f) -> f32 {
    let p = mul4(a, b);
    return p.x + p.y + p.z + p.w;
}

fn dot3(a: vec4f, b: vec4f) -> f32 {
    let p = mul4(a, b);
    return p.x + p.y + p.z;
}

fn dot2(a: vec4f, b: vec4f) -> f32 {
    let p = mul4(a, b);
    return p.x + p.y;
}

fn mul_prev2(x: f32, y: f32, q: f32) -> f32 {
    if q == -MAX || !(abs(q) <= MAX) || !(abs(y) <= MAX) || y <= 0.0 { return -MAX; }
    return mul1(x, q);
}

fn to_a0(v: f32) -> i32 {
    return i32(clamp(v, -256.0, 255.0));
}

fn cube(a: vec4f) -> vec4f {
    let x = a.z;
    let y = a.w;
    let z = a.x;
    let m = abs(vec3f(x, y, z));
    if m.z >= m.x && m.z >= m.y { return vec4f(-y, select(x, -x, z < 0.0), 2.0 * z, select(4.0, 5.0, z < 0.0)); }
    if m.y >= m.x { return vec4f(select(z, -z, y < 0.0), x, 2.0 * y, select(2.0, 3.0, y < 0.0)); }
    return vec4f(-y, select(-z, z, x < 0.0), 2.0 * x, select(0.0, 1.0, x < 0.0));
}

struct Texture {
    // Texels across each filtered axis, 0 on the others.
    across: vec3f,
    // 1: there is one. 2: cube. 4, 8, 16: mirror x, y, z once.
    // 32: not filtered.
    flags: u32,
    size: vec3f,
    swizzle: u32,
    scale: f32,
    bias: f32,
}

fn level(x: vec3f, y: vec3f) -> f32 {
    return 0.5 * log2(max(max(dot(x, x), dot(y, y)), 1e-20));
}

fn slope(c: vec3f) -> f32 {
    return level(dpdxCoarse(c), dpdyCoarse(c));
}

fn component(t: vec4f, i: Texture, n: u32) -> f32 {
    let k = i.swizzle >> (3u * n) & 7u;
    if k < 4u { return t[k] * i.scale; }
    return f32(k == 5u);
}

fn finish(t: vec4f, i: Texture) -> vec4f {
    return vec4f(component(t, i, 0u), component(t, i, 1u), component(t, i, 2u), component(t, i, 3u));
}

// Coordinates on the edge between two texels mean the second. Dividing by
// the size can end just before it, and hosts were seen to pick the first even
// without that, so texels that are not filtered are fetched a little later.
const LATER = 1.0 / 512.0;

fn place(i: Texture, c: vec3f, offset: vec3f, whole: bool, nearest: bool) -> vec3f {
    var p = c;
    if (i.flags & 2u) != 0u { p = vec3f(c.xy - 1.0, c.z); }
    if whole { p /= i.size; }
    p += (offset + select(0.0, LATER, nearest)) / i.size;
    return select(p, abs(p), (vec3u(i.flags) & vec3u(4u, 8u, 16u)) != vec3u());
}

fn sample_flat(t: texture_2d_array<f32>, s: sampler, i: Texture, c: vec3f, offset: vec3f, whole: bool, nearest: bool, lod: f32) -> vec4f {
    let p = place(i, c, offset, whole, nearest);
    // Slices are picked, not filtered.
    let z = select(c.z * i.size.z, c.z, whole || (i.flags & 2u) != 0u);
    let layer = clamp(i32(floor(z + 0.5)), 0, i32(textureNumLayers(t)) - 1);
    return finish(textureSampleLevel(t, s, p.xy, layer, lod + i.bias), i);
}

fn sample_volume(t: texture_3d<f32>, s: sampler, i: Texture, c: vec3f, offset: vec3f, whole: bool, nearest: bool, lod: f32) -> vec4f {
    return finish(textureSampleLevel(t, s, place(i, c, offset, whole, nearest), lod + i.bias), i);
}
