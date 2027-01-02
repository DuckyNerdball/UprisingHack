//! Pipelines made before the pictures that need them.
//!
//! A driver takes 20 to 40 ms for a pipeline it has not seen, and a quarter of a second for those of ray tracing. A
//! battle's first picture needs dozens. So threads make all that the settings and the game's materials can ask for
//! ([`crate::listed`]) as soon as there is a renderer, and a picture finds them made. What it doesn't find goes first,
//! and the thread that draws makes it with the others. The picture is the same either way.
//!
//! # Who owns what
//!
//! - The threads use only what [`Shared`] has: the device and the layout, which outlive them as
//!   [`Ahead::destroy`] waits for the threads, and render passes and shader modules of its own. A pipeline may
//!   be used in any render pass that is compatible with the one it was made for, and the same functions make both.
//! - Pipelines stay here until the end, those of other settings too. The renderer has copies of the handles.
//! - The effects' passes are moved to the renderer, which destroys them.
//! - A thread holds no lock while the driver works.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use ash::vk;
use kiu_engine::geometry::CullMode;

use crate::filter::{create_filter_render_pass, FusedBloomCompute, InplaceCompute};
use crate::shader::{self, FragVariant, OutputMask, VertVariant};
use crate::surface::create_surface_pass;
use crate::translucent::{create_translucent_pass, TranslucentPass};
use crate::{ao, compiled, create_scene_pass, fsr, map_blend_factor, map_blend_op, map_compare, map_stencil, motion, post, rt, shadow, PipelineKey, RenderError, RendererCpuTimings, TargetPass, COLOR_FORMAT, HDR_COLOR_FORMAT};

/// What the scene is drawn to, which its pipelines depend on.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Attachments {
    pub samples: vk::SampleCountFlags,
    pub normal: bool,
    pub material: bool,
    pub depth_store: bool,
    pub hdr: bool,
}

impl Attachments {
    /// one color and a depth, as the bottom screen has
    const PLAIN: Attachments = Attachments { samples: vk::SampleCountFlags::TYPE_1, normal: false, material: false, depth_store: false, hdr: false };

    /// The part that `pass` depends on, so that no pipeline is made twice.
    fn of(self, pass: TargetPass) -> Attachments {
        match pass {
            TargetPass::Scene => self,
            TargetPass::Translucent => Attachments { samples: self.samples, hdr: self.hdr, ..Self::PLAIN },
            TargetPass::Surface => Attachments { material: self.material, normal: true, hdr: self.hdr, ..Self::PLAIN },
            TargetPass::Beside => Self::PLAIN,
            TargetPass::Filter => Attachments { hdr: self.hdr, ..Self::PLAIN },
        }
    }

    fn color_format(self) -> vk::Format {
        if self.hdr { HDR_COLOR_FORMAT } else { COLOR_FORMAT }
    }

    fn outputs(self) -> OutputMask {
        match (self.material, self.normal) {
            (true, _) => OutputMask::ColorNormalMaterial,
            (false, true) => OutputMask::ColorNormal,
            (false, false) => OutputMask::ColorOnly,
        }
    }
}

/// Something that takes the driver long to make.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Need {
    Pipeline(Attachments, PipelineKey),
    RayTracing(bool),
    Occlusion(bool),
    ShadowMap(bool),
    Post(bool),
    Motion,
    Upscaler(bool),
    Translucent(vk::SampleCountFlags, bool),
    Inplace(bool),
    FusedBloom(bool),
}

impl Need {
    /// a pipeline to draw with to `scene`
    pub fn pipeline(scene: Attachments, key: PipelineKey) -> Need {
        Need::Pipeline(scene.of(key.pass), key)
    }
}

pub(crate) enum Made {
    Pipeline(vk::Pipeline),
    RayTracing(Box<rt::RtPass>),
    Occlusion(Box<ao::AoPass>),
    ShadowMap(Box<shadow::ShadowPass>),
    Post(Box<post::PostPass>),
    Motion(Box<motion::MotionPass>),
    Upscaler(Box<fsr::Upscaler>),
    Translucent(Box<TranslucentPass>),
    Inplace(Box<InplaceCompute>),
    FusedBloom(Box<FusedBloomCompute>),
}

