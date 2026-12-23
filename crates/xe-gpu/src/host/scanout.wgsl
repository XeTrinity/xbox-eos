// The front buffer as the display controller reads it (scanout.rs).

struct Front { base: u32, pitch: u32, width: u32, height: u32, deep: u32 }
@group(0) @binding(0) var<storage, read> mem: array<u32>;
@group(0) @binding(1) var<uniform> f: Front;
@group(0) @binding(2) var picture: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn scanout(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= f.width || id.y >= f.height { return; }
    var v = mem[(f.base + tiled_2d(id.x, id.y, f.pitch, 2u) & 0x1FFFFFFFu) >> 2u];
    if f.deep != 0u { v = v >> 2u & 0xFFu | (v >> 12u & 0xFFu) << 8u | (v >> 22u & 0xFFu) << 16u; }
    textureStore(picture, id.xy, vec4f(un(v, 16u, 8u), un(v, 8u, 8u), un(v, 0u, 8u), 1.0));
}
