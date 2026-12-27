//! Guest textures as host textures. A compute shader decodes them from the
//! host's copy of guest memory, so a texture the guest rendered itself never
//! leaves the graphics card.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use rustc_hash::FxHashMap;
use wgpu::*;

use super::back::{Core, compute, group, storage_entry, texture_view};
use super::target::uniform_entry;
use crate::draw::reg;
use crate::fetch::Texture;
use crate::format;
use crate::shader::wgsl;

/// Most memory to keep textures in.
const BUDGET: u64 = 2 << 30;

struct Decoded {
    view: TextureView,
    /// Distinguishes it from every other one there has been.
    id: u64,
    texture: wgpu::Texture,
    /// The levels as the software renderer sees them.
    guest: Texture,
    /// Where in memory it comes from.
    ranges: Vec<(usize, usize)>,
    bytes: u64,
}

struct Entry {
    image: Arc<Decoded>,
    /// The clock of copies when it was decoded and when that was last checked.
    made: u32,
    checked: u32,
    /// The submission it was last used in.
    used: u64,
}

#[derive(Default)]
pub struct Textures {
    images: FxHashMap<[u32; 6], Entry>,
    samplers: FxHashMap<[u32; 5], (Sampler, u64)>,
    decoders: HashMap<(TextureFormat, bool), (BindGroupLayout, ComputePipeline)>,
    bytes: u64,
    next: u64,
    /// Textures were dropped; bind groups with them still hold their memory.
    pub dropped: bool,
}

/// The bits of a fetch constant that say what the texels are, not how they
/// are filtered.
pub fn identity(w: &[u32; 6]) -> [u32; 6] {
    [w[0] & !(0x1FF << 10), w[1], w[2], w[3] & 1, w[4] & 0xF << 6, w[5] & !0x1FF]
}

fn host_format(t: &Texture) -> TextureFormat {
    let widths = format::widths(t.format);
    let small = widths[0] != 0 && widths.iter().all(|&n| n <= 8) || matches!(t.format, 0 | 1 | 15 | 58 | 61);
    // DXN and DXT5A have values between two of 8 bits. The other compressed
    // formats do too, but get rounded to take half the memory.
    let between = matches!(t.format, 49 | 59);
    if t.signs == [0; 4] && !t.integer && small && !between {
        return TextureFormat::Rgba8Unorm;
    }
    if matches!(t.format, 22 | 23 | 33..=38) || widths.iter().any(|&n| n > 11) {
        return TextureFormat::Rgba32Float;
    }
    TextureFormat::Rgba16Float
}

/// The host has no levels past the smallest.
fn host_levels(t: &Texture) -> u32 {
    let most = t.size[0].max(t.size[1]).max(if t.dimension == 2 { t.size[2] } else { 1 }).ilog2() + 1;
    t.levels().min(most)
}

/// Where in memory a texture is, as start and length.
pub fn ranges(t: &Texture) -> impl Iterator<Item = (usize, usize)> {
    (0..host_levels(t)).map(|n| {
        let place = t.level(n);
        ((place.0 & 0x1FFF_FFFF) as usize, t.span(&place))
    })
}

impl Textures {
    /// Have the texture for a fetch constant ready, and say which it is.
    /// The constant must be good for a [`Texture`].
    pub fn get(&mut self, f: &mut Core, constant: &[u32; 6]) -> u64 {
        let key = identity(constant);
        let batch = f.batch;
        if let Some(e) = self.images.get_mut(&key) {
            let shared = std::mem::replace(&mut e.used, batch) == batch;
            if e.checked != f.copies.clock {
                e.checked = f.copies.clock;
                if e.image.ranges.iter().any(|&(at, len)| f.copies.changed(at, len) > e.made) {
                    e.made = f.copies.clock;
                    let image = e.image.clone();
                    self.decode(f, &image, shared);
                    return image.id;
                }
            }
            return e.image.id;
        }
        let image = Arc::new(self.create(f, &Texture::new(constant).unwrap()));
        self.decode(f, &image, false);
        self.bytes += image.bytes;
        let id = image.id;
        self.images.insert(key, Entry { image, made: f.copies.clock, checked: f.copies.clock, used: batch });
        while self.bytes > BUDGET {
            let Some((&k, _)) = self.images.iter().filter(|e| e.1.used != batch).min_by_key(|e| e.1.used) else { break };
            self.bytes -= self.images.remove(&k).unwrap().image.bytes;
            self.dropped = true;
        }
        f.card.timings.texture_bytes.store(self.bytes, Relaxed);
        id
    }