impl Made {
    unsafe fn destroy(self, device: &ash::Device) {
        match self {
            Made::Pipeline(pipeline) => device.destroy_pipeline(pipeline, None),
            Made::RayTracing(mut pass) => pass.destroy(device),
            Made::Occlusion(mut pass) => pass.destroy(device),
            Made::ShadowMap(mut pass) => pass.destroy(device),
            Made::Post(mut pass) => pass.destroy(device),
            Made::Motion(mut pass) => pass.destroy(device),
            Made::Upscaler(mut pass) => pass.destroy(device),
            Made::Translucent(mut pass) => pass.destroy(device),
            Made::Inplace(pass) => pass.destroy(device),
            Made::FusedBloom(pass) => pass.destroy(device),
        }
    }
}

enum Step {
    Waiting,
    /// a thread is at it
    Making,
    Made(Made),
}

#[derive(Default)]
struct Queue {
    /// Those that wait, the next first. One that was put forward is here twice.
    order: VecDeque<Need>,
    steps: HashMap<Need, Step>,
    is_over: bool,
}

impl Queue {
    fn is_made(&self, need: &Need) -> bool {
        matches!(self.steps.get(need), Some(Step::Made(_)))
    }

    fn next(&mut self) -> Option<Need> {
        while let Some(need) = self.order.pop_front() {
            if let Some(step @ Step::Waiting) = self.steps.get_mut(&need) {
                *step = Step::Making;
                return Some(need);
            }
        }
        None
    }

    /// One that failed is forgotten, so that whoever needs it tries again and gets the error.
    fn finish(&mut self, need: Need, made: Option<Made>) {
        match made {
            Some(made) => drop(self.steps.insert(need, Step::Made(made))),
            None => drop(self.steps.remove(&need)),
        }
    }
}

/// What pipelines are made with. The handles are the renderer's, and valid until [`Ahead::destroy`].
pub(crate) struct Context {
    pub instance: ash::Instance,
    pub physical_device: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue_family: u32,
    pub layout: vk::PipelineLayout,
    pub depth_format: vk::Format,
    pub independent_blend: bool,
}

struct Shared {
    context: Context,
    passes: Mutex<HashMap<(TargetPass, Attachments), vk::RenderPass>>,
    vertex_modules: Mutex<BTreeMap<VertVariant, vk::ShaderModule>>,
    fragment_modules: Mutex<BTreeMap<FragVariant, vk::ShaderModule>>,
    queue: Mutex<Queue>,
    changed: Condvar,
}

