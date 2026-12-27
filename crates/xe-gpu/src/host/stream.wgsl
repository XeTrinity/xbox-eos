// Writes of shaders to memory, as in stream.rs. The shader leaves the
// address in `m_at`, elements in `m_data`, and a bit in `m_has` for each.

fn storable(format: u32) -> bool {
    switch format {
        case 2u, 3u, 4u, 5u, 6u, 7u, 8u, 9u, 10u, 14u, 15u, 16u, 17u, 24u, 25u, 26u, 27u, 28u, 29u, 30u, 31u, 32u, 36u, 37u, 38u,
            50u, 54u, 55u, 56u { return true; }
        default { return false; }
    }
}

// Bits per component. None for floats.
fn widths(format: u32) -> vec4u {
    switch format {
        case 2u, 8u, 9u { return vec4u(8u, 0u, 0u, 0u); }
        case 3u { return vec4u(5u, 5u, 5u, 1u); }
        case 4u { return vec4u(5u, 6u, 5u, 0u); }
        case 5u { return vec4u(5u, 5u, 6u, 0u); }
        case 6u, 14u, 50u { return vec4u(8u); }
        case 7u, 54u { return vec4u(10u, 10u, 10u, 2u); }
        case 10u { return vec4u(8u, 8u, 0u, 0u); }
        case 15u { return vec4u(4u); }
        case 16u, 55u { return vec4u(11u, 11u, 10u, 0u); }
        case 17u, 56u { return vec4u(10u, 11u, 11u, 0u); }
        case 24u { return vec4u(16u, 0u, 0u, 0u); }
        case 25u { return vec4u(16u, 16u, 0u, 0u); }
        case 26u { return vec4u(16u); }
        default { return vec4u(); }
    }
}

fn encode_as(v: vec4f, format: u32, number: u32) -> vec4u {
    let bits = widths(format);
    if number < 1u || number > 3u || bits.x == 0u { return encode(v, format); }
    var out = vec4u();
    var at = 0u;
    for (var c = 0u; c < 4u; c++) {
        let n = bits[c];
        if n == 0u { break; }
        let most = f32((1u << (n - 1u)) - 1u);
        var t = clamp(v[c], -most - 1.0, most);
        if number == 1u { t = clamp(v[c] * most, -most, most); }
        if number == 2u { t = clamp(v[c], 0.0, f32((1u << n) - 1u)); }
        let whole = i32(sign(t) * floor(abs(t) + 0.5));
        out[at / 32u] |= (bitcast<u32>(whole) & ((1u << n) - 1u)) << (at % 32u);
        at += n;
    }
    return out;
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
