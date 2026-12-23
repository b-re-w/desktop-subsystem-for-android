//! What the guest's Vulkan device says it can do: what WebGPU does, and what this executor
//! does on top of it. A feature left out here is one an app is told it cannot have.

use wgpu::{Features, Limits};

use crate::formats::{self, Format};
use crate::vk::{self, *};

/// What names the GPU to the guest.
pub struct Advertised {
    pub features: Features,
    pub limits: Limits,
    pub name: String,
}

/// The offsets every buffer's memory begins at. WebGPU asks for it of a uniform or a storage
/// buffer, and a buffer may be used as either.
pub const ALIGNMENT: u64 = 256;
pub const DEVICE_LOCAL: u32 = 0;
pub const HOST_VISIBLE: u32 = 1;
pub const TIMELINE_DIFFERENCE: u64 = (1 << 31) - 1;
/// Vulkan's version of the device: 1.1, with the extensions below.
const VERSION: u32 = 1 << 22 | 1 << 12 | 128;
const ALL_GRAPHICS: u32 = vk::SHADER_STAGE_COMPUTE_BIT;

pub const INSTANCE_EXTENSIONS: &[(&str, u32)] = &[
    ("VK_KHR_device_group_creation", 1),
    ("VK_KHR_external_fence_capabilities", 1),
    ("VK_KHR_external_memory_capabilities", 1),
    ("VK_KHR_external_semaphore_capabilities", 1),
    ("VK_KHR_get_physical_device_properties2", 2),
];

pub const DEVICE_EXTENSIONS: &[(&str, u32)] = &[
    ("VK_ANDROID_native_buffer", 8),
    ("VK_EXT_extended_dynamic_state", 1),
    ("VK_EXT_host_query_reset", 1),
    ("VK_KHR_bind_memory2", 1),
    ("VK_KHR_create_renderpass2", 1),
    ("VK_KHR_dedicated_allocation", 3),
    ("VK_KHR_depth_stencil_resolve", 1),
    ("VK_KHR_descriptor_update_template", 1),
    ("VK_KHR_device_group", 4),
    ("VK_KHR_draw_indirect_count", 1),
    ("VK_KHR_driver_properties", 1),
    ("VK_KHR_dynamic_rendering", 1),
    ("VK_KHR_external_fence", 1),
    ("VK_KHR_external_memory", 1),
    ("VK_KHR_external_semaphore", 1),
    ("VK_KHR_get_memory_requirements2", 1),
    ("VK_KHR_image_format_list", 1),
    ("VK_KHR_imageless_framebuffer", 1),
    ("VK_KHR_maintenance1", 2),
    ("VK_KHR_maintenance2", 1),
    ("VK_KHR_maintenance3", 1),
    ("VK_KHR_multiview", 1),
    ("VK_KHR_relaxed_block_layout", 1),
    ("VK_KHR_sampler_mirror_clamp_to_edge", 3),
    ("VK_KHR_sampler_ycbcr_conversion", 14),
    ("VK_KHR_storage_buffer_storage_class", 1),
    ("VK_KHR_timeline_semaphore", 2),
    ("VK_KHR_uniform_buffer_standard_layout", 1),
];

fn text<const N: usize>(text: &str) -> [u8; N] {
    let mut out = [0; N];
    let cut = text.len().min(N - 1);
    out[..cut].copy_from_slice(&text.as_bytes()[..cut]);
    out
}

pub fn extensions(all: &[(&str, u32)]) -> Vec<VkExtensionProperties> {
    let one = |(name, version): &(&str, u32)| VkExtensionProperties {
        extensionName: text(name),
        specVersion: *version,
    };
    all.iter().map(one).collect()
}

