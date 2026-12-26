//! Every Vulkan call that does not record: what it makes, tells or waits for.

use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use wgpu::BufferUsages as B;

use crate::advertise::{self, fill, DEVICE_LOCAL, HOST_VISIBLE};
use crate::chained;
use crate::device::{Device, Submit};
use crate::done::{either, Signal};
use crate::executor::{Executor, Process};
use crate::formats;
use crate::objects::{
    swizzle, Buffer, CommandBuffer, CommandPool, Descriptor, DescriptorPool, Event, Fence,
    Framebuffer, Image, ImageView, Memory, Object, Owned, PipelineLayout, QueryPool, Sampler,
    Semaphore, Set, SetLayout, Shader, Template, Timeline,
};
use crate::pipeline::{ComputePipeline, GraphicsPipeline, Parts, Source};
use crate::render_pass::{RenderPass, Targets};
use crate::shader::{Conversion, Model};
use crate::vk::{self, *};
use crate::wire::{Reader, Writer};

const NOT_READY: i32 = 1;
const TIMEOUT: i32 = 2;
const EVENT_SET: i32 = 3;
const EVENT_RESET: i32 = 4;
const INCOMPLETE: i32 = 5;
const NO_DEVICE_MEMORY: i32 = -2;
const DEVICE_LOST: i32 = -4;
const FEATURE_NOT_PRESENT: i32 = -8;
const FORMAT_NOT_SUPPORTED: i32 = -11;
const UNKNOWN: i32 = -13;
const NO_POOL_MEMORY: i32 = -1_000_069_000;
const BAD_EXTERNAL_HANDLE: i32 = -1_000_072_003;

/// What a call comes to: `Err` with any other result than success.
type Done = Result<(), i32>;

/// Vulkan's own word for the size a program asks a cache for: the header alone.
const CACHE_HEADER: u64 = 32;

/// The most descriptors of one set, all kinds together.
const SET_ROOM: u32 = 1000;

fn words(one: &VkPhysicalDeviceFeatures) -> Vec<u32> {
    let mut w = Writer::new();
    one.write(&mut w);
    let bytes = w.into_bytes();
    let words = bytes.chunks_exact(4);
    words
        .map(|one| u32::from_le_bytes([one[0], one[1], one[2], one[3]]))
        .collect()
}

/// Whether every feature asked for is one there is.
fn all_there(asked: &VkPhysicalDeviceFeatures, there: &VkPhysicalDeviceFeatures) -> bool {
    let both = words(asked).into_iter().zip(words(there));
    both.into_iter()
        .all(|(asked, there)| asked == 0 || there != 0)
}

impl Process {
    fn add(&self, one: Object) -> u64 {
        self.objects.borrow_mut().add(one)
    }

    fn remove(&self, handle: u64) {
        // What it held may look for others as it goes, so it goes after the table is let go.
        let gone = self.objects.borrow_mut().remove(handle);
        drop(gone);
    }

    fn device(&self, handle: u64) -> Result<Rc<Device>, i32> {
        self.objects.borrow().device(handle).ok_or(UNKNOWN)
    }

    /// The device a queue is of: a queue's number comes after its device's.
    fn queue(&self, handle: u64) -> Result<Rc<Device>, i32> {
        self.device(handle.wrapping_sub(1))
    }

    fn descriptor(&self, info: &VkDescriptorImageInfo) -> Descriptor {
        let objects = self.objects.borrow();
        Descriptor::Image {
            view: objects.view(info.imageView),
            sampler: objects.sampler(info.sampler),
        }
    }

    fn buffer_descriptor(&self, info: &VkDescriptorBufferInfo) -> Descriptor {
        match self.objects.borrow().buffer(info.buffer) {
            Some(buffer) => Descriptor::Buffer {
                buffer,
                offset: info.offset,
                range: info.range,
            },
            None => Descriptor::Empty,
        }
    }

    fn write_set(&self, set: u64, one: &VkWriteDescriptorSet) {
        let Some(set) = self.objects.borrow().set(set) else {
            return;
        };
        if let Some(infos) = &one.pImageInfo {
            let all = infos.iter().map(|info| self.descriptor(info));
            set.put(one.dstBinding, one.dstArrayElement, all);
        }
        if let Some(infos) = &one.pBufferInfo {
            let all = infos.iter().map(|info| self.buffer_descriptor(info));
            set.put(one.dstBinding, one.dstArrayElement, all);
        }
    }

    /// Writes a set by a template. `images` and `buffers` say which entry each info is of.
    fn write_by_template(
        &self,
        (set, template): (u64, u64),
        images: (&Option<Vec<u32>>, &Option<Vec<VkDescriptorImageInfo>>),
        buffers: (&Option<Vec<u32>>, &Option<Vec<VkDescriptorBufferInfo>>),
    ) {
        let (set, template) = {
            let objects = self.objects.borrow();
            (objects.set(set), objects.template(template))
        };
        let (Some(set), Some(template)) = (set, template) else {
            return;
        };
        let put = |entry: u32, first: bool, nth: &mut u32, one: Descriptor| {
            *nth = if first { 0 } else { *nth + 1 };
            if let Some(entry) = template.0.get(entry as usize) {
                let element = entry.dstArrayElement + *nth;
                set.put(entry.dstBinding, element, std::iter::once(one));
            }
        };
        let (mut last, mut nth) = (None, 0);
        for (entry, info) in images.0.iter().flatten().zip(images.1.iter().flatten()) {
            put(*entry, last != Some(entry), &mut nth, self.descriptor(info));
            last = Some(entry);
        }
        let (mut last, mut nth) = (None, 0);
        for (entry, info) in buffers.0.iter().flatten().zip(buffers.1.iter().flatten()) {
            let one = self.buffer_descriptor(info);
            put(*entry, last != Some(entry), &mut nth, one);
            last = Some(entry);
        }
    }

    fn create_set(&self, pool: &DescriptorPool, id: u64, layout: u64) -> Done {
        let layout = self.objects.borrow().set_layout(layout).ok_or(UNKNOWN)?;
        pool.live.borrow_mut().insert(id);
        let set = Object::Set(Rc::new(Set::new(layout)));
        self.objects.borrow_mut().put(id, set);
        Ok(())
    }

    fn drop_sets(&self, pool: &DescriptorPool) {
        for id in pool.live.borrow_mut().drain() {
            self.remove(id);
        }
    }

    fn semaphores(&self, handles: &[u64], values: Option<&Vec<u64>>) -> Vec<(Rc<Semaphore>, u64)> {
        let objects = self.objects.borrow();
        let all = handles.iter().enumerate().filter_map(|(at, handle)| {
            let value = values.and_then(|all| all.get(at)).copied().unwrap_or(0);
            Some((objects.semaphore(*handle)?, value))
        });
        all.collect()
    }