    /// The texture for a constant that [`Textures::get`] has seen for this
    /// draw.
    pub fn view(&self, constant: &[u32; 6]) -> &TextureView {
        &self.images[&identity(constant)].image.view
    }

    fn create(&mut self, f: &Core, guest: &Texture) -> Decoded {
        let format = host_format(guest);
        let volume = guest.dimension == 2;
        let slices = if guest.dimension == 3 { 6 } else { guest.size[2] };
        let levels = host_levels(guest);
        let texture = f.card.device.create_texture(&TextureDescriptor {
            label: Some("texture"),
            size: Extent3d { width: guest.size[0], height: guest.size[1], depth_or_array_layers: slices },
            mip_level_count: levels,
            sample_count: 1,
            dimension: if volume { TextureDimension::D3 } else { TextureDimension::D2 },
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor {
            dimension: Some(if volume { TextureViewDimension::D3 } else { TextureViewDimension::D2Array }),
            ..Default::default()
        });
        let ranges = ranges(guest).collect();
        let texels: u64 = (0..levels).map(|n| guest.extent(n).iter().map(|&n| n as u64).product::<u64>()).sum();
        let bytes = texels * format.block_copy_size(None).unwrap_or(16) as u64 * if guest.dimension == 3 { 6 } else { 1 };
        self.next += 1;
        Decoded { view, id: self.next, texture, guest: guest.clone(), ranges, bytes }
    }

    /// `shared`: draws that are recorded but not submitted use the old
    /// content.
    fn decode(&mut self, f: &mut Core, image: &Decoded, shared: bool) {
        let t = &image.guest;
        let volume = t.dimension == 2;
        let format = image.texture.format();
        let (layout, pipeline) = self.decoders.entry((format, volume)).or_insert_with(|| decoder(&f.card.device, format, volume));
        let widths = format::texture_widths(t.format);
        let b = t.block;
        image.ranges.iter().for_each(|&(at, len)| f.using(at, len));
        let late = shared || image.ranges.iter().any(|&(at, len)| f.resolved.iter().any(|r| r.start < at + len && at < r.end));
        for n in 0..image.texture.mip_level_count() {
            let (base, pitch, height, tail) = t.level(n);
            let mut size = t.extent(n);
            if t.dimension == 3 {
                size[2] = 6;
            }
            let row = (pitch * b.bytes).next_multiple_of(256);
            let slice = if t.tiled { pitch * height * b.bytes } else { row * height }.next_multiple_of(4096);
            let mut w = vec![base, pitch, height, slice, tail.0, tail.1, t.tiled as u32, volume as u32];
            w.extend([size[0], size[1], size[2], t.format as u32]);
            w.extend([b.w.ilog2(), b.h.ilog2(), b.bytes.ilog2(), t.endian as u32]);
            w.extend(t.signs.map(|s| s as u32));
            w.extend(widths);
            w.extend([t.integer as u32, t.no_zero as u32, format::components(t.format) as u32, 0]);
            let at = f.uniform(&w);
            let level = image.texture.create_view(&TextureViewDescriptor {
                dimension: Some(if volume { TextureViewDimension::D3 } else { TextureViewDimension::D2Array }),
                base_mip_level: n,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bind = group(&f.card.device, layout, &[f.mem.as_entire_binding(), f.window(), texture_view(&level)]);
            let e = if late { f.main() } else { f.early() };
            let mut pass = e.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[at]);
            pass.dispatch_workgroups(size[0].div_ceil(8), size[1].div_ceil(8), size[2]);
        }
    }

    /// The sampler for a [`sampler_key`], and its number.
    pub fn sampler(&mut self, d: &Device, key: [u32; 5]) -> (Sampler, u64) {
        let next = self.samplers.len() as u64;
        self.samplers
            .entry(key)
            .or_insert_with(|| {
                if key == NO_TEXTURE {
                    return (d.create_sampler(&Default::default()), next);
                }
                let [ref modes @ .., white] = key[0].to_le_bytes();
                let (mip, first, last) = (key[3], key[4] >> 8, key[4] & 0xFF);
                let mode = |n: usize| match modes[n] {
                    0 => AddressMode::Repeat,
                    1 => AddressMode::MirrorRepeat,
                    6 | 7 => AddressMode::ClampToBorder,
                    _ => AddressMode::ClampToEdge,
                };
                let filter = |v: u32| if v == 1 { FilterMode::Linear } else { FilterMode::Nearest };
                let sampler = d.create_sampler(&SamplerDescriptor {
                    label: None,
                    address_mode_u: mode(0),
                    address_mode_v: mode(1),
                    address_mode_w: mode(2),
                    mag_filter: filter(key[1]),
                    min_filter: filter(key[2]),
                    mipmap_filter: if mip == 1 { MipmapFilterMode::Linear } else { MipmapFilterMode::Nearest },
                    lod_min_clamp: if mip == 2 { 0.0 } else { first as f32 },
                    // Above 0, or the minifying filter would never apply.
                    lod_max_clamp: if mip == 2 { 0.25 } else { last as f32 },
                    border_color: modes.iter().any(|m| m & 6 == 6).then_some(if white != 0 {
                        SamplerBorderColor::OpaqueWhite
                    } else {
                        SamplerBorderColor::TransparentBlack
                    }),
                    ..Default::default()
                });
                (sampler, next)
            })
            .clone()
    }
}

/// The sampler key for a texture that is not there.
pub const NO_TEXTURE: [u32; 5] = [!0; 5];

/// What a sampler is made from: how the shader samples a texture, and what
/// the texture says about it.
pub fn sampler_key(t: &Texture, s: wgsl::Sampler) -> [u32; 5] {
    let pick = |a: u8, b: u8| if a == 3 { b } else { a };
    let last = t.levels() - 1;
    let mip = if last == 0 { 2 } else { pick(s.mip, t.mip) };
    let first = t.mip_range.0.min(last);
    let modes = if t.dimension == 3 { [2; 3] } else { t.clamp };
    let white = t.border[0] != 0.0;
    [
        u32::from_le_bytes([modes[0], modes[1], modes[2], white as u8]),
        pick(s.mag, t.mag) as u32,
        pick(s.min, t.min) as u32,
        mip as u32,
        first << 8 | last,
    ]
}

/// Uniform words of a fetch constant (struct Texture in shader.wgsl).
pub fn words(t: &Texture) -> [u32; 12] {
    let size = t.size.map(|n| n as f32);
    let across = match t.dimension {
        0 => [size[0], 0.0, 0.0],
        2 => size,
        _ => [size[0], size[1], 0.0],
    };
    let mut flags = 1;
    if t.dimension == 3 {
        flags |= 2;
    } else {
        flags |= (0..3).filter(|&n| matches!(t.clamp[n], 3 | 5 | 7)).fold(0, |m, n| m | 4 << n);
    }
    if t.mag == 0 {
        flags |= 32;
    }
    let [a, b, c] = across.map(f32::to_bits);
    let [w, h, d] = size.map(f32::to_bits);
    [a, b, c, flags, w, h, d, t.swizzle, t.scale.to_bits(), t.lod_bias.to_bits(), 0, 0]
}

fn decoder(d: &Device, format: TextureFormat, volume: bool) -> (BindGroupLayout, ComputePipeline) {
    let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            storage_entry(0, ShaderStages::COMPUTE, true),
            uniform_entry(1, ShaderStages::COMPUTE),
            BindGroupLayoutEntry {
                binding: 2,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::StorageTexture {
                    access: StorageTextureAccess::WriteOnly,
                    format,
                    view_dimension: if volume { TextureViewDimension::D3 } else { TextureViewDimension::D2Array },
                },
                count: None,
            },
        ],
    });
    let name = match format {
        TextureFormat::Rgba8Unorm => "rgba8unorm",
        TextureFormat::Rgba16Float => "rgba16float",
        _ => "rgba32float",
    };
    let kind = if volume { "3d" } else { "2d_array" };
    let text = [include_str!("formats.wgsl"), include_str!("texture.wgsl")]
        .concat()
        .replace("TARGET", &format!("texture_storage_{kind}<{name}, write>"))
        .replace("PLACE", if volume { "id" } else { "id.xy, id.z" });
    let pipeline = compute(d, &layout, &text, "level");
    (layout, pipeline)
}

/// Memory a vertex fetch constant covers: address and length.
pub fn vertex_range(regs: &[u32], constant: u8) -> (usize, usize) {
    let k = reg::FETCH + constant as usize * 2;
    ((regs[k] & 0x1FFF_FFFC) as usize, (regs[k + 1] >> 2 & 0xFF_FFFF) as usize * 4)
}