/// A thread that panicked left nothing half done under these locks.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn render_pass(&self, pass: TargetPass, to: Attachments) -> Result<vk::RenderPass, RenderError> {
        let mut passes = lock(&self.passes);
        if let Some(&made) = passes.get(&(pass, to)) {
            return Ok(made);
        }
        let Context { device, depth_format, .. } = &self.context;
        let color_format = to.color_format();
        let made = unsafe {
            match pass {
                TargetPass::Scene | TargetPass::Beside => create_scene_pass(device, color_format, *depth_format, to.samples, to.normal, to.material, to.depth_store),
                TargetPass::Translucent => create_translucent_pass(device, color_format, *depth_format, to.samples),
                TargetPass::Surface => create_surface_pass(device, color_format, *depth_format, to.material),
                TargetPass::Filter => create_filter_render_pass(device, color_format, vk::AttachmentLoadOp::LOAD),
            }
        }?;
        passes.insert((pass, to), made);
        Ok(made)
    }

    fn module<K: Copy + Ord>(&self, modules: &Mutex<BTreeMap<K, vk::ShaderModule>>, variant: K, words: Result<&[u32], String>) -> Result<vk::ShaderModule, RenderError> {
        let words = words.map_err(RenderError::ShaderCompile)?;
        let mut modules = lock(modules);
        if let Some(&module) = modules.get(&variant) {
            return Ok(module);
        }
        let module = unsafe { self.context.device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(words), None)? };
        modules.insert(variant, module);
        Ok(module)
    }

    fn make(&self, need: Need) -> Result<Made, RenderError> {
        let Context { instance, physical_device, device, depth_format, .. } = &self.context;
        let fmt = |hdr: bool| if hdr { HDR_COLOR_FORMAT } else { COLOR_FORMAT };
        Ok(unsafe {
            match need {
                Need::Pipeline(to, key) => Made::Pipeline(self.make_pipeline(to, key)?),
                Need::RayTracing(hdr) => {
                    let pass = Box::new(rt::RtPass::new(instance, *physical_device, device, fmt(hdr))?);
                    // without it the first real build takes longer
                    let _ = rt::rehearse::rehearse(&self.context);
                    Made::RayTracing(pass)
                }
                Need::Occlusion(hdr) => Made::Occlusion(Box::new(ao::AoPass::new(device, fmt(hdr))?)),
                Need::ShadowMap(hdr) => Made::ShadowMap(Box::new(shadow::ShadowPass::new(device, fmt(hdr))?)),
                Need::Post(hdr) => Made::Post(Box::new(post::PostPass::new(device, fmt(hdr))?)),
                Need::Motion => Made::Motion(Box::new(motion::MotionPass::new(device)?)),
                Need::Upscaler(hdr) => Made::Upscaler(Box::new(fsr::Upscaler::new(&self.context.instance, self.context.physical_device, device, fmt(hdr), hdr)?)),
                Need::Translucent(samples, hdr) => Made::Translucent(Box::new(TranslucentPass::new(device, fmt(hdr), *depth_format, samples)?)),
                Need::Inplace(hdr) => Made::Inplace(Box::new(InplaceCompute::new(device, hdr)?)),
                Need::FusedBloom(hdr) => Made::FusedBloom(Box::new(FusedBloomCompute::new(device, hdr)?)),
            }
        })
    }

    fn work(&self) {
        let mut queue = lock(&self.queue);
        while !queue.is_over {
            let Some(need) = queue.next() else {
                queue = self.changed.wait(queue).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            drop(queue);
            // whoever waits for it must not wait forever
            let made = catch_unwind(AssertUnwindSafe(|| self.make(need)));
            queue = lock(&self.queue);
            queue.finish(need, made.ok().and_then(Result::ok));
            self.changed.notify_all();
        }
    }

    fn make_pipeline(&self, to: Attachments, key: PipelineKey) -> Result<vk::Pipeline, RenderError> {
        let &Context { ref device, layout, independent_blend, .. } = &self.context;
        let render_pass = self.render_pass(key.pass, to)?;
        let frag_variant = FragVariant { path: key.path, alpha: key.alpha, outputs: to.outputs() };
        let vert_variant = frag_variant.vertex_variant();
        let vert_module = self.module(&self.vertex_modules, vert_variant, compiled::vertex(vert_variant))?;
        let frag_module = self.module(&self.fragment_modules, frag_variant, compiled::fragment(frag_variant))?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert_module)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag_module)
                .name(c"main"),
        ];
        let bindings = [vk::VertexInputBindingDescription {
            binding: 0,
            stride: shader::SKINNED_VERTEX_STRIDE,
            input_rate: vk::VertexInputRate::VERTEX,
        }];
        let attrs_full = [
            vk::VertexInputAttributeDescription {
                location: 0,
                binding: 0,
                format: vk::Format::R32G32B32_SFLOAT,
                offset: 0,
            },
            vk::VertexInputAttributeDescription {
                location: 1,
                binding: 0,
                format: vk::Format::R32G32_SFLOAT,
                offset: 12,
            },
            vk::VertexInputAttributeDescription {
                location: 2,
                binding: 0,
                format: vk::Format::R32G32_SFLOAT,
                offset: 20,
            },
            vk::VertexInputAttributeDescription {
                location: 3,
                binding: 0,
                format: vk::Format::R32G32_SFLOAT,
                offset: 28,
            },
            vk::VertexInputAttributeDescription {
                location: 4,
                binding: 0,
                format: vk::Format::R32G32B32A32_SFLOAT,
                offset: 36,
            },
            vk::VertexInputAttributeDescription {
                location: 5,
                binding: 0,
                format: vk::Format::R32G32B32A32_UINT,
                offset: 52,
            },
            vk::VertexInputAttributeDescription {
                location: 6,
                binding: 0,
                format: vk::Format::R32G32B32A32_SFLOAT,
                offset: 68,
            },
            vk::VertexInputAttributeDescription {
                location: 7,
                binding: 0,
                format: vk::Format::R32G32B32_SFLOAT,
                offset: 84,
            },
            vk::VertexInputAttributeDescription {
                location: 8,
                binding: 0,
                format: vk::Format::R32G32B32_SFLOAT,
                offset: 96,
            },
        ];
        let attrs_unlit = [
            attrs_full[0],
            attrs_full[1],
            attrs_full[4],
            attrs_full[5],
            attrs_full[6],
            attrs_full[7],
        ];
        let attrs: &[vk::VertexInputAttributeDescription] = match vert_variant {
            shader::VertVariant::Flat2D => &attrs_full[..5],
            shader::VertVariant::SceneUnlitColorOnly
            | shader::VertVariant::SceneUnlitWithNormal => &attrs_unlit,
            shader::VertVariant::Full => &attrs_full,
        };
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(attrs);
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(match key.cull {
                CullMode::None => vk::CullModeFlags::NONE,
                CullMode::Front => vk::CullModeFlags::FRONT,
                CullMode::Back => vk::CullModeFlags::BACK,
            })
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(to.samples);
        let (depth_test_enable, depth_compare_op) = match key.depth_test {
            Some(op) => (true, map_compare(op)),
            None => (false, vk::CompareOp::ALWAYS),
        };
        let stencil = key.stencil.map_or_else(Default::default, map_stencil);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(depth_test_enable)
            .depth_write_enable(key.depth_write)
            .depth_compare_op(depth_compare_op)
            .stencil_test_enable(key.stencil.is_some())
            .front(stencil)
            .back(stencil);
        let parts = [
            vk::ColorComponentFlags::R,
            vk::ColorComponentFlags::G,
            vk::ColorComponentFlags::B,
            vk::ColorComponentFlags::A,
        ];
        let color_write = parts
            .into_iter()
            .zip(key.color_write)
            .filter(|&(_, writes)| writes)
            .fold(vk::ColorComponentFlags::empty(), |all, (part, _)| {
                all | part
            });
        let color_attachment = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(key.blend.enabled)
            .color_blend_op(map_blend_op(key.blend.color_op))
            .src_color_blend_factor(map_blend_factor(key.blend.src_color))
            .dst_color_blend_factor(map_blend_factor(key.blend.dst_color))
            .alpha_blend_op(map_blend_op(key.blend.alpha_op))
            .src_alpha_blend_factor(map_blend_factor(key.blend.src_alpha))
            .dst_alpha_blend_factor(map_blend_factor(key.blend.dst_alpha))
            .color_write_mask(color_write);
        // Keep overlays from replacing the surface normal associated with depth.
        // Devices without independent blend require identical attachment states.
        let normal_attachment = if independent_blend {
            let writes = if key.depth_write {
                vk::ColorComponentFlags::RGBA
            } else {
                vk::ColorComponentFlags::empty()
            };
            vk::PipelineColorBlendAttachmentState::default().color_write_mask(writes)
        } else {
            color_attachment
        };
        let material_attachment = if independent_blend {
            let writes = if key.depth_write {
                vk::ColorComponentFlags::R | vk::ColorComponentFlags::G
            } else {
                vk::ColorComponentFlags::empty()
            };
            vk::PipelineColorBlendAttachmentState::default().color_write_mask(writes)
        } else {
            color_attachment
        };
        let attachments = [color_attachment, normal_attachment, material_attachment];
        let count = 1 + usize::from(to.normal) + usize::from(to.material);
        let color_blend = vk::PipelineColorBlendStateCreateInfo::default()
            .attachments(&attachments[..count]);
        let dynamic_states = [
            vk::DynamicState::VIEWPORT,
            vk::DynamicState::SCISSOR,
            vk::DynamicState::BLEND_CONSTANTS,
        ];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let pipe_info = [vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .depth_stencil_state(&depth_stencil)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic_state)
            .layout(layout)
            .render_pass(render_pass)
            .subpass(0)];
        unsafe {
            device
                .create_graphics_pipelines(vk::PipelineCache::null(), &pipe_info, None)
                .map(|made| made[0])
                .map_err(|(_, err)| RenderError::Vulkan(err))
        }
    }
}

