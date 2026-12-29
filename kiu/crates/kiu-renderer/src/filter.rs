//! The images that a [`PictureFilter`](kiu_engine::filter::PictureFilter) draws to and reads.

use ash::vk;
use kiu_engine::filter::{FilterPass, Image};

use crate::ui::ComposedKey;
use crate::{COLOR_FORMAT, RenderError, create_image_and_view};

/// An image, and the layout it is in at this point of the commands.
pub(crate) struct Target {
    pub size: [u32; 2],
    pub image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    framebuffer: vk::Framebuffer,
    layout: vk::ImageLayout,
}

pub(crate) struct FilterImages {
    /// Draws over what an image has, without a depth buffer.
    pub render_pass: vk::RenderPass,
    /// The frame's color image, which the renderer owns.
    picture: Target,
    /// Lazily allocated copy of `picture` when a filter pass reads `Image::Picture`.
    copy: Option<Target>,
    copied: bool,
    works: Vec<Target>,
    /// Words that the game put together, again at another size, and how many frames ago each was read last.
    composed: Vec<(ComposedKey, Target, u32)>,
}

/// Frames until an image of words that nothing reads goes.
const IDLE: u32 = 120;

const WHOLE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
    aspect_mask: vk::ImageAspectFlags::COLOR,
    base_mip_level: 0,
    level_count: 1,
    base_array_layer: 0,
    layer_count: 1,
};

unsafe fn framebuffer(
    device: &ash::Device,
    render_pass: vk::RenderPass,
    view: vk::ImageView,
    [width, height]: [u32; 2],
) -> Result<vk::Framebuffer, RenderError> {
    let views = [view];
    let info = vk::FramebufferCreateInfo::default()
        .render_pass(render_pass)
        .attachments(&views)
        .width(width)
        .height(height)
        .layers(1);
    Ok(device.create_framebuffer(&info, None)?)
}

impl Target {
    unsafe fn new(
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        render_pass: vk::RenderPass,
        size: [u32; 2],
    ) -> Result<Target, RenderError> {
        let (image, memory, view) = create_image_and_view(
            instance,
            physical_device,
            device,
            size[0],
            size[1],
            1,
            1,
            COLOR_FORMAT,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_DST,
            vk::ImageAspectFlags::COLOR,
        )?;
        Ok(Target {
            size,
            image,
            memory,
            view,
            framebuffer: framebuffer(device, render_pass, view, size)?,
            layout: vk::ImageLayout::UNDEFINED,
        })
    }

    unsafe fn destroy(&self, device: &ash::Device) {
        device.destroy_framebuffer(self.framebuffer, None);
        device.destroy_image_view(self.view, None);
        device.destroy_image(self.image, None);
        device.free_memory(self.memory, None);
    }

    /// Waits for what was done with the image, and gets it ready for `layout`.
    unsafe fn change(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        layout: vk::ImageLayout,
    ) {
        // Read-after-read in SHADER_READ_ONLY_OPTIMAL needs no layout transition or barrier.
        if self.layout == layout && layout == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
            return;
        }
        let stages = vk::PipelineStageFlags::TRANSFER
            | vk::PipelineStageFlags::FRAGMENT_SHADER
            | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT;
        let barrier = vk::ImageMemoryBarrier::default()
            .old_layout(self.layout)
            .new_layout(layout)
            .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
            .dst_access_mask(vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.image)
            .subresource_range(WHOLE);
        let none = vk::DependencyFlags::empty();
        device.cmd_pipeline_barrier(commands, stages, stages, none, &[], &[], &[barrier]);
        self.layout = layout;
    }

    /// Begins a render pass over all of it.
    unsafe fn begin(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        render_pass: vk::RenderPass,
    ) {
        self.change(device, commands, vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL);
        let [width, height] = self.size;
        let area = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: vk::Extent2D { width, height },
        };
        let info = vk::RenderPassBeginInfo::default()
            .render_pass(render_pass)
            .framebuffer(self.framebuffer)
            .render_area(area);
        device.cmd_begin_render_pass(commands, &info, vk::SubpassContents::INLINE);
        let viewport = vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        device.cmd_set_viewport(commands, 0, &[viewport]);
        device.cmd_set_scissor(commands, 0, &[area]);
    }
}

