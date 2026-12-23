//! A guest's streams, run on a browser's WebGPU, and the pictures that come of them.
//!
//! `.github/scripts/ci/webgpu-shaders.sh` makes the shaders with glslang first, as an app has
//! them made.

#![cfg(target_arch = "wasm32")]
// `make!` and `tell!` fill in what a call leaves out, and some calls leave out nothing.
#![allow(clippy::needless_update)]

mod guest;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dsx_gfx_webgpu::device::page::Page;
use dsx_gfx_webgpu::device::Platform;
use dsx_gfx_webgpu::done::Signal;
use dsx_gfx_webgpu::executor::Executor;
use dsx_gfx_webgpu::gpu::{Gpu, WANTED};
use dsx_gfx_webgpu::present::{Canvas, Displays};
use dsx_gfx_webgpu::vk::{self, *};
use dsx_gfx_webgpu::wire::Writer;
use guest::{connection, Guest};
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_dedicated_worker);

macro_rules! shader {
    ($name:literal) => {
        include_bytes!(concat!("shaders/", $name, ".spv"))
    };
}

const RGBA8: u32 = 37;
const SIDE: u32 = 16;
const PIXELS: u64 = (SIDE * SIDE * 4) as u64;

struct Host {
    gpu: Rc<Gpu>,
    executor: Rc<Executor>,
    displays: Rc<Displays>,
}

async fn host() -> Host {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::BROWSER_WEBGPU;
    let instance = wgpu::Instance::new(descriptor);
    let adapter = instance
        .request_adapter(&Default::default())
        .await
        .expect("WebGPU");
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            required_features: adapter.features() & WANTED,
            required_limits: adapter.limits(),
            ..Default::default()
        })
        .await
        .expect("a device");
    let gpu = Rc::new(Gpu::new(device, queue, "test".into()));
    let displays = Rc::new(Displays::new(gpu.clone(), Rc::new(Page)));
    Host {
        executor: Executor::new(gpu.clone(), Rc::new(Page), displays.clone()),
        displays,
        gpu,
    }
}

impl Host {
    /// A new process with one connection.
    async fn process(&self) -> Guest {
        let (pipe, end) = connection(Rc::default());
        Page.spawn(Box::pin(self.executor.clone().serve_process(end)));
        pipe.send(&100u32.to_le_bytes());
        let number = pipe.answer().await;
        let (guest, end) = connection(Rc::new(Cell::new(1)));
        Page.spawn(Box::pin(self.executor.clone().serve(end)));
        guest.send(&[0; 4]);
        guest.control(10033, &number, false).await;
        // The process lives as long as its pipe, which this test never closes.
        std::mem::forget(pipe);
        guest
    }
}

macro_rules! make {
    ($guest:expr, $name:ident { $($field:ident: $value:expr),* $(,)? } $out:ident) => {{
        let asked = Call::$name($name { $($field: $value,)* ..Default::default() });
        let (answered, result) = $guest.call(asked).await;
        assert_eq!(result, 0, concat!(stringify!($name), " fails"));
        match answered {
            Call::$name(call) => call.$out,
            _ => unreachable!(),
        }
    }};
}

macro_rules! tell {
    ($guest:expr, $name:ident { $($field:ident: $value:expr),* $(,)? }) => {
        $guest.call(Call::$name($name { $($field: $value,)* ..Default::default() })).await.1
    };
}

/// An app with a device, a command buffer and memory it reads pictures from.
struct App {
    guest: Guest,
    device: u64,
    queue: u64,
    commands: u64,
    buffer: u64,
    memory: u64,
}

impl App {
    async fn new(guest: Guest) -> App {
        let instance = make!(guest, vkCreateInstance {} pInstance);
        let physical = make!(guest, vkEnumeratePhysicalDevices {
            instance: instance,
            pPhysicalDeviceCount: Some(1),
            pPhysicalDevices: Some(vec![0]),
        } pPhysicalDevices)
        .expect("a list")[0];
        let device = make!(guest, vkCreateDevice { physicalDevice: physical } pDevice);
        let queue = make!(guest, vkGetDeviceQueue { device: device } pQueue);
        let pool = make!(guest, vkCreateCommandPool { device: device } pCommandPool);
        let commands = make!(guest, vkAllocateCommandBuffers {
            device: device,
            pAllocateInfo: VkCommandBufferAllocateInfo {
                commandPool: pool,
                commandBufferCount: 1,
                ..Default::default()
            },
        } pCommandBuffers)[0];
        let mut app = App {
            guest,
            device,
            queue,
            commands,
            buffer: 0,
            memory: 0,
        };
        (app.buffer, app.memory) = app.buffer(PIXELS).await;
        app
    }

