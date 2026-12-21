//! Devices without VK_KHR_push_descriptor use a fresh set per draw or dispatch.
//! Each command buffer owns its pools until its submission fence signals.
use super::vk_error;
use ash::vk;
use std::collections::HashMap;

pub(super) struct Descriptors {
    push: Option<ash::khr::push_descriptor::Device>,
    pools: HashMap<vk::CommandBuffer, Vec<vk::DescriptorPool>>,
    used: usize,
}

const SETS: usize = 256;

impl Descriptors {
    pub(super) fn new(shared: &crate::SharedDevice) -> Self {
        let push = shared
            .push_descriptors
            .then(|| ash::khr::push_descriptor::Device::new(&shared.instance, &shared.device));
        Self {
            push,
            pools: HashMap::new(),
            used: 0,
        }
    }

    pub(super) fn pushes(&self) -> bool {
        self.push.is_some()
    }

    pub(super) fn flags(&self) -> vk::DescriptorSetLayoutCreateFlags {
        if self.pushes() {
            vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR
        } else {
            vk::DescriptorSetLayoutCreateFlags::empty()
        }
    }

    pub(super) fn begin(&mut self) {
        self.used = 0;
    }

    fn allocate(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        layout: vk::DescriptorSetLayout,
    ) -> Result<vk::DescriptorSet, String> {
        let pools = self.pools.entry(commands).or_default();
        let index = self.used / SETS;
        // The pool holds any mix of the graphics layout and the four compute layouts.
        // SAFETY: begin runs only on a fresh or retired command buffer. Reset each
        // pool once before its first allocation in that recording.
        unsafe {
            if index == pools.len() {
                let sizes = [
                    (vk::DescriptorType::COMBINED_IMAGE_SAMPLER, 3),
                    (vk::DescriptorType::UNIFORM_BUFFER, 1),
                    (vk::DescriptorType::STORAGE_BUFFER, 4),
                    (vk::DescriptorType::STORAGE_IMAGE, 2),
                ]
                .map(|(ty, count)| vk::DescriptorPoolSize {
                    ty,
                    descriptor_count: count * SETS as u32,
                });
                let info = vk::DescriptorPoolCreateInfo::default()
                    .max_sets(SETS as u32)
                    .pool_sizes(&sizes);
                pools.push(
                    device
                        .create_descriptor_pool(&info, None)
                        .map_err(vk_error("create a draw descriptor pool"))?,
                );
            } else if self.used.is_multiple_of(SETS) {
                device
                    .reset_descriptor_pool(pools[index], vk::DescriptorPoolResetFlags::empty())
                    .map_err(vk_error("reset a draw descriptor pool"))?;
            }
            let layouts = [layout];
            let info = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(pools[index])
                .set_layouts(&layouts);
            let set = device
                .allocate_descriptor_sets(&info)
                .map_err(vk_error("allocate a draw descriptor set"))?[0];
            self.used += 1;
            Ok(set)
        }
    }

    pub(super) fn bind(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        point: vk::PipelineBindPoint,
        layout: vk::PipelineLayout,
        set_layout: vk::DescriptorSetLayout,
        writes: &mut [vk::WriteDescriptorSet<'_>],
    ) -> Result<(), String> {
        // SAFETY: the caller supplies live descriptors for set zero of this layout.
        // Ordinary sets are written only once and remain valid until retirement.
        unsafe {
            if let Some(push) = &self.push {
                push.cmd_push_descriptor_set(commands, point, layout, 0, writes);
            } else {
                let set = self.allocate(device, commands, set_layout)?;
                for write in writes.iter_mut() {
                    write.dst_set = set;
                }
                device.update_descriptor_sets(writes, &[]);
                device.cmd_bind_descriptor_sets(commands, point, layout, 0, &[set], &[]);
            }
        }
        Ok(())
    }

    pub(super) fn destroy(&mut self, device: &ash::Device) {
        for pool in self.pools.drain().flat_map(|(_, pools)| pools) {
            // SAFETY: Hardware waits for device idle first.
            unsafe { device.destroy_descriptor_pool(pool, None) };
        }
    }
}
