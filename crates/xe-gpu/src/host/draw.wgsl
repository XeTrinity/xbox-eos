// Entry points around translated shaders. `pipeline.rs` adds what depends on
// the draw: Out, In, Held, hold, pass_on, Targets and the privates.

struct Screen { x: f32, y: f32, z: f32, rhw: f32 }

fn mode(bit: u32) -> bool {
    return (u.mode >> bit & 1u) != 0u;
}
const CLIP = 0u;
const XY_DIVIDED = 1u;
const Z_DIVIDED = 2u;
const W_PLAIN = 3u;
const GL = 4u;

// Window position, with pixel centres on halves.
fn screen(at: vec4f) -> Screen {
    var s: Screen;
    var p = at;
    if mode(W_PLAIN) && p.w == 0.0 {
        // As far as it goes, see `Window::place` in draw.rs.
        p = vec4f(select(sign(p.xy) * 65536.0, p.xy, mode(XY_DIVIDED)), select(sign(p.z) * 65536.0, p.z, mode(Z_DIVIDED)), 1.0);
    }
    s.rhw = select(p.w, 1.0 / p.w, mode(W_PLAIN));
    let xy = p.xy * select(s.rhw, 1.0, mode(XY_DIVIDED));
    s.x = xy.x * u.scale.x + u.offset.x;
    s.y = xy.y * u.scale.y + u.offset.y;
    s.z = p.z * select(s.rhw, 1.0, mode(Z_DIVIDED)) * u.scale.z + u.offset.z;
    return s;
}

fn from_screen(s: Screen) -> vec4f {
    let w = select(1.0, 1.0 / s.rhw, s.rhw > 0.0);
    return vec4f(s.x * u.size.x - 1.0, 1.0 - s.y * u.size.y, s.z * u.scale.w, 1.0) * w;
}

fn near(p: vec4f) -> f32 {
    return select(p.z, p.z + p.w, mode(GL));
}

// The corner of a polygon at guest position p, all but what is passed on.
fn polygon(p: vec4f) -> Out {
    var o: Out;
    if mode(CLIP) {
        let z = p.z * select(1.0, p.w, mode(Z_DIVIDED)) * u.scale.z + p.w * u.offset.z;
        let xy = p.xy * u.scale.xy + p.w * u.offset.xy;
        o.pos = vec4f(xy.x * u.size.x - p.w, p.w - xy.y * u.size.y, z * u.scale.w, p.w);
        o.clip[0] = near(p);
        o.clip[1] = p.w - p.z;
        for (var k = 0u; k < 6u; k++) { o.clip[k + 2u] = select(1.0, dot(p, u.ucp[k]), mode(8u + k)); }
    } else {
        o.pos = from_screen(screen(p));
        for (var k = 0u; k < 8u; k++) { o.clip[k] = 1.0; }
    }
    return o;
}

// How much depth changes across a triangle in one pixel, along x or y,
// whichever is more. Corners are window x, y, z and 1, all times w, which is
// not positive behind the eye.
fn steepness(corners: array<vec4f, 3>) -> f32 {
    var p = corners;
    var k = select(0u, 1u, p[1].w > p[0].w);
    if p[2].w > p[k].w { k = 2u; }
    // Seen from the farthest corner, which is not behind the eye, w falls out.
    let a = p[k] / p[k].w;
    let b = p[(k + 1u) % 3u] - a * p[(k + 1u) % 3u].w;
    let c = p[(k + 2u) % 3u] - a * p[(k + 2u) % 3u].w;
    let area = abs(b.x * c.y - c.x * b.y);
    if area == 0.0 { return 0.0; }
    return max(abs(b.z * c.y - c.z * b.y), abs(b.x * c.z - c.x * b.z)) / area;
}

fn corner(s: Screen) -> vec4f {
    return vec4f(s.x, s.y, s.z, 1.0);
}

//#polygon
@vertex
fn vertex(@builtin(vertex_index) n: u32) -> Out {
    run(n);
    var o = polygon(v_position);
    pass_on(&o, hold());
    return o;
}

//#sloped
@vertex
fn vertex(@builtin(vertex_index) n: u32) -> Out {
    var corners: array<vec4f, 3>;
    var o: Out;
    for (var k = 0u; k < 3u; k++) {
        run(list[u.first + n / 3u * 3u + k]);
        let p = v_position;
        if mode(CLIP) {
            corners[k] = vec4f(p.xy * u.scale.xy, p.z * select(1.0, p.w, mode(Z_DIVIDED)) * u.scale.z, p.w);
        } else {
            corners[k] = corner(screen(p));
        }
        if k == n % 3u {
            o = polygon(p);
            pass_on(&o, hold());
        }
    }
    o.pos.z += steepness(corners) * u.offset.w * u.scale.w * o.pos.w;
    return o;
}