/// Answers a call that is asked for a count first and then for as many. The result is
/// VK_INCOMPLETE when the guest left room for fewer than there are.
pub fn fill<T: Clone + Default>(
    count: &mut Option<u32>,
    places: &mut Option<Vec<T>>,
    all: &[T],
) -> i32 {
    let Some(places) = places else {
        *count = Some(all.len() as u32);
        return vk::SUCCESS;
    };
    let given = count.unwrap_or(0).min(all.len() as u32);
    *places = all[..given as usize].to_vec();
    *count = Some(given);
    if (given as usize) < all.len() {
        vk::INCOMPLETE
    } else {
        vk::SUCCESS
    }
}

impl Advertised {
    pub fn features(&self) -> VkPhysicalDeviceFeatures {
        let has = |feature| self.features.contains(feature) as u32;
        VkPhysicalDeviceFeatures {
            // A shader's reach is checked against what is bound, always.
            robustBufferAccess: 1,
            imageCubeArray: 1,
            independentBlend: 1,
            sampleRateShading: 1,
            multiDrawIndirect: 1,
            drawIndirectFirstInstance: has(Features::INDIRECT_FIRST_INSTANCE),
            depthClamp: has(Features::DEPTH_CLIP_CONTROL),
            depthBiasClamp: 1,
            samplerAnisotropy: 1,
            textureCompressionETC2: 1,
            textureCompressionASTC_LDR: 1,
            textureCompressionBC: has(Features::TEXTURE_COMPRESSION_BC),
            fragmentStoresAndAtomics: 1,
            shaderImageGatherExtended: 0,
            shaderUniformBufferArrayDynamicIndexing: 1,
            shaderSampledImageArrayDynamicIndexing: 1,
            shaderStorageBufferArrayDynamicIndexing: 1,
            shaderInt16: 1,
            ..Default::default()
        }
    }