pub(crate) struct Ahead {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Ahead {
    pub fn new(context: Context) -> Ahead {
        let shared = Shared {
            context,
            passes: Mutex::default(),
            vertex_modules: Mutex::default(),
            fragment_modules: Mutex::default(),
            queue: Mutex::default(),
            changed: Condvar::new(),
        };
        Ahead { shared: Arc::new(shared), threads: Vec::new() }
    }

    /// Has threads make `needs`, the first first, after what they were given before.
    pub fn start(&mut self, needs: impl IntoIterator<Item = Need>) {
        if self.threads.is_empty() {
            // the game and the emulator's own shaders are compiled meanwhile
            let count = std::thread::available_parallelism().map_or(1, |all| (all.get() / 2).clamp(1, 4));
            self.threads.extend((0..count).filter_map(|_| {
                let shared = self.shared.clone();
                // with fewer threads it takes longer, and without any a picture makes what it needs
                std::thread::Builder::new().name("pipelines".into()).spawn(move || shared.work()).ok()
            }));
        }
        if !self.threads.is_empty() {
            self.add(needs);
        }
    }

    fn add(&self, needs: impl IntoIterator<Item = Need>) {
        let mut queue = lock(&self.shared.queue);
        let Queue { order, steps, .. } = &mut *queue;
        for need in needs {
            if let Entry::Vacant(step) = steps.entry(need) {
                step.insert(Step::Waiting);
                order.push_back(need);
            }
        }
        self.shared.changed.notify_all();
    }

