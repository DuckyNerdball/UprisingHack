//! Shows the renderer's pictures in a window, without copying them to the CPU.

use std::sync::Arc;

use ash::vk;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

use crate::{create_host_buffer, create_image_and_view, RenderError};

/// Something with a window to draw to, such as `winit`'s `Window`.
pub trait WindowTarget: HasDisplayHandle + HasWindowHandle {}

impl<T: HasDisplayHandle + HasWindowHandle> WindowTarget for T {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowOptions {
    /// The window's size in pixels. Some systems know it better, and then theirs is used.
    pub size: [u32; 2],
    /// Without it, frames are shown as soon as the system allows, and may tear.
    pub vsync: bool,
    /// Reads back what each frame puts in the window. This is slow, and for tests.
    pub check: bool,
}

/// Where a picture goes in a window, in pixels from its upper left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl Place {
    /// The largest place in the middle of the window with a picture's shape.
    pub fn fit(shape: [u32; 2], window: [u32; 2]) -> Place {
        let [shape_width, shape_height] = shape.map(|side| u64::from(side.max(1)));
        let [across, down] = window.map(u64::from);
        let wide = (down * shape_width + shape_height / 2) / shape_height;
        let high = (across * shape_height + shape_width / 2) / shape_width;
        // one of the two fits
        let (width, height) = (wide.min(across), high.min(down));
        Place {
            left: ((across - width) / 2) as i32,
            top: ((down - height) / 2) as i32,
            width: width as u32,
            height: height as u32,
        }
    }

    /// The part of the picture that is in the window, and where it goes. Both have the upper
    /// left corner and the one across from it.
    fn clip(self, picture: [u32; 2], window: [u32; 2]) -> Option<[[[i32; 2]; 2]; 2]> {
        let axis = |start: i32, length: u32, picture: u32, window: u32| {
            let (start, length) = (i64::from(start), i64::from(length));
            let (from, to) = (start.max(0), (start + length).min(window.into()));
            let read = |at: i64| {
                let share = (at - start) as f64 / length as f64;
                (share * f64::from(picture)).round() as i32
            };
            let (first, last) = (read(from), read(to));
            // not if it is outside
            (first < last).then_some([[first, last], [from as i32, to as i32]])
        };
        let [read_x, write_x] = axis(self.left, self.width, picture[0], window[0])?;
        let [read_y, write_y] = axis(self.top, self.height, picture[1], window[1])?;
        let corners = |x: [i32; 2], y: [i32; 2]| [[x[0], y[0]], [x[1], y[1]]];
        Some([corners(read_x, read_y), corners(write_x, write_y)])
    }
}

/// What the window got, from the upper left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowPicture {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentedFrame {
    /// `false` if the window has no room or does not take pictures for now, as when it is
    /// minimized. Then nothing was drawn, or it was drawn as the window changed.
    pub shown: bool,
    pub draws_submitted: usize,
    pub draws_skipped: usize,
    pub filter_passes: usize,
    /// with [`WindowOptions::check`]
    pub picture: Option<WindowPicture>,
}

/// What a surface is made from.
#[derive(Clone)]
pub(crate) enum Source {
    Window(Arc<dyn WindowTarget>),
    /// a surface nobody sees
    #[cfg(test)]
    Headless,
}

fn no_handle(error: raw_window_handle::HandleError) -> RenderError {
    RenderError::Window(error.to_string())
}

impl Source {
    pub fn extensions(&self) -> Result<Vec<*const std::ffi::c_char>, RenderError> {
        match self {
            Source::Window(target) => {
                let display = target.display_handle().map_err(no_handle)?;
                Ok(ash_window::enumerate_required_extensions(display.as_raw())?.to_vec())
            }
            #[cfg(test)]
            Source::Headless => Ok(vec![
                ash::khr::surface::NAME.as_ptr(),
                ash::ext::headless_surface::NAME.as_ptr(),
            ]),
        }
    }