    pub fn limits(&self) -> VkPhysicalDeviceLimits {
        let l = &self.limits;
        let uniform_buffers = l.max_uniform_buffers_per_shader_stage;
        // The driver's own words take one where a stage has every uniform buffer it may.
        let storage_buffers = l
            .max_storage_buffers_per_shader_stage
            .saturating_sub(1)
            .max(4);
        let textures = l.max_sampled_textures_per_shader_stage;
        let storage_images = l.max_storage_textures_per_shader_stage;
        let samplers = l.max_samplers_per_shader_stage;
        let across = l.max_texture_dimension_2d;
        // Vulkan asks for sixteen; what is more than WebGPU's goes through a buffer of its own.
        let bindings = 16;
        VkPhysicalDeviceLimits {
            maxImageDimension1D: across,
            maxImageDimension2D: across,
            maxImageDimension3D: l.max_texture_dimension_3d,
            maxImageDimensionCube: across,
            maxImageArrayLayers: l.max_texture_array_layers,
            maxTexelBufferElements: 65536,
            maxUniformBufferRange: l.max_uniform_buffer_binding_size.min(u32::MAX as u64) as u32,
            maxStorageBufferRange: l.max_storage_buffer_binding_size.min(u32::MAX as u64) as u32,
            maxPushConstantsSize: 128,
            maxMemoryAllocationCount: 4096,
            maxSamplerAllocationCount: 4000,
            bufferImageGranularity: 1,
            maxBoundDescriptorSets: l.max_bind_groups.min(4),
            maxPerStageDescriptorSamplers: samplers,
            maxPerStageDescriptorUniformBuffers: uniform_buffers,
            maxPerStageDescriptorStorageBuffers: storage_buffers,
            maxPerStageDescriptorSampledImages: textures,
            maxPerStageDescriptorStorageImages: storage_images,
            maxPerStageDescriptorInputAttachments: 4,
            maxPerStageResources: uniform_buffers + storage_buffers + textures + storage_images,
            maxDescriptorSetSamplers: samplers * 2,
            maxDescriptorSetUniformBuffers: uniform_buffers * 2,
            maxDescriptorSetUniformBuffersDynamic: l
                .max_dynamic_uniform_buffers_per_pipeline_layout,
            maxDescriptorSetStorageBuffers: storage_buffers * 2,
            maxDescriptorSetStorageBuffersDynamic: l
                .max_dynamic_storage_buffers_per_pipeline_layout,
            maxDescriptorSetSampledImages: textures * 2,
            maxDescriptorSetStorageImages: storage_images * 2,
            maxDescriptorSetInputAttachments: 4,
            maxVertexInputAttributes: l.max_vertex_attributes,
            maxVertexInputBindings: bindings,
            maxVertexInputAttributeOffset: l.max_vertex_buffer_array_stride - 1,
            maxVertexInputBindingStride: l.max_vertex_buffer_array_stride,
            maxVertexOutputComponents: l.max_inter_stage_shader_variables * 4,
            maxFragmentInputComponents: l.max_inter_stage_shader_variables * 4,
            maxFragmentOutputAttachments: l.max_color_attachments,
            maxFragmentCombinedOutputResources: l.max_color_attachments
                + storage_buffers
                + storage_images,
            maxComputeSharedMemorySize: l.max_compute_workgroup_storage_size,
            maxComputeWorkGroupCount: [l.max_compute_workgroups_per_dimension; 3],
            maxComputeWorkGroupInvocations: l.max_compute_invocations_per_workgroup,
            maxComputeWorkGroupSize: [
                l.max_compute_workgroup_size_x,
                l.max_compute_workgroup_size_y,
                l.max_compute_workgroup_size_z,
            ],
            subPixelPrecisionBits: 4,
            subTexelPrecisionBits: 4,
            mipmapPrecisionBits: 4,
            maxDrawIndexedIndexValue: (1 << 24) - 1,
            maxDrawIndirectCount: 1 << 16,
            maxSamplerLodBias: 2.0,
            maxSamplerAnisotropy: 16.0,
            maxViewports: 1,
            maxViewportDimensions: [across; 2],
            viewportBoundsRange: [-(across as f32) * 2.0, across as f32 * 2.0 - 1.0],
            minMemoryMapAlignment: 4096,
            minTexelBufferOffsetAlignment: ALIGNMENT,
            minUniformBufferOffsetAlignment: l.min_uniform_buffer_offset_alignment as u64,
            minStorageBufferOffsetAlignment: l.min_storage_buffer_offset_alignment as u64,
            minTexelOffset: -8,
            maxTexelOffset: 7,
            subPixelInterpolationOffsetBits: 0,
            maxFramebufferWidth: across,
            maxFramebufferHeight: across,
            maxFramebufferLayers: l.max_texture_array_layers,
            framebufferColorSampleCounts: 1 | 4,
            framebufferDepthSampleCounts: 1 | 4,
            framebufferStencilSampleCounts: 1 | 4,
            framebufferNoAttachmentsSampleCounts: 1 | 4,
            maxColorAttachments: l.max_color_attachments,
            sampledImageColorSampleCounts: 1 | 4,
            sampledImageIntegerSampleCounts: 1,
            sampledImageDepthSampleCounts: 1 | 4,
            sampledImageStencilSampleCounts: 1 | 4,
            storageImageSampleCounts: 1,
            maxSampleMaskWords: 1,
            timestampComputeAndGraphics: self.features.contains(Features::TIMESTAMP_QUERY) as u32,
            timestampPeriod: 1.0,
            discreteQueuePriorities: 2,
            pointSizeRange: [1.0, 1.0],
            lineWidthRange: [1.0, 1.0],
            strictLines: 0,
            standardSampleLocations: 1,
            optimalBufferCopyOffsetAlignment: ALIGNMENT,
            optimalBufferCopyRowPitchAlignment: 256,
            nonCoherentAtomSize: ALIGNMENT,
            ..Default::default()
        }
    }

