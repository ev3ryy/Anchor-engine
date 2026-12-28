use ash::{Device, Instance, vk};

use crate::Error;
use crate::gpu::GpuImage;

pub struct ViewportTarget {
    image: GpuImage,
    pub extent: vk::Extent2D,
    pub format: vk::Format,
    pub layout: vk::ImageLayout,
    pub transfer_src: bool,
}

impl ViewportTarget {
    pub fn create(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
        extent: vk::Extent2D,
        format: vk::Format,
        transfer_src: bool,
    ) -> Result<Self, Error> {
        let (image, transfer_src) = GpuImage::color_target(
            instance,
            physical_device,
            device,
            extent,
            format,
            transfer_src,
        )?;
        Ok(Self {
            image,
            extent,
            format,
            layout: vk::ImageLayout::UNDEFINED,
            transfer_src,
        })
    }

    pub fn image(&self) -> vk::Image {
        self.image.image()
    }

    pub fn view(&self) -> vk::ImageView {
        self.image.view
    }
}
