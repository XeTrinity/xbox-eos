// Writes of shaders to memory, as in stream.rs. The shader leaves the
// address in `m_at`, elements in `m_data`, and a bit in `m_has` for each.

fn storable(format: u32) -> bool {
    switch format {
        case 2u, 3u, 4u, 5u, 6u, 7u, 8u, 9u, 10u, 14u, 15u, 16u, 17u, 24u, 25u, 26u, 27u, 28u, 29u, 30u, 31u, 32u, 36u, 37u, 38u,
            50u, 54u, 55u, 56u { return true; }
        default { return false; }
    }
}

fn send() {
    let has = m_has;
    m_has = 0u;
    if has == 0u || killed { return; }
    let w = bitcast<vec4u>(m_at);
    let format = w.z >> 8u & 63u;
    if w.x >> 30u != 1u || w.y >> 23u != 0x96u || w.w >> 23u != 0x96u || !storable(format) { return; }
    let log2 = log2_size(format);
    let endian = select(w.z & 7u, 0u, (w.z & 7u) > 5u);
    for (var n = 0u; n < 5u; n++) {
        let i = (w.y & 0x7FFFFFu) + n;
        if (has >> n & 1u) == 0u || i >= (w.w & 0x7FFFFFu) { continue; }
        var v = m_data[n];
        if (w.z >> 19u & 1u) != 0u { v = v.zyxw; }
        store(((w.x << 2u) + (i << log2)) & 0x1FFFFFFFu, encode_as(v, format, w.z >> 16u & 7u), log2, endian);
    }
}

//#
@compute @workgroup_size(64)
fn stream(@builtin(global_invocation_id) id: vec3u) {
    // How many there are is in `mode`, which only a picture has.
    if id.x >= u.mode { return; }
    run(list[u.first + id.x]);
    send();
}