    pub fn properties(&self) -> VkPhysicalDeviceProperties {
        VkPhysicalDeviceProperties {
            apiVersion: VERSION,
            driverVersion: 1,
            vendorID: vk::VENDOR_ID_MESA,
            deviceID: 0x5767,
            deviceType: vk::PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU,
            deviceName: text(&self.name),
            pipelineCacheUUID: *b"dsx-gfx-webgpu-1",
            limits: self.limits(),
            sparseProperties: Default::default(),
        }
    }

    pub fn memory(&self) -> VkPhysicalDeviceMemoryProperties {
        let mut out = VkPhysicalDeviceMemoryProperties {
            memoryTypeCount: 2,
            memoryHeapCount: 1,
            ..Default::default()
        };
        out.memoryTypes[DEVICE_LOCAL as usize].propertyFlags = vk::MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
        out.memoryTypes[HOST_VISIBLE as usize].propertyFlags = vk::MEMORY_PROPERTY_HOST_VISIBLE_BIT
            | vk::MEMORY_PROPERTY_HOST_COHERENT_BIT
            | vk::MEMORY_PROPERTY_HOST_CACHED_BIT;
        // The browser does not say how much there is. An app that asks sizes its caches by it,
        // so it is what a phone has, not what a workstation may.
        out.memoryHeaps[0] = VkMemoryHeap {
            size: 2 << 30,
            flags: vk::MEMORY_HEAP_DEVICE_LOCAL_BIT,
        };
        out
    }

    pub fn queue_family(&self) -> VkQueueFamilyProperties {
        let timestamps = self.features.contains(Features::TIMESTAMP_QUERY);
        VkQueueFamilyProperties {
            queueFlags: vk::QUEUE_GRAPHICS_BIT | vk::QUEUE_COMPUTE_BIT | vk::QUEUE_TRANSFER_BIT,
            queueCount: 1,
            timestampValidBits: if timestamps { 64 } else { 0 },
            minImageTransferGranularity: VkExtent3D {
                width: 1,
                height: 1,
                depth: 1,
            },
        }
    }

    pub fn format(&self, vk: u32) -> Option<Format> {
        formats::format(vk, self.features)
    }

    /// Whether the guest is told of the format at all.
    pub fn format_properties(&self, vk: u32) -> VkFormatProperties {
        let mut out = VkFormatProperties::default();
        if let Some(format) = self.format(vk) {
            out.optimalTilingFeatures = format.optimal(self.features);
        }
        // No image lies in rows a program could write itself: WebGPU's textures have no memory
        // anyone can see, so linear tiling has no features.
        if formats::vertex(vk).is_some() {
            out.bufferFeatures = formats::VERTEX;
        }
        out
    }

