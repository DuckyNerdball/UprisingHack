//! Copies a picture back through each kind of memory the CPU can read, on a device of its own.
//!
//! The renderer keeps its device to itself, so this repeats the end of its frame: clear an
//! image, copy it to a buffer, wait, and copy the buffer to a new vector. No scene is drawn.

use std::time::{Duration, Instant};

use ash::vk;

use crate::scene::Failure;

pub struct Kind {
    pub index: u32,
    pub flags: vk::MemoryPropertyFlags,
    /// the first that is host visible, coherent and cached, which the renderer reads from
    pub is_renderers: bool,
    /// submitting, clearing, copying to the buffer and waiting
    pub gpu: Vec<Duration>,
    /// copying from the buffer to a new vector
    pub read: Vec<Duration>,
}

pub fn names(flags: vk::MemoryPropertyFlags) -> String {
    let known = [
        (vk::MemoryPropertyFlags::DEVICE_LOCAL, "device local"),
        (vk::MemoryPropertyFlags::HOST_VISIBLE, "host visible"),
        (vk::MemoryPropertyFlags::HOST_COHERENT, "coherent"),
        (vk::MemoryPropertyFlags::HOST_CACHED, "cached"),
    ];
    let set = known.iter().filter(|(flag, _)| flags.contains(*flag));
    set.map(|(_, name)| *name).collect::<Vec<_>>().join(", ")
}

const FEW: usize = 3;
const ENOUGH: Duration = Duration::from_secs(4);
const COLOR: [u8; 4] = [51, 102, 153, 255];