//#rectangle
@vertex
fn vertex(@builtin(vertex_index) n: u32) -> Out {
    var s: array<Screen, 3>;
    var h: array<Held, 3>;
    for (var k = 0u; k < 3u; k++) {
        run(list[u.first + n / 6u * 3u + k]);
        s[k] = screen(v_position);
        h[k] = hold();
    }
    if u.offset.w != 0.0 {
        let add = steepness(array(corner(s[0]), corner(s[1]), corner(s[2]))) * u.offset.w;
        for (var k = 0u; k < 3u; k++) { s[k].z += add; }
    }
    // The fourth corner mirrors the one opposite the longest side.
    var d: array<f32, 3>;
    for (var k = 0u; k < 3u; k++) {
        let a = s[(k + 1u) % 3u];
        let b = s[(k + 2u) % 3u];
        d[k] = (a.x - b.x) * (a.x - b.x) + (a.y - b.y) * (a.y - b.y);
    }
    var k = select(0u, 1u, d[1] >= d[0]);
    if d[2] >= d[k] { k = 2u; }
    let a = (k + 1u) % 3u;
    let b = (k + 2u) % 3u;
    var o: Out;
    for (var j = 0u; j < 8u; j++) { o.clip[j] = 1.0; }
    var corner = array(k, a, b, 3u, b, a);
    let c = corner[n % 6u];
    if c < 3u {
        o.pos = from_screen(s[c]);
        pass_on(&o, h[c]);
        return o;
    }
    o.pos = from_screen(Screen(s[a].x + s[b].x - s[k].x, s[a].y + s[b].y - s[k].y, s[a].z + s[b].z - s[k].z, s[a].rhw + s[b].rhw - s[k].rhw));
    pass_on(&o, blend(h[k], h[a], h[b], -1.0, 1.0, 1.0));
    return o;
}

//#point
@vertex
fn vertex(@builtin(vertex_index) n: u32) -> Out {
    run(list[u.first + n / 6u * 3u]);
    var s = screen(v_position);
    var corners = array(vec2f(0, 0), vec2f(1, 0), vec2f(1, 1), vec2f(0, 0), vec2f(1, 1), vec2f(0, 1));
    let c = corners[n % 6u];
    let half = select(u.size.zw, vec2f(v_misc.x * 0.5), HAS_SIZE && v_misc.x >= 0.0);
    s.x += (c.x * 2.0 - 1.0) * half.x;
    s.y += (c.y * 2.0 - 1.0) * half.y;
    var o: Out;
    o.pos = from_screen(s);
    for (var j = 0u; j < 8u; j++) { o.clip[j] = 1.0; }
    pass_on(&o, hold());
    o.st = c;
    return o;
}

//#line
@vertex
fn vertex(@builtin(vertex_index) n: u32) -> Out {
    var p: array<vec4f, 2>;
    var h: array<Held, 2>;
    for (var k = 0u; k < 2u; k++) {
        run(list[u.first + n / 6u * 3u + k]);
        p[k] = v_position;
        h[k] = hold();
    }
    var o: Out;
    var t = vec2f(0.0, 1.0);
    if mode(CLIP) {
        let from = vec3f(p[0].w - 1e-6, near(p[0]), p[0].w - p[0].z);
        let to = vec3f(p[1].w - 1e-6, near(p[1]), p[1].w - p[1].z);
        for (var k = 0u; k < 3u; k++) {
            if from[k] < 0.0 && to[k] < 0.0 { return o; }
            if from[k] < 0.0 { t.x = max(t.x, from[k] / (from[k] - to[k])); }
            if to[k] < 0.0 { t.y = min(t.y, from[k] / (from[k] - to[k])); }
        }
        if t.x >= t.y { return o; }
    }
    let a = screen(mix(p[0], p[1], t.x));
    let b = screen(mix(p[0], p[1], t.y));
    // Widen across the minor axis.
    let across = select(vec2f(u.size.z, 0.0), vec2f(0.0, u.size.z), abs(b.x - a.x) >= abs(b.y - a.y));
    var ends = array(0u, 1u, 1u, 0u, 1u, 0u);
    var sides = array(-1.0, -1.0, 1.0, -1.0, 1.0, 1.0);
    let end = ends[n % 6u];
    var s = a;
    if end == 1u { s = b; }
    if u.offset.w != 0.0 {
        s.z += steepness(array(corner(a), corner(b), corner(a) + vec4f(across, 0.0, 0.0))) * u.offset.w;
    }
    s.x += across.x * sides[n % 6u];
    s.y += across.y * sides[n % 6u];
    o.pos = from_screen(s);
    for (var j = 0u; j < 8u; j++) { o.clip[j] = 1.0; }
    let at = t[end];
    pass_on(&o, blend(h[0], h[1], h[1], 1.0 - at, at, 0.0));
    return o;
}