    /// The largest image of a kind, or `None` when there is none.
    pub fn image_format(
        &self,
        format: u32,
        kind: u32,
        tiling: u32,
        usage: u32,
        flags: u32,
    ) -> Option<VkImageFormatProperties> {
        let found = self.format(format)?;
        let can = found.optimal(self.features);
        let sparse = vk::IMAGE_CREATE_SPARSE_BINDING_BIT
            | vk::IMAGE_CREATE_SPARSE_RESIDENCY_BIT
            | vk::IMAGE_CREATE_SPARSE_ALIASED_BIT
            | vk::IMAGE_CREATE_PROTECTED_BIT;
        if tiling != vk::IMAGE_TILING_OPTIMAL || flags & sparse != 0 {
            return None;
        }
        // The blocks of a compressed image cannot be seen as texels of another format.
        if flags & vk::IMAGE_CREATE_BLOCK_TEXEL_VIEW_COMPATIBLE_BIT != 0 {
            return None;
        }
        let needs = [
            (vk::IMAGE_USAGE_SAMPLED_BIT, formats::SAMPLED),
            (vk::IMAGE_USAGE_STORAGE_BIT, formats::STORAGE),
            (vk::IMAGE_USAGE_COLOR_ATTACHMENT_BIT, formats::COLOR),
            (vk::IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, formats::DEPTH),
            (vk::IMAGE_USAGE_TRANSFER_SRC_BIT, formats::TRANSFER_SRC),
            (vk::IMAGE_USAGE_TRANSFER_DST_BIT, formats::TRANSFER_DST),
            (
                vk::IMAGE_USAGE_INPUT_ATTACHMENT_BIT,
                formats::COLOR | formats::DEPTH,
            ),
        ];
        // The twin's features count where the image may be seen as it.
        let twin = formats::twin(found.texture)
            .filter(|_| flags & vk::IMAGE_CREATE_EXTENDED_USAGE_BIT != 0)
            .filter(|_| flags & vk::IMAGE_CREATE_MUTABLE_FORMAT_BIT != 0)
            .map_or(0, |texture| {
                Format { texture, ..found }.optimal(self.features)
            });
        for (used, feature) in needs {
            if usage & used != 0 && (can | twin) & feature == 0 {
                return None;
            }
        }
        let l = &self.limits;
        let compressed = found.texture.is_compressed() || found.packed.is_some();
        let (extent, layers) = match kind {
            vk::IMAGE_TYPE_1D if compressed || found.is_depth() => return None,
            vk::IMAGE_TYPE_1D => (
                [l.max_texture_dimension_2d, 1, 1],
                l.max_texture_array_layers,
            ),
            vk::IMAGE_TYPE_2D => (
                [l.max_texture_dimension_2d, l.max_texture_dimension_2d, 1],
                l.max_texture_array_layers,
            ),
            // Compressed volumes are features of their own in WebGPU.
            vk::IMAGE_TYPE_3D if compressed || found.is_depth() => return None,
            vk::IMAGE_TYPE_3D => ([l.max_texture_dimension_3d; 3], 1),
            _ => return None,
        };
        let several = kind == vk::IMAGE_TYPE_2D
            && flags & vk::IMAGE_CREATE_CUBE_COMPATIBLE_BIT == 0
            && usage & vk::IMAGE_USAGE_STORAGE_BIT == 0;
        let ycbcr = !found.chroma.is_empty();
        if ycbcr && kind != vk::IMAGE_TYPE_2D {
            return None;
        }
        Some(VkImageFormatProperties {
            maxExtent: VkExtent3D {
                width: extent[0],
                height: extent[1],
                depth: extent[2],
            },
            maxMipLevels: if ycbcr {
                1
            } else {
                32 - extent[0].leading_zeros()
            },
            maxArrayLayers: if ycbcr { 1 } else { layers },
            sampleCounts: if several {
                found.samples(self.features)
            } else {
                1
            },
            maxResourceSize: 1 << 31,
        })
    }

    pub fn external(&self, handles: u32) -> VkExternalMemoryProperties {
        // An image of another process' is a ColorBuffer, which both reach by its number.
        let known = vk::EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID
            | vk::EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT;
        if handles == 0 || handles & !known != 0 {
            return Default::default();
        }
        VkExternalMemoryProperties {
            externalMemoryFeatures: vk::EXTERNAL_MEMORY_FEATURE_DEDICATED_ONLY_BIT
                | vk::EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT
                | vk::EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT,
            exportFromImportedHandleTypes: handles,
            compatibleHandleTypes: handles,
        }
    }

    /// Fills the structs an app chained to its question. One that is not known here comes back
    /// with nothing in it, which says no.
    pub fn chain(&self, mut chain: &mut Option<Box<Chained>>) {
        while let Some(one) = chain {
            self.answer(one);
            chain = one.next_mut();
        }
    }