/// Everything is freed when the process ends, which is right after the last call.
pub fn measure(
    device_name: &str,
    [width, height]: [u32; 2],
    warmup: usize,
    samples: usize,
) -> Result<Vec<Kind>, Failure> {
    unsafe {
        let entry = ash::Entry::load()?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let instance = entry.create_instance(&info, None)?;
        let is_same = |&device: &vk::PhysicalDevice| {
            let name = instance.get_physical_device_properties(device).device_name;
            std::ffi::CStr::from_ptr(name.as_ptr()).to_string_lossy() == device_name
        };
        let physical = instance.enumerate_physical_devices()?;
        let physical = physical
            .into_iter()
            .find(is_same)
            .ok_or("lost the device")?;
        let families = instance.get_physical_device_queue_family_properties(physical);
        let family = families
            .iter()
            .position(|family| family.queue_flags.contains(vk::QueueFlags::GRAPHICS))
            .ok_or("no graphics queue")? as u32;
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&[1.0])];
        let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues);
        let device = instance.create_device(physical, &info, None)?;
        let queue = device.get_device_queue(family, 0);
        let memory = instance.get_physical_device_memory_properties(physical);
        let types = &memory.memory_types[..memory.memory_type_count as usize];
        let first = |bits: u32, wanted: vk::MemoryPropertyFlags| {
            let fits = |i: usize| bits >> i & 1 != 0 && types[i].property_flags.contains(wanted);
            (0..types.len()).find(|&i| fits(i)).map(|i| i as u32)
        };

        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC);
        let image = device.create_image(&info, None)?;
        let needs = device.get_image_memory_requirements(image);
        let local = first(
            needs.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        );
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(needs.size)
            .memory_type_index(local.ok_or("no memory for an image")?);
        device.bind_image_memory(image, device.allocate_memory(&info, None)?, 0)?;

        let info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
            .queue_family_index(family);
        let pool = device.create_command_pool(&info, None)?;
        let info = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .command_buffer_count(1);
        let commands = device.allocate_command_buffers(&info)?[0];
        let fence = device.create_fence(&vk::FenceCreateInfo::default(), None)?;

        let length = (width * height * 4) as usize;
        let info = vk::BufferCreateInfo::default()
            .size(length as u64)
            .usage(vk::BufferUsageFlags::TRANSFER_DST);
        let bits = device.get_buffer_memory_requirements(device.create_buffer(&info, None)?);
        let bits = bits.memory_type_bits;
        let visible = vk::MemoryPropertyFlags::HOST_VISIBLE;
        let coherent = visible | vk::MemoryPropertyFlags::HOST_COHERENT;
        let cached = first(bits, coherent | vk::MemoryPropertyFlags::HOST_CACHED);
        let renderers = cached.or_else(|| first(bits, coherent));

        let mut kinds: Vec<Kind> = Vec::new();
        let mut buffers = Vec::new();
        for (index, kind) in types.iter().enumerate() {
            let (index, flags) = (index as u32, kind.property_flags);
            let is_odd = flags.intersects(
                vk::MemoryPropertyFlags::PROTECTED | vk::MemoryPropertyFlags::DEVICE_COHERENT_AMD,
            );
            // types that only differ in how the driver lists them are measured once
            let is_repeat = kinds.iter().any(|kind| kind.flags == flags);
            if bits >> index & 1 == 0 || !flags.contains(visible) || is_odd || is_repeat {
                continue;
            }
            let buffer = device.create_buffer(&info, None)?;
            let needs = device.get_buffer_memory_requirements(buffer);
            let info = vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size)
                .memory_type_index(index);
            let memory = device.allocate_memory(&info, None)?;
            device.bind_buffer_memory(buffer, memory, 0)?;
            buffers.push((buffer, memory));
            kinds.push(Kind {
                index,
                flags,
                is_renderers: Some(index) == renderers,
                gpu: Vec::new(),
                read: Vec::new(),
            });
        }

        let whole = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };
        let mut spent = vec![Duration::ZERO; kinds.len()];
        for round in 0..warmup + samples {
            for turn in 0..kinds.len() {
                let at = (round + turn) % kinds.len();
                // some memory is hundreds of times slower to read, and needs few samples to show it
                if kinds[at].read.len() >= FEW && spent[at] > ENOUGH {
                    continue;
                }
                let (buffer, memory) = buffers[at];
                device.reset_command_buffer(commands, vk::CommandBufferResetFlags::empty())?;
                device.begin_command_buffer(
                    commands,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )?;
                let barrier = |from, to, before, after| {
                    vk::ImageMemoryBarrier::default()
                        .image(image)
                        .subresource_range(whole)
                        .old_layout(from)
                        .new_layout(to)
                        .src_access_mask(before)
                        .dst_access_mask(after)
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                };
                let (written, read) = (
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                );
                let (none, write) = (vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_WRITE);
                let transfer = vk::PipelineStageFlags::TRANSFER;
                let start = barrier(vk::ImageLayout::UNDEFINED, written, none, write);
                let depend = vk::DependencyFlags::empty();
                device.cmd_pipeline_barrier(
                    commands,
                    transfer,
                    transfer,
                    depend,
                    &[],
                    &[],
                    &[start],
                );
                let color = vk::ClearColorValue {
                    float32: COLOR.map(|v| f32::from(v) / 255.0),
                };
                device.cmd_clear_color_image(commands, image, written, &color, &[whole]);
                let turn_around = barrier(written, read, write, vk::AccessFlags::TRANSFER_READ);
                device.cmd_pipeline_barrier(
                    commands,
                    transfer,
                    transfer,
                    depend,
                    &[],
                    &[],
                    &[turn_around],
                );
                let region = vk::BufferImageCopy::default()
                    .image_subresource(vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: 0,
                        base_array_layer: 0,
                        layer_count: 1,
                    })
                    .image_extent(vk::Extent3D {
                        width,
                        height,
                        depth: 1,
                    });
                device.cmd_copy_image_to_buffer(commands, image, read, buffer, &[region]);
                let host = vk::MemoryBarrier::default()
                    .src_access_mask(write)
                    .dst_access_mask(vk::AccessFlags::HOST_READ);
                let host_stage = vk::PipelineStageFlags::HOST;
                device.cmd_pipeline_barrier(
                    commands,
                    transfer,
                    host_stage,
                    depend,
                    &[host],
                    &[],
                    &[],
                );
                device.end_command_buffer(commands)?;

                let begun = Instant::now();
                let list = [commands];
                let submit = [vk::SubmitInfo::default().command_buffers(&list)];
                device.queue_submit(queue, &submit, fence)?;
                device.wait_for_fences(&[fence], true, u64::MAX)?;
                let gpu = begun.elapsed();
                device.reset_fences(&[fence])?;

                let begun = Instant::now();
                let mut pixels = vec![0u8; length];
                let from = device.map_memory(memory, 0, vk::WHOLE_SIZE, Default::default())?;
                let range = vk::MappedMemoryRange::default()
                    .memory(memory)
                    .size(vk::WHOLE_SIZE);
                let coherent = vk::MemoryPropertyFlags::HOST_COHERENT;
                if !kinds[at].flags.contains(coherent) {
                    device.invalidate_mapped_memory_ranges(&[range])?;
                }
                std::ptr::copy_nonoverlapping(from as *const u8, pixels.as_mut_ptr(), length);
                device.unmap_memory(memory);
                let read = begun.elapsed();
                if pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| *pixel != COLOR)
                {
                    return Err(format!("memory type {} lost pixels", kinds[at].index).into());
                }
                spent[at] += read;
                if round >= warmup || spent[at] > ENOUGH {
                    kinds[at].gpu.push(gpu);
                    kinds[at].read.push(read);
                }
            }
        }
        Ok(kinds)
    }
}