    /// How many are still to be made.
    pub fn left(&self) -> usize {
        lock(&self.shared.queue).steps.values().filter(|step| !matches!(step, Step::Made(_))).count()
    }

    /// Has all of `needs` made, on this thread too, and counts those that were not yet.
    pub fn get(&self, needs: &[Need], cpu: &mut RendererCpuTimings) -> Result<(), RenderError> {
        let mut queue = lock(&self.shared.queue);
        let late = needs.iter().filter(|need| !queue.is_made(need)).count();
        if late == 0 {
            return Ok(());
        }
        let began = Instant::now();
        cpu.pipeline_misses += late as u32;
        if !self.threads.is_empty() {
            for &need in needs.iter().rev() {
                if matches!(queue.steps.entry(need).or_insert(Step::Waiting), Step::Waiting) {
                    queue.order.push_front(need);
                }
            }
            self.shared.changed.notify_all();
        }
        let done = loop {
            let free = |need: &&Need| matches!(queue.steps.get(need), None | Some(Step::Waiting));
            if let Some(&need) = needs.iter().find(free) {
                queue.steps.insert(need, Step::Making);
                drop(queue);
                let made = self.shared.make(need);
                queue = lock(&self.shared.queue);
                let (made, error) = made.map_or_else(|error| (None, Some(error)), |made| (Some(made), None));
                queue.finish(need, made);
                self.shared.changed.notify_all();
                if let Some(error) = error {
                    break Err(error);
                }
            } else if needs.iter().all(|need| queue.is_made(need)) {
                break Ok(());
            } else {
                queue = self.shared.changed.wait(queue).unwrap_or_else(PoisonError::into_inner);
            }
        };
        cpu.pipelines_ms += began.elapsed().as_secs_f64() * 1000.0;
        done
    }

    /// A pipeline that [`Self::get`] has seen to.
    pub fn pipeline(&self, need: Need) -> Option<vk::Pipeline> {
        match lock(&self.shared.queue).steps.get(&need) {
            Some(Step::Made(Made::Pipeline(pipeline))) => Some(*pipeline),
            _ => None,
        }
    }

    /// Hands over what was made for `need`. If that `comes_back`, for another size or other settings, the threads make
    /// the next one now.
    pub fn take(&self, need: Need, comes_back: bool, cpu: &mut RendererCpuTimings) -> Result<Made, RenderError> {
        self.get(&[need], cpu)?;
        let made = lock(&self.shared.queue).steps.remove(&need);
        if comes_back && !self.threads.is_empty() {
            self.add([need]);
        }
        match made {
            Some(Step::Made(made)) => Ok(made),
            // only the renderer's thread takes, and it has just seen it
            _ => Err(RenderError::Vulkan(vk::Result::ERROR_UNKNOWN)),
        }
    }

    /// Waits for the threads and destroys everything.
    ///
    /// # Safety
    ///
    /// The GPU must be done with all pipelines. Nothing may be asked of this afterwards.
    pub unsafe fn destroy(&mut self) {
        lock(&self.shared.queue).is_over = true;
        self.shared.changed.notify_all();
        for thread in self.threads.drain(..) {
            // it catches its own panics
            let _ = thread.join();
        }
        let Shared { context: Context { device, .. }, passes, vertex_modules, fragment_modules, queue, .. } = &*self.shared;
        for step in std::mem::take(&mut lock(queue).steps).into_values() {
            if let Step::Made(made) = step {
                made.destroy(device);
            }
        }
        let vertex = std::mem::take(&mut *lock(vertex_modules)).into_values();
        for module in vertex.chain(std::mem::take(&mut *lock(fragment_modules)).into_values()) {
            device.destroy_shader_module(module, None);
        }
        for pass in std::mem::take(&mut *lock(passes)).into_values() {
            device.destroy_render_pass(pass, None);
        }
    }
}
