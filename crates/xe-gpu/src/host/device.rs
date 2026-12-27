//! The connection to the host's graphics card.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use wgpu::{Backends, Features, Limits};

use super::clock::Clock;

/// What drawing has cost so far, for whoever looks for hold-ups.
#[derive(Default, Debug)]
pub struct Timings {
    pub pipelines: AtomicU64,
    /// Time drawing has waited for them.
    pub pipeline_nanos: AtomicU64,
    /// Time the console has waited for the drawing thread.
    pub blocked_nanos: AtomicU64,
    /// Time the drawing thread has worked, without its waits for the card.
    pub drawing_nanos: AtomicU64,
    /// The same for the submitting thread.
    pub submitting_nanos: AtomicU64,
    /// Draws left out because their pipeline was not built yet.
    pub left_out: AtomicU64,
    /// Time the card has worked for the console, while `measure` is set.
    pub card_nanos: AtomicU64,
    /// What was sent to it.
    pub draws: AtomicU64,
    pub passes: AtomicU64,
    pub sent_bytes: AtomicU64,
    /// Memory the textures take now.
    pub texture_bytes: AtomicU64,
    pub measure: AtomicBool,
}

/// What the renderer draws with. xe-view shares its own with it, so that
/// pictures can go straight to the window.
#[derive(Clone)]
pub struct Card {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub name: String,
    pub timings: Arc<Timings>,
}

const NEEDED: Features = Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
    .union(Features::TEXTURE_FORMAT_16BIT_NORM)
    .union(Features::DEPTH_CLIP_CONTROL)
    .union(Features::DEPTH32FLOAT_STENCIL8)
    .union(Features::FLOAT32_FILTERABLE)
    .union(Features::FLOAT32_BLENDABLE)
    .union(Features::CLIP_DISTANCES)
    .union(Features::ADDRESS_MODE_CLAMP_TO_BORDER);

/// Pixel shaders write to memory with it. The vertices of the same draw read
/// from that buffer, and it has to be bound to both in the same way.
pub const STORES: Features = Features::VERTEX_WRITABLE_STORAGE;

/// OpenGL cannot do it, and NVIDIA's driver may hang when it is started while
/// a thread ends.
pub const BACKENDS: Backends = Backends::VULKAN.union(Backends::DX12).union(Backends::METAL);

/// Whether an adapter can do what the renderer needs, or what it lacks.
pub fn suits(adapter: &wgpu::Adapter) -> Result<(), String> {
    let missing = NEEDED - adapter.features();
    if !missing.is_empty() {
        return Err(format!("{} lacks {missing:?}", adapter.get_info().name));
    }
    if adapter.limits().max_storage_buffer_binding_size < super::MEMORY {
        return Err(format!("{} cannot show shaders 512 MB at once", adapter.get_info().name));
    }
    Ok(())
}

/// Lower is better.
pub fn rank(adapter: &wgpu::Adapter) -> impl Ord + use<> {
    let i = adapter.get_info();
    order(i.device_type, i.backend)
}

fn order(kind: wgpu::DeviceType, backend: wgpu::Backend) -> impl Ord + use<> {
    use wgpu::DeviceType::*;
    // Linux has a driver without a card next to the real ones.
    (kind == Cpu, kind != DiscreteGpu, backend != wgpu::Backend::Vulkan)
}

pub fn descriptor(adapter: &wgpu::Adapter) -> wgpu::DeviceDescriptor<'static> {
    let has = adapter.limits();
    wgpu::DeviceDescriptor {
        label: Some("xbox-eos"),
        required_features: NEEDED | adapter.features() & (Clock::NEEDED | STORES),
        required_limits: Limits {
            max_storage_buffer_binding_size: super::MEMORY,
            max_buffer_size: super::MEMORY,
            max_inter_stage_shader_variables: has.max_inter_stage_shader_variables,
            max_sampled_textures_per_shader_stage: has.max_sampled_textures_per_shader_stage.min(64),
            max_samplers_per_shader_stage: has.max_samplers_per_shader_stage.min(64),
            max_color_attachment_bytes_per_sample: has.max_color_attachment_bytes_per_sample,
            max_texture_dimension_2d: has.max_texture_dimension_2d.min(16384),
            ..Limits::default()
        },
        ..Default::default()
    }
}

impl Card {
    /// Share a device made with [`descriptor`].
    pub fn shared(adapter: &wgpu::Adapter, device: &wgpu::Device, queue: &wgpu::Queue) -> Card {
        let i = adapter.get_info();
        Card { device: device.clone(), queue: queue.clone(), name: format!("{} ({:?})", i.name, i.backend), timings: Default::default() }
    }

    /// The fastest suitable card, through Vulkan if possible.
    pub fn open() -> Result<Card, String> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = BACKENDS;
        desc.flags = wgpu::InstanceFlags::from_build_config().with_env();
        let instance = wgpu::Instance::new(desc);
        let mut why = "no graphics card found".to_string();
        let mut all = pollster::block_on(instance.enumerate_adapters(BACKENDS));
        all.sort_by_key(rank);
        for adapter in all {
            if let Err(e) = suits(&adapter) {
                why = e;
                continue;
            }
            match pollster::block_on(adapter.request_device(&descriptor(&adapter))) {
                Ok((device, queue)) => return Ok(Card::shared(&adapter, &device, &queue)),
                Err(e) => why = e.to_string(),
            }
        }
        Err(why)
    }

    pub fn wait(&self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_that_draws_on_the_processor_comes_last() {
        use wgpu::{Backend::*, DeviceType::*};
        assert!(order(DiscreteGpu, Dx12) < order(IntegratedGpu, Vulkan));
        assert!(order(IntegratedGpu, Vulkan) < order(Cpu, Vulkan));
        assert!(order(IntegratedGpu, Dx12) < order(Cpu, Vulkan));
    }
}