    async fn buffer(&self, size: u64) -> (u64, u64) {
        let g = &self.guest;
        let buffer = make!(g, vkCreateBuffer {
            device: self.device,
            pCreateInfo: VkBufferCreateInfo { size, usage: 0x1ff, ..Default::default() },
        } pBuffer);
        let memory = make!(g, vkAllocateMemory {
            device: self.device,
            pAllocateInfo: VkMemoryAllocateInfo {
                allocationSize: size,
                memoryTypeIndex: 1,
                ..Default::default()
            },
        } pMemory);
        let bound = tell!(
            g,
            vkBindBufferMemory {
                device: self.device,
                buffer: buffer,
                memory: memory
            }
        );
        assert_eq!(bound, 0);
        (buffer, memory)
    }

    async fn put(&self, memory: u64, bytes: &[u8]) {
        let call = vkFlushMappedMemoryRanges {
            device: self.device,
            memoryRangeCount: 1,
            pMemoryRanges: vec![VkMappedMemoryRange {
                memory,
                size: bytes.len() as u64,
                ..Default::default()
            }],
        };
        self.guest
            .flush(Call::vkFlushMappedMemoryRanges(call), bytes)
            .await;
    }

    async fn get(&self, memory: u64, size: u64) -> Vec<u8> {
        let call = vkInvalidateMappedMemoryRanges {
            device: self.device,
            memoryRangeCount: 1,
            pMemoryRanges: vec![VkMappedMemoryRange {
                memory,
                size,
                ..Default::default()
            }],
        };
        self.guest
            .invalidate(Call::vkInvalidateMappedMemoryRanges(call))
            .await
    }

    async fn shader(&self, code: &[u8]) -> u64 {
        let words = code.chunks_exact(4);
        let words: Vec<u32> = words
            .map(|one| u32::from_le_bytes([one[0], one[1], one[2], one[3]]))
            .collect();
        make!(self.guest, vkCreateShaderModule {
            device: self.device,
            pCreateInfo: VkShaderModuleCreateInfo {
                codeSize: code.len() as u64,
                pCode: words,
                ..Default::default()
            },
        } pShaderModule)
    }

    async fn image(&self, usage: u32) -> (u64, u64) {
        let g = &self.guest;
        let image = make!(g, vkCreateImage {
            device: self.device,
            pCreateInfo: VkImageCreateInfo {
                imageType: vk::IMAGE_TYPE_2D,
                format: RGBA8,
                extent: VkExtent3D { width: SIDE, height: SIDE, depth: 1 },
                mipLevels: 1,
                arrayLayers: 1,
                samples: 1,
                usage,
                ..Default::default()
            },
        } pImage);
        let needs = make!(g, vkGetImageMemoryRequirements { device: self.device, image: image } pMemoryRequirements);
        let memory = make!(g, vkAllocateMemory {
            device: self.device,
            pAllocateInfo: VkMemoryAllocateInfo { allocationSize: needs.size, ..Default::default() },
        } pMemory);
        assert_eq!(
            tell!(
                g,
                vkBindImageMemory {
                    device: self.device,
                    image: image,
                    memory: memory
                }
            ),
            0
        );
        (image, self.view(image).await)
    }

    async fn view(&self, image: u64) -> u64 {
        make!(self.guest, vkCreateImageView {
            device: self.device,
            pCreateInfo: VkImageViewCreateInfo {
                image,
                viewType: 1,
                format: RGBA8,
                subresourceRange: VkImageSubresourceRange {
                    aspectMask: vk::IMAGE_ASPECT_COLOR_BIT,
                    levelCount: 1,
                    layerCount: 1,
                    ..Default::default()
                },
                ..Default::default()
            },
        } pView)
    }