    fn answer(&self, one: &mut Chained) {
        let next = one.next_mut().take();
        let limits = self.limits();
        let per_set = self.limits.max_bindings_per_bind_group.min(1000);
        let largest = self.limits.max_buffer_size.min(1 << 30);
        match &mut *one {
            Chained::VkPhysicalDevice16BitStorageFeatures(f) => {
                *f = VkPhysicalDevice16BitStorageFeatures {
                    sType: f.sType,
                    ..Default::default()
                };
            }
            Chained::VkPhysicalDeviceMultiviewFeatures(f) => {
                f.multiview = 1;
                f.multiviewGeometryShader = 0;
                f.multiviewTessellationShader = 0;
            }
            Chained::VkPhysicalDeviceSamplerYcbcrConversionFeatures(f) => {
                f.samplerYcbcrConversion = 1;
            }
            Chained::VkPhysicalDeviceImagelessFramebufferFeatures(f) => f.imagelessFramebuffer = 1,
            Chained::VkPhysicalDeviceUniformBufferStandardLayoutFeatures(f) => {
                f.uniformBufferStandardLayout = 1;
            }
            Chained::VkPhysicalDeviceHostQueryResetFeatures(f) => f.hostQueryReset = 1,
            Chained::VkPhysicalDeviceTimelineSemaphoreFeatures(f) => f.timelineSemaphore = 1,
            Chained::VkPhysicalDeviceDynamicRenderingFeatures(f) => f.dynamicRendering = 1,
            Chained::VkPhysicalDeviceExtendedDynamicStateFeaturesEXT(f) => {
                f.extendedDynamicState = 1;
            }
            Chained::VkPhysicalDeviceSubgroupProperties(p) => {
                // A subgroup of one, which is what every device has at least.
                p.subgroupSize = 1;
                p.supportedStages = ALL_GRAPHICS;
                p.supportedOperations = vk::SUBGROUP_FEATURE_BASIC_BIT;
                p.quadOperationsInAllStages = 0;
            }
            Chained::VkPhysicalDevicePointClippingProperties(p) => {
                p.pointClippingBehavior = vk::POINT_CLIPPING_BEHAVIOR_ALL_CLIP_PLANES;
            }
            Chained::VkPhysicalDeviceMultiviewProperties(p) => {
                p.maxMultiviewViewCount = 6;
                p.maxMultiviewInstanceIndex = (1 << 27) - 1;
            }
            Chained::VkPhysicalDeviceIDProperties(p) => {
                p.deviceUUID = *b"dsx-gfx-webgpu-d";
                p.driverUUID = *b"dsx-gfx-webgpu-1";
                p.deviceNodeMask = 0;
                p.deviceLUIDValid = 0;
            }
            Chained::VkPhysicalDeviceMaintenance3Properties(p) => {
                p.maxPerSetDescriptors = per_set.min(limits.maxPerStageResources * 2);
                p.maxMemoryAllocationSize = largest;
            }
            Chained::VkPhysicalDeviceTimelineSemaphoreProperties(p) => {
                p.maxTimelineSemaphoreValueDifference = TIMELINE_DIFFERENCE;
            }
            Chained::VkPhysicalDeviceDepthStencilResolveProperties(p) => {
                p.supportedDepthResolveModes = vk::RESOLVE_MODE_SAMPLE_ZERO_BIT;
                p.supportedStencilResolveModes = vk::RESOLVE_MODE_SAMPLE_ZERO_BIT;
                p.independentResolveNone = 1;
                p.independentResolve = 1;
            }
            Chained::VkPhysicalDeviceDriverProperties(p) => {
                p.driverID = 0;
                p.driverName = text("dsx-gfx-webgpu");
                p.driverInfo = text("WebGPU");
                p.conformanceVersion = Default::default();
            }
            Chained::VkSamplerYcbcrConversionImageFormatProperties(p) => {
                p.combinedImageSamplerDescriptorCount = 3;
            }
            other => {
                // Any other struct says no with zeroes: it is made anew as its own kind.
                *other = other.blank();
            }
        }
        *one.next_mut() = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::TextureFormat as T;

    fn browser(features: Features) -> Advertised {
        Advertised {
            features,
            limits: Limits::default(),
            name: "test".into(),
        }
    }

    #[test]
    fn fr50_what_webgpu_has_nothing_for_is_not_advertised() {
        let f = browser(Features::all()).features();
        for (name, value) in [
            ("geometryShader", f.geometryShader),
            ("tessellationShader", f.tessellationShader),
            ("shaderFloat64", f.shaderFloat64),
            ("shaderInt64", f.shaderInt64),
            ("logicOp", f.logicOp),
            ("fillModeNonSolid", f.fillModeNonSolid),
            ("wideLines", f.wideLines),
            ("largePoints", f.largePoints),
            ("multiViewport", f.multiViewport),
            ("dualSrcBlend", f.dualSrcBlend),
            ("depthBounds", f.depthBounds),
            ("alphaToOne", f.alphaToOne),
            ("pipelineStatisticsQuery", f.pipelineStatisticsQuery),
            ("sparseBinding", f.sparseBinding),
            ("fullDrawIndexUint32", f.fullDrawIndexUint32),
            (
                "vertexPipelineStoresAndAtomics",
                f.vertexPipelineStoresAndAtomics,
            ),
        ] {
            assert_eq!(value, 0, "{name}");
        }
        let names: Vec<&str> = DEVICE_EXTENSIONS.iter().map(|one| one.0).collect();
        assert!(!names.contains(&"VK_EXT_descriptor_indexing"));
    }

    #[test]
    fn fr50_a_chained_question_with_no_answer_here_is_answered_no() {
        let mut chain = Some(Box::new(
            Chained::VkPhysicalDeviceDescriptorIndexingFeatures(
                VkPhysicalDeviceDescriptorIndexingFeatures {
                    runtimeDescriptorArray: 1,
                    pNext: Some(Box::new(Chained::VkPhysicalDeviceMultiviewFeatures(
                        Default::default(),
                    ))),
                    ..Default::default()
                },
            ),
        ));
        browser(Features::empty()).chain(&mut chain);
        let indexing = crate::chained!(chain, VkPhysicalDeviceDescriptorIndexingFeatures).unwrap();
        assert_eq!(indexing.runtimeDescriptorArray, 0);
        let multiview = crate::chained!(chain, VkPhysicalDeviceMultiviewFeatures).unwrap();
        assert_eq!(multiview.multiview, 1);
    }

    #[test]
    fn fr50_phones_compressed_formats_are_there_on_a_desktop_gpu_unpacked() {
        let desktop = browser(Features::TEXTURE_COMPRESSION_BC);
        let astc = desktop.format(157).unwrap();
        assert_eq!(astc.texture, T::Rgba8Unorm);
        assert!(astc.packed.is_some());
        let can = desktop.format_properties(157).optimalTilingFeatures;
        assert_ne!(can & formats::LINEAR, 0);
        // Its blocks are gone, so nothing may copy them out again.
        assert_eq!(can & formats::TRANSFER_SRC, 0);
        let phone = browser(Features::TEXTURE_COMPRESSION_ASTC);
        assert!(phone.format(157).unwrap().packed.is_none());
    }

    #[test]
    fn fr50_no_image_is_linear() {
        let all = browser(Features::empty());
        for format in 0..185 {
            assert_eq!(all.format_properties(format).linearTilingFeatures, 0);
        }
        let sampled = vk::IMAGE_USAGE_SAMPLED_BIT;
        assert!(all
            .image_format(37, vk::IMAGE_TYPE_2D, vk::IMAGE_TILING_LINEAR, sampled, 0)
            .is_none());
    }

    #[test]
    fn fr50_a_short_list_says_it_is_incomplete() {
        let mut count = Some(1);
        let mut places = Some(vec![0u32]);
        assert_eq!(fill(&mut count, &mut places, &[7, 8]), vk::INCOMPLETE);
        assert_eq!((count, places), (Some(1), Some(vec![7])));
        let mut count = None;
        assert_eq!(fill(&mut count, &mut None, &[7, 8]), vk::SUCCESS);
        assert_eq!(count, Some(2));
    }
}
