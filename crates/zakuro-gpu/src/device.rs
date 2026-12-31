//! one Vulkan device for the renderer and presenter when they'd pick the same GPU,
//! so the screens the renderer draws get shown straight from its images instead of copied out to the host and back
//! up

use ash::vk;

/// a device, the instance it came from and its one queue, gone once the last of the renderer and presenter lets go of it
/// both record and submit on the window's thread, so the queue needs no lock
pub struct SharedDevice {
    pub(crate) _entry: ash::Entry,
    pub(crate) instance: ash::Instance,
    pub(crate) physical: vk::PhysicalDevice,
    pub(crate) family: u32,
    pub(crate) device: ash::Device,
    pub(crate) queue: vk::Queue,
    /// does the device do logic ops, and count pipeline statistics
    pub(crate) logic_ops: bool,
    pub(crate) push_descriptors: bool,
    pub(crate) statistics: bool,
    /// the blend state draws set as they go
    pub(crate) dynamic: crate::raster::hardware::Dynamic,
    /// whether VK_KHR_acceleration_structure + VK_KHR_ray_query + buffer_device_address are enabled
    pub(crate) ray_tracing: bool,
    /// whether VK_KHR_present_id + VK_KHR_present_wait are enabled
    pub(crate) present_wait: bool,
    /// whether VK_EXT_hdr_metadata is enabled
    pub(crate) hdr_metadata: bool,
    pub(crate) independent_blend: bool,
    pub(crate) storage_formats: bool,
}

impl SharedDevice {
    /// a device on the GPU the renderer would pick, w/ no presenter, to time showing the screens straight from the GPU w/o a window
    pub fn new() -> Result<SharedDevice, String> {
        crate::raster::hardware::own_device()
    }

    /// the device's handles, for another renderer to draw on it. they stay valid as long as this does, and the queue
    /// is only for the window's thread
    pub fn raw(&self) -> RawDevice {
        RawDevice {
            entry: self._entry.clone(),
            instance: self.instance.clone(),
            physical: self.physical,
            family: self.family,
            device: self.device.clone(),
            queue: self.queue,
            ray_tracing: self.ray_tracing,
            independent_blend: self.independent_blend,
            storage_formats: self.storage_formats,
        }
    }
}

/// what SharedDevice::raw gives
pub struct RawDevice {
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    pub physical: vk::PhysicalDevice,
    pub family: u32,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub ray_tracing: bool,
    pub independent_blend: bool,
    /// shaderStorageImageExtendedFormats is enabled
    pub storage_formats: bool,
}

impl std::fmt::Debug for SharedDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedDevice").field("family", &self.family).finish_non_exhaustive()
    }
}

impl Drop for SharedDevice {
    fn drop(&mut self) {
        // safe bc whoever made something from the device destroyed it b4 letting go, the instance's surface went w/ the presenter
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}