    fn submit(&self, queue: u64, submits: &[VkSubmitInfo], fence: u64) -> Done {
        let device = self.queue(queue)?;
        if device.is_lost() {
            return Err(DEVICE_LOST);
        }
        for one in submits {
            let values = chained!(one.pNext, VkTimelineSemaphoreSubmitInfo);
            let waits = values.and_then(|all| all.pWaitSemaphoreValues.as_ref());
            let signals = values.and_then(|all| all.pSignalSemaphoreValues.as_ref());
            device.submit(Submit {
                waits: self.semaphores(&one.pWaitSemaphores, waits),
                buffers: one.pCommandBuffers.clone(),
                signals: self.semaphores(&one.pSignalSemaphores, signals),
            });
        }
        if let Some(fence) = self.objects.borrow().fence(fence) {
            device.fence(&fence);
        }
        Ok(())
    }

    async fn idle(&self, device: Rc<Device>) -> Done {
        let over = async {
            device.handed_over().done().await;
            device.gpu.finished().done().await;
        };
        either(over, device.is_gone()).await;
        if device.is_lost() {
            return Err(DEVICE_LOST);
        }
        Ok(())
    }

    /// The image's picture goes to whoever reads its ColorBuffer next.
    fn release(&self, queue: u64, waits: &Option<Vec<u64>>, image: u64) -> Result<Signal, i32> {
        let device = self.queue(queue)?;
        let waits = self.semaphores(waits.as_deref().unwrap_or(&[]), None);
        if !waits.is_empty() {
            device.submit(Submit {
                waits,
                buffers: Vec::new(),
                signals: Vec::new(),
            });
        }
        let ready = device.show();
        let image = self.objects.borrow().image(image).ok_or(UNKNOWN)?;
        if let Some(color) = image.color() {
            *color.ready.borrow_mut() = ready.clone();
            color.changed.set(None);
        }
        Ok(ready)
    }

    fn command_buffer(&self, handle: u64) -> Result<Rc<CommandBuffer>, i32> {
        self.objects.borrow().command_buffer(handle).ok_or(UNKNOWN)
    }

    /// Puts a call where it is recorded, or begins or ends that.
    fn record(&self, handle: u64, call: Call) -> Done {
        let buffer = self.command_buffer(handle)?;
        match call {
            Call::vkBeginCommandBuffer(_)
            | Call::vkBeginCommandBufferAsyncGOOGLE(_)
            | Call::vkResetCommandBuffer(_)
            | Call::vkResetCommandBufferAsyncGOOGLE(_) => {
                *buffer.calls.borrow_mut() = Rc::default();
                *buffer.broken.borrow_mut() = None;
            }
            Call::vkEndCommandBuffer(_)
            | Call::vkEndCommandBufferAsyncGOOGLE(_)
            // Its calls and its process' come in one order already.
            | Call::vkCommandBufferHostSyncGOOGLE(_) => {}
            call => Rc::make_mut(&mut *buffer.calls.borrow_mut()).push(call),
        }
        Ok(())
    }

