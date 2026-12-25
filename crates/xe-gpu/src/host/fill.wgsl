// Filling a rectangle of a surface with one value.

struct Fill {
    surface: Surface,
    // Left, top, right, bottom in samples.
    area: vec4u,
    value: vec4u,
}
@group(0) @binding(0) var<storage, read_write> edram: array<u32>;
@group(0) @binding(1) var<uniform> f: Fill;
@group(0) @binding(2) var<storage, read_write> depths: array<f32>;

@compute @workgroup_size(8, 8)
fn fill(@builtin(global_invocation_id) id: vec3u) {
    let p = id.xy + f.area.xy;
    if any(p >= f.area.zw) { return; }
    let w = word_of(f.surface, p.x, p.y);
    edram[w] = f.value.x;
    // What was there may round to the same bits.
    depths[w] = -1.0;
    if f.surface.words == 2u {
        edram[w + 1u] = f.value.y;
        depths[w + 1u] = -1.0;
    }
}