    /// A pass over `count` pictures: each subpass draws on one and reads the one before it.
    async fn pass(&self, count: u32) -> u64 {
        let reference = |attachment| VkAttachmentReference {
            attachment,
            layout: 1,
        };
        let attachment = VkAttachmentDescription {
            format: RGBA8,
            samples: 1,
            loadOp: vk::ATTACHMENT_LOAD_OP_CLEAR,
            ..Default::default()
        };
        make!(self.guest, vkCreateRenderPass {
            device: self.device,
            pCreateInfo: VkRenderPassCreateInfo {
                attachmentCount: count,
                pAttachments: vec![attachment; count as usize],
                subpassCount: count,
                pSubpasses: (0..count)
                    .map(|at| VkSubpassDescription {
                        inputAttachmentCount: (at > 0) as u32,
                        pInputAttachments: (0..at).last().into_iter().map(reference).collect(),
                        colorAttachmentCount: 1,
                        pColorAttachments: vec![reference(at)],
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
        } pRenderPass)
    }

    async fn framebuffer(&self, pass: u64, views: &[u64]) -> u64 {
        make!(self.guest, vkCreateFramebuffer {
            device: self.device,
            pCreateInfo: VkFramebufferCreateInfo {
                renderPass: pass,
                attachmentCount: views.len() as u32,
                pAttachments: Some(views.to_vec()),
                width: SIDE,
                height: SIDE,
                layers: 1,
                ..Default::default()
            },
        } pFramebuffer)
    }

    async fn set_layout(&self, kind: u32) -> u64 {
        make!(self.guest, vkCreateDescriptorSetLayout {
            device: self.device,
            pCreateInfo: VkDescriptorSetLayoutCreateInfo {
                bindingCount: 1,
                pBindings: vec![VkDescriptorSetLayoutBinding {
                    descriptorType: kind,
                    descriptorCount: 1,
                    stageFlags: 0x3f,
                    ..Default::default()
                }],
                ..Default::default()
            },
        } pSetLayout)
    }

    async fn layout(&self, sets: Vec<u64>) -> u64 {
        make!(self.guest, vkCreatePipelineLayout {
            device: self.device,
            pCreateInfo: VkPipelineLayoutCreateInfo {
                setLayoutCount: sets.len() as u32,
                pSetLayouts: sets,
                pushConstantRangeCount: 1,
                pPushConstantRanges: vec![VkPushConstantRange {
                    stageFlags: 1,
                    size: 16,
                    ..Default::default()
                }],
                ..Default::default()
            },
        } pPipelineLayout)
    }

    /// A set of one descriptor, written by the way the guest's driver writes sets.
    async fn set(&self, layout: u64, write: VkWriteDescriptorSet) -> u64 {
        let g = &self.guest;
        let pool = make!(g, vkCreateDescriptorPool {
            device: self.device,
            pCreateInfo: VkDescriptorPoolCreateInfo { maxSets: 1, ..Default::default() },
        } pDescriptorPool);
        let ids = make!(g, vkCollectDescriptorPoolIdsGOOGLE {
            device: self.device,
            descriptorPool: pool,
            pPoolIdCount: 1,
            pPoolIds: Some(vec![0]),
        } pPoolIds)
        .expect("a list");
        tell!(
            g,
            vkQueueCommitDescriptorSetUpdatesGOOGLE {
                queue: self.queue,
                descriptorPoolCount: 1,
                pDescriptorPools: vec![pool],
                descriptorSetCount: 1,
                pSetLayouts: vec![layout],
                pDescriptorSetPoolIds: ids.clone(),
                pDescriptorSetWhichPool: vec![0],
                pDescriptorSetPendingAllocation: vec![1],
                pDescriptorWriteStartingIndices: vec![0],
                pendingDescriptorWriteCount: 1,
                pPendingDescriptorWrites: vec![VkWriteDescriptorSet {
                    dstSet: ids[0],
                    descriptorCount: 1,
                    ..write
                }],
            }
        );
        ids[0]
    }

    async fn pipeline(
        &self,
        (vertex, fragment): (u64, u64),
        (pass, subpass): (u64, u32),
        layout: u64,
        input: VkPipelineVertexInputStateCreateInfo,
    ) -> u64 {
        let stage = |stage, module| VkPipelineShaderStageCreateInfo {
            stage,
            module,
            pName: "main".into(),
            ..Default::default()
        };
        let (width, height) = (SIDE as f32, SIDE as f32);
        make!(self.guest, vkCreateGraphicsPipelines {
            device: self.device,
            createInfoCount: 1,
            pPipelines: vec![0],
            pCreateInfos: vec![VkGraphicsPipelineCreateInfo {
                hasRasterization: 1,
                stageCount: 2,
                pStages: vec![stage(1, vertex), stage(16, fragment)],
                pVertexInputState: Some(input),
                pInputAssemblyState: Some(VkPipelineInputAssemblyStateCreateInfo {
                    topology: vk::PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
                    ..Default::default()
                }),
                pViewportState: Some(VkPipelineViewportStateCreateInfo {
                    viewportCount: 1,
                    pViewports: Some(vec![VkViewport { width, height, maxDepth: 1.0, ..Default::default() }]),
                    scissorCount: 1,
                    pScissors: Some(vec![whole()]),
                    ..Default::default()
                }),
                pRasterizationState: Some(VkPipelineRasterizationStateCreateInfo {
                    lineWidth: 1.0,
                    ..Default::default()
                }),
                pMultisampleState: Some(VkPipelineMultisampleStateCreateInfo {
                    rasterizationSamples: 1,
                    ..Default::default()
                }),
                pColorBlendState: Some(VkPipelineColorBlendStateCreateInfo {
                    attachmentCount: 1,
                    pAttachments: vec![VkPipelineColorBlendAttachmentState {
                        colorWriteMask: 15,
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                layout,
                renderPass: pass,
                subpass,
                ..Default::default()
            }],
        } pPipelines)[0]
    }

    async fn begin(&self) {
        tell!(
            self.guest,
            vkBeginCommandBufferAsyncGOOGLE {
                commandBuffer: self.commands
            }
        );
    }

    async fn begin_pass(&self, pass: u64, framebuffer: u64, clears: Vec<[f32; 4]>) {
        let clears: Vec<VkClearValue> = clears
            .into_iter()
            .map(|float32| VkClearValue {
                color: VkClearColorValue { float32 },
            })
            .collect();
        tell!(
            self.guest,
            vkCmdBeginRenderPass {
                commandBuffer: self.commands,
                pRenderPassBegin: VkRenderPassBeginInfo {
                    renderPass: pass,
                    framebuffer,
                    renderArea: whole(),
                    clearValueCount: clears.len() as u32,
                    pClearValues: Some(clears),
                    ..Default::default()
                },
            }
        );
    }

    async fn use_pipeline(&self, pipeline: u64, layout: u64, set: Option<u64>, point: u32) {
        tell!(
            self.guest,
            vkCmdBindPipeline {
                commandBuffer: self.commands,
                pipelineBindPoint: point,
                pipeline: pipeline,
            }
        );
        if let Some(set) = set {
            tell!(
                self.guest,
                vkCmdBindDescriptorSets {
                    commandBuffer: self.commands,
                    pipelineBindPoint: point,
                    layout: layout,
                    descriptorSetCount: 1,
                    pDescriptorSets: vec![set],
                }
            );
        }
    }

    async fn end_pass(&self) {
        tell!(
            self.guest,
            vkCmdEndRenderPass {
                commandBuffer: self.commands
            }
        );
    }

    /// Ends the recording, runs it and waits for its fence.
    async fn run(&self) -> i64 {
        let g = &self.guest;
        tell!(
            g,
            vkEndCommandBufferAsyncGOOGLE {
                commandBuffer: self.commands
            }
        );
        let fence = make!(g, vkCreateFence { device: self.device } pFence);
        tell!(
            g,
            vkQueueSubmitAsyncGOOGLE {
                queue: self.queue,
                submitCount: 1,
                pSubmits: vec![VkSubmitInfo {
                    commandBufferCount: 1,
                    pCommandBuffers: vec![self.commands],
                    ..Default::default()
                }],
                fence: fence,
            }
        );
        tell!(
            g,
            vkWaitForFences {
                device: self.device,
                fenceCount: 1,
                pFences: vec![fence],
                waitAll: 1,
                timeout: 20_000_000_000,
            }
        )
    }

    fn copy(&self) -> VkBufferImageCopy {
        VkBufferImageCopy {
            imageSubresource: VkImageSubresourceLayers {
                aspectMask: vk::IMAGE_ASPECT_COLOR_BIT,
                layerCount: 1,
                ..Default::default()
            },
            imageExtent: VkExtent3D {
                width: SIDE,
                height: SIDE,
                depth: 1,
            },
            ..Default::default()
        }
    }

    /// Runs what is recorded and reads a picture back.
    async fn picture(&self, image: u64) -> Vec<[u8; 4]> {
        tell!(
            self.guest,
            vkCmdCopyImageToBuffer {
                commandBuffer: self.commands,
                srcImage: image,
                dstBuffer: self.buffer,
                regionCount: 1,
                pRegions: vec![self.copy()],
            }
        );
        assert_eq!(self.run().await, 0, "the device is lost");
        let bytes = self.get(self.memory, PIXELS).await;
        assert_eq!(bytes.len() as u64, PIXELS, "what the GPU wrote comes back");
        bytes
            .chunks_exact(4)
            .map(|one| [one[0], one[1], one[2], one[3]])
            .collect()
    }
}

fn whole() -> VkRect2D {
    VkRect2D {
        extent: VkExtent2D {
            width: SIDE,
            height: SIDE,
        },
        ..Default::default()
    }
}

fn at(picture: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
    picture[(y * SIDE + x) as usize]
}

const DRAWN: u32 = vk::IMAGE_USAGE_COLOR_ATTACHMENT_BIT | vk::IMAGE_USAGE_TRANSFER_SRC_BIT;

#[wasm_bindgen_test]
async fn fr50_an_app_is_told_of_no_feature_webgpu_lacks() {
    let app = App::new(host().await.process().await).await;
    let there = make!(app.guest, vkGetPhysicalDeviceFeatures {} pFeatures);
    let off = [
        there.geometryShader,
        there.tessellationShader,
        there.shaderFloat64,
        there.shaderInt64,
        there.wideLines,
        there.logicOp,
        there.pipelineStatisticsQuery,
        there.sparseBinding,
    ];
    assert_eq!(off, [0; 8]);
    assert_eq!(there.robustBufferAccess, 1);
    let asked = VkDeviceCreateInfo {
        pEnabledFeatures: Some(VkPhysicalDeviceFeatures {
            geometryShader: 1,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(tell!(app.guest, vkCreateDevice { pCreateInfo: asked }), -8);
}

#[wasm_bindgen_test]
async fn fr50_a_triangle_lies_where_vulkan_puts_it() {
    let app = App::new(host().await.process().await).await;
    let shaders = (
        app.shader(shader!("triangle.vert")).await,
        app.shader(shader!("triangle.frag")).await,
    );
    let (image, view) = app.image(DRAWN).await;
    let pass = app.pass(1).await;
    let framebuffer = app.framebuffer(pass, &[view]).await;
    let layout = app.layout(Vec::new()).await;
    let attribute = |location, format, offset| VkVertexInputAttributeDescription {
        location,
        format,
        offset,
        ..Default::default()
    };
    let input = VkPipelineVertexInputStateCreateInfo {
        vertexBindingDescriptionCount: 1,
        pVertexBindingDescriptions: vec![VkVertexInputBindingDescription {
            stride: 24,
            ..Default::default()
        }],
        vertexAttributeDescriptionCount: 2,
        pVertexAttributeDescriptions: vec![attribute(0, 103, 0), attribute(1, 109, 8)],
        ..Default::default()
    };
    let pipeline = app.pipeline(shaders, (pass, 0), layout, input).await;
    // The half above the diagonal from the top right to the bottom left.
    let (vertices, memory) = app.buffer(72).await;
    let mut w = Writer::new();
    for [x, y] in [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0]] {
        for one in [x, y, 1.0, 1.0, 1.0, 1.0] {
            w.f32(one);
        }
    }
    app.put(memory, &w.into_bytes()).await;

    app.begin().await;
    app.begin_pass(pass, framebuffer, vec![[0.0, 0.0, 1.0, 1.0]])
        .await;
    app.use_pipeline(pipeline, layout, None, 0).await;
    tell!(
        app.guest,
        vkCmdBindVertexBuffers {
            commandBuffer: app.commands,
            bindingCount: 1,
            pBuffers: vec![vertices],
            pOffsets: vec![0],
        }
    );
    let mut tint = Writer::new();
    for one in [1.0, 0.0, 0.0, 1.0] {
        tint.f32(one);
    }
    tell!(
        app.guest,
        vkCmdPushConstants {
            commandBuffer: app.commands,
            layout: layout,
            stageFlags: 1,
            size: 16,
            pValues: tint.into_bytes(),
        }
    );
    tell!(
        app.guest,
        vkCmdDraw {
            commandBuffer: app.commands,
            vertexCount: 3,
            instanceCount: 1
        }
    );
    app.end_pass().await;
    let picture = app.picture(image).await;
    assert_eq!(
        at(&picture, 1, 1),
        [255, 0, 0, 255],
        "the top left is the triangle's"
    );
    assert_eq!(
        at(&picture, SIDE - 2, SIDE - 2),
        [0, 0, 255, 255],
        "the bottom right is not"
    );
    // Nothing writes the memory again, so nothing comes again.
    assert!(app.get(app.memory, PIXELS).await.is_empty());
}

#[wasm_bindgen_test]
async fn fr50_a_picture_put_in_a_buffer_is_sampled_with_its_components_swapped() {
    let app = App::new(host().await.process().await).await;
    let shaders = (
        app.shader(shader!("whole.vert")).await,
        app.shader(shader!("textured.frag")).await,
    );
    let (image, view) = app.image(DRAWN).await;
    let (texture, _) = app
        .image(vk::IMAGE_USAGE_SAMPLED_BIT | vk::IMAGE_USAGE_TRANSFER_DST_BIT)
        .await;
    let swapped = make!(app.guest, vkCreateImageView {
        device: app.device,
        pCreateInfo: VkImageViewCreateInfo {
            image: texture,
            viewType: 1,
            format: RGBA8,
            components: VkComponentMapping {
                r: vk::COMPONENT_SWIZZLE_B,
                b: vk::COMPONENT_SWIZZLE_R,
                a: vk::COMPONENT_SWIZZLE_ONE,
                ..Default::default()
            },
            subresourceRange: VkImageSubresourceRange {
                aspectMask: vk::IMAGE_ASPECT_COLOR_BIT,
                levelCount: 1,
                layerCount: 1,
                ..Default::default()
            },
            ..Default::default()
        },
    } pView);
    let sampler = make!(app.guest, vkCreateSampler { device: app.device } pSampler);
    let set_layout = app
        .set_layout(vk::DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER)
        .await;
    let layout = app.layout(vec![set_layout]).await;
    let write = VkWriteDescriptorSet {
        descriptorType: vk::DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
        pImageInfo: Some(vec![VkDescriptorImageInfo {
            sampler,
            imageView: swapped,
            ..Default::default()
        }]),
        ..Default::default()
    };
    let set = app.set(set_layout, write).await;
    let pass = app.pass(1).await;
    let framebuffer = app.framebuffer(pass, &[view]).await;
    let pipeline = app
        .pipeline(shaders, (pass, 0), layout, Default::default())
        .await;
    let pixels: Vec<u8> = (0..SIDE * SIDE)
        .flat_map(|at| [at as u8, 7, 200, 0])
        .collect();
    app.put(app.memory, &pixels).await;

    app.begin().await;
    tell!(
        app.guest,
        vkCmdCopyBufferToImage {
            commandBuffer: app.commands,
            srcBuffer: app.buffer,
            dstImage: texture,
            regionCount: 1,
            pRegions: vec![app.copy()],
        }
    );
    app.begin_pass(pass, framebuffer, vec![[0.0; 4]]).await;
    app.use_pipeline(pipeline, layout, Some(set), 0).await;
    tell!(
        app.guest,
        vkCmdDraw {
            commandBuffer: app.commands,
            vertexCount: 3,
            instanceCount: 1
        }
    );
    app.end_pass().await;
    let picture = app.picture(image).await;
    for (nth, one) in picture.iter().enumerate() {
        assert_eq!(*one, [200, 7, nth as u8, 255], "texel {nth}");
    }
}

#[wasm_bindgen_test]
async fn fr50_a_subpass_reads_what_the_one_before_it_drew() {
    let app = App::new(host().await.process().await).await;
    let shaders = (
        app.shader(shader!("whole.vert")).await,
        app.shader(shader!("input.frag")).await,
    );
    let input = vk::IMAGE_USAGE_INPUT_ATTACHMENT_BIT;
    let (_, first) = app.image(DRAWN | input).await;
    let (image, second) = app.image(DRAWN).await;
    let kind = vk::DESCRIPTOR_TYPE_INPUT_ATTACHMENT;
    let set_layout = app.set_layout(kind).await;
    let layout = app.layout(vec![set_layout]).await;
    let write = VkWriteDescriptorSet {
        descriptorType: kind,
        pImageInfo: Some(vec![VkDescriptorImageInfo {
            imageView: first,
            ..Default::default()
        }]),
        ..Default::default()
    };
    let set = app.set(set_layout, write).await;
    let pass = app.pass(2).await;
    let framebuffer = app.framebuffer(pass, &[first, second]).await;
    let pipeline = app
        .pipeline(shaders, (pass, 1), layout, Default::default())
        .await;
    app.begin().await;
    app.begin_pass(pass, framebuffer, vec![[1.0, 0.0, 0.0, 1.0], [0.0; 4]])
        .await;
    tell!(
        app.guest,
        vkCmdNextSubpass {
            commandBuffer: app.commands
        }
    );
    app.use_pipeline(pipeline, layout, Some(set), 0).await;
    tell!(
        app.guest,
        vkCmdDraw {
            commandBuffer: app.commands,
            vertexCount: 3,
            instanceCount: 1
        }
    );
    app.end_pass().await;
    let picture = app.picture(image).await;
    assert!(picture.iter().all(|one| *one == [0, 0, 255, 255]));
}

#[wasm_bindgen_test]
async fn fr50_a_dispatch_writes_memory_the_guest_reads() {
    let app = App::new(host().await.process().await).await;
    let module = app.shader(shader!("double.comp")).await;
    let kind = vk::DESCRIPTOR_TYPE_STORAGE_BUFFER;
    let set_layout = app.set_layout(kind).await;
    let layout = app.layout(vec![set_layout]).await;
    let write = VkWriteDescriptorSet {
        descriptorType: kind,
        pBufferInfo: Some(vec![VkDescriptorBufferInfo {
            buffer: app.buffer,
            range: u64::MAX,
            ..Default::default()
        }]),
        ..Default::default()
    };
    let set = app.set(set_layout, write).await;
    let pipeline = make!(app.guest, vkCreateComputePipelines {
        device: app.device,
        createInfoCount: 1,
        pPipelines: vec![0],
        pCreateInfos: vec![VkComputePipelineCreateInfo {
            layout,
            stage: VkPipelineShaderStageCreateInfo {
                stage: vk::SHADER_STAGE_COMPUTE_BIT,
                module,
                pName: "main".into(),
                pSpecializationInfo: Some(VkSpecializationInfo {
                    mapEntryCount: 1,
                    pMapEntries: vec![VkSpecializationMapEntry { size: 4, ..Default::default() }],
                    dataSize: 4,
                    pData: 3u32.to_le_bytes().to_vec(),
                }),
                ..Default::default()
            },
            ..Default::default()
        }],
    } pPipelines)[0];
    let numbers: Vec<u8> = (0..8u32).flat_map(u32::to_le_bytes).collect();
    app.put(app.memory, &numbers).await;
    app.begin().await;
    app.use_pipeline(pipeline, layout, Some(set), vk::PIPELINE_BIND_POINT_COMPUTE)
        .await;
    tell!(
        app.guest,
        vkCmdDispatch {
            commandBuffer: app.commands,
            groupCountX: 2,
            groupCountY: 1,
            groupCountZ: 1,
        }
    );
    assert_eq!(app.run().await, 0);
    let tripled: Vec<u8> = (0..8u32).flat_map(|one| (one * 3).to_le_bytes()).collect();
    assert_eq!(app.get(app.memory, 32).await, tripled);
}

#[wasm_bindgen_test]
async fn fr50_a_shader_that_cannot_be_run_is_refused_when_the_pipeline_is_made() {
    let app = App::new(host().await.process().await).await;
    let module = app.shader(&[0; 32]).await;
    let layout = app.layout(Vec::new()).await;
    let result = tell!(
        app.guest,
        vkCreateComputePipelines {
            device: app.device,
            createInfoCount: 1,
            pPipelines: vec![0],
            pCreateInfos: vec![VkComputePipelineCreateInfo {
                layout,
                stage: VkPipelineShaderStageCreateInfo {
                    stage: vk::SHADER_STAGE_COMPUTE_BIT,
                    module,
                    pName: "main".into(),
                    ..Default::default()
                },
                ..Default::default()
            }],
        }
    );
    assert_eq!(result, -13);
    // The device is as good as before.
    assert_eq!(tell!(app.guest, vkDeviceWaitIdle { device: app.device }), 0);
}

#[wasm_bindgen_test]
async fn fr50_a_wait_for_a_fence_ends_with_its_time() {
    let app = App::new(host().await.process().await).await;
    let fence = make!(app.guest, vkCreateFence { device: app.device } pFence);
    let result = tell!(
        app.guest,
        vkWaitForFences {
            device: app.device,
            fenceCount: 1,
            pFences: vec![fence],
            waitAll: 1,
            timeout: 1_000_000,
        }
    );
    assert_eq!(result, 2);
}

/// A canvas whose pixels a test can read, and which shows a frame when it says so.
struct Seen {
    gpu: Rc<Gpu>,
    next: RefCell<Signal>,
    asked: Signal,
    picture: RefCell<Option<wgpu::Texture>>,
    shown: Signal,
}

impl Canvas for Seen {
    fn next_frame(&self) -> Signal {
        self.asked.fire();
        self.next.borrow().clone()
    }

    fn takes(&self, format: wgpu::TextureFormat) -> bool {
        format == wgpu::TextureFormat::Rgba8Unorm
    }

    fn begin(&self, size: (u32, u32), format: wgpu::TextureFormat) -> Option<wgpu::Texture> {
        let made = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        *self.picture.borrow_mut() = Some(made.clone());
        Some(made)
    }

    fn end(&self) {
        self.shown.fire();
    }

    fn let_go(&self) {
        *self.picture.borrow_mut() = None;
    }
}

fn words(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|one| one.to_le_bytes()).collect()
}

const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;

/// Makes a ColorBuffer as the guest's allocator does.
async fn color_buffer(guest: &Guest, handle: u32, pixels: Option<Vec<u8>>) {
    guest
        .control(10048, &words(&[SIDE, SIDE, GL_RGBA, handle]), false)
        .await;
    assert_eq!(guest.control(10025, &words(&[handle]), true).await, [0; 4]);
    if let Some(pixels) = pixels {
        let mut body = words(&[handle, 0, 0, SIDE, SIDE, GL_RGBA, GL_UNSIGNED_BYTE]);
        body.extend(words(&[pixels.len() as u32]));
        body.extend(pixels);
        assert_eq!(guest.control(10024, &body, true).await, [0; 4]);
    }
}

fn composition(target: u32, picture: u32, damage: Option<[u32; 4]>) -> Vec<u8> {
    let (side, all) = (SIDE, (SIDE as f32).to_bits());
    let mut request = words(&[2, 1, target, 1]);
    request.extend(words(&[picture, 2, 0, 0, side, side, 0, 0, all, all, 1]));
    request.extend(words(&[1.0f32.to_bits(), 0, 0]));
    if let Some(damage) = damage {
        request.extend(words(&[0x4d44_5344]));
        request.extend(words(&damage));
    }
    let mut body = words(&[request.len() as u32, request.len() as u32]);
    body.extend(request);
    body
}

#[wasm_bindgen_test]
async fn fr50_a_composed_frame_is_seen_on_its_canvas_when_the_page_draws() {
    let host = host().await;
    let guest = host.process().await;
    let (target, picture) = (0x8000_0001, 0x8000_0002);
    let pixels: Vec<u8> = (0..SIDE * SIDE)
        .flat_map(|at| [at as u8, 1, 2, 255])
        .collect();
    color_buffer(&guest, target, None).await;
    color_buffer(&guest, picture, Some(pixels.clone())).await;
    let canvas = Rc::new(Seen {
        gpu: host.gpu.clone(),
        next: RefCell::default(),
        asked: Signal::new(),
        picture: RefCell::default(),
        shown: Signal::new(),
    });
    host.displays.attach(1, canvas.clone());
    let half = SIDE / 2;
    guest
        .control(10044, &words(&[1, u32::MAX, u32::MAX, SIDE, half]), true)
        .await;
    let composed = guest
        .control(10060, &composition(target, picture, None), true)
        .await;
    assert_eq!(composed, [1, 0, 0, 0]);
    assert_eq!(
        guest.control(10040, &words(&[1, target]), true).await,
        [0; 4]
    );
    canvas.asked.done().await;
    assert!(
        !canvas.shown.is_done(),
        "nothing is drawn before the page asks"
    );
    canvas.next.borrow().fire();
    canvas.shown.done().await;
    let seen = canvas.picture.borrow().clone().expect("a frame");
    assert_eq!((seen.width(), seen.height()), (SIDE, half));
    let staging = host.gpu.buffer(
        256 * half as u64,
        wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
    );
    let mut encoder = host.gpu.encoder();
    encoder.copy_texture_to_buffer(
        seen.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        seen.size(),
    );
    host.gpu.submit(encoder);
    let read = host.gpu.map(&staging).await.expect("the frame's pixels");
    for row in 0..half as usize {
        let line = SIDE as usize * 4;
        assert_eq!(
            read[row * 256..row * 256 + line],
            pixels[row * line..(row + 1) * line]
        );
    }

    // A frame that changed nothing is not drawn again.
    let times = canvas.shown.count();
    guest
        .control(10060, &composition(target, picture, Some([0; 4])), true)
        .await;
    guest.control(10040, &words(&[1, target]), true).await;
    // The same with a change is, which also says that the one before had its turn.
    guest
        .control(
            10060,
            &composition(target, picture, Some([0, 0, 1, 1])),
            true,
        )
        .await;
    let seen_once = Page.sleep(std::time::Duration::from_millis(20));
    seen_once.done().await;
    assert_eq!(canvas.shown.count(), times);
    guest.control(10040, &words(&[1, target]), true).await;
    canvas.shown.past(times).await;
}

#[wasm_bindgen_test]
async fn fr50_a_guest_that_ends_takes_its_pictures_with_it() {
    let host = host().await;
    let (pipe, end) = connection(Rc::default());
    let ended = Signal::new();
    let (over, executor) = (ended.clone(), host.executor.clone());
    Page.spawn(Box::pin(async move {
        executor.serve_process(end).await;
        over.fire();
    }));
    pipe.send(&100u32.to_le_bytes());
    let number = pipe.answer().await;
    let (guest, end) = connection(Rc::new(Cell::new(1)));
    Page.spawn(Box::pin(host.executor.clone().serve(end)));
    guest.send(&[0; 4]);
    guest.control(10033, &number, false).await;
    color_buffer(&guest, 0x8000_0009, None).await;
    assert!(host.executor.color(0x8000_0009).is_some());
    pipe.close();
    ended.done().await;
    assert!(host.executor.color(0x8000_0009).is_none());
}
