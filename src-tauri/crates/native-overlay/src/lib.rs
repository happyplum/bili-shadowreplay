pub mod cover;
mod renderer;
#[cfg(feature = "vulkan")]
mod vulkan;

use std::path::PathBuf;

/// Fixed test pattern in the hardware probe's 1920 × 1080 reference space.
/// Real exports pass no pattern and allocate no image.
#[derive(Clone, Debug)]
pub struct ProbeImage {
    pub path: PathBuf,
    pub start: f64,
    pub end: f64,
    pub position: (f32, f32),
    pub width: f32,
    pub height: f32,
    pub opacity: f32,
}

pub use renderer::{RenderStats, Renderer};
#[cfg(feature = "vulkan")]
pub use vulkan::{
    ExternalVulkanImage, NativeVulkanDevice, VulkanImageState, VulkanProcAddress,
    VulkanRenderStats, VulkanRenderer,
};
