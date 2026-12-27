// Putting pixels and elements of streams in guest memory, which is `mem`.

fn encode(v: vec4f, format: u32) -> vec4u {
    switch format {
        case 2u, 8u, 9u { return vec4u(put(v.x, 8u), 0u, 0u, 0u); }
        case 3u { return vec4u(put(v.x, 5u) | put(v.y, 5u) << 5u | put(v.z, 5u) << 10u | put(v.w, 1u) << 15u, 0u, 0u, 0u); }
        case 4u { return vec4u(put(v.x, 5u) | put(v.y, 6u) << 5u | put(v.z, 5u) << 11u, 0u, 0u, 0u); }
        case 5u { return vec4u(put(v.x, 5u) | put(v.y, 5u) << 5u | put(v.z, 6u) << 10u, 0u, 0u, 0u); }
        case 6u, 14u, 50u { return vec4u(put(v.x, 8u) | put(v.y, 8u) << 8u | put(v.z, 8u) << 16u | put(v.w, 8u) << 24u, 0u, 0u, 0u); }
        case 7u, 54u { return vec4u(put(v.x, 10u) | put(v.y, 10u) << 10u | put(v.z, 10u) << 20u | put(v.w, 2u) << 30u, 0u, 0u, 0u); }
        case 10u { return vec4u(put(v.x, 8u) | put(v.y, 8u) << 8u, 0u, 0u, 0u); }
        case 15u { return vec4u(put(v.x, 4u) | put(v.y, 4u) << 4u | put(v.z, 4u) << 8u | put(v.w, 4u) << 12u, 0u, 0u, 0u); }
        case 16u, 55u { return vec4u(put(v.x, 11u) | put(v.y, 11u) << 11u | put(v.z, 10u) << 22u, 0u, 0u, 0u); }
        case 17u, 56u { return vec4u(put(v.x, 10u) | put(v.y, 11u) << 10u | put(v.z, 11u) << 21u, 0u, 0u, 0u); }
        case 24u { return vec4u(put(v.x, 16u), 0u, 0u, 0u); }
        case 25u { return vec4u(put(v.x, 16u) | put(v.y, 16u) << 16u, 0u, 0u, 0u); }
        case 26u { return vec4u(put(v.x, 16u) | put(v.y, 16u) << 16u, put(v.z, 16u) | put(v.w, 16u) << 16u, 0u, 0u); }
        case 27u, 30u { return vec4u(to_half(v.x), 0u, 0u, 0u); }
        case 28u, 31u { return vec4u(to_half(v.x) | to_half(v.y) << 16u, 0u, 0u, 0u); }
        case 29u, 32u { return vec4u(to_half(v.x) | to_half(v.y) << 16u, to_half(v.z) | to_half(v.w) << 16u, 0u, 0u); }
        case 36u { return vec4u(bitcast<u32>(v.x), 0u, 0u, 0u); }
        case 37u { return vec4u(bitcast<vec2u>(v.xy), 0u, 0u); }
        default { return bitcast<vec4u>(v); }
    }
}

fn log2_size(format: u32) -> u32 {
    switch format {
        case 2u, 8u, 9u { return 0u; }
        case 3u, 4u, 5u, 10u, 15u, 24u, 27u, 30u { return 1u; }
        case 26u, 29u, 32u, 37u { return 3u; }
        case 38u { return 4u; }
        default { return 2u; }
    }
}

fn store(at: u32,v: vec4u, log2: u32, endian: u32) {
    if log2 < 2u {
        // Several of them share the word; each changes its own bits.
        let bits = 8u << log2;
        let shift = (at & 3u) * 8u;
        let mask = swap(((1u << bits) - 1u) << shift, endian);
        atomicAnd(&mem[at >> 2u], ~mask);
        atomicOr(&mem[at >> 2u], swap(v.x << shift, endian));
        return;
    }
    let words = 1u << (log2 - 2u);
    // 8-in-64 and 8-in-128 also reverse the words, and leave anything
    // smaller alone.
    var turn = 0u;
    var mode = endian;
    if endian >= 4u {
        turn = select(1u, 3u, endian == 5u);
        mode = 2u;
        if words <= turn { turn = 0u; mode = 0u; }
    }
    for (var n = 0u; n < words; n++) {
        atomicStore(&mem[(at >> 2u) + n], swap(v[n ^ turn], mode));
    }
}
