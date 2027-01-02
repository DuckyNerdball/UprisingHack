//! Builds of acceleration structures that are recorded and never run.
//!
//! A driver can have shaders of its own for them, which it compiles as the first build is recorded. With RADV that
//! took 130 ms in a battle's first picture. Recording some on another thread has them compiled before. What they
//! would build doesn't matter, as nothing submits them, but which shaders they take depends on the kind, the
//! flags and the size, so these are as [`super::RtPass::record_build`] has them.

use ash::vk;

use super::DeviceBuf;
use crate::ahead::Context;
use crate::RenderError;

/// A structure of a few triangles or instances is built in another way than a large one.
const SIZES: [u32; 2] = [2, 64];
const KINDS: [(vk::AccelerationStructureTypeKHR, vk::BuildAccelerationStructureFlagsKHR); 3] = [
    // meshes that keep their shape, skinned ones, and the scene
    (vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL, vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE),
    (vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL, vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_BUILD),
    (vk::AccelerationStructureTypeKHR::TOP_LEVEL, vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE),
];
const STRIDE: u64 = 12;

/// Has the driver compile what builds need. The commands, their pool and all they name are gone afterwards.
pub(crate) unsafe fn rehearse(context: &Context) -> Result<(), RenderError> {
    let device = &context.device;
    let pool = device.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(context.queue_family), None)?;
    let mut buffers = Vec::new();
    let mut structures = Vec::new();
    let loader = ash::khr::acceleration_structure::Device::new(&context.instance, device);
    let recorded = record(context, &loader, pool, &mut buffers, &mut structures);
    device.destroy_command_pool(pool, None);
    for structure in structures {
        loader.destroy_acceleration_structure(structure, None);
    }
    for buffer in buffers {
        buffer.destroy(device);
    }
    recorded
}

unsafe fn record(
    context: &Context,
    loader: &ash::khr::acceleration_structure::Device,
    pool: vk::CommandPool,
    buffers: &mut Vec<DeviceBuf>,
    structures: &mut Vec<vk::AccelerationStructureKHR>,
) -> Result<(), RenderError> {
    let device = &context.device;
    let mut buffer = |size: u64, usage: vk::BufferUsageFlags| -> Result<(vk::Buffer, u64), RenderError> {
        let made = DeviceBuf::new(&context.instance, context.physical_device, device, size, usage, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
        let place = (made.buffer, made.address);
        buffers.push(made);
        Ok(place)
    };
    let mut limits = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut limits);
    context.instance.get_physical_device_properties2(context.physical_device, &mut properties);
    let align = u64::from(limits.min_acceleration_structure_scratch_offset_alignment).max(1);

    // corners and then their numbers, or instances, whatever they hold
    let most = u64::from(SIZES[1]);
    let instance_bytes = std::mem::size_of::<vk::AccelerationStructureInstanceKHR>() as u64;
    let input = buffer(most * (3 * STRIDE + 3 * 4).max(instance_bytes), vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR)?.1;

    let commands = vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1);
    let commands = device.allocate_command_buffers(&commands)?[0];
    device.begin_command_buffer(commands, &vk::CommandBufferBeginInfo::default())?;
    for (kind, flags) in KINDS {
        for count in SIZES {
            let at = |device_address| vk::DeviceOrHostAddressConstKHR { device_address };
            let (geometry_type, data) = if kind == vk::AccelerationStructureTypeKHR::TOP_LEVEL {
                let instances = vk::AccelerationStructureGeometryInstancesDataKHR::default().data(at(input));
                (vk::GeometryTypeKHR::INSTANCES, vk::AccelerationStructureGeometryDataKHR { instances })
            } else {
                let triangles = vk::AccelerationStructureGeometryTrianglesDataKHR::default()
                    .vertex_format(vk::Format::R32G32B32_SFLOAT)
                    .vertex_data(at(input))
                    .vertex_stride(STRIDE)
                    .max_vertex(count * 3 - 1)
                    .index_type(vk::IndexType::UINT32)
                    .index_data(at(input + most * 3 * STRIDE));
                (vk::GeometryTypeKHR::TRIANGLES, vk::AccelerationStructureGeometryDataKHR { triangles })
            };
            let geometries = [vk::AccelerationStructureGeometryKHR::default().geometry_type(geometry_type).flags(vk::GeometryFlagsKHR::OPAQUE).geometry(data)];
            let mut build = vk::AccelerationStructureBuildGeometryInfoKHR::default()
                .ty(kind)
                .flags(flags)
                .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
                .geometries(&geometries);
            let mut sizes = vk::AccelerationStructureBuildSizesInfoKHR::default();
            loader.get_acceleration_structure_build_sizes(vk::AccelerationStructureBuildTypeKHR::DEVICE, &build, &[count], &mut sizes);
            let size = sizes.acceleration_structure_size;
            let (place, _) = buffer(size, vk::BufferUsageFlags::ACCELERATION_STRUCTURE_STORAGE_KHR)?;
            let structure = loader.create_acceleration_structure(&vk::AccelerationStructureCreateInfoKHR::default().buffer(place).size(size).ty(kind), None)?;
            structures.push(structure);
            build = build.dst_acceleration_structure(structure);
            let (_, scratch) = buffer(sizes.build_scratch_size + align, vk::BufferUsageFlags::STORAGE_BUFFER)?;
            build = build.scratch_data(vk::DeviceOrHostAddressKHR { device_address: scratch.next_multiple_of(align) });
            let range = vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(count);
            loader.cmd_build_acceleration_structures(commands, &[build], &[&[range]]);
        }
    }
    device.end_command_buffer(commands)?;
    Ok(())
}