    unsafe fn surface(
        &self,
        entry: &ash::Entry,
        instance: &ash::Instance,
    ) -> Result<vk::SurfaceKHR, RenderError> {
        match self {
            Source::Window(target) => {
                let display = target.display_handle().map_err(no_handle)?.as_raw();
                let window = target.window_handle().map_err(no_handle)?.as_raw();
                let made = ash_window::create_surface(entry, instance, display, window, None);
                Ok(made?)
            }
            #[cfg(test)]
            Source::Headless => {
                let headless = ash::ext::headless_surface::Instance::new(entry, instance);
                Ok(headless.create_headless_surface(&Default::default(), None)?)
            }
        }
    }
}

/// A surface, before there is a device to draw to it with.
pub(crate) struct Surface {
    pub calls: ash::khr::surface::Instance,
    pub handle: vk::SurfaceKHR,
    /// The window must outlive the surface.
    _source: Source,
}

impl Surface {
    pub unsafe fn new(
        entry: &ash::Entry,
        instance: &ash::Instance,
        source: Source,
    ) -> Result<Surface, RenderError> {
        Ok(Surface {
            calls: ash::khr::surface::Instance::new(entry, instance),
            handle: source.surface(entry, instance)?,
            _source: source,
        })
    }

    pub unsafe fn destroy(&self) {
        self.calls.destroy_surface(self.handle, None);
    }

    /// Whether a device's queues of this family can show pictures here.
    pub unsafe fn is_shown_by(
        &self,
        instance: &ash::Instance,
        device: vk::PhysicalDevice,
        family: u32,
    ) -> bool {
        let has_swapchains = instance
            .enumerate_device_extension_properties(device)
            .is_ok_and(|extensions| {
                let mut names = extensions.iter().map(|e| e.extension_name_as_c_str());
                names.any(|name| name == Ok(ash::khr::swapchain::NAME))
            });
        let calls = &self.calls;
        has_swapchains
            && calls
                .get_physical_device_surface_support(device, family, self.handle)
                .unwrap_or(false)
    }
}

const WHOLE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};
const LAYER: vk::ImageSubresourceLayers = vk::ImageSubresourceLayers {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    mip_level: 0,
    base_array_layer: 0,
    layer_count: 1,
};

/// A hidden window may never take another picture, so waiting for that has an end.
const PATIENCE: u64 = 100_000_000;

/// A finished picture that is shown next to the renderer's own.
struct Beside {
    size: [u32; 2],
    place: Place,
    buffer: vk::Buffer,
    buffer_memory: vk::DeviceMemory,
    image: vk::Image,
    image_memory: vk::DeviceMemory,
    view: vk::ImageView,
}

impl Beside {
    unsafe fn destroy(self, device: &ash::Device) {
        device.destroy_image_view(self.view, None);
        device.destroy_image(self.image, None);
        device.free_memory(self.image_memory, None);
        device.destroy_buffer(self.buffer, None);
        device.free_memory(self.buffer_memory, None);
    }
}

/// The pictures that a window shows in turn. The renderer has at most one frame under way,
/// and waits for it before it calls anything here but `present`.
pub(crate) struct Window {
    surface: Surface,
    calls: ash::khr::swapchain::Device,
    options: WindowOptions,
    swapchain: vk::SwapchainKHR,
    format: vk::Format,
    size: [u32; 2],
    images: Vec<vk::Image>,
    /// for each image, that it is drawn
    drawn: Vec<vk::Semaphore>,
    /// that the image to draw to is free
    free: vk::Semaphore,
    /// The swapchain does not fit the window any more.
    stale: bool,
    read: Option<(vk::Buffer, vk::DeviceMemory)>,
    beside: Option<Beside>,
    /// A picture of the renderer's that is shown so instead, ready to be copied from.
    drawn_beside: Option<(vk::Image, [u32; 2], Place)>,
}