impl FilterImages {
    pub unsafe fn new(
        device: &ash::Device,
        picture: vk::Image,
        picture_view: vk::ImageView,
        size: [u32; 2],
    ) -> Result<FilterImages, RenderError> {
        let layout = vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL;
        let attachments = [vk::AttachmentDescription::default()
            .format(COLOR_FORMAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(layout)
            .final_layout(layout)];
        let color = [vk::AttachmentReference {
            attachment: 0,
            layout,
        }];
        let subpasses = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color)];
        let info = vk::RenderPassCreateInfo::default()
            .attachments(&attachments)
            .subpasses(&subpasses);
        let render_pass = device.create_render_pass(&info, None)?;
        Ok(FilterImages {
            render_pass,
            picture: Target {
                size,
                image: picture,
                memory: vk::DeviceMemory::null(),
                view: picture_view,
                framebuffer: framebuffer(device, render_pass, picture_view, size)?,
                layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            },
            copy: None,
            copied: false,
            works: Vec::new(),
            composed: Vec::new(),
        })
    }

    /// Lazily allocates the full-resolution picture copy target only when a filter pass reads `Image::Picture`.
    pub unsafe fn ensure_copy(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
    ) -> Result<(), RenderError> {
        if self.copy.is_none() {
            self.copy = Some(Target::new(
                instance,
                physical_device,
                device,
                self.render_pass,
                self.picture.size,
            )?);
        }
        Ok(())
    }

    pub unsafe fn destroy(&self, device: &ash::Device) {
        self.works.iter().for_each(|work| work.destroy(device));
        self.composed
            .iter()
            .for_each(|(_, image, _)| image.destroy(device));
        if let Some(copy) = &self.copy {
            copy.destroy(device);
        }
        // its image is not this one's
        device.destroy_framebuffer(self.picture.framebuffer, None);
        device.destroy_render_pass(self.render_pass, None);
    }

    /// Makes the work images `sizes` long and wide. Tells whether that replaced any, which
    /// must not be in use.
    pub unsafe fn resize(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        sizes: &[[u32; 2]],
    ) -> Result<bool, RenderError> {
        if self.works.iter().map(|work| &work.size).eq(sizes) {
            return Ok(false);
        }
        for work in self.works.drain(..) {
            work.destroy(device);
        }
        for &size in sizes {
            let made = Target::new(instance, physical_device, device, self.render_pass, size);
            self.works.push(made?);
        }
        Ok(true)
    }

    /// What a pass reads. A texture is not here.
    pub fn view(&self, image: Image) -> Option<vk::ImageView> {
        match image {
            Image::Picture => self.copy.as_ref().map(|c| c.view),
            Image::Work(work) => Some(self.works.get(work)?.view),
            Image::Texture(_) => None,
        }
    }

    /// Has an image for each of these, and gives the ones that are not drawn yet and the ones that are gone, which must
    /// not be in use.
    pub unsafe fn compose(
        &mut self,
        instance: &ash::Instance,
        physical_device: vk::PhysicalDevice,
        device: &ash::Device,
        wanted: &[(ComposedKey, [u32; 2])],
    ) -> Result<[Vec<ComposedKey>; 2], RenderError> {
        let (mut new, mut gone) = (Vec::new(), Vec::new());
        for (key, _, idle) in &mut self.composed {
            let is_wanted = wanted.iter().any(|(wanted, _)| wanted == key);
            *idle = if is_wanted { 0 } else { *idle + 1 };
        }
        for &(key, size) in wanted {
            if self.composed.iter().any(|(known, ..)| *known == key) {
                continue;
            }
            new.push(key);
            // words that change take the place of those before
            let mut idle = self.composed.iter_mut().filter(|(.., idle)| *idle > 0);
            if let Some((old, _, idle)) = idle.find(|(_, image, _)| image.size == size) {
                gone.push(std::mem::replace(old, key));
                *idle = 0;
                continue;
            }
            let made = Target::new(instance, physical_device, device, self.render_pass, size)?;
            self.composed.push((key, made, 0));
        }
        self.composed.retain(|(key, image, idle)| {
            let stays = *idle < IDLE;
            if !stays {
                gone.push(*key);
                image.destroy(device);
            }
            stays
        });
        Ok([new, gone])
    }

    pub fn composed_view(&self, key: ComposedKey) -> Option<vk::ImageView> {
        let mut images = self.composed.iter();
        Some(images.find(|(known, ..)| *known == key)?.1.view)
    }

    /// Begins a render pass over all of an image of words.
    pub unsafe fn begin_composed(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        key: ComposedKey,
    ) {
        if let Some((_, image, _)) = self.composed.iter_mut().find(|(known, ..)| *known == key) {
            image.layout = vk::ImageLayout::UNDEFINED;
            image.begin(device, commands, self.render_pass);
        }
    }

    /// Ends it, with the image ready to be read.
    pub unsafe fn end_composed(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        key: ComposedKey,
    ) {
        device.cmd_end_render_pass(commands);
        if let Some((_, image, _)) = self.composed.iter_mut().find(|(known, ..)| *known == key) {
            image.change(device, commands, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
        }
    }

    /// Starts a frame, whose picture is done and ready to be copied from. Work images begin black.
    pub unsafe fn begin(&mut self, device: &ash::Device, commands: vk::CommandBuffer) {
        self.picture.layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        self.copied = false;
        for work in &mut self.works {
            work.layout = vk::ImageLayout::UNDEFINED;
            let layout = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
            work.change(device, commands, layout);
            let black = vk::ClearColorValue { float32: [0.0; 4] };
            device.cmd_clear_color_image(commands, work.image, layout, &black, &[WHOLE]);
        }
    }

    /// Starts an overlay-only section without clearing filter work images (overlays only read
    /// textures and draw onto the picture).
    pub unsafe fn begin_overlays(&mut self) {
        self.picture.layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        self.copied = false;
    }

    /// Returns `true` if `pass` can be recorded directly into the currently open render pass
    /// targeting `open_target` without ending the render pass or issuing barriers.
    pub fn can_coalesce(&self, open_target: Image, pass: &FilterPass) -> bool {
        if pass.target != open_target {
            return false;
        }
        for source in pass.sources.iter().flatten() {
            match source {
                Image::Texture(_) => {}
                Image::Picture => {
                    if !self.copied || open_target == Image::Picture {
                        return false;
                    }
                }
                &Image::Work(work) => {
                    if open_target == Image::Work(work)
                        || self.works[work].layout != vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Begins a render pass over all of the pass's target, with its sources ready to read.
    pub unsafe fn begin_pass(
        &mut self,
        device: &ash::Device,
        commands: vk::CommandBuffer,
        pass: &FilterPass,
    ) {
        for source in pass.sources.iter().flatten() {
            match source {
                Image::Texture(_) => {}
                Image::Picture if self.copied => {}
                Image::Picture => {
                    self.copy_picture(device, commands);
                    self.copied = true;
                }
                &Image::Work(work) => {
                    let layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
                    self.works[work].change(device, commands, layout);
                }
            }
        }
        let target = match pass.target {
            Image::Picture => {
                self.copied = false;
                &mut self.picture
            }
            Image::Work(work) => &mut self.works[work],
            Image::Texture(_) => unreachable!("a filter's targets are checked"),
        };
        target.begin(device, commands, self.render_pass);
    }

    unsafe fn copy_picture(&mut self, device: &ash::Device, commands: vk::CommandBuffer) {
        let Some(copy) = &mut self.copy else {
            return;
        };
        let [from, to] = [
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        ];
        self.picture.change(device, commands, from);
        copy.layout = vk::ImageLayout::UNDEFINED;
        copy.change(device, commands, to);
        let layers = vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        };
        let [width, height] = self.picture.size;
        let region = vk::ImageCopy::default()
            .src_subresource(layers)
            .dst_subresource(layers)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            });
        let (picture, copy_img) = (self.picture.image, copy.image);
        device.cmd_copy_image(commands, picture, from, copy_img, to, &[region]);
        let layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        copy.change(device, commands, layout);
    }

    /// Leaves the picture as [`FilterImages::begin`] found it.
    pub unsafe fn end(&mut self, device: &ash::Device, commands: vk::CommandBuffer) {
        let layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        self.picture.change(device, commands, layout);
    }
}