    /// The calls a guest recorded by itself and sends as one.
    fn record_all(&self, handle: u64, bytes: &[u8]) -> Done {
        let mut r = Reader::new(bytes);
        while r.left() > 0 {
            let one = (|| {
                let (opcode, size) = (r.u32()?, r.u32()?);
                let body = r.bytes((size as usize).saturating_sub(8))?;
                Call::read(opcode, &mut Reader::new(body), Some(handle))
            })();
            match one {
                Ok(call) => self.record(handle, call)?,
                Err(why) => {
                    let buffer = self.command_buffer(handle)?;
                    *buffer.broken.borrow_mut() = Some(why.to_string());
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn bind_buffer(&self, buffer: u64, memory: u64, offset: u64) -> Done {
        let objects = self.objects.borrow();
        let buffer = objects.buffer(buffer).ok_or(UNKNOWN)?;
        let memory = objects.memory(memory).ok_or(UNKNOWN)?;
        let _ = buffer.memory.set((memory, offset));
        Ok(())
    }
}

impl Executor {
    /// Runs a call and gives the answer, or `None` when the guest does not wait for one.
    pub(crate) async fn vulkan(
        &self,
        process: &Rc<Process>,
        mut call: Call,
        carried: Vec<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        if let Some(buffer) = call.records_into() {
            let answer = call.reply(0);
            let done = process.record(buffer, call);
            return match done {
                Ok(()) => answer,
                Err(_) => answer.map(|_| UNKNOWN.to_le_bytes().to_vec()),
            };
        }
        let result = match self.run(process, &mut call, carried).await {
            Ok(()) => 0,
            Err(code) => code,
        };
        call.reply(result as i64)
    }

    /// Says why the guest is refused, for whoever looks for it.
    fn refuse(&self, what: &str, why: &str) -> i32 {
        self.platform.log(&format!("{what}: {why}"));
        UNKNOWN
    }

    async fn run(&self, process: &Rc<Process>, call: &mut Call, carried: Vec<Vec<u8>>) -> Done {
        let all = &self.advertised;
        match call {
            // What there is.
            Call::vkCreateInstance(c) => {
                let mut objects = process.objects.borrow_mut();
                let instance = objects.add(Object::Instance);
                // The one physical device has the number after its instance's.
                objects.add(Object::Physical(instance));
                c.pInstance = instance;
            }
            Call::vkDestroyInstance(c) => {
                process.remove(c.instance + 1);
                process.remove(c.instance);
            }
            Call::vkEnumerateInstanceVersion(c) => c.pApiVersion = all.properties().apiVersion,
            Call::vkEnumerateInstanceExtensionProperties(c) => {
                let there = advertise::extensions(advertise::INSTANCE_EXTENSIONS);
                return said(fill(&mut c.pPropertyCount, &mut c.pProperties, &there));
            }
            Call::vkEnumerateDeviceExtensionProperties(c) => {
                let there = advertise::extensions(advertise::DEVICE_EXTENSIONS);
                return said(fill(&mut c.pPropertyCount, &mut c.pProperties, &there));
            }
            Call::vkEnumeratePhysicalDevices(c) => {
                let there = [c.instance + 1];
                let (count, places) = (&mut c.pPhysicalDeviceCount, &mut c.pPhysicalDevices);
                return said(fill(count, places, &there));
            }
            Call::vkEnumeratePhysicalDeviceGroups(c) => {
                let mut group = VkPhysicalDeviceGroupProperties {
                    physicalDeviceCount: 1,
                    ..Default::default()
                };
                let first = c.pPhysicalDeviceGroupProperties.iter().flatten().next();
                group.sType = first.map_or(0, |one| one.sType);
                group.physicalDevices[0] = (c.instance + 1) as _;
                return said(fill(
                    &mut c.pPhysicalDeviceGroupCount,
                    &mut c.pPhysicalDeviceGroupProperties,
                    &[group],
                ));
            }
            Call::vkGetPhysicalDeviceFeatures(c) => c.pFeatures = all.features(),
            Call::vkGetPhysicalDeviceFeatures2(c) => {
                c.pFeatures.features = all.features();
                all.chain(&mut c.pFeatures.pNext);
            }
            Call::vkGetPhysicalDeviceProperties(c) => c.pProperties = all.properties(),
            Call::vkGetPhysicalDeviceProperties2(c) => {
                c.pProperties.properties = all.properties();
                all.chain(&mut c.pProperties.pNext);
            }
            Call::vkGetPhysicalDeviceMemoryProperties(c) => c.pMemoryProperties = all.memory(),
            Call::vkGetPhysicalDeviceMemoryProperties2(c) => {
                c.pMemoryProperties.memoryProperties = all.memory();
                all.chain(&mut c.pMemoryProperties.pNext);
            }
            Call::vkGetPhysicalDeviceQueueFamilyProperties(c) => {
                fill(
                    &mut c.pQueueFamilyPropertyCount,
                    &mut c.pQueueFamilyProperties,
                    &[all.queue_family()],
                );
            }
            Call::vkGetPhysicalDeviceQueueFamilyProperties2(c) => {
                if let Some(places) = &mut c.pQueueFamilyProperties {
                    if let Some(first) = places.first_mut() {
                        first.queueFamilyProperties = all.queue_family();
                        all.chain(&mut first.pNext);
                    }
                    c.pQueueFamilyPropertyCount = Some(places.len().min(1) as u32);
                } else {
                    c.pQueueFamilyPropertyCount = Some(1);
                }
            }
            Call::vkGetPhysicalDeviceFormatProperties(c) => {
                c.pFormatProperties = all.format_properties(c.format);
            }
            Call::vkGetPhysicalDeviceFormatProperties2(c) => {
                c.pFormatProperties.formatProperties = all.format_properties(c.format);
                all.chain(&mut c.pFormatProperties.pNext);
            }
            Call::vkGetPhysicalDeviceImageFormatProperties(c) => {
                let found = all.image_format(c.format, c.r#type, c.tiling, c.usage, c.flags);
                c.pImageFormatProperties = found.ok_or(FORMAT_NOT_SUPPORTED)?;
            }
            Call::vkGetPhysicalDeviceImageFormatProperties2(c) => {
                let (info, out) = (&c.pImageFormatInfo, &mut c.pImageFormatProperties);
                all.chain(&mut out.pNext);
                let mut found = all
                    .image_format(
                        info.format,
                        info.r#type,
                        info.tiling,
                        info.usage,
                        info.flags,
                    )
                    .ok_or(FORMAT_NOT_SUPPORTED)?;
                let external = chained!(info.pNext, VkPhysicalDeviceExternalImageFormatInfo);
                if let Some(external) = external.filter(|one| one.handleType != 0) {
                    let can = all.external(external.handleType);
                    if can.externalMemoryFeatures == 0 || info.r#type != vk::IMAGE_TYPE_2D {
                        return Err(FORMAT_NOT_SUPPORTED);
                    }
                    // Another process' picture is one level of one layer.
                    found.maxMipLevels = 1;
                    found.maxArrayLayers = 1;
                    found.sampleCounts = 1;
                    let mut at = out.pNext.as_deref_mut();
                    while let Some(one) = at {
                        if let Chained::VkExternalImageFormatProperties(one) = one {
                            one.externalMemoryProperties = can.clone();
                        }
                        at = one.next_mut().as_deref_mut();
                    }
                }
                out.imageFormatProperties = found;
            }
            Call::vkGetPhysicalDeviceSparseImageFormatProperties(c) => {
                fill(&mut c.pPropertyCount, &mut c.pProperties, &[]);
            }
            Call::vkGetPhysicalDeviceSparseImageFormatProperties2(c) => {
                fill(&mut c.pPropertyCount, &mut c.pProperties, &[]);
            }
            Call::vkGetPhysicalDeviceExternalBufferProperties(c) => {
                // A buffer has no number another process could find it by.
                c.pExternalBufferProperties.externalMemoryProperties = Default::default();
            }
            Call::vkGetPhysicalDeviceExternalFenceProperties(c) => {
                c.pExternalFenceProperties.externalFenceFeatures = 0;
                c.pExternalFenceProperties.compatibleHandleTypes = 0;
                c.pExternalFenceProperties.exportFromImportedHandleTypes = 0;
            }
            Call::vkGetPhysicalDeviceExternalSemaphoreProperties(c) => {
                c.pExternalSemaphoreProperties.externalSemaphoreFeatures = 0;
                c.pExternalSemaphoreProperties.compatibleHandleTypes = 0;
                c.pExternalSemaphoreProperties.exportFromImportedHandleTypes = 0;
            }

            // The device and its queue.
            Call::vkCreateDevice(c) => {
                let more = chained!(c.pCreateInfo.pNext, VkPhysicalDeviceFeatures2);
                let asked = c.pCreateInfo.pEnabledFeatures.as_ref().into_iter();
                let mut asked = asked.chain(more.map(|one| &one.features));
                let there = all.features();
                if !asked.all(|one| all_there(one, &there)) {
                    return Err(FEATURE_NOT_PRESENT);
                }
                let mut objects = process.objects.borrow_mut();
                let handle = objects.number();
                let queue = objects.number();
                let device = Device::new(
                    self.gpu.clone(),
                    self.platform.clone(),
                    process.objects.clone(),
                    queue,
                );
                objects.put(handle, Object::Device(Rc::new(device)));
                c.pDevice = handle;
            }
            Call::vkDestroyDevice(c) => {
                if let Ok(device) = process.device(c.device) {
                    device.end();
                }
                process.remove(c.device);
            }
            Call::vkGetDeviceQueue(c) => c.pQueue = process.device(c.device)?.queue,
            Call::vkGetDeviceQueue2(c) => c.pQueue = process.device(c.device)?.queue,
            Call::vkGetDeviceGroupPeerMemoryFeatures(c) => c.pPeerMemoryFeatures = 0,
            Call::vkQueueSubmit(c) => return process.submit(c.queue, &c.pSubmits, c.fence),
            Call::vkQueueSubmitAsyncGOOGLE(c) => {
                return process.submit(c.queue, &c.pSubmits, c.fence)
            }
            Call::vkQueueWaitIdle(c) => return process.idle(process.queue(c.queue)?).await,
            Call::vkDeviceWaitIdle(c) => return process.idle(process.device(c.device)?).await,
            // Whoever sends this one does not hear when it is over.
            Call::vkQueueWaitIdleAsyncGOOGLE(_) => {}
            Call::vkQueueHostSyncGOOGLE(_) => {}
            Call::vkQueueFlushCommandsGOOGLE(c) => {
                return process.record_all(c.commandBuffer, &c.pData)
            }
            Call::vkQueueSignalReleaseImageANDROID(c) => {
                // The frame is there for whoever looks once this is answered.
                c.pNativeFenceFd = -1;
                let device = process.queue(c.queue)?;
                let ready = process.release(c.queue, &c.pWaitSemaphores, c.image)?;
                either(ready.done(), device.is_gone()).await;
                if device.is_lost() {
                    return Err(DEVICE_LOST);
                }
            }
            Call::vkQueueSignalReleaseImageANDROIDAsyncGOOGLE(c) => {
                process.release(c.queue, &c.pWaitSemaphores, c.image)?;
            }

            // Memory, buffers and images.
            Call::vkAllocateMemory(c) => {
                let info = &c.pAllocateInfo;
                if info.allocationSize > all.memory().memoryHeaps[0].size {
                    return Err(NO_DEVICE_MEMORY);
                }
                let picture = chained!(info.pNext, VkImportColorBufferGOOGLE);
                let color = match picture.filter(|one| one.colorBuffer != 0) {
                    Some(one) => Some(self.color(one.colorBuffer).ok_or(BAD_EXTERNAL_HANDLE)?),
                    None => None,
                };
                if chained!(info.pNext, VkImportBufferGOOGLE).is_some_and(|one| one.buffer != 0) {
                    return Err(BAD_EXTERNAL_HANDLE);
                }
                let visible = info.memoryTypeIndex == HOST_VISIBLE;
                debug_assert!(visible || info.memoryTypeIndex == DEVICE_LOCAL);
                let memory = Memory::new(info.allocationSize, visible, color);
                c.pMemory = process.add(Object::Memory(Rc::new(memory)));
            }
            Call::vkFreeMemory(c) => process.remove(c.memory),
            Call::vkFreeMemorySyncGOOGLE(c) => process.remove(c.memory),
            Call::vkGetDeviceMemoryCommitment(c) => {
                let memory = process.objects.borrow().memory(c.memory).ok_or(UNKNOWN)?;
                c.pCommittedMemoryInBytes = memory.size;
            }
            Call::vkFlushMappedMemoryRanges(c) => {
                let device = process.device(c.device)?;
                for (range, mut bytes) in c.pMemoryRanges.iter().zip(carried) {
                    let memory = process
                        .objects
                        .borrow()
                        .memory(range.memory)
                        .ok_or(UNKNOWN)?;
                    if bytes.is_empty() || range.offset + bytes.len() as u64 > memory.size {
                        continue;
                    }
                    // Only the end of a memory is not a multiple of 4, and nothing is past it.
                    bytes.resize(bytes.len().next_multiple_of(4), 0);
                    device.guarded(|| {
                        let buffer = memory.buffer(&device.gpu);
                        device.gpu.queue.write_buffer(buffer, range.offset, &bytes);
                    });
                    let end = range.offset + bytes.len() as u64;
                    memory.written.borrow_mut().remove(range.offset, end);
                }
            }
            // It answers with what is in the memory, so it is written where the call is read.
            Call::vkInvalidateMappedMemoryRanges(_) => {}
            Call::vkCreateBuffer(c) => c.pBuffer = self.buffer(process, &c.pCreateInfo)?,
            Call::vkCreateBufferWithRequirementsGOOGLE(c) => {
                c.pBuffer = self.buffer(process, &c.pCreateInfo)?;
                let buffer = process.objects.borrow().buffer(c.pBuffer).ok_or(UNKNOWN)?;
                c.pMemoryRequirements = buffer.requirements();
            }
            Call::vkDestroyBuffer(c) => process.remove(c.buffer),
            Call::vkCreateBufferView(_) => {
                return Err(self.refuse("a buffer view", "no format has buffers of texels"));
            }
            Call::vkDestroyBufferView(_) => {}
            Call::vkGetBufferMemoryRequirements(c) => {
                let buffer = process.objects.borrow().buffer(c.buffer).ok_or(UNKNOWN)?;
                c.pMemoryRequirements = buffer.requirements();
            }
            Call::vkGetBufferMemoryRequirements2(c) => {
                let buffer = process
                    .objects
                    .borrow()
                    .buffer(c.pInfo.buffer)
                    .ok_or(UNKNOWN)?;
                c.pMemoryRequirements.memoryRequirements = buffer.requirements();
                all.chain(&mut c.pMemoryRequirements.pNext);
            }
            Call::vkBindBufferMemory(c) => {
                return process.bind_buffer(c.buffer, c.memory, c.memoryOffset)
            }
            Call::vkBindBufferMemory2(c) => {
                for one in &c.pBindInfos {
                    process.bind_buffer(one.buffer, one.memory, one.memoryOffset)?;
                }
            }
            Call::vkCreateImage(c) => c.pImage = self.image(process, c.device, &c.pCreateInfo)?,
            Call::vkCreateImageWithRequirementsGOOGLE(c) => {
                c.pImage = self.image(process, c.device, &c.pCreateInfo)?;
                let image = process.objects.borrow().image(c.pImage).ok_or(UNKNOWN)?;
                c.pMemoryRequirements = image.requirements();
            }
            Call::vkDestroyImage(c) => process.remove(c.image),
            Call::vkGetImageMemoryRequirements(c) => {
                let image = process.objects.borrow().image(c.image).ok_or(UNKNOWN)?;
                c.pMemoryRequirements = image.requirements();
            }
            Call::vkGetImageMemoryRequirements2(c) => {
                let image = process
                    .objects
                    .borrow()
                    .image(c.pInfo.image)
                    .ok_or(UNKNOWN)?;
                c.pMemoryRequirements.memoryRequirements = image.requirements();
                all.chain(&mut c.pMemoryRequirements.pNext);
                let mut at = c.pMemoryRequirements.pNext.as_deref_mut();
                while let Some(one) = at {
                    if let Chained::VkMemoryDedicatedRequirements(one) = one {
                        one.prefersDedicatedAllocation = image.external as u32;
                        one.requiresDedicatedAllocation = image.external as u32;
                    }
                    at = one.next_mut().as_deref_mut();
                }
            }
            Call::vkGetImageSparseMemoryRequirements(c) => {
                let (count, places) = (
                    &mut c.pSparseMemoryRequirementCount,
                    &mut c.pSparseMemoryRequirements,
                );
                fill(count, places, &[]);
            }
            Call::vkGetImageSparseMemoryRequirements2(c) => {
                let (count, places) = (
                    &mut c.pSparseMemoryRequirementCount,
                    &mut c.pSparseMemoryRequirements,
                );
                fill(count, places, &[]);
            }
            // Only an image laid out in rows has a layout to tell, and there is none.
            Call::vkGetImageSubresourceLayout(c) => c.pLayout = Default::default(),
            Call::vkBindImageMemory(c) => {
                return self.bind_image(process, c.device, c.image, c.memory)
            }
            Call::vkBindImageMemory2(c) => {
                for one in &c.pBindInfos {
                    self.bind_image(process, c.device, one.image, one.memory)?;
                }
            }
            Call::vkCreateImageView(c) => {
                let info = &c.pCreateInfo;
                let image = process.objects.borrow().image(info.image).ok_or(UNKNOWN)?;
                let format = formats::format(info.format, self.gpu.features);
                let format = format.ok_or(FORMAT_NOT_SUPPORTED)?;
                let view = ImageView::new(image, info, format)
                    .map_err(|why| self.refuse("an image view", why.0))?;
                c.pView = process.add(Object::View(Rc::new(view)));
            }
            Call::vkDestroyImageView(c) => process.remove(c.imageView),
            Call::vkCreateSampler(c) => {
                let device = process.device(c.device)?;
                let conversion = chained!(c.pCreateInfo.pNext, VkSamplerYcbcrConversionInfo)
                    .and_then(|one| process.objects.borrow().conversion(one.conversion));
                let sampler =
                    device.guarded(|| Sampler::new(&self.gpu, &c.pCreateInfo, conversion));
                c.pSampler = process.add(Object::Sampler(Rc::new(sampler)));
            }
            Call::vkDestroySampler(c) => process.remove(c.sampler),
            Call::vkCreateSamplerYcbcrConversion(c) => {
                let info = &c.pCreateInfo;
                let format = formats::format(info.format, self.gpu.features);
                let format = format.ok_or_else(|| {
                    self.refuse("a colour conversion", "of a format there is none of")
                })?;
                let conversion = Conversion {
                    planes: 1 + format.chroma.len() as u32,
                    swizzle: swizzle(&info.components, false),
                    model: match info.ycbcrModel {
                        0 => Model::Rgb,
                        1 => Model::Identity,
                        2 => Model::Bt709,
                        3 => Model::Bt601,
                        _ => Model::Bt2020,
                    },
                    full: info.ycbcrRange == 0,
                    even: [info.xChromaOffset == 0, info.yChromaOffset == 0],
                };
                c.pYcbcrConversion = process.add(Object::Conversion(Rc::new(conversion)));
            }
            Call::vkDestroySamplerYcbcrConversion(c) => process.remove(c.ycbcrConversion),

            // Shaders and pipelines.
            Call::vkCreateShaderModule(c) => {
                let shader = Shader(std::mem::take(&mut c.pCreateInfo.pCode));
                c.pShaderModule = process.add(Object::Shader(Rc::new(shader)));
            }
            Call::vkDestroyShaderModule(c) => process.remove(c.shaderModule),
            Call::vkCreatePipelineCache(c) => {
                c.pPipelineCache = process.add(Object::PipelineCache(Rc::new(())));
            }
            Call::vkDestroyPipelineCache(c) => process.remove(c.pipelineCache),
            Call::vkMergePipelineCaches(_) => {}
            Call::vkGetPipelineCacheData(c) => {
                // The browser keeps what it compiled by itself and gives none of it away, so
                // there is a header and nothing behind it.
                let about = all.properties();
                let Some(data) = &mut c.pData else {
                    c.pDataSize = Some(CACHE_HEADER);
                    return Ok(());
                };
                if (data.len() as u64) < CACHE_HEADER {
                    c.pDataSize = Some(0);
                    data.clear();
                    return Err(INCOMPLETE);
                }
                let mut w = Writer::new();
                w.u32(CACHE_HEADER as u32);
                w.u32(1);
                w.u32(about.vendorID);
                w.u32(about.deviceID);
                *data = w.into_bytes();
                data.extend_from_slice(&about.pipelineCacheUUID);
                c.pDataSize = Some(CACHE_HEADER);
            }
            Call::vkCreatePipelineLayout(c) => {
                let objects = process.objects.borrow();
                let sets = c.pCreateInfo.pSetLayouts.iter();
                // A set may be left out where nothing uses it.
                let sets = sets.map(|one| objects.set_layout(*one).unwrap_or_default());
                let layout = PipelineLayout::new(sets.collect());
                drop(objects);
                c.pPipelineLayout = process.add(Object::PipelineLayout(Rc::new(layout)));
            }
            Call::vkDestroyPipelineLayout(c) => process.remove(c.pipelineLayout),
            Call::vkCreateGraphicsPipelines(c) => {
                let mut out = Ok(());
                c.pPipelines = vec![0; c.pCreateInfos.len()];
                for (info, place) in c.pCreateInfos.iter().zip(&mut c.pPipelines) {
                    match self.graphics(process, info).await {
                        Ok(pipeline) => {
                            *place = process.add(Object::Graphics(Rc::new(pipeline)));
                        }
                        Err(why) => out = Err(self.refuse("a pipeline", &why)),
                    }
                }
                return out;
            }
            Call::vkCreateComputePipelines(c) => {
                let mut out = Ok(());
                c.pPipelines = vec![0; c.pCreateInfos.len()];
                for (info, place) in c.pCreateInfos.iter().zip(&mut c.pPipelines) {
                    match self.compute(process, info).await {
                        Ok(pipeline) => {
                            *place = process.add(Object::Compute(Rc::new(pipeline)));
                        }
                        Err(why) => out = Err(self.refuse("a compute pipeline", &why)),
                    }
                }
                return out;
            }
            Call::vkDestroyPipeline(c) => process.remove(c.pipeline),

            // Descriptors.
            Call::vkCreateDescriptorSetLayout(c) => {
                let objects = process.objects.borrow();
                let layout = SetLayout::new(&c.pCreateInfo, |one| objects.sampler(one));
                drop(objects);
                c.pSetLayout = process.add(Object::SetLayout(Rc::new(layout)));
            }
            Call::vkDestroyDescriptorSetLayout(c) => process.remove(c.descriptorSetLayout),
            Call::vkGetDescriptorSetLayoutSupport(c) => {
                let all_of = c.pCreateInfo.pBindings.iter();
                let count: u64 = all_of.map(|one| one.descriptorCount as u64).sum();
                c.pSupport.supported = (count <= SET_ROOM as u64) as u32;
                all.chain(&mut c.pSupport.pNext);
            }
            Call::vkCreateDescriptorPool(c) => {
                let mut objects = process.objects.borrow_mut();
                let most = c.pCreateInfo.maxSets;
                let pool = DescriptorPool {
                    ids: (0..most).map(|_| objects.number()).collect(),
                    most,
                    live: RefCell::default(),
                };
                c.pDescriptorPool = objects.add(Object::DescriptorPool(Rc::new(pool)));
            }
            Call::vkCollectDescriptorPoolIdsGOOGLE(c) => {
                let pool = process.objects.borrow().descriptor_pool(c.descriptorPool);
                let pool = pool.ok_or(UNKNOWN)?;
                match &mut c.pPoolIds {
                    Some(places) => {
                        places.truncate(pool.ids.len());
                        let count = places.len();
                        places.copy_from_slice(&pool.ids[..count]);
                        c.pPoolIdCount = count as u32;
                    }
                    None => c.pPoolIdCount = pool.ids.len() as u32,
                }
            }
            Call::vkResetDescriptorPool(c) => {
                let pool = process.objects.borrow().descriptor_pool(c.descriptorPool);
                process.drop_sets(&*pool.ok_or(UNKNOWN)?);
            }
            Call::vkDestroyDescriptorPool(c) => {
                let pool = process.objects.borrow().descriptor_pool(c.descriptorPool);
                if let Some(pool) = pool {
                    process.drop_sets(&pool);
                }
                process.remove(c.descriptorPool);
            }
            Call::vkAllocateDescriptorSets(c) => {
                let info = &c.pAllocateInfo;
                let pool = process
                    .objects
                    .borrow()
                    .descriptor_pool(info.descriptorPool);
                let pool = pool.ok_or(UNKNOWN)?;
                let free: Vec<u64> = {
                    let live = pool.live.borrow();
                    let free = pool.ids.iter().filter(|id| !live.contains(id));
                    free.take(info.pSetLayouts.len()).copied().collect()
                };
                if free.len() < info.pSetLayouts.len() {
                    c.pDescriptorSets = vec![0; info.pSetLayouts.len()];
                    return Err(NO_POOL_MEMORY);
                }
                for (id, layout) in free.iter().zip(&info.pSetLayouts) {
                    process.create_set(&pool, *id, *layout)?;
                }
                c.pDescriptorSets = free;
            }
            Call::vkFreeDescriptorSets(c) => {
                let pool = process.objects.borrow().descriptor_pool(c.descriptorPool);
                for set in c.pDescriptorSets.iter().flatten() {
                    if let Some(pool) = &pool {
                        pool.live.borrow_mut().remove(set);
                    }
                    process.remove(*set);
                }
            }
            Call::vkQueueCommitDescriptorSetUpdatesGOOGLE(c) => {
                let writes = &c.pPendingDescriptorWrites;
                for (at, id) in c.pDescriptorSetPoolIds.iter().enumerate() {
                    let new = c.pDescriptorSetPendingAllocation.get(at) == Some(&1);
                    if new {
                        let pool = c.pDescriptorSetWhichPool.get(at);
                        let pool = pool.and_then(|one| c.pDescriptorPools.get(*one as usize));
                        let pool = pool
                            .and_then(|one| process.objects.borrow().descriptor_pool(*one))
                            .ok_or(UNKNOWN)?;
                        let layout = c.pSetLayouts.get(at).copied().unwrap_or(0);
                        process.create_set(&pool, *id, layout)?;
                    }
                    let start = |at: usize| {
                        let first = c.pDescriptorWriteStartingIndices.get(at);
                        first.map_or(writes.len(), |one| (*one as usize).min(writes.len()))
                    };
                    for one in writes.get(start(at)..start(at + 1)).unwrap_or(&[]) {
                        process.write_set(*id, one);
                    }
                }
            }
            Call::vkUpdateDescriptorSets(c) => {
                for one in &c.pDescriptorWrites {
                    process.write_set(one.dstSet, one);
                }
                for one in &c.pDescriptorCopies {
                    let objects = process.objects.borrow();
                    let sets = objects.set(one.srcSet).zip(objects.set(one.dstSet));
                    let Some((from, to)) = sets else { continue };
                    let elements = one.srcArrayElement..one.srcArrayElement + one.descriptorCount;
                    let all: Vec<_> = elements.map(|at| from.get(one.srcBinding, at)).collect();
                    to.put(one.dstBinding, one.dstArrayElement, all.into_iter());
                }
            }
            Call::vkCreateDescriptorUpdateTemplate(c) => {
                let entries = std::mem::take(&mut c.pCreateInfo.pDescriptorUpdateEntries);
                let template = Object::Template(Rc::new(Template(entries)));
                c.pDescriptorUpdateTemplate = process.add(template);
            }
            Call::vkDestroyDescriptorUpdateTemplate(c) => {
                process.remove(c.descriptorUpdateTemplate);
            }
            Call::vkUpdateDescriptorSetWithTemplateSizedGOOGLE(c) => {
                process.write_by_template(
                    (c.descriptorSet, c.descriptorUpdateTemplate),
                    (&c.pImageInfoEntryIndices, &c.pImageInfos),
                    (&c.pBufferInfoEntryIndices, &c.pBufferInfos),
                );
            }
            Call::vkUpdateDescriptorSetWithTemplateSized2GOOGLE(c) => {
                process.write_by_template(
                    (c.descriptorSet, c.descriptorUpdateTemplate),
                    (&c.pImageInfoEntryIndices, &c.pImageInfos),
                    (&c.pBufferInfoEntryIndices, &c.pBufferInfos),
                );
            }

            // Passes and framebuffers.
            Call::vkCreateRenderPass(c) => {
                let pass = RenderPass::new(&c.pCreateInfo, self.gpu.features);
                c.pRenderPass = process.add(Object::RenderPass(Rc::new(pass)));
            }
            Call::vkCreateRenderPass2(c) => {
                let pass = RenderPass::new2(&c.pCreateInfo, self.gpu.features);
                c.pRenderPass = process.add(Object::RenderPass(Rc::new(pass)));
            }
            Call::vkDestroyRenderPass(c) => process.remove(c.renderPass),
            Call::vkGetRenderAreaGranularity(c) => {
                c.pGranularity = VkExtent2D {
                    width: 1,
                    height: 1,
                };
            }
            Call::vkCreateFramebuffer(c) => {
                let info = &c.pCreateInfo;
                let framebuffer = {
                    let objects = process.objects.borrow();
                    let pass = objects.render_pass(info.renderPass).ok_or(UNKNOWN)?;
                    let views = info.pAttachments.iter().flatten();
                    let views: Option<Vec<_>> = views.map(|one| objects.view(*one)).collect();
                    let views = views.ok_or(UNKNOWN)?;
                    let sizes: Vec<_> = views.iter().map(|one| one.size()).collect();
                    if !pass.fits(&sizes) {
                        return Err(self.refuse(
                            "a framebuffer",
                            "WebGPU draws only on pictures of one size together",
                        ));
                    }
                    Framebuffer {
                        views,
                        size: [info.width, info.height],
                        layers: info.layers,
                    }
                };
                c.pFramebuffer = process.add(Object::Framebuffer(Rc::new(framebuffer)));
            }
            Call::vkDestroyFramebuffer(c) => process.remove(c.framebuffer),

            // Waiting.
            Call::vkCreateFence(c) => {
                let fence = Fence::new(c.pCreateInfo.flags & 1 != 0);
                c.pFence = process.add(Object::Fence(Rc::new(fence)));
            }
            Call::vkDestroyFence(c) => process.remove(c.fence),
            Call::vkResetFences(c) => {
                let objects = process.objects.borrow();
                for fence in c.pFences.iter().filter_map(|one| objects.fence(*one)) {
                    fence.reset();
                }
            }
            Call::vkGetFenceStatus(c) => {
                let device = process.device(c.device)?;
                let fence = process.objects.borrow().fence(c.fence).ok_or(UNKNOWN)?;
                if device.is_lost() {
                    return Err(DEVICE_LOST);
                }
                if !fence.signal().is_done() {
                    return Err(NOT_READY);
                }
            }
            Call::vkWaitForFences(c) => {
                let device = process.device(c.device)?;
                let signals: Vec<Signal> = {
                    let objects = process.objects.borrow();
                    let fences = c.pFences.iter().filter_map(|one| objects.fence(*one));
                    fences.map(|one| one.signal()).collect()
                };
                let is_over = || {
                    let mut all = signals.iter().map(Signal::is_done);
                    if c.waitAll != 0 {
                        all.all(|one| one)
                    } else {
                        all.any(|one| one)
                    }
                };
                let over = crate::done::until(&signals, is_over);
                return self.wait(&device, over, c.timeout).await;
            }
            Call::vkCreateSemaphore(c) => {
                let kind = chained!(c.pCreateInfo.pNext, VkSemaphoreTypeCreateInfo);
                let semaphore = match kind.filter(|one| one.semaphoreType == 1) {
                    Some(one) => Semaphore::Timeline(Timeline::new(one.initialValue)),
                    None => Semaphore::Binary(RefCell::default()),
                };
                c.pSemaphore = process.add(Object::Semaphore(Rc::new(semaphore)));
            }
            Call::vkDestroySemaphore(c) => process.remove(c.semaphore),
            Call::vkGetSemaphoreCounterValue(c) => {
                let device = process.device(c.device)?;
                let semaphore = process.objects.borrow().semaphore(c.semaphore);
                if let Some(Semaphore::Timeline(one)) = semaphore.as_deref() {
                    c.pValue = one.value();
                }
                if device.is_lost() {
                    return Err(DEVICE_LOST);
                }
            }
            Call::vkSignalSemaphore(c) => {
                let info = &c.pSignalInfo;
                let semaphore = process.objects.borrow().semaphore(info.semaphore);
                if let Some(Semaphore::Timeline(one)) = semaphore.as_deref() {
                    one.set(info.value);
                }
            }
            Call::vkWaitSemaphores(c) => {
                let device = process.device(c.device)?;
                let info = &c.pWaitInfo;
                let waits = process.semaphores(&info.pSemaphores, Some(&info.pValues));
                let seen: Vec<Signal> = waits
                    .iter()
                    .filter_map(|(one, _)| match &**one {
                        Semaphore::Timeline(one) => Some(one.seen.clone()),
                        Semaphore::Binary(_) => None,
                    })
                    .collect();
                let any = info.flags & 1 != 0;
                let is_over = || {
                    let mut all = waits.iter().map(|(one, value)| match &**one {
                        Semaphore::Timeline(one) => one.value() >= *value,
                        Semaphore::Binary(_) => true,
                    });
                    if any {
                        all.any(|one| one)
                    } else {
                        all.all(|one| one)
                    }
                };
                let over = crate::done::until(&seen, is_over);
                return self.wait(&device, over, c.timeout).await;
            }
            Call::vkCreateEvent(c) => {
                c.pEvent = process.add(Object::Event(Rc::new(Event::default())));
            }
            Call::vkDestroyEvent(c) => process.remove(c.event),
            Call::vkGetEventStatus(c) => {
                let event = process.objects.borrow().event(c.event).ok_or(UNKNOWN)?;
                return Err(if event.set.get() {
                    EVENT_SET
                } else {
                    EVENT_RESET
                });
            }
            Call::vkSetEvent(c) => {
                process
                    .objects
                    .borrow()
                    .event(c.event)
                    .ok_or(UNKNOWN)?
                    .put(true);
            }
            Call::vkResetEvent(c) => {
                process
                    .objects
                    .borrow()
                    .event(c.event)
                    .ok_or(UNKNOWN)?
                    .put(false);
            }

            // Queries.
            Call::vkCreateQueryPool(c) => {
                let info = &c.pCreateInfo;
                let usage = B::STORAGE | B::COPY_SRC | B::COPY_DST;
                let device = process.device(c.device)?;
                let results =
                    device.guarded(|| self.gpu.buffer(info.queryCount as u64 * 16, usage));
                let pool = QueryPool {
                    kind: info.queryType,
                    count: info.queryCount,
                    results: Owned(results),
                };
                c.pQueryPool = process.add(Object::QueryPool(Rc::new(pool)));
            }
            Call::vkDestroyQueryPool(c) => process.remove(c.queryPool),
            Call::vkResetQueryPool(c) => {
                let pool = process
                    .objects
                    .borrow()
                    .query_pool(c.queryPool)
                    .ok_or(UNKNOWN)?;
                let count = c.queryCount.min(pool.count.saturating_sub(c.firstQuery));
                let nothing = vec![0; count as usize * 16];
                let offset = c.firstQuery as u64 * 16;
                self.gpu.queue.write_buffer(&pool.results, offset, &nothing);
            }
            Call::vkGetQueryPoolResults(c) => {
                let device = process.device(c.device)?;
                let pool = process
                    .objects
                    .borrow()
                    .query_pool(c.queryPool)
                    .ok_or(UNKNOWN)?;
                let count = c.queryCount.min(pool.count.saturating_sub(c.firstQuery));
                let waits = c.flags & vk::QUERY_RESULT_WAIT_BIT != 0;
                if waits {
                    either(device.handed_over().done(), device.is_gone()).await;
                }
                let (offset, size) = (c.firstQuery as u64 * 16, count as u64 * 16);
                let read = self.gpu.read(&pool.results, offset, size);
                let results = read.await.ok_or(DEVICE_LOST)?;
                if device.is_lost() {
                    return Err(DEVICE_LOST);
                }
                let all_there = answer_queries(&results, c.stride, c.flags, &mut c.pData);
                if !all_there && waits {
                    // Nothing that was submitted answers them, so nothing ever will.
                    device.lose("a wait for a query that was never asked");
                    return Err(DEVICE_LOST);
                }
                if !all_there && c.flags & vk::QUERY_RESULT_WITH_AVAILABILITY_BIT == 0 {
                    return Err(NOT_READY);
                }
            }

            // Command buffers.
            Call::vkCreateCommandPool(c) => {
                let pool = Object::CommandPool(Rc::new(CommandPool::default()));
                c.pCommandPool = process.add(pool);
            }
            Call::vkDestroyCommandPool(c) => {
                let pool = process.objects.borrow().command_pool(c.commandPool);
                for buffer in pool.iter().flat_map(|one| one.buffers.take()) {
                    process.remove(buffer);
                }
                process.remove(c.commandPool);
            }
            Call::vkResetCommandPool(c) => {
                let pool = process.objects.borrow().command_pool(c.commandPool);
                let buffers: HashSet<u64> = pool.ok_or(UNKNOWN)?.buffers.borrow().clone();
                for buffer in buffers {
                    let buffer = process.command_buffer(buffer)?;
                    *buffer.calls.borrow_mut() = Rc::default();
                    *buffer.broken.borrow_mut() = None;
                }
            }
            Call::vkTrimCommandPool(_) => {}
            Call::vkAllocateCommandBuffers(c) => {
                let info = &c.pAllocateInfo;
                let pool = process.objects.borrow().command_pool(info.commandPool);
                let pool = pool.ok_or(UNKNOWN)?;
                let made = (0..info.commandBufferCount)
                    .map(|_| process.add(Object::CommandBuffer(Rc::default())));
                c.pCommandBuffers = made.collect();
                pool.buffers.borrow_mut().extend(&c.pCommandBuffers);
            }
            Call::vkFreeCommandBuffers(c) => {
                let pool = process.objects.borrow().command_pool(c.commandPool);
                for buffer in c.pCommandBuffers.iter().flatten() {
                    if let Some(pool) = &pool {
                        pool.buffers.borrow_mut().remove(buffer);
                    }
                    process.remove(*buffer);
                }
            }
            // The rest record, and were taken before.
            other => {
                let name = vk::call_name(other.opcode()).unwrap_or("a call");
                return Err(self.refuse(name, "it belongs in a command buffer"));
            }
        }
        Ok(())
    }

    /// Waits for `over`, for no longer than `timeout` nanoseconds.
    async fn wait(
        &self,
        device: &Device,
        over: impl std::future::Future<Output = ()>,
        timeout: u64,
    ) -> Done {
        let came = async {
            over.await;
            true
        };
        let late = async {
            // Nobody waits for the centuries that stand for "forever".
            if timeout > i64::MAX as u64 / 2 {
                std::future::pending::<()>().await;
            }
            self.platform
                .sleep(Duration::from_nanos(timeout))
                .done()
                .await;
            false
        };
        let gone = async {
            device.is_gone().await;
            true
        };
        let came = either(came, either(gone, late)).await;
        if device.is_lost() {
            Err(DEVICE_LOST)
        } else if came {
            Ok(())
        } else {
            Err(TIMEOUT)
        }
    }

    fn buffer(&self, process: &Process, info: &VkBufferCreateInfo) -> Result<u64, i32> {
        if info.size > self.advertised.memory().memoryHeaps[0].size {
            return Err(NO_DEVICE_MEMORY);
        }
        let external = chained!(info.pNext, VkExternalMemoryBufferCreateInfo);
        if external.is_some_and(|one| one.handleTypes != 0) {
            return Err(self.refuse("a buffer", "no other process could find it"));
        }
        let buffer = Buffer {
            size: info.size,
            usage: info.usage,
            memory: OnceCell::new(),
        };
        Ok(process.add(Object::Buffer(Rc::new(buffer))))
    }

    fn image(&self, process: &Process, device: u64, info: &VkImageCreateInfo) -> Result<u64, i32> {
        let device = process.device(device)?;
        let format = formats::format(info.format, self.gpu.features).ok_or(FORMAT_NOT_SUPPORTED)?;
        let native = chained!(info.pNext, VkNativeBufferANDROID).and_then(|one| one.handle);
        let color = match native {
            Some(handle) => Some(self.color(handle).ok_or(BAD_EXTERNAL_HANDLE)?),
            None => None,
        };
        let image = device
            .guarded(|| Image::new(&self.gpu, info, format, color))
            .map_err(|why| self.refuse("an image", why.0))?;
        Ok(process.add(Object::Image(Rc::new(image))))
    }

    fn bind_image(&self, process: &Process, device: u64, image: u64, memory: u64) -> Done {
        let device = process.device(device)?;
        let (image, memory) = {
            let objects = process.objects.borrow();
            let image = objects.image(image).ok_or(UNKNOWN)?;
            (image, objects.memory(memory))
        };
        if image.is_ready() {
            return Ok(());
        }
        if let Some(color) = memory.as_ref().and_then(|one| one.color.clone()) {
            let shared = image.share(color);
            return shared.map_err(|why| self.refuse("an image", why.0));
        }
        // Memory no other process knows of: the picture is this one's alone.
        device.guarded(|| image.settle(&self.gpu));
        Ok(())
    }

    async fn graphics(
        &self,
        process: &Process,
        info: &VkGraphicsPipelineCreateInfo,
    ) -> Result<GraphicsPipeline, String> {
        let parts = {
            let objects = process.objects.borrow();
            let targets = match objects.render_pass(info.renderPass) {
                Some(pass) => pass.targets(info.subpass),
                None => {
                    let formats = chained!(info.pNext, VkPipelineRenderingCreateInfo);
                    formats.map_or_else(Targets::default, |one| Targets::of(one, self.gpu.features))
                }
            };
            let layout = objects.pipeline_layout(info.layout);
            let shaders = info.pStages.iter().map(|one| objects.shader(one.module));
            Parts {
                layout: layout.ok_or("a pipeline layout that is not there")?,
                shaders: shaders.collect(),
                targets,
            }
        };
        let pipeline = GraphicsPipeline::new(info, parts, self.gpu.features)?;
        pipeline.stages(&self.gpu, &[])?.check(&self.gpu).await?;
        Ok(pipeline)
    }

    async fn compute(
        &self,
        process: &Process,
        info: &VkComputePipelineCreateInfo,
    ) -> Result<ComputePipeline, String> {
        let (layout, shader) = {
            let objects = process.objects.borrow();
            (
                objects.pipeline_layout(info.layout),
                objects.shader(info.stage.module),
            )
        };
        let layout = layout.ok_or("a pipeline layout that is not there")?;
        let shader = shader.ok_or("a shader that is not there")?;
        let pipeline = ComputePipeline::new(layout, Source::new(&info.stage, shader));
        let stages = pipeline.stages(&self.gpu, &[], false)?;
        stages.check(&self.gpu).await?;
        Ok(pipeline)
    }

    /// The answer to vkInvalidateMappedMemoryRanges: for each range, how many bytes follow and
    /// the bytes. No bytes say that the guest has them already, which it does unless the GPU
    /// wrote there.
    pub(crate) async fn invalidate(
        &self,
        process: &Process,
        call: &vkInvalidateMappedMemoryRanges,
    ) -> Vec<u8> {
        let mut w = Writer::new();
        w.i32(0);
        for range in &call.pMemoryRanges {
            let memory = process.objects.borrow().memory(range.memory);
            let bytes = match memory {
                Some(memory) if range.offset < memory.size => {
                    let left = memory.size - range.offset;
                    let size = range.size.min(left);
                    let end = range.offset + size;
                    let written = memory.written.borrow().touches(range.offset, end);
                    if written {
                        memory.written.borrow_mut().remove(range.offset, end);
                        let buffer = memory.buffer(&self.gpu);
                        self.gpu.read(buffer, range.offset, size).await
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let bytes = bytes.unwrap_or_default();
            w.u64(bytes.len() as u64);
            w.bytes(&bytes);
        }
        w.into_bytes()
    }
}

fn said(result: i32) -> Done {
    if result == 0 {
        Ok(())
    } else {
        Err(result)
    }
}

/// Lays results out as the flags ask, and says whether all of them are there.
fn answer_queries(results: &[u8], stride: u64, flags: u32, out: &mut [u8]) -> bool {
    let wide = flags & vk::QUERY_RESULT_64_BIT != 0;
    let told = flags & vk::QUERY_RESULT_WITH_AVAILABILITY_BIT != 0;
    let partial = flags & vk::QUERY_RESULT_PARTIAL_BIT != 0;
    let size = if wide { 8 } else { 4 };
    let mut all = true;
    for (at, one) in results.chunks_exact(16).enumerate() {
        let there = one[8..12] != [0; 4];
        all &= there;
        let mut put = |nth: usize, value: u64| {
            let from = at * stride as usize + nth * size;
            // A result too large for 32 bits is cut, as Vulkan lets it be.
            let bytes = value.to_le_bytes();
            if let Some(place) = out.get_mut(from..from + size) {
                place.copy_from_slice(&bytes[..size]);
            }
        };
        if there || partial {
            let mut value = [0; 8];
            value.copy_from_slice(&one[..8]);
            put(0, if there { u64::from_le_bytes(value) } else { 0 });
        }
        if told {
            put(1, there as u64);
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_a_feature_that_is_not_there_is_not_enabled() {
        let there = VkPhysicalDeviceFeatures {
            imageCubeArray: 1,
            ..Default::default()
        };
        let mut asked = there.clone();
        assert!(all_there(&asked, &there));
        asked.geometryShader = 1;
        assert!(!all_there(&asked, &there));
    }

    #[test]
    fn fr50_a_query_without_a_result_says_so() {
        let mut results = vec![0; 32];
        results[0] = 7;
        results[8] = 1;
        let mut out = vec![9; 16];
        let flags = vk::QUERY_RESULT_WITH_AVAILABILITY_BIT;
        assert!(!answer_queries(&results, 8, flags, &mut out));
        assert_eq!(out, [7, 0, 0, 0, 1, 0, 0, 0, 9, 9, 9, 9, 0, 0, 0, 0]);
        let mut out = vec![9; 8];
        assert!(answer_queries(
            &results[..16],
            8,
            vk::QUERY_RESULT_64_BIT,
            &mut out
        ));
        assert_eq!(out, [7, 0, 0, 0, 0, 0, 0, 0]);
    }
}