impl Window {
    pub fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        surface: Surface,
        options: WindowOptions,
    ) -> Window {
        Window {
            surface,
            calls: ash::khr::swapchain::Device::new(instance, device),
            options,
            swapchain: vk::SwapchainKHR::null(),
            format: vk::Format::UNDEFINED,
            size: [0; 2],
            images: Vec::new(),
            drawn: Vec::new(),
            free: vk::Semaphore::null(),
            stale: true,
            read: None,
            beside: None,
            drawn_beside: None,
        }
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    pub fn is_checked(&self) -> bool {
        self.options.check
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        self.stale |= size != self.options.size;
        self.options.size = size;
    }

    /// Shows a picture with 4 bytes a pixel and rows from the top in every frame from now on,
    /// until it is told to forget it.
    pub unsafe fn set_beside(
        &mut self,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: &ash::Device,
        picture: Option<(&[u8], [u32; 2], Place)>,
    ) -> Result<(), RenderError> {
        self.drawn_beside = None;
        let size = picture.map(|(_, size, _)| size);
        if let Some(old) = self.beside.take_if(|old| Some(old.size) != size) {
            old.destroy(device);
        }
        let Some((rgba8, size, place)) = picture else {
            return Ok(());
        };
        let [width, height] = size;
        if width == 0 || height == 0 || rgba8.len() != width as usize * height as usize * 4 {
            return Err(RenderError::InvalidDimensions);
        }
        if let Some(beside) = &mut self.beside {
            beside.place = place;
            let (memory, all) = (beside.buffer_memory, vk::WHOLE_SIZE);
            let to = device.map_memory(memory, 0, all, Default::default())? as *mut u8;
            std::ptr::copy_nonoverlapping(rgba8.as_ptr(), to, rgba8.len());
            device.unmap_memory(memory);
            return Ok(());
        }
        let usage = vk::BufferUsageFlags::TRANSFER_SRC;
        let (buffer, buffer_memory) = create_host_buffer(instance, physical, device, usage, rgba8)?;
        // a view needs one that a shader could use
        let usage = vk::ImageUsageFlags::TRANSFER_DST
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::SAMPLED;
        let format = vk::Format::R8G8B8A8_UNORM;
        let color = vk::ImageAspectFlags::COLOR;
        let made = create_image_and_view(
            instance, physical, device, width, height, 1, 1, format, usage, color,
        );
        let (image, image_memory, view) = match made {
            Ok(made) => made,
            Err(error) => {
                device.destroy_buffer(buffer, None);
                device.free_memory(buffer_memory, None);
                return Err(error);
            }
        };
        self.beside = Some(Beside {
            size,
            place,
            buffer,
            buffer_memory,
            image,
            image_memory,
            view,
        });
        Ok(())
    }

    /// Shows an image of the renderer's in the same way, which must stay until then.
    pub fn set_drawn(&mut self, image: vk::Image, size: [u32; 2], place: Place) {
        self.drawn_beside = Some((image, size, place));
    }

    unsafe fn clear(&mut self, device: &ash::Device) {
        for semaphore in self.drawn.drain(..) {
            device.destroy_semaphore(semaphore, None);
        }
        if let Some((buffer, memory)) = self.read.take() {
            device.destroy_buffer(buffer, None);
            device.free_memory(memory, None);
        }
        self.images.clear();
        self.size = [0; 2];
    }

    /// Nothing may be under way on the device.
    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        self.clear(device);
        if let Some(beside) = self.beside.take() {
            beside.destroy(device);
        }
        device.destroy_semaphore(self.free, None);
        self.calls.destroy_swapchain(self.swapchain, None);
        self.surface.destroy();
    }

    /// Fits the swapchain to the window. There is none if the window has no room.
    unsafe fn build(
        &mut self,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: &ash::Device,
    ) -> Result<(), RenderError> {
        device.device_wait_idle()?;
        self.clear(device);
        if self.free == vk::Semaphore::null() {
            self.free = device.create_semaphore(&Default::default(), None)?;
        }
        let (calls, surface) = (&self.surface.calls, self.surface.handle);
        let can = calls.get_physical_device_surface_capabilities(physical, surface)?;
        let (least, most) = (can.min_image_extent, can.max_image_extent);
        let [width, height] = self.options.size;
        let extent = if can.current_extent.width == u32::MAX && width > 0 && height > 0 {
            vk::Extent2D {
                width: width.clamp(least.width, most.width.max(least.width)),
                height: height.clamp(least.height, most.height.max(least.height)),
            }
        } else if can.current_extent.width == u32::MAX {
            vk::Extent2D::default()
        } else {
            can.current_extent
        };
        if extent.width == 0 || extent.height == 0 {
            return Ok(());
        }

        // The picture has the display's own numbers, so no conversion may change them.
        let formats = calls.get_physical_device_surface_formats(physical, surface)?;
        let takes_blits = |format| {
            let features = instance
                .get_physical_device_format_properties(physical, format)
                .optimal_tiling_features;
            features.contains(vk::FormatFeatureFlags::BLIT_DST)
        };
        let known = [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_UNORM];
        let format = known.into_iter().find_map(|known| {
            let is_right = |has: &&vk::SurfaceFormatKHR| {
                has.format == known && has.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
            };
            formats.iter().find(is_right).filter(|_| takes_blits(known))
        });
        let format = format.ok_or(RenderError::Window("no usable color format".into()))?;
        let mut usage = vk::ImageUsageFlags::TRANSFER_DST;
        if self.options.check {
            usage |= vk::ImageUsageFlags::TRANSFER_SRC;
        }
        if !can.supported_usage_flags.contains(usage) {
            let message = "its pictures cannot be copied to";
            return Err(RenderError::Window(message.into()));
        }
        let modes = calls.get_physical_device_surface_present_modes(physical, surface)?;
        let wanted = [vk::PresentModeKHR::MAILBOX, vk::PresentModeKHR::IMMEDIATE];
        let fast = wanted.into_iter().find(|mode| modes.contains(mode));
        let mode = fast.filter(|_| !self.options.vsync);
        // The picture's alpha has no meaning, so the window must not be see-through.
        let alphas = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::INHERIT,
        ];
        let alpha = alphas
            .into_iter()
            .find(|&alpha| can.supported_composite_alpha.contains(alpha));
        let alpha = alpha.ok_or(RenderError::Window("it is see-through".into()))?;
        let most = if can.max_image_count == 0 {
            u32::MAX
        } else {
            can.max_image_count
        };
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface)
            .min_image_count((can.min_image_count + 1).min(most))
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(can.current_transform)
            .composite_alpha(alpha)
            .present_mode(mode.unwrap_or(vk::PresentModeKHR::FIFO))
            .clipped(true)
            .old_swapchain(self.swapchain);
        let made = self.calls.create_swapchain(&info, None);
        // the old one is of no more use even if that failed
        self.calls.destroy_swapchain(self.swapchain, None);
        self.swapchain = vk::SwapchainKHR::null();
        self.swapchain = made?;
        self.images = self.calls.get_swapchain_images(self.swapchain)?;
        for _ in &self.images {
            self.drawn
                .push(device.create_semaphore(&Default::default(), None)?);
        }
        if self.options.check {
            let length = extent.width as usize * extent.height as usize * 4;
            let usage = vk::BufferUsageFlags::TRANSFER_DST;
            let made = create_host_buffer(instance, physical, device, usage, &vec![0; length]);
            self.read = Some(made?);
        }
        self.format = format.format;
        self.size = [extent.width, extent.height];
        self.stale = false;
        Ok(())
    }

    /// The image to draw to next, or none if the window takes no picture now.
    pub unsafe fn acquire(
        &mut self,
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: &ash::Device,
    ) -> Result<Option<usize>, RenderError> {
        // The window may change again right after the swapchain is made.
        for _ in 0..3 {
            if self.stale {
                self.build(instance, physical, device)?;
            }
            if self.size == [0; 2] {
                return Ok(None);
            }
            let fence = vk::Fence::null();
            let next = self
                .calls
                .acquire_next_image(self.swapchain, PATIENCE, self.free, fence);
            match next {
                Ok((image, suboptimal)) => {
                    self.stale |= suboptimal;
                    return Ok(Some(image as usize));
                }
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.stale = true,
                Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => return Ok(None),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(None)
    }

    /// Puts a picture, which is ready to be copied from, in the image, and the one beside it on
    /// top. The rest is black.
    pub unsafe fn record(
        &self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        image: usize,
        picture: vk::Image,
        size: [u32; 2],
        place: Place,
    ) {
        let shown_image = self.images[image];
        let transfer = vk::PipelineStageFlags::TRANSFER;
        let (write, read) = (
            vk::AccessFlags::TRANSFER_WRITE,
            vk::AccessFlags::TRANSFER_READ,
        );
        let change_of = |image,
                         [from, to]: [vk::ImageLayout; 2],
                         [before, after]: [vk::AccessFlags; 2],
                         next| {
            let barrier = vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(WHOLE)
                .old_layout(from)
                .new_layout(to)
                .src_access_mask(before)
                .dst_access_mask(after)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED);
            let none = vk::DependencyFlags::empty();
            device.cmd_pipeline_barrier(commands, transfer, next, none, &[], &[], &[barrier]);
        };
        let image = shown_image;
        let change = |layouts, accesses, next| change_of(image, layouts, accesses, next);
        let nothing = vk::AccessFlags::empty();
        let to = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
        let from = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        change([vk::ImageLayout::UNDEFINED, to], [nothing, write], transfer);
        let black = vk::ClearColorValue {
            float32: [0.0, 0.0, 0.0, 1.0],
        };
        device.cmd_clear_color_image(commands, image, to, &black, &[WHOLE]);
        let put = |picture, size: [u32; 2], place: Place| {
            let Some([source, target]) = place.clip(size, self.size) else {
                return;
            };
            change([to, to], [write, write], transfer);
            let filter = if [place.width, place.height] == size {
                vk::Filter::NEAREST
            } else {
                vk::Filter::LINEAR
            };
            let ends = |corners: [[i32; 2]; 2]| {
                let [[left, top], [right, bottom]] = corners;
                let corner = |x, y, z| vk::Offset3D { x, y, z };
                [corner(left, top, 0), corner(right, bottom, 1)]
            };
            let region = vk::ImageBlit::default()
                .src_subresource(LAYER)
                .src_offsets(ends(source))
                .dst_subresource(LAYER)
                .dst_offsets(ends(target));
            device.cmd_blit_image(commands, picture, from, image, to, &[region], filter);
        };
        put(picture, size, place);
        if let Some(beside) = &self.beside {
            let start = [vk::ImageLayout::UNDEFINED, to];
            change_of(beside.image, start, [nothing, write], transfer);
            let [width, height] = beside.size;
            let extent = vk::Extent3D {
                width,
                height,
                depth: 1,
            };
            let region = vk::BufferImageCopy::default()
                .image_subresource(LAYER)
                .image_extent(extent);
            let (buffer, still) = (beside.buffer, beside.image);
            device.cmd_copy_buffer_to_image(commands, buffer, still, to, &[region]);
            change_of(still, [to, from], [write, read], transfer);
            put(still, beside.size, beside.place);
        }
        if let Some((image, size, place)) = self.drawn_beside {
            put(image, size, place);
        }
        let shown = vk::ImageLayout::PRESENT_SRC_KHR;
        let last = vk::PipelineStageFlags::BOTTOM_OF_PIPE;
        let Some((buffer, _)) = self.read else {
            change([to, shown], [write, nothing], last);
            return;
        };
        change([to, from], [write, read], transfer);
        let [width, height] = self.size;
        let extent = vk::Extent3D {
            width,
            height,
            depth: 1,
        };
        let region = vk::BufferImageCopy::default()
            .image_subresource(LAYER)
            .image_extent(extent);
        device.cmd_copy_image_to_buffer(commands, image, from, buffer, &[region]);
        crate::let_the_cpu_read(device, commands);
        change([from, shown], [nothing, nothing], last);
    }

    /// Submits the commands that `record` was given, and shows the image. Tells whether the
    /// window took it.
    pub unsafe fn present(
        &mut self,
        device: &ash::Device,
        queue: vk::Queue,
        commands: vk::CommandBuffer,
        fence: vk::Fence,
        image: usize,
        submitted: &mut bool,
    ) -> Result<bool, RenderError> {
        let (commands, free, drawn) = ([commands], [self.free], [self.drawn[image]]);
        let submit = vk::SubmitInfo::default()
            .command_buffers(&commands)
            .wait_semaphores(&free)
            .wait_dst_stage_mask(&[vk::PipelineStageFlags::TRANSFER])
            .signal_semaphores(&drawn);
        device.queue_submit(queue, &[submit], fence)?;
        *submitted = true;
        let (swapchains, images) = ([self.swapchain], [image as u32]);
        let info = vk::PresentInfoKHR::default()
            .wait_semaphores(&drawn)
            .swapchains(&swapchains)
            .image_indices(&images);
        match self.calls.queue_present(queue, &info) {
            Ok(suboptimal) => {
                self.stale |= suboptimal;
                Ok(true)
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.stale = true;
                Ok(false)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// What the last frame, which must be done, put in the window.
    pub unsafe fn picture(&self, device: &ash::Device) -> Result<WindowPicture, RenderError> {
        let [width, height] = self.size;
        let mut rgba8 = vec![0; width as usize * height as usize * 4];
        if let Some((_, memory)) = self.read {
            let from = device.map_memory(memory, 0, vk::WHOLE_SIZE, Default::default())?;
            std::ptr::copy_nonoverlapping(from as *const u8, rgba8.as_mut_ptr(), rgba8.len());
            device.unmap_memory(memory);
        }
        if self.format == vk::Format::B8G8R8A8_UNORM {
            rgba8
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .for_each(|pixel| pixel.swap(0, 2));
        }
        Ok(WindowPicture {
            width,
            height,
            rgba8,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(left: i32, top: i32, width: u32, height: u32) -> Place {
        Place {
            left,
            top,
            width,
            height,
        }
    }

    #[test]
    fn a_picture_fits_in_the_middle_with_its_shape() {
        let game = [400, 240];
        assert_eq!(Place::fit(game, [1280, 720]), place(40, 0, 1200, 720));
        assert_eq!(Place::fit(game, [800, 600]), place(0, 60, 800, 480));
        assert_eq!(Place::fit(game, [400, 240]), place(0, 0, 400, 240));
        assert_eq!(Place::fit(game, [1000, 0]), place(500, 0, 0, 0));
        assert_eq!(Place::fit([1, 1], [7, 4]), place(1, 0, 4, 4));
    }

    #[test]
    fn only_the_part_in_the_window_is_shown() {
        let picture = [100, 50];
        let whole = [[[0, 0], [100, 50]], [[10, 20], [210, 120]]];
        assert_eq!(
            place(10, 20, 200, 100).clip(picture, [300, 200]),
            Some(whole)
        );
        // out on the left, and at the bottom
        let part = [[[25, 0], [100, 25]], [[0, 20], [150, 70]]];
        assert_eq!(
            place(-50, 20, 200, 100).clip(picture, [300, 70]),
            Some(part)
        );
        for outside in [
            place(300, 0, 10, 10),
            place(-10, 0, 10, 10),
            place(0, 0, 0, 10),
            place(i32::MAX, 0, u32::MAX, 10),
        ] {
            assert_eq!(outside.clip(picture, [300, 200]), None);
        }
    }
}
