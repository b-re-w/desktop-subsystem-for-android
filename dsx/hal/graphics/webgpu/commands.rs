//! Runs what the guest recorded into its command buffers as WebGPU's passes.
//!
//! Vulkan's draws stand between barriers, WebGPU's between the ends of passes. So the draws of
//! a subpass are gathered until something must come between them and the next, and the pass is
//! written then, when it is known what it reads and what it writes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use wgpu::{BufferUsages as B, IndexFormat, PrimitiveTopology, TextureFormat as T};

use crate::gpu::{Gpu, Onto, Part, Rows as Bytes, Samples};
use crate::objects::{
    Buffer, Descriptor, Framebuffer, GroupKey, Image, ImageView, Look, Memory, Objects, QueryPool,
    Set, Span, IDENTITY,
};
use crate::pipeline::{
    is_plain, view_dimension, Bound, ComputePipeline, Face, GraphicsPipeline, Groups, Key, Moving,
    Rows, Seen, Stages, Variant, VertexBinding, NOTHING,
};
use crate::render_pass::{DepthResolve, Load, RenderPass};
use crate::shader::{Scalar, UsedKind, DRIVER_FIXED, DRIVER_GROUP, DRIVER_INFO, INFO_WORDS};
use crate::transfer::{colour, keeping, scalar, Work};
use crate::vk::{self, *};

type Fail<T> = Result<T, String>;

/// A set where it is bound, with the offsets given to it there.
#[derive(Debug, Clone)]
struct BoundSet {
    set: Rc<Set>,
    offsets: Vec<u32>,
}

type Sets = [Option<BoundSet>; 4];

#[derive(Debug, Clone)]
struct Vertices {
    span: Span,
    stride: Option<u64>,
}

#[derive(Clone)]
struct State {
    graphics: Option<Rc<GraphicsPipeline>>,
    compute: Option<Rc<ComputePipeline>>,
    /// Of draws and of dispatches.
    sets: [Rc<Sets>; 2],
    push: [u32; 32],
    vertices: Vec<Option<Vertices>>,
    index: Option<(Span, u32)>,
    moving: Moving,
    /// What the sets hold for the pipelines, until either changes.
    seen: [Option<(Rc<Seen>, Rc<Stages>)>; 2],
}

impl Default for State {
    fn default() -> State {
        State {
            graphics: None,
            compute: None,
            sets: Default::default(),
            push: [0; 32],
            vertices: vec![None; 16],
            index: None,
            moving: Moving::default(),
            seen: [None, None],
        }
    }
}

/// An attachment of the pass that is open.
#[derive(Debug, Clone)]
struct Slot {
    view: Rc<ImageView>,
    load: Load,
    clear: [u32; 4],
    stencil_load: Load,
    stencil_clear: u32,
    drop: bool,
    stencil_drop: bool,
}

#[derive(Debug, Clone, Default)]
struct Pass {
    colors: Vec<Option<Slot>>,
    resolves: Vec<Option<Rc<ImageView>>>,
    depth: Option<Slot>,
    depth_resolve: Option<DepthResolve<Rc<ImageView>>>,
    /// Where it draws: from the left and the top, then how wide and how high.
    area: [u32; 4],
    view_mask: u32,
    layers: u32,
    samples: u32,
}

/// A render pass with the subpasses still to come.
struct Whole {
    pass: Rc<RenderPass>,
    views: Vec<Rc<ImageView>>,
    clears: Vec<[u32; 4]>,
    area: [u32; 4],
    layers: u32,
    subpass: u32,
}

/// Bytes a draw reads: the guest's, or made for it.
#[derive(Debug, Clone)]
enum Held {
    Guest(Span),
    Own(wgpu::Buffer),
}

#[derive(Debug, Clone)]
enum Args {
    Plain {
        first: u32,
        count: u32,
        first_instance: u32,
        instances: u32,
    },
    Indexed {
        first: u32,
        count: u32,
        base: i32,
        first_instance: u32,
        instances: u32,
    },
    Indirect {
        from: Held,
        count: u32,
        stride: u32,
        indexed: bool,
    },
}

struct Draw {
    variant: Rc<Variant>,
    reference: u32,
    /// The same draw for the triangles seen from behind, when their stencil differs in what a
    /// pipeline has one of. `true`: triangle by triangle, since the order shows.
    back: Option<(Rc<Variant>, u32, bool)>,
    seen: Rc<Seen>,
    sets: Rc<Sets>,
    words: Vec<u32>,
    rows: Vec<Held>,
    index: Option<(Held, IndexFormat)>,
    args: Args,
    viewport: [f32; 6],
    scissor: [u32; 4],
    blend: wgpu::Color,
    query: Option<u32>,
}

/// A rectangle of an attachment that is cleared among the draws.
struct Fill {
    /// The colour's number, or the depth and the stencil.
    colour: Option<(u32, [u32; 4])>,
    depth: Option<f32>,
    stencil: Option<u32>,
    area: [u32; 4],
}

enum Op {
    Draw(Box<Draw>),
    Fill(Fill),
}

#[derive(Debug, Clone, Copy)]
struct PlainDraw {
    vertices: u32,
    instances: u32,
    first_vertex: u32,
    first_instance: u32,
}

#[derive(Debug, Clone, Copy)]
struct IndexedDraw {
    indices: u32,
    instances: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
}

/// What a draw is asked for, before it is known how WebGPU does it.
#[derive(Debug, Clone)]
enum What {
    Plain(PlainDraw),
    Indexed(IndexedDraw),
    Indirect {
        from: Span,
        count: u32,
        stride: u32,
        indexed: bool,
        /// Where the number of draws is.
        counted: Option<Span>,
    },
}

/// What a pass writes, so that nothing in it reads the same.
#[derive(Default)]
struct Hazard {
    memories: Vec<*const Memory>,
    images: Vec<Rc<ImageView>>,
    copies: HashMap<(*const Memory, u64, u64), wgpu::Buffer>,
    pictures: HashMap<*const ImageView, Rc<ImageView>>,
}

type Group = (wgpu::BindGroup, Vec<u32>);

pub struct Replay<'a> {
    work: Work,
    objects: &'a RefCell<Objects>,
    state: State,
    whole: Option<Whole>,
    pass: Option<Pass>,
    ops: Vec<Op>,
    /// The queries the draws gathered are counted for.
    queries: Vec<(Rc<QueryPool>, u32)>,
    open_query: Option<(Rc<QueryPool>, u32)>,
}

fn meet(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let (x, y) = (a[0].max(b[0]), a[1].max(b[1]));
    let right = (a[0].saturating_add(a[2])).min(b[0].saturating_add(b[2]));
    let low = (a[1].saturating_add(a[3])).min(b[1].saturating_add(b[3]));
    [x, y, right.saturating_sub(x), low.saturating_sub(y)]
}

fn rect(one: &VkRect2D) -> [u32; 4] {
    let (x, y) = (one.offset.x.max(0) as u32, one.offset.y.max(0) as u32);
    // What lies left of the picture or above it is cut away with its width.
    let cut = |size: u32, offset: i32| (i64::from(size) + i64::from(offset.min(0))).max(0) as u32;
    [
        x,
        y,
        cut(one.extent.width, one.offset.x),
        cut(one.extent.height, one.offset.y),
    ]
}

fn bits(value: &VkClearValue) -> [u32; 4] {
    value.color.float32.map(f32::to_bits)
}

/// The viewport WebGPU is given, and the numbers the shader turns a position over with.
fn viewport(one: &VkViewport) -> ([f32; 6], [f32; 3]) {
    let (y, height, up) = if one.height < 0.0 {
        (one.y + one.height, -one.height, 1.0)
    } else {
        (one.y, one.height, -1.0)
    };
    let (near, far) = (one.minDepth.clamp(0.0, 1.0), one.maxDepth.clamp(0.0, 1.0));
    if near <= far {
        ([one.x, y, one.width, height, near, far], [up, 1.0, 0.0])
    } else {
        // A depth that runs backwards is one turned over in a range that runs forwards.
        ([one.x, y, one.width, height, far, near], [up, -1.0, 1.0])
    }
}

/// Whether a stencil's two sides come out the same in whatever order triangles are drawn.
fn order_shows(faces: &[Face; 2], draws: bool) -> bool {
    // Counting up, counting down and turning over do not mind their order.
    let free = |face: &Face| {
        let ops = [face.fail, face.pass, face.depth_fail];
        face.compare == vk::COMPARE_OP_ALWAYS
            && ops.iter().all(|op| {
                matches!(
                    *op,
                    vk::STENCIL_OP_KEEP
                        | vk::STENCIL_OP_INVERT
                        | vk::STENCIL_OP_INCREMENT_AND_WRAP
                        | vk::STENCIL_OP_DECREMENT_AND_WRAP
                )
            })
    };
    draws || !faces.iter().all(free)
}

fn same_masks(faces: &[Face; 2]) -> bool {
    faces[0].compare_mask == faces[1].compare_mask
        && faces[0].write_mask == faces[1].write_mask
        && faces[0].reference == faces[1].reference
}

impl<'a> Replay<'a> {
    pub fn new(gpu: Rc<Gpu>, objects: &'a RefCell<Objects>) -> Replay<'a> {
        Replay {
            work: Work::new(gpu),
            objects,
            state: State::default(),
            whole: None,
            pass: None,
            ops: Vec::new(),
            queries: Vec::new(),
            open_query: None,
        }
    }

    pub fn work(&mut self) -> &mut Work {
        &mut self.work
    }

    fn gpu(&self) -> Rc<Gpu> {
        self.work.gpu.clone()
    }

    /// Runs one primary command buffer. Its last commands are handed over with the next call
    /// of [`Work::submit`].
    pub async fn run(&mut self, handle: u64) -> Fail<()> {
        let calls = |replay: &Replay, handle| -> Fail<Rc<Vec<Call>>> {
            let buffer = replay.objects.borrow().command_buffer(handle);
            let buffer = buffer.ok_or("a command buffer that is not there")?;
            if let Some(why) = &*buffer.broken.borrow() {
                return Err(why.clone());
            }
            let calls = buffer.calls.borrow().clone();
            Ok(calls)
        };
        // A secondary command buffer begins with nothing bound, and what called it goes on
        // with what it had.
        let mut stack = vec![(calls(self, handle)?, 0, std::mem::take(&mut self.state))];
        while let Some((list, at, _)) = stack.last_mut() {
            let list = list.clone();
            let Some(call) = list.get(*at) else {
                if let Some((_, _, state)) = stack.pop() {
                    self.state = state;
                }
                continue;
            };
            *at += 1;
            if let Call::vkCmdExecuteCommands(call) = call {
                let state = std::mem::take(&mut self.state);
                let mut state = Some(state);
                for (nth, handle) in call.pCommandBuffers.iter().rev().enumerate() {
                    // The first one put here is the last to run, and gives the state back.
                    let back = if nth == 0 { state.take() } else { None };
                    stack.push((calls(self, *handle)?, 0, back.unwrap_or_default()));
                }
                if let Some(state) = state {
                    self.state = state;
                }
                continue;
            }
            self.call(call).await?;
        }
        Ok(())
    }

    fn buffer(&self, handle: u64) -> Fail<Rc<Buffer>> {
        let found = self.objects.borrow().buffer(handle);
        found.ok_or_else(|| "a buffer that is not there".into())
    }

    fn span(&self, handle: u64, offset: u64, size: u64) -> Fail<Span> {
        let span = self.buffer(handle)?.span(offset, size);
        span.ok_or_else(|| "a buffer without memory, or a place past its end".into())
    }

    fn image(&self, handle: u64) -> Fail<Rc<Image>> {
        let found = self.objects.borrow().image(handle);
        found.ok_or_else(|| "an image that is not there".into())
    }

    fn pool(&self, handle: u64) -> Fail<Rc<QueryPool>> {
        let found = self.objects.borrow().query_pool(handle);
        found.ok_or_else(|| "a query pool that is not there".into())
    }

    fn side(point: u32) -> usize {
        usize::from(point == vk::PIPELINE_BIND_POINT_COMPUTE)
    }

    async fn call(&mut self, call: &Call) -> Fail<()> {
        match call {
            Call::vkCmdBindPipeline(c) => {
                let side = Self::side(c.pipelineBindPoint);
                self.state.seen[side] = None;
                if side == 1 {
                    let found = self.objects.borrow().compute(c.pipeline);
                    self.state.compute = Some(found.ok_or("a pipeline that is not there")?);
                } else {
                    let found = self.objects.borrow().graphics(c.pipeline);
                    let pipeline = found.ok_or("a pipeline that is not there")?;
                    take_fixed(&mut self.state.moving, &pipeline);
                    self.state.graphics = Some(pipeline);
                }
            }
            Call::vkCmdBindDescriptorSets(c) => {
                let side = Self::side(c.pipelineBindPoint);
                self.state.seen[side] = None;
                let mut offsets = c.pDynamicOffsets.iter().copied();
                let sets = Rc::make_mut(&mut self.state.sets[side]);
                for (at, handle) in c.pDescriptorSets.iter().enumerate() {
                    let place = sets.get_mut(c.firstSet as usize + at);
                    let place = place.ok_or("more sets than there are")?;
                    let set = self.objects.borrow().set(*handle);
                    let set = set.ok_or("a set that is not there")?;
                    let count = set.layout.dynamics as usize;
                    *place = Some(BoundSet {
                        set,
                        offsets: offsets.by_ref().take(count).collect(),
                    });
                }
            }
            Call::vkCmdBindIndexBuffer(c) => {
                let size = match c.indexType {
                    vk::INDEX_TYPE_UINT16 => 2,
                    vk::INDEX_TYPE_UINT32 => 4,
                    _ => return Err("indices of a kind there is not".into()),
                };
                self.state.index = Some((self.span(c.buffer, c.offset, u64::MAX)?, size));
            }
            Call::vkCmdBindVertexBuffers(c) => {
                for (at, (buffer, offset)) in c.pBuffers.iter().zip(&c.pOffsets).enumerate() {
                    self.bind_vertices(c.firstBinding as usize + at, *buffer, *offset, None, None)?;
                }
            }
            Call::vkCmdBindVertexBuffers2(c) => {
                let nth = |all: &Option<Vec<u64>>, at: usize| {
                    all.as_ref().and_then(|all| all.get(at).copied())
                };
                for (at, offset) in c.pOffsets.iter().enumerate() {
                    let buffer = nth(&c.pBuffers, at).unwrap_or(0);
                    let (size, stride) = (nth(&c.pSizes, at), nth(&c.pStrides, at));
                    let place = c.firstBinding as usize + at;
                    self.bind_vertices(place, buffer, *offset, size, stride)?;
                }
            }
            Call::vkCmdPushConstants(c) => {
                let words = c.pValues.chunks_exact(4).enumerate();
                for (at, word) in words {
                    if let Some(place) = self.state.push.get_mut(c.offset as usize / 4 + at) {
                        *place = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
                    }
                }
            }
            Call::vkCmdSetViewport(c) => {
                if let (0, Some(one)) = (c.firstViewport, c.pViewports.first()) {
                    self.state.moving.viewport = one.clone();
                }
            }
            Call::vkCmdSetViewportWithCount(c) => {
                if c.pViewports.len() > 1 {
                    return Err("more viewports than one".into());
                }
                self.state.moving.viewport = c.pViewports.first().cloned().unwrap_or_default();
            }
            Call::vkCmdSetScissor(c) => {
                if let (0, Some(one)) = (c.firstScissor, c.pScissors.first()) {
                    self.state.moving.scissor = one.clone();
                }
            }
            Call::vkCmdSetScissorWithCount(c) => {
                self.state.moving.scissor = c.pScissors.first().cloned().unwrap_or_default();
            }
            Call::vkCmdSetDepthBias(c) => {
                self.state.moving.bias = [
                    c.depthBiasConstantFactor,
                    c.depthBiasClamp,
                    c.depthBiasSlopeFactor,
                ];
            }
            Call::vkCmdSetBlendConstants(c) => self.state.moving.blend = c.blendConstants,
            Call::vkCmdSetStencilCompareMask(c) => {
                self.faces(c.faceMask, |face| face.compare_mask = c.compareMask);
            }
            Call::vkCmdSetStencilWriteMask(c) => {
                self.faces(c.faceMask, |face| face.write_mask = c.writeMask);
            }
            Call::vkCmdSetStencilReference(c) => {
                self.faces(c.faceMask, |face| face.reference = c.reference);
            }
            Call::vkCmdSetStencilOp(c) => self.faces(c.faceMask, |face| {
                face.fail = c.failOp;
                face.pass = c.passOp;
                face.depth_fail = c.depthFailOp;
                face.compare = c.compareOp;
            }),
            Call::vkCmdSetCullMode(c) => self.state.moving.cull = c.cullMode,
            Call::vkCmdSetFrontFace(c) => self.state.moving.front = c.frontFace,
            Call::vkCmdSetPrimitiveTopology(c) => self.state.moving.topology = c.primitiveTopology,
            Call::vkCmdSetDepthTestEnable(c) => {
                self.state.moving.depth_test = c.depthTestEnable != 0;
            }
            Call::vkCmdSetDepthWriteEnable(c) => {
                self.state.moving.depth_write = c.depthWriteEnable != 0;
            }
            Call::vkCmdSetDepthCompareOp(c) => self.state.moving.depth_compare = c.depthCompareOp,
            Call::vkCmdSetStencilTestEnable(c) => {
                self.state.moving.stencil_test = c.stencilTestEnable != 0;
            }
            Call::vkCmdSetDepthBoundsTestEnable(c) => {
                if c.depthBoundsTestEnable != 0 {
                    return Err("depth bounds".into());
                }
            }
            // One width of a line, no bounds and one device are all there is.
            Call::vkCmdSetLineWidth(_)
            | Call::vkCmdSetDepthBounds(_)
            | Call::vkCmdSetDeviceMask(_) => {}

            Call::vkCmdBeginRenderPass(c) => self.begin_whole(&c.pRenderPassBegin)?,
            Call::vkCmdBeginRenderPass2(c) => self.begin_whole(&c.pRenderPassBegin)?,
            Call::vkCmdNextSubpass(_) | Call::vkCmdNextSubpass2(_) => {
                self.end_pass()?;
                if let Some(whole) = &mut self.whole {
                    whole.subpass += 1;
                }
                self.begin_subpass()?;
            }
            Call::vkCmdEndRenderPass(_) | Call::vkCmdEndRenderPass2(_) => {
                self.end_pass()?;
                self.whole = None;
            }
            Call::vkCmdBeginRendering(c) => self.begin_rendering(&c.pRenderingInfo)?,
            Call::vkCmdEndRendering(_) => self.end_pass()?,

            Call::vkCmdDraw(c) => {
                self.draw(What::Plain(PlainDraw {
                    vertices: c.vertexCount,
                    instances: c.instanceCount,
                    first_vertex: c.firstVertex,
                    first_instance: c.firstInstance,
                }))
                .await?;
            }
            Call::vkCmdDrawIndexed(c) => {
                self.draw(What::Indexed(IndexedDraw {
                    indices: c.indexCount,
                    instances: c.instanceCount,
                    first_index: c.firstIndex,
                    base_vertex: c.vertexOffset,
                    first_instance: c.firstInstance,
                }))
                .await?;
            }
            Call::vkCmdDrawIndirect(c) => {
                self.draw(What::Indirect {
                    from: self.span(c.buffer, c.offset, u64::MAX)?,
                    count: c.drawCount,
                    stride: c.stride,
                    indexed: false,
                    counted: None,
                })
                .await?;
            }
            Call::vkCmdDrawIndexedIndirect(c) => {
                self.draw(What::Indirect {
                    from: self.span(c.buffer, c.offset, u64::MAX)?,
                    count: c.drawCount,
                    stride: c.stride,
                    indexed: true,
                    counted: None,
                })
                .await?;
            }
            Call::vkCmdDrawIndirectCount(c) => {
                self.draw(What::Indirect {
                    from: self.span(c.buffer, c.offset, u64::MAX)?,
                    count: c.maxDrawCount,
                    stride: c.stride,
                    indexed: false,
                    counted: Some(self.span(c.countBuffer, c.countBufferOffset, 4)?),
                })
                .await?;
            }
            Call::vkCmdDrawIndexedIndirectCount(c) => {
                self.draw(What::Indirect {
                    from: self.span(c.buffer, c.offset, u64::MAX)?,
                    count: c.maxDrawCount,
                    stride: c.stride,
                    indexed: true,
                    counted: Some(self.span(c.countBuffer, c.countBufferOffset, 4)?),
                })
                .await?;
            }
            Call::vkCmdDispatch(c) => {
                self.dispatch([0; 3], [c.groupCountX, c.groupCountY, c.groupCountZ], None)?;
            }
            Call::vkCmdDispatchBase(c) => {
                let base = [c.baseGroupX, c.baseGroupY, c.baseGroupZ];
                self.dispatch(base, [c.groupCountX, c.groupCountY, c.groupCountZ], None)?;
            }
            Call::vkCmdDispatchIndirect(c) => {
                let span = self.span(c.buffer, c.offset, 12)?;
                self.dispatch([0; 3], [0; 3], Some(span))?;
            }

            Call::vkCmdCopyBuffer(c) => {
                let (from, to) = (self.buffer(c.srcBuffer)?, self.buffer(c.dstBuffer)?);
                self.work.copy_buffer(&from, &to, &c.pRegions)?;
            }
            Call::vkCmdCopyImage(c) => {
                let (from, to) = (self.image(c.srcImage)?, self.image(c.dstImage)?);
                self.work.copy_image(&from, &to, &c.pRegions).await?;
            }
            Call::vkCmdBlitImage(c) => {
                let (from, to) = (self.image(c.srcImage)?, self.image(c.dstImage)?);
                self.work.blit(&from, &to, &c.pRegions, c.filter)?;
            }
            Call::vkCmdCopyBufferToImage(c) => {
                let (from, to) = (self.buffer(c.srcBuffer)?, self.image(c.dstImage)?);
                self.work
                    .copy_buffer_to_image(&from, &to, &c.pRegions)
                    .await?;
            }
            Call::vkCmdCopyImageToBuffer(c) => {
                let (from, to) = (self.image(c.srcImage)?, self.buffer(c.dstBuffer)?);
                self.work.copy_image_to_buffer(&from, &to, &c.pRegions)?;
            }
            Call::vkCmdUpdateBuffer(c) => {
                let to = self.span(c.dstBuffer, c.dstOffset, c.dataSize)?;
                self.work.update(&to, &c.pData);
            }
            Call::vkCmdFillBuffer(c) => {
                let to = self.span(c.dstBuffer, c.dstOffset, c.size)?;
                self.work.fill(&to, c.data);
            }
            Call::vkCmdClearColorImage(c) => {
                let image = self.image(c.image)?;
                let bits = c.pColor.float32.map(f32::to_bits);
                self.work.clear_colour(&image, bits, &c.pRanges)?;
            }
            Call::vkCmdClearDepthStencilImage(c) => {
                let image = self.image(c.image)?;
                self.work
                    .clear_depth(&image, &c.pDepthStencil, &c.pRanges)?;
            }
            Call::vkCmdClearAttachments(c) => self.clear_attachments(&c.pAttachments, &c.pRects)?,
            Call::vkCmdResolveImage(c) => {
                let (from, to) = (self.image(c.srcImage)?, self.image(c.dstImage)?);
                self.work.resolve(&from, &to, &c.pRegions)?;
            }

            // WebGPU orders its own commands. Only what one pass would run at once is parted.
            Call::vkCmdPipelineBarrier(_) => self.flush(false)?,
            Call::vkCmdSetEvent(c) => self.event(c.event, true)?,
            Call::vkCmdResetEvent(c) => self.event(c.event, false)?,
            Call::vkCmdWaitEvents(c) => {
                self.flush(false)?;
                for handle in &c.pEvents {
                    let event = self.objects.borrow().event(*handle);
                    let event = event.ok_or("an event that is not there")?;
                    if !event.set.get() {
                        // The guest itself is to set it, and may wait to see what came before.
                        self.work.submit();
                        event.happened().await;
                    }
                }
            }

            Call::vkCmdBeginQuery(c) => {
                self.open_query = Some((self.pool(c.queryPool)?, c.query));
            }
            Call::vkCmdEndQuery(c) => {
                self.open_query = None;
                let pool = self.pool(c.queryPool)?;
                // A query no draw was made for has its answer all the same.
                self.queries.push((pool, c.query));
                if self.pass.is_none() {
                    self.settle_queries(None);
                }
            }
            Call::vkCmdResetQueryPool(c) => {
                self.flush(false)?;
                self.settle_queries(None);
                let pool = self.pool(c.queryPool)?;
                let count = c.queryCount.min(pool.count.saturating_sub(c.firstQuery));
                let (offset, size) = (c.firstQuery as u64 * 16, count as u64 * 16);
                if size > 0 {
                    let results = &pool.results.0;
                    self.work
                        .encoder()
                        .clear_buffer(results, offset, Some(size));
                }
            }
            Call::vkCmdWriteTimestamp(c) => {
                self.flush(false)?;
                let pool = self.pool(c.queryPool)?;
                self.stamp(&pool, c.query);
            }
            Call::vkCmdCopyQueryPoolResults(c) => {
                let gpu = self.gpu();
                let pool = self.pool(c.queryPool)?;
                let to = self.span(c.dstBuffer, c.dstOffset, u64::MAX)?;
                let reach = c.stride * (c.queryCount.max(1) as u64 - 1) + 16;
                to.memory.wrote(to.offset, reach.min(to.size));
                let buffer = to.memory.buffer(&gpu);
                gpu.answer(
                    self.work.encoder(),
                    &pool.results,
                    (c.firstQuery, c.queryCount),
                    (buffer, to.offset),
                    c.stride as u32,
                    c.flags,
                );
            }
            _ => {
                return Err(format!(
                    "{} in a command buffer",
                    vk::call_name(call.opcode()).unwrap_or("a call")
                ))
            }
        }
        Ok(())
    }

    fn event(&mut self, handle: u64, set: bool) -> Fail<()> {
        self.flush(false)?;
        // Everything the guest can read goes through the queue, behind what is handed over.
        self.work.submit();
        let event = self.objects.borrow().event(handle);
        event.ok_or("an event that is not there")?.put(set);
        Ok(())
    }

    fn faces(&mut self, which: u32, change: impl Fn(&mut Face)) {
        for (at, face) in self.state.moving.faces.iter_mut().enumerate() {
            if which & (1 << at) != 0 {
                change(face);
            }
        }
    }

    fn bind_vertices(
        &mut self,
        place: usize,
        buffer: u64,
        offset: u64,
        size: Option<u64>,
        stride: Option<u64>,
    ) -> Fail<()> {
        let bound = if buffer == 0 {
            None
        } else {
            Some(Vertices {
                span: self.span(buffer, offset, size.unwrap_or(u64::MAX))?,
                stride,
            })
        };
        let place = self.state.vertices.get_mut(place);
        *place.ok_or("more vertex buffers than there are")? = bound;
        Ok(())
    }

    // Passes.

    fn begin_whole(&mut self, info: &VkRenderPassBeginInfo) -> Fail<()> {
        let objects = self.objects.borrow();
        let pass = objects.render_pass(info.renderPass);
        let frame: Option<Rc<Framebuffer>> = objects.framebuffer(info.framebuffer);
        let (pass, frame) = pass.zip(frame).ok_or("a render pass that is not there")?;
        let given = crate::chained!(info.pNext, VkRenderPassAttachmentBeginInfo);
        let views = match given {
            Some(given) if frame.views.is_empty() => given
                .pAttachments
                .iter()
                .map(|view| objects.view(*view))
                .collect::<Option<Vec<_>>>()
                .ok_or("a view that is not there")?,
            _ => frame.views.clone(),
        };
        drop(objects);
        let clears = info.pClearValues.iter().flatten().map(bits).collect();
        self.whole = Some(Whole {
            pass,
            views,
            clears,
            area: rect(&info.renderArea),
            layers: frame.layers,
            subpass: 0,
        });
        self.begin_subpass()
    }

    fn begin_subpass(&mut self) -> Fail<()> {
        let whole = self
            .whole
            .as_ref()
            .ok_or("a subpass outside a render pass")?;
        let at = whole.subpass;
        let subpass = whole.pass.subpasses.get(at as usize);
        let subpass = subpass.ok_or("a subpass there is not")?.clone();
        let view = |attachment: u32| -> Fail<Rc<ImageView>> {
            let view = whole.views.get(attachment as usize).cloned();
            view.ok_or_else(|| "an attachment the framebuffer has not".into())
        };
        let slot = |attachment: u32| -> Fail<Slot> {
            let what = &whole.pass.attachments[attachment as usize];
            let clear = whole.clears.get(attachment as usize).copied();
            let clear = clear.unwrap_or_default();
            let first = whole.pass.is_first(attachment, at);
            let last = whole.pass.is_last(attachment, at);
            let load = |load| if first { load } else { Load::Keep };
            Ok(Slot {
                view: view(attachment)?,
                load: load(what.load),
                clear,
                stencil_load: load(what.stencil_load),
                stencil_clear: clear[1],
                drop: last && what.drop,
                stencil_drop: last && what.stencil_drop,
            })
        };
        let optional = |one: &Option<u32>| one.map(slot).transpose();
        let mut pass = Pass {
            colors: subpass.colors.iter().map(optional).collect::<Fail<_>>()?,
            resolves: subpass
                .resolves
                .iter()
                .map(|one| one.map(view).transpose())
                .collect::<Fail<_>>()?,
            depth: optional(&subpass.depth)?,
            depth_resolve: match subpass.depth_resolve {
                Some(one) => Some(DepthResolve {
                    to: view(one.to)?,
                    depth: one.depth,
                    stencil: one.stencil,
                }),
                None => None,
            },
            area: whole.area,
            view_mask: subpass.view_mask,
            layers: whole.layers,
            samples: 1,
        };
        // An attachment that is only read here is cleared before.
        let mut read_only = Vec::new();
        for input in &subpass.inputs {
            let drawn = subpass.colors.contains(&Some(*input)) || subpass.depth == Some(*input);
            if !drawn && whole.pass.is_first(*input, at) {
                read_only.push(slot(*input)?);
            }
        }
        for one in read_only {
            let depth = one.view.is_depth();
            let alone = Pass {
                samples: one.view.image.samples,
                colors: if depth {
                    Vec::new()
                } else {
                    vec![Some(one.clone())]
                },
                depth: depth.then_some(one),
                resolves: Vec::new(),
                depth_resolve: None,
                ..pass.clone()
            };
            self.open(alone)?;
            self.end_pass()?;
        }
        pass.samples = samples_of(&pass);
        self.open(pass)
    }

    fn begin_rendering(&mut self, info: &VkRenderingInfo) -> Fail<()> {
        const SUSPENDING: u32 = vk::RENDERING_SUSPENDING_BIT;
        const RESUMING: u32 = vk::RENDERING_RESUMING_BIT;
        let objects = self.objects.borrow();
        let suspends = info.flags & SUSPENDING != 0;
        let load = |op| {
            if info.flags & RESUMING != 0 {
                Load::Keep
            } else {
                Load::from(op)
            }
        };
        let drops = |op| !suspends && op == vk::ATTACHMENT_STORE_OP_DONT_CARE;
        let slot = |one: &VkRenderingAttachmentInfo| -> Fail<Option<Slot>> {
            if one.imageView == 0 {
                return Ok(None);
            }
            let clear = bits(&one.clearValue);
            Ok(Some(Slot {
                view: objects
                    .view(one.imageView)
                    .ok_or("a view that is not there")?,
                load: load(one.loadOp),
                clear,
                stencil_load: load(one.loadOp),
                stencil_clear: clear[1],
                drop: drops(one.storeOp),
                stencil_drop: drops(one.storeOp),
            }))
        };
        let resolve = |one: &VkRenderingAttachmentInfo| {
            let wanted = !suspends && one.resolveMode != 0 && one.imageView != 0;
            wanted.then(|| objects.view(one.resolveImageView)).flatten()
        };
        let colors = info
            .pColorAttachments
            .iter()
            .map(slot)
            .collect::<Fail<Vec<_>>>()?;
        let resolves = info.pColorAttachments.iter().map(resolve).collect();
        let (one, two) = (&info.pDepthAttachment, &info.pStencilAttachment);
        let depth = one.as_ref().map(slot).transpose()?.flatten();
        let stencil = two.as_ref().map(slot).transpose()?.flatten();
        let mut depth_resolve = None;
        for (one, is_depth) in [(one, true), (two, false)] {
            if let Some(to) = one.as_ref().and_then(resolve) {
                let kept = depth_resolve.get_or_insert(DepthResolve {
                    to,
                    depth: false,
                    stencil: false,
                });
                kept.depth |= is_depth;
                kept.stencil |= !is_depth;
            }
        }
        drop(objects);
        // The part that is not named keeps what it has.
        let depth = match (depth, stencil) {
            (Some(depth), Some(stencil)) => Some(Slot {
                stencil_load: stencil.stencil_load,
                stencil_clear: stencil.stencil_clear,
                stencil_drop: stencil.stencil_drop,
                ..depth
            }),
            (Some(depth), None) => Some(Slot {
                stencil_load: Load::Keep,
                stencil_drop: false,
                ..depth
            }),
            (None, Some(stencil)) => Some(Slot {
                load: Load::Keep,
                drop: false,
                ..stencil
            }),
            (None, None) => None,
        };
        let mut pass = Pass {
            colors,
            resolves,
            depth,
            depth_resolve,
            area: rect(&info.renderArea),
            view_mask: info.viewMask,
            layers: info.layerCount,
            samples: 1,
        };
        pass.samples = samples_of(&pass);
        self.open(pass)
    }

    fn open(&mut self, mut pass: Pass) -> Fail<()> {
        let mut sizes = pass
            .colors
            .iter()
            .flatten()
            .chain(&pass.depth)
            .map(|one| one.view.size());
        if let Some(first) = sizes.next() {
            if sizes.any(|size| size != first) {
                return Err("attachments of different sizes in one pass".into());
            }
            pass.area = meet(pass.area, [0, 0, first[0], first[1]]);
        }
        // Draws go to the first layer unless there are views; a clear goes to all of them.
        if pass.view_mask == 0 && pass.layers > 1 {
            for layer in 1..pass.layers {
                let clears =
                    |one: &Slot| one.load == Load::Clear || one.stencil_load == Load::Clear;
                if pass.colors.iter().flatten().chain(&pass.depth).any(clears) {
                    let mut only = pass.clone();
                    let fills = part_loads(&mut only);
                    self.write(&mut only, layer, 0, &fills, false)?;
                }
            }
        }
        // What is cleared in part is cleared by drawing.
        let fills = part_loads(&mut pass);
        self.ops.extend(fills);
        self.pass = Some(pass);
        Ok(())
    }

    fn end_pass(&mut self) -> Fail<()> {
        self.flush(true)?;
        let Some(pass) = self.pass.take() else {
            return Ok(());
        };
        self.settle_queries(None);
        let gpu = self.gpu();
        let views: Vec<u32> = views_of(pass.view_mask);
        for (at, to) in pass.resolves.iter().enumerate() {
            let (Some(to), Some(Some(from))) = (to, pass.colors.get(at)) else {
                continue;
            };
            if resolves_itself(&gpu, &pass, from, to) {
                continue;
            }
            let number = scalar(from.view.format);
            let samples = if number == Scalar::Float {
                Samples::Average
            } else {
                Samples::First
            };
            for view in &views {
                self.take_samples(&pass, from, to, *view, (Part::Colour(number), samples))?;
            }
        }
        if let (Some(from), Some(to)) = (&pass.depth, &pass.depth_resolve) {
            for (wanted, part) in [(to.depth, Part::Depth), (to.stencil, Part::Stencil(0))] {
                for view in views.iter().filter(|_| wanted) {
                    self.take_samples(&pass, from, &to.to, *view, (part, Samples::First))?;
                }
            }
        }
        Ok(())
    }

    fn take_samples(
        &mut self,
        pass: &Pass,
        from: &Slot,
        to: &ImageView,
        layer: u32,
        (part, samples): (Part, Samples),
    ) -> Fail<()> {
        let gpu = self.gpu();
        let source = from.view.one_layer(layer, matches!(part, Part::Stencil(_)));
        let target = to.look(Look::Drawn(layer));
        let (source, target) = source.zip(target).ok_or("an image without memory")?;
        let onto = if matches!(part, Part::Colour(_)) {
            Onto::Colour(keeping(&target, to.slice(layer)))
        } else {
            Onto::Depth(&target)
        };
        let [x, y, ..] = pass.area;
        gpu.take(
            self.work.encoder(),
            &source,
            [x, y],
            (part, samples),
            onto,
            (to.format, 1),
            pass.area,
        );
        Ok(())
    }

    /// Writes the draws gathered so far as a pass. `last`: no draw of this pass comes after.
    fn flush(&mut self, last: bool) -> Fail<()> {
        let Some(mut pass) = self.pass.take() else {
            return Ok(());
        };
        let ops = std::mem::take(&mut self.ops);
        let gpu = self.gpu();
        let clears = pass
            .colors
            .iter()
            .flatten()
            .any(|one| one.load == Load::Clear)
            || pass
                .depth
                .iter()
                .any(|one| one.load == Load::Clear || one.stencil_load == Load::Clear);
        let resolves = pass.resolves.iter().zip(&pass.colors).any(|(to, from)| {
            let both = to.as_ref().zip(from.as_ref());
            both.is_some_and(|(to, from)| resolves_itself(&gpu, &pass, from, to))
        });
        if !ops.is_empty() || (last && (clears || resolves)) {
            for view in views_of(pass.view_mask) {
                self.write(&mut pass.clone(), view, view, &ops, last)?;
            }
            // Every part of a query that these draws counted is in its result now.
            self.queries.clear();
            let slots = pass.colors.iter_mut().flatten().chain(&mut pass.depth);
            for slot in slots {
                slot.load = Load::Keep;
                slot.stencil_load = Load::Keep;
            }
        }
        self.pass = Some(pass);
        Ok(())
    }

    /// Writes one pass over one layer.
    fn write(
        &mut self,
        pass: &mut Pass,
        layer: u32,
        view: u32,
        ops: &[Op],
        last: bool,
    ) -> Fail<()> {
        let gpu = self.gpu();
        let mut hazard = self.hazard(pass, ops);
        // What reads an attachment reads it cleared.
        let reads = ops.iter().any(|op| match op {
            Op::Draw(one) => reads_any(one, &hazard.images),
            Op::Fill(_) => false,
        });
        let slots = || pass.colors.iter().flatten().chain(&pass.depth);
        let clears = |one: &Slot| one.load == Load::Clear || one.stencil_load == Load::Clear;
        if reads && slots().any(clears) {
            self.write(&mut pass.clone(), layer, view, &[], false)?;
            for slot in pass.colors.iter_mut().flatten().chain(&mut pass.depth) {
                slot.load = Load::Keep;
                slot.stencil_load = Load::Keep;
            }
        }
        // The driver's words of every draw lie in one buffer.
        let mut blocks: Vec<u8> = Vec::new();
        let mut places = Vec::with_capacity(ops.len());
        for op in ops {
            places.push(blocks.len() as u64);
            if let Op::Draw(one) = op {
                for (at, word) in one.words.iter().enumerate() {
                    let word = if at == 3 { view } else { *word };
                    blocks.extend_from_slice(&word.to_le_bytes());
                }
                blocks.resize(blocks.len().next_multiple_of(256), 0);
            }
        }
        let driver =
            (!blocks.is_empty()).then(|| self.work.filled(&blocks, B::UNIFORM | B::STORAGE));
        struct Ready {
            groups: Vec<Group>,
            back: Vec<Group>,
            rows: Vec<(wgpu::Buffer, u64)>,
            index: Option<(wgpu::Buffer, u64)>,
            args: Option<(wgpu::Buffer, u64)>,
        }
        let mut shared = HashMap::new();
        let mut ready = Vec::with_capacity(ops.len());
        for (op, place) in ops.iter().zip(&places) {
            let Op::Draw(one) = op else {
                ready.push(None);
                continue;
            };
            let block = driver.as_ref().map(|buffer| Block {
                buffer,
                offset: *place,
                size: (one.words.len() as u64 * 4).next_multiple_of(16),
            });
            let mut groups = |replay: &mut Self, variant: &Variant, hazard: &mut Hazard| {
                replay.groups(
                    (&variant.groups, &variant.stages, &one.seen),
                    &one.sets,
                    block,
                    hazard,
                    &mut shared,
                )
            };
            let front = groups(self, &one.variant, &mut hazard)?;
            let back = match &one.back {
                Some((variant, ..)) => groups(self, variant, &mut hazard)?,
                None => Vec::new(),
            };
            let rows = one
                .rows
                .iter()
                .map(|held| self.settle(held, &mut hazard))
                .collect();
            let index = one
                .index
                .as_ref()
                .map(|(held, _)| self.settle(held, &mut hazard));
            let args = match &one.args {
                Args::Indirect { from, .. } => Some(self.settle(from, &mut hazard)),
                _ => None,
            };
            ready.push(Some(Ready {
                groups: front,
                back,
                rows,
                index,
                args,
            }));
        }
        // The attachments.
        let nothing;
        let nothing_view;
        let mut views = Vec::new();
        for (at, slot) in pass.colors.iter().enumerate() {
            let Some(slot) = slot else {
                views.push(None);
                continue;
            };
            let own = slot.view.look(Look::Drawn(layer));
            let own = own.ok_or("an attachment without memory")?;
            let to = pass.resolves.get(at).and_then(Option::as_ref);
            let to = to.filter(|to| last && resolves_itself(&gpu, pass, slot, to));
            views.push(Some((own, to.and_then(|to| to.look(Look::Drawn(layer))))));
        }
        let mut colors: Vec<Option<wgpu::RenderPassColorAttachment>> = Vec::new();
        for (slot, view) in pass.colors.iter().zip(&views) {
            let (Some(slot), Some((view, resolve))) = (slot, view) else {
                colors.push(None);
                continue;
            };
            colors.push(Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: slot.view.slice(layer),
                resolve_target: resolve.as_ref(),
                ops: wgpu::Operations {
                    load: match slot.load {
                        Load::Clear => wgpu::LoadOp::Clear(colour(slot.clear, slot.view.format)),
                        Load::Any if is_all(pass, slot) => {
                            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                        }
                        _ => wgpu::LoadOp::Load,
                    },
                    store: store(last && slot.drop && is_all(pass, slot)),
                },
            }));
        }
        let depth_view = match &pass.depth {
            Some(slot) => {
                let view = slot.view.look(Look::Drawn(layer));
                Some(view.ok_or("an attachment without memory")?)
            }
            None => None,
        };
        if colors.iter().all(Option::is_none) && depth_view.is_none() {
            let [x, y, width, height] = pass.area;
            nothing = crate::objects::Owned(gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: (x + width).max(1),
                    height: (y + height).max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: pass.samples,
                dimension: wgpu::TextureDimension::D2,
                format: NOTHING,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            }));
            nothing_view = nothing.create_view(&Default::default());
            colors = vec![Some(keeping(&nothing_view, None))];
            colors[0].as_mut().expect("just made").ops.store = wgpu::StoreOp::Discard;
        }
        let depth = pass
            .depth
            .as_ref()
            .zip(depth_view.as_ref())
            .map(|(slot, view)| {
                // A depth nothing here writes may be read by the shaders at the same time.
                let writes = ops.iter().any(writes_depth) || clears(slot);
                let format = slot.view.format;
                let whole = is_all(pass, slot);
                let load = |load: Load| match load {
                    Load::Clear => Load::Clear,
                    Load::Any if whole && writes => Load::Any,
                    _ => Load::Keep,
                };
                wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: (writes && format.has_depth_aspect()).then(|| wgpu::Operations {
                        load: match load(slot.load) {
                            Load::Keep => wgpu::LoadOp::Load,
                            Load::Any => wgpu::LoadOp::Clear(0.0),
                            Load::Clear => {
                                wgpu::LoadOp::Clear(f32::from_bits(slot.clear[0]).clamp(0.0, 1.0))
                            }
                        },
                        store: store(last && slot.drop && whole && pass.depth_resolve.is_none()),
                    }),
                    stencil_ops: (writes && format.has_stencil_aspect()).then(|| {
                        wgpu::Operations {
                            load: match load(slot.stencil_load) {
                                Load::Keep => wgpu::LoadOp::Load,
                                Load::Any => wgpu::LoadOp::Clear(0),
                                Load::Clear => wgpu::LoadOp::Clear(slot.stencil_clear & 0xff),
                            },
                            store: store(
                                last && slot.stencil_drop && whole && pass.depth_resolve.is_none(),
                            ),
                        }
                    }),
                }
            });
        let counted = ops.iter().filter_map(|op| match op {
            Op::Draw(one) => one.query,
            Op::Fill(_) => None,
        });
        let most = counted.max().map_or(0, |most| most + 1);
        let counted = (most > 0).then(|| {
            gpu.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: None,
                ty: wgpu::QueryType::Occlusion,
                count: most,
            })
        });
        let fills: Vec<_> = ops.iter().map(|op| fill_of(&gpu, pass, op)).collect();
        let mut out = self
            .work
            .encoder()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &colors,
                depth_stencil_attachment: depth,
                occlusion_query_set: counted.as_ref(),
                ..Default::default()
            });
        let [_, _, width, height] = pass.area;
        let (right, low) = (pass.area[0] + width, pass.area[1] + height);
        let whole = pass_size(pass).unwrap_or([right.max(1), low.max(1)]);
        let mut counting = None;
        for ((op, ready), fills) in ops.iter().zip(&ready).zip(&fills) {
            let query = match op {
                Op::Draw(one) => one.query,
                Op::Fill(_) => None,
            };
            if query != counting {
                if counting.is_some() {
                    out.end_occlusion_query();
                }
                if let Some(query) = query {
                    out.begin_occlusion_query(query);
                }
                counting = query;
            }
            match op {
                Op::Fill(fill) => {
                    out.set_viewport(0.0, 0.0, whole[0] as f32, whole[1] as f32, 0.0, 1.0);
                    let [x, y, width, height] = fill.area;
                    out.set_scissor_rect(x, y, width, height);
                    for (pipeline, group) in fills {
                        out.set_pipeline(pipeline);
                        out.set_stencil_reference(fill.stencil.unwrap_or(0) & 0xff);
                        out.set_bind_group(0, group, &[]);
                        out.draw(0..3, 0..1);
                    }
                }
                Op::Draw(one) => {
                    let Some(ready) = ready else { continue };
                    let [x, y, width, height, near, far] = one.viewport;
                    out.set_viewport(x, y, width, height, near, far);
                    let [x, y, width, height] = one.scissor;
                    out.set_scissor_rect(x, y, width, height);
                    out.set_blend_constant(one.blend);
                    for (at, (buffer, offset)) in ready.rows.iter().enumerate() {
                        out.set_vertex_buffer(at as u32, buffer.slice(*offset..));
                    }
                    if let (Some((buffer, offset)), Some((_, format))) = (&ready.index, &one.index)
                    {
                        out.set_index_buffer(buffer.slice(*offset..), *format);
                    }
                    let set = |out: &mut wgpu::RenderPass, front: bool| {
                        let (variant, groups, reference) = match (&one.back, front) {
                            (Some((variant, reference, _)), false) => {
                                (variant, &ready.back, *reference)
                            }
                            _ => (&one.variant, &ready.groups, one.reference),
                        };
                        out.set_pipeline(&variant.pipeline);
                        out.set_stencil_reference(reference & 0xff);
                        for (at, (group, offsets)) in groups.iter().enumerate() {
                            out.set_bind_group(at as u32, group, offsets);
                        }
                    };
                    set(&mut out, true);
                    match (&one.back, &one.args) {
                        (
                            Some((.., true)),
                            Args::Indexed {
                                first,
                                count,
                                base,
                                first_instance,
                                instances,
                            },
                        ) => {
                            for instance in *first_instance..first_instance + instances {
                                for at in (*first..first + count / 3 * 3).step_by(3) {
                                    for front in [true, false] {
                                        set(&mut out, front);
                                        out.draw_indexed(at..at + 3, *base, instance..instance + 1);
                                    }
                                }
                            }
                        }
                        (back, args) => {
                            issue(&mut out, args, ready.args.as_ref());
                            if back.is_some() {
                                set(&mut out, false);
                                issue(&mut out, args, ready.args.as_ref());
                            }
                        }
                    }
                }
            }
        }
        if counting.is_some() {
            out.end_occlusion_query();
        }
        drop(out);
        if let Some(set) = &counted {
            self.settle_queries(Some((set, most)));
        }
        Ok(())
    }

    /// Adds what a pass counted to its queries' results; without one, queries that have ended
    /// get an answer of nothing more.
    fn settle_queries(&mut self, counted: Option<(&wgpu::QuerySet, u32)>) {
        if self.queries.is_empty() {
            return;
        }
        let gpu = self.gpu();
        let size = self.queries.len() as u64 * 8;
        let parts = self.work.temporary(size, B::QUERY_RESOLVE | B::STORAGE);
        if let Some((set, count)) = counted {
            self.work
                .encoder()
                .resolve_query_set(set, 0..count, &parts, 0);
        }
        // Each pool's own, in one go.
        let mut left: Vec<(usize, Rc<QueryPool>, u32)> = Vec::new();
        for (at, (pool, query)) in self.queries.iter().enumerate() {
            left.push((at, pool.clone(), *query));
        }
        while let Some((_, pool, _)) = left.first() {
            let pool = pool.clone();
            let mut which = vec![u32::MAX; self.queries.len()];
            left.retain(|(at, other, query)| {
                let same = Rc::ptr_eq(other, &pool);
                if same {
                    which[*at] = *query;
                }
                !same
            });
            gpu.gather(self.work.encoder(), &parts, &which, &pool.results);
        }
        if counted.is_none() {
            self.queries.clear();
        }
    }

    fn stamp(&mut self, pool: &Rc<QueryPool>, query: u32) {
        let gpu = self.gpu();
        let set = gpu.device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: 1,
        });
        // A pass with nothing in it, which is where WebGPU looks at its clock.
        self.work
            .encoder()
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: None,
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &set,
                    beginning_of_pass_write_index: None,
                    end_of_pass_write_index: Some(0),
                }),
            });
        let part = self.work.temporary(8, B::QUERY_RESOLVE | B::STORAGE);
        self.work.encoder().resolve_query_set(&set, 0..1, &part, 0);
        gpu.gather(
            self.work.encoder(),
            &part,
            &[query | 1 << 31],
            &pool.results,
        );
    }

    fn clear_attachments(&mut self, all: &[VkClearAttachment], rects: &[VkClearRect]) -> Fail<()> {
        let Some(pass) = &self.pass else {
            return Ok(());
        };
        let pass = pass.clone();
        for one in rects {
            let area = meet(rect(&one.rect), pass.area);
            if area[2] == 0 || area[3] == 0 {
                continue;
            }
            let mut fills = Vec::new();
            for what in all {
                let value = bits(&what.clearValue);
                let colour = what.aspectMask & vk::IMAGE_ASPECT_COLOR_BIT != 0;
                let named = |bit| what.aspectMask & bit != 0;
                let there = if colour {
                    matches!(
                        pass.colors.get(what.colorAttachment as usize),
                        Some(Some(_))
                    )
                } else {
                    pass.depth.is_some()
                };
                if !there {
                    continue;
                }
                fills.push(Op::Fill(Fill {
                    colour: colour.then_some((what.colorAttachment, value)),
                    depth: named(vk::IMAGE_ASPECT_DEPTH_BIT)
                        .then(|| f32::from_bits(value[0]).clamp(0.0, 1.0)),
                    stencil: named(vk::IMAGE_ASPECT_STENCIL_BIT).then_some(value[1]),
                    area,
                }));
            }
            let first = one.baseArrayLayer;
            if pass.view_mask == 0 && first + one.layerCount > 1 {
                // The other layers are cleared in passes of their own.
                self.flush(false)?;
                for layer in first.max(1)..first + one.layerCount {
                    let mut only = pass.clone();
                    for slot in only.colors.iter_mut().flatten().chain(&mut only.depth) {
                        slot.load = Load::Keep;
                        slot.stencil_load = Load::Keep;
                    }
                    self.write(&mut only, layer, 0, &fills, false)?;
                }
            }
            if first == 0 {
                self.ops.append(&mut fills);
            }
        }
        Ok(())
    }

    // Draws.

    async fn draw(&mut self, what: What) -> Fail<()> {
        let pipeline = self
            .state
            .graphics
            .clone()
            .ok_or("a draw without a pipeline")?;
        let pass = self.pass.as_ref().ok_or("a draw outside a render pass")?;
        // Without a picture nothing is left of a draw: no vertex shader stores.
        if pipeline.discard {
            return Ok(());
        }
        let moving = &self.state.moving;
        let area = meet(rect(&moving.scissor), pass.area);
        let empty = moving.viewport.width <= 0.0 || moving.viewport.height == 0.0;
        if area[2] == 0 || area[3] == 0 || empty {
            return Ok(());
        }
        if let What::Plain(PlainDraw { vertices: 0, .. })
        | What::Plain(PlainDraw { instances: 0, .. })
        | What::Indexed(IndexedDraw { indices: 0, .. })
        | What::Indexed(IndexedDraw { instances: 0, .. }) = &what
        {
            return Ok(());
        }
        let triangles = moving.topology >= vk::PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
        let sides = self.sides(&pipeline, triangles);
        let fan = moving.topology == vk::PRIMITIVE_TOPOLOGY_TRIANGLE_FAN;
        let by_triangle = matches!(sides, Sides::Apart { ordered: true, .. });
        if let What::Indirect {
            from,
            count,
            stride,
            indexed,
            counted,
        } = &what
        {
            if fan || by_triangle {
                // How many triangles there are must be known to write them down.
                for one in self
                    .read_draws(from, *count, *stride, *indexed, counted.as_ref())
                    .await?
                {
                    self.draw_one(&pipeline, one, area, &sides)?;
                }
                return Ok(());
            }
        }
        self.draw_one(&pipeline, what, area, &sides)
    }

    /// The draws an indirect one stands for, once the GPU has written them.
    async fn read_draws(
        &mut self,
        from: &Span,
        count: u32,
        stride: u32,
        indexed: bool,
        counted: Option<&Span>,
    ) -> Fail<Vec<What>> {
        let gpu = self.gpu();
        self.flush(false)?;
        self.work.submit();
        let lost = || "the GPU went away".to_string();
        let word = |bytes: &[u8], at: usize| {
            let four = bytes.get(at..at + 4).and_then(|four| four.try_into().ok());
            u32::from_le_bytes(four.unwrap_or_default())
        };
        let mut count = count;
        if let Some(span) = counted {
            let read = gpu.read(span.memory.buffer(&gpu), span.offset, 4).await;
            count = count.min(word(&read.ok_or_else(lost)?, 0));
        }
        let size = if indexed { 20 } else { 16 };
        if count == 0 {
            return Ok(Vec::new());
        }
        let reach = ((count - 1) as u64 * stride as u64 + size).min(from.size);
        let read = gpu.read(from.memory.buffer(&gpu), from.offset, reach).await;
        let bytes = read.ok_or_else(lost)?;
        let mut out = Vec::new();
        for nth in 0..count as usize {
            let at = |word_at: usize| word(&bytes, nth * stride as usize + word_at * 4);
            let one = if indexed {
                What::Indexed(IndexedDraw {
                    indices: at(0),
                    instances: at(1),
                    first_index: at(2),
                    base_vertex: at(3) as i32,
                    first_instance: at(4),
                })
            } else {
                What::Plain(PlainDraw {
                    vertices: at(0),
                    instances: at(1),
                    first_vertex: at(2),
                    first_instance: at(3),
                })
            };
            if at(0) > 0 && at(1) > 0 {
                out.push(one);
            }
        }
        Ok(out)
    }

    /// How the two sides of triangles meet the stencil.
    fn sides(&self, pipeline: &GraphicsPipeline, triangles: bool) -> Sides {
        let moving = &self.state.moving;
        let format = pipeline.targets.depth;
        if !moving.stencil_test || !format.is_some_and(|one| one.has_stencil_aspect()) {
            return Sides::None;
        }
        let faces = moving.faces;
        let one = |face: Face| Sides::Same([face; 2]);
        if !triangles || moving.cull == vk::CULL_MODE_BACK_BIT {
            return one(faces[0]);
        }
        if moving.cull == vk::CULL_MODE_FRONT_BIT {
            return one(faces[1]);
        }
        if same_masks(&faces) {
            return Sides::Same(faces);
        }
        let draws = pipeline.draws_colour() || (moving.depth_test && moving.depth_write);
        Sides::Apart {
            faces,
            ordered: order_shows(&faces, draws),
        }
    }

    fn draw_one(
        &mut self,
        pipeline: &Rc<GraphicsPipeline>,
        what: What,
        area: [u32; 4],
        sides: &Sides,
    ) -> Fail<()> {
        let gpu = self.gpu();
        let (seen, stages) = self.seen_by_draws(pipeline)?;
        let moving = self.state.moving.clone();
        let (topology, strip) = match moving.topology {
            vk::PRIMITIVE_TOPOLOGY_POINT_LIST => (PrimitiveTopology::PointList, false),
            vk::PRIMITIVE_TOPOLOGY_LINE_LIST => (PrimitiveTopology::LineList, false),
            vk::PRIMITIVE_TOPOLOGY_LINE_STRIP => (PrimitiveTopology::LineStrip, true),
            vk::PRIMITIVE_TOPOLOGY_TRIANGLE_LIST => (PrimitiveTopology::TriangleList, false),
            vk::PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP => (PrimitiveTopology::TriangleStrip, true),
            vk::PRIMITIVE_TOPOLOGY_TRIANGLE_FAN => (PrimitiveTopology::TriangleList, false),
            _ => return Err("primitives with neighbours".into()),
        };
        let ordered = matches!(sides, Sides::Apart { ordered: true, .. });
        let fan = moving.topology == vk::PRIMITIVE_TOPOLOGY_TRIANGLE_FAN;
        let to_list = fan || ordered;
        let (rows, buffers) = self.vertices(pipeline, &stages, &what)?;
        let mut topology = topology;
        let mut index = None;
        let args = match what {
            What::Plain(one) if to_list => {
                let strips = topology == PrimitiveTopology::TriangleStrip;
                topology = PrimitiveTopology::TriangleList;
                let (buffer, count) = if fan || strips {
                    gpu.counted_triangles(one.vertices, fan)
                } else {
                    let all = (0..one.vertices).flat_map(u32::to_le_bytes);
                    (gpu.filled(&all.collect::<Vec<_>>(), B::INDEX), one.vertices)
                };
                if count == 0 {
                    return Ok(());
                }
                index = Some((Held::Own(self.work.keep(buffer)), IndexFormat::Uint32));
                Args::Indexed {
                    first: 0,
                    count,
                    base: one.first_vertex as i32,
                    first_instance: one.first_instance,
                    instances: one.instances,
                }
            }
            What::Plain(one) => Args::Plain {
                first: one.first_vertex,
                count: one.vertices,
                first_instance: one.first_instance,
                instances: one.instances,
            },
            What::Indexed(one) => {
                let (span, size) = self.indices()?;
                let direct = |first, count| Args::Indexed {
                    first,
                    count,
                    base: one.base_vertex,
                    first_instance: one.first_instance,
                    instances: one.instances,
                };
                let strips = topology == PrimitiveTopology::TriangleStrip;
                if fan || (ordered && strips) {
                    topology = PrimitiveTopology::TriangleList;
                    let buffer = span.memory.buffer(&gpu).clone();
                    let (made, count) = gpu.triangles(
                        self.before_pass(),
                        (&buffer, span.offset),
                        (one.first_index, one.indices),
                        size,
                        (pipeline.restart, fan),
                    );
                    if count == 0 {
                        return Ok(());
                    }
                    index = Some((Held::Own(self.work.keep(made)), IndexFormat::Uint32));
                    direct(0, count)
                } else {
                    let base = Some(one.base_vertex);
                    index = Some(self.index_as_it_is(pipeline, strip, span, size, base)?);
                    direct(one.first_index, one.indices)
                }
            }
            What::Indirect {
                from,
                count,
                stride,
                indexed,
                counted,
            } => {
                if indexed {
                    let (span, size) = self.indices()?;
                    index = Some(self.index_as_it_is(pipeline, strip, span, size, None)?);
                }
                let words = if indexed { 5 } else { 4 };
                let (from, stride) = match counted {
                    Some(span) => {
                        let (arguments, number) = (
                            from.memory.buffer(&gpu).clone(),
                            span.memory.buffer(&gpu).clone(),
                        );
                        let made = gpu.counted(
                            self.before_pass(),
                            (&arguments, from.offset),
                            (&number, span.offset),
                            (stride, words, count),
                        );
                        (Held::Own(self.work.keep(made)), words * 4)
                    }
                    None => (Held::Guest(from), stride),
                };
                Args::Indirect {
                    from,
                    count,
                    stride,
                    indexed,
                }
            }
        };
        let strip = match (&index, topology) {
            (
                Some((_, format)),
                PrimitiveTopology::TriangleStrip | PrimitiveTopology::LineStrip,
            ) => Some(*format),
            _ => None,
        };
        let cull = match moving.cull {
            vk::CULL_MODE_FRONT_BIT => Some(wgpu::Face::Front),
            vk::CULL_MODE_BACK_BIT => Some(wgpu::Face::Back),
            0 => None,
            _ if moving.topology >= vk::PRIMITIVE_TOPOLOGY_TRIANGLE_LIST => return Ok(()),
            _ => None,
        };
        let depth = if moving.depth_test {
            (moving.depth_write, moving.depth_compare)
        } else {
            (false, vk::COMPARE_OP_ALWAYS)
        };
        let bias = if pipeline.bias {
            // A part of a step is a step: WebGPU counts them whole.
            let whole = moving.bias[0].abs().ceil().copysign(moving.bias[0]);
            [whole, moving.bias[1], moving.bias[2]].map(f32::to_bits)
        } else {
            [0; 3]
        };
        let no_reference = |faces: [Face; 2]| {
            faces.map(|face| Face {
                reference: 0,
                ..face
            })
        };
        let key = |stencil: Option<[Face; 2]>, cull| Key {
            seen: (*seen).clone(),
            topology,
            strip,
            cull,
            front: moving.front,
            depth,
            stencil: stencil.map(no_reference),
            bias,
            rows: rows.clone(),
        };
        let (variant, reference, back) = match sides {
            Sides::None => (pipeline.variant(&gpu, key(None, cull))?, 0, None),
            Sides::Same(faces) => (
                pipeline.variant(&gpu, key(Some(*faces), cull))?,
                faces[0].reference,
                None,
            ),
            Sides::Apart { faces, ordered } => {
                let front = key(Some([faces[0]; 2]), Some(wgpu::Face::Back));
                let back = key(Some([faces[1]; 2]), Some(wgpu::Face::Front));
                (
                    pipeline.variant(&gpu, front)?,
                    faces[0].reference,
                    Some((pipeline.variant(&gpu, back)?, faces[1].reference, *ordered)),
                )
            }
        };
        let (port, turned) = viewport(&moving.viewport);
        let mut words = self.words(pipeline.layout.interface.infos, &seen, 0);
        for (at, value) in turned.into_iter().enumerate() {
            words[at] = value.to_bits();
        }
        for one in &stages.bound {
            if let UsedKind::Storage {
                read_only: false, ..
            } = one.kind
            {
                if let Some(span) = bound_span(&self.state.sets[0], one).0 {
                    span.wrote();
                }
            }
        }
        let query = self.open_query.clone().map(|(pool, query)| {
            let same = self
                .queries
                .last()
                .is_some_and(|(other, number)| Rc::ptr_eq(other, &pool) && *number == query);
            if !same || self.ops.is_empty() {
                self.queries.push((pool, query));
            }
            self.queries.len() as u32 - 1
        });
        let blend = moving.blend.map(f64::from);
        let [r, g, b, a] = if pipeline.alpha_constant {
            [blend[3]; 4]
        } else {
            blend
        };
        self.ops.push(Op::Draw(Box::new(Draw {
            variant,
            reference,
            back,
            seen,
            sets: self.state.sets[0].clone(),
            words,
            rows: buffers,
            index,
            args,
            viewport: port,
            scissor: area,
            blend: wgpu::Color { r, g, b, a },
            query,
        })));
        Ok(())
    }

    /// Where commands go that are to run before the pass being gathered. Nothing of it is
    /// written yet, so that is simply next.
    fn before_pass(&mut self) -> &mut wgpu::CommandEncoder {
        self.work.encoder()
    }

    fn indices(&self) -> Fail<(Span, u32)> {
        let bound = self.state.index.clone();
        bound.ok_or_else(|| "a draw without its indices".into())
    }

    /// The indices for a draw that takes them as they are. A strip of WebGPU's always starts
    /// anew at the largest index, so one of 16 bits that does not is made of 32.
    fn index_as_it_is(
        &mut self,
        pipeline: &GraphicsPipeline,
        strip: bool,
        span: Span,
        size: u32,
        base: Option<i32>,
    ) -> Fail<(Held, IndexFormat)> {
        let format = if size == 2 {
            IndexFormat::Uint16
        } else {
            IndexFormat::Uint32
        };
        if !strip || pipeline.restart || size == 4 {
            return Ok((Held::Guest(span), format));
        }
        // Where there is no vertex for it, no index is the largest.
        let there = pipeline
            .bindings
            .iter()
            .filter(|one| !one.instances)
            .any(|one| {
                let bound = self.state.vertices.get(one.binding as usize);
                let Some(Some(bound)) = bound else {
                    return false;
                };
                let stride = self.stride(pipeline, one, bound);
                let first = 65535 + i64::from(base.unwrap_or(0));
                stride > 0 && base.is_some() && (bound.span.size / stride) as i64 <= first
            });
        if there {
            return Ok((Held::Guest(span), format));
        }
        let gpu = self.gpu();
        let count = span.size / 2;
        let wide = self.work.temporary(count * 4, B::STORAGE | B::INDEX);
        let from = span.memory.buffer(&gpu).clone();
        let rows = Bytes {
            from_row: 2,
            from_layer: 0,
            to_row: 4,
            to_layer: count as u32 * 4,
            bytes: 2,
            rows: count as u32,
            layers: 1,
        };
        gpu.restride(self.before_pass(), (&from, span.offset), (&wide, 0), rows);
        Ok((Held::Own(wide), IndexFormat::Uint32))
    }

    fn stride(&self, pipeline: &GraphicsPipeline, one: &VertexBinding, bound: &Vertices) -> u64 {
        let moves = pipeline
            .dynamic
            .contains(&vk::DYNAMIC_STATE_VERTEX_INPUT_BINDING_STRIDE);
        match bound.stride {
            Some(stride) if moves => stride,
            _ => one.stride as u64,
        }
    }

    /// The vertex buffers of a draw. What WebGPU does not take as it lies, because of where it
    /// lies or because there are more buffers than it has, is laid out anew.
    fn vertices(
        &mut self,
        pipeline: &GraphicsPipeline,
        stages: &Stages,
        what: &What,
    ) -> Fail<(Vec<Rows>, Vec<Held>)> {
        let gpu = self.gpu();
        let most = gpu.limits.max_vertex_buffer_array_stride as u64;
        let read = |location| {
            stages
                .first
                .about
                .inputs
                .iter()
                .any(|one| one.location == location)
        };
        let mut as_they_are = Vec::new();
        let mut anew: [Vec<Moved>; 2] = Default::default();
        let mut all = Vec::new();
        for one in &pipeline.bindings {
            let attributes: Vec<_> = one.attributes.iter().filter(|one| read(one.2)).collect();
            if attributes.is_empty() {
                continue;
            }
            let bound = self
                .state
                .vertices
                .get(one.binding as usize)
                .cloned()
                .flatten();
            let bound = bound.ok_or("a draw without its vertices")?;
            let stride = self.stride(pipeline, one, &bound);
            let fits = stride.is_multiple_of(4)
                && stride <= most
                && bound.span.offset.is_multiple_of(4)
                && attributes.iter().all(|(format, offset, _)| {
                    let end = *offset as u64 + format.size();
                    (*offset as u64).is_multiple_of(format.size().min(4))
                        && end <= if stride == 0 { most } else { stride }
                });
            let attributes = attributes.into_iter().copied().collect();
            all.push((
                Moved {
                    span: bound.span,
                    stride,
                    attributes,
                },
                one.instances,
                fits,
            ));
        }
        let room = gpu.limits.max_vertex_buffers as usize;
        let needs = |all: &[(Moved, bool, bool)]| {
            let own = |instances| all.iter().any(|one| one.1 == instances && !one.2) as usize;
            all.iter().filter(|one| one.2).count() + own(false) + own(true)
        };
        while needs(&all) > room {
            let last = all.iter_mut().rev().find(|one| one.2);
            last.ok_or("more vertex buffers than there are")?.2 = false;
        }
        for (one, instances, fits) in all {
            if fits {
                as_they_are.push((one, instances));
            } else {
                anew[usize::from(instances)].push(one);
            }
        }
        let mut rows = Vec::new();
        let mut buffers = Vec::new();
        for (one, instances) in as_they_are {
            let attributes = one.attributes.iter();
            rows.push(Rows {
                stride: one.stride,
                instances,
                attributes: attributes
                    .map(|(f, o, l)| (*f, u64::from(*o), *l))
                    .collect(),
            });
            buffers.push(Held::Guest(one.span));
        }
        for (all, instances) in anew.into_iter().zip([false, true]) {
            if all.is_empty() {
                continue;
            }
            let range = match (what, instances) {
                (What::Plain(one), false) => Some((one.first_vertex, one.vertices)),
                (What::Plain(one), true) => Some((one.first_instance, one.instances)),
                (What::Indexed(one), true) => Some((one.first_instance, one.instances)),
                _ => None,
            };
            let (row, held) = self.lay_out(&all, range, instances)?;
            rows.push(row);
            buffers.push(held);
        }
        Ok((rows, buffers))
    }

    fn lay_out(
        &mut self,
        all: &[Moved],
        range: Option<(u32, u32)>,
        instances: bool,
    ) -> Fail<(Rows, Held)> {
        let gpu = self.gpu();
        let still = all.iter().all(|one| one.stride == 0);
        // Without a range it is every row there is.
        let there = all.iter().filter(|one| one.stride > 0).map(|one| {
            let end = |(format, offset, _): &(wgpu::VertexFormat, u32, u32)| {
                *offset as u64 + format.size()
            };
            let end = one.attributes.iter().map(end).max().unwrap_or(0);
            match one.span.size.checked_sub(end) {
                Some(left) => left / one.stride + 1,
                None => 0,
            }
        });
        let there = there.max().unwrap_or(1) as u32;
        let (first, count) = if still {
            (0, 1)
        } else {
            range.unwrap_or((0, there))
        };
        let mut attributes = Vec::new();
        let mut stride = 0u64;
        for one in all {
            for (format, _, location) in &one.attributes {
                attributes.push((*format, stride, *location));
                stride = (stride + format.size()).next_multiple_of(4);
            }
        }
        let size = (first as u64 + count as u64) * stride;
        if size > gpu.limits.max_storage_buffer_binding_size {
            return Err("more vertices than fit into a buffer once they are laid out".into());
        }
        let made = self.work.temporary(size, B::STORAGE | B::VERTEX);
        let mut places = attributes.iter();
        for one in all {
            let from = one.span.memory.buffer(&gpu).clone();
            for (format, offset, _) in &one.attributes {
                let place = places.next().map_or(0, |(_, place, _)| *place);
                let source = one.span.offset + *offset as u64 + first as u64 * one.stride;
                let bytes = format.size() as u32;
                let rows = Bytes {
                    from_row: one.stride as u32,
                    from_layer: 0,
                    to_row: stride as u32,
                    to_layer: (count as u64 * stride) as u32,
                    bytes,
                    rows: count,
                    layers: 1,
                };
                let target = first as u64 * stride + place;
                gpu.restride(self.before_pass(), (&from, source), (&made, target), rows);
            }
        }
        Ok((
            Rows {
                stride: if still { 0 } else { stride },
                instances,
                attributes,
            },
            Held::Own(made),
        ))
    }

    /// The driver's words, but for those of the draw or the dispatch itself.
    fn words(&self, infos: u32, seen: &Seen, side: usize) -> Vec<u32> {
        let mut words = vec![0; (DRIVER_INFO + infos) as usize];
        words[DRIVER_FIXED as usize..DRIVER_INFO as usize].copy_from_slice(&self.state.push);
        let layout = match side {
            0 => self.state.graphics.as_ref().map(|one| &one.layout),
            _ => self.state.compute.as_ref().map(|one| &one.layout),
        };
        let Some(layout) = layout else {
            return words;
        };
        for (set, binding, element) in &seen.special {
            let sets = layout.interface.sets.get(*set as usize);
            let place = sets.and_then(|all| all.get(binding));
            let bound = self.state.sets[side]
                .get(*set as usize)
                .and_then(Option::as_ref);
            let (Some(place), Some(bound)) = (place, bound) else {
                continue;
            };
            let at = (DRIVER_INFO + place.info + element * INFO_WORDS) as usize;
            if let Descriptor::Image { view, sampler } = bound.set.get(*binding, *element) {
                words[at] = view.map_or(IDENTITY, |view| view.swizzle);
                if let Some(sampler) = sampler {
                    words[at + 1..at + 5].copy_from_slice(&sampler.words);
                }
            }
        }
        words
    }

    fn seen_by_draws(&mut self, pipeline: &GraphicsPipeline) -> Fail<(Rc<Seen>, Rc<Stages>)> {
        if let Some(known) = &self.state.seen[0] {
            return Ok(known.clone());
        }
        let gpu = self.gpu();
        let plain = pipeline.stages(&gpu, &[])?;
        let seen = Rc::new(look_at(&gpu, &plain, &self.state.sets[0]));
        let stages = pipeline.stages(&gpu, &seen.special)?;
        self.state.seen[0] = Some((seen.clone(), stages.clone()));
        Ok((seen, stages))
    }

    /// What a pass writes: the buffers and images its shaders store to, and its attachments.
    fn hazard(&self, pass: &Pass, ops: &[Op]) -> Hazard {
        let mut out = Hazard::default();
        for op in ops {
            if let Op::Draw(one) = op {
                out.add(&one.variant.stages, &one.sets);
            }
        }
        for slot in pass.colors.iter().flatten() {
            out.images.push(slot.view.clone());
        }
        if let Some(slot) = &pass.depth {
            let clears = slot.load == Load::Clear || slot.stencil_load == Load::Clear;
            if clears || ops.iter().any(writes_depth) {
                out.images.push(slot.view.clone());
            }
        }
        out
    }

    /// Where bytes are for a pass that does not write them.
    fn settle(&mut self, held: &Held, hazard: &mut Hazard) -> (wgpu::Buffer, u64) {
        let span = match held {
            Held::Own(buffer) => return (buffer.clone(), 0),
            Held::Guest(span) => span,
        };
        let gpu = self.gpu();
        let buffer = span.memory.buffer(&gpu);
        let memory = Rc::as_ptr(&span.memory);
        if !hazard.memories.contains(&memory) {
            return (buffer.clone(), span.offset);
        }
        let key = (memory, span.offset, span.size);
        if let Some(copy) = hazard.copies.get(&key) {
            return (copy.clone(), 0);
        }
        // As they are before the pass, which is what a read that nothing orders may see.
        let size = span.size.next_multiple_of(4);
        let copy = self.work.temporary(size, crate::gpu::MEMORY);
        self.work
            .copy_bytes((buffer, span.offset), (&copy, 0), size);
        hazard.copies.insert(key, copy.clone());
        (copy, 0)
    }

    fn picture(&mut self, view: &Rc<ImageView>, hazard: &mut Hazard) -> Rc<ImageView> {
        if !hazard.images.iter().any(|one| one.overlaps(view)) {
            return view.clone();
        }
        if let Some(copy) = hazard.pictures.get(&Rc::as_ptr(view)) {
            return copy.clone();
        }
        let copy = self.work.duplicate(&view.image, view.level, view.levels);
        let copy = Rc::new(view.of(copy));
        hazard.pictures.insert(Rc::as_ptr(view), copy.clone());
        copy
    }

    fn groups(
        &mut self,
        (groups, stages, seen): (&Groups, &Stages, &Seen),
        sets: &Sets,
        block: Option<Block<'_>>,
        hazard: &mut Hazard,
        shared: &mut HashMap<(u64, *const crate::objects::GroupLayout), wgpu::BindGroup>,
    ) -> Fail<Vec<Group>> {
        let gpu = self.gpu();
        let mut out = Vec::with_capacity(groups.all.len());
        for (at, layout) in groups.all.iter().enumerate() {
            let bound: Vec<&Bound> = groups.bound[at]
                .iter()
                .map(|one| &stages.bound[*one])
                .collect();
            let set = sets.get(at).and_then(Option::as_ref);
            if !bound.is_empty() && set.is_none() {
                return Err(format!(
                    "a pipeline that uses set {at}, which nothing bound"
                ));
            }
            let has_driver = at as u32 == DRIVER_GROUP && !groups.drivers.is_empty();
            // Offsets that move, in the order of the bindings' numbers.
            let mut offsets = Vec::new();
            let mut copied = false;
            let mut buffers: Vec<Option<(wgpu::Buffer, u64, u64)>> = Vec::new();
            let mut views: Vec<Option<wgpu::TextureView>> = Vec::new();
            let mut samplers: Vec<Option<wgpu::Sampler>> = Vec::new();
            let key = GroupKey {
                layout: Rc::as_ptr(layout),
                from: bound
                    .iter()
                    .map(|one| (one.binding, one.element, one.plane))
                    .collect(),
            };
            for one in &bound {
                let (mut buffer, mut view, mut sampler) = (None, None, None);
                match &one.kind {
                    UsedKind::Uniform { bytes } | UsedKind::Storage { bytes, .. } => {
                        let (span, moves) = bound_span(sets, one);
                        let span = span.ok_or_else(|| missing(one))?;
                        let written = matches!(
                            one.kind,
                            UsedKind::Storage {
                                read_only: false,
                                ..
                            }
                        );
                        let uniform = matches!(one.kind, UsedKind::Uniform { .. });
                        let most = if uniform {
                            gpu.limits.max_uniform_buffer_binding_size
                        } else {
                            gpu.limits.max_storage_buffer_binding_size
                        };
                        let (held, offset) = if written {
                            (span.memory.buffer(&gpu).clone(), span.offset)
                        } else {
                            self.settle(&Held::Guest(span.clone()), hazard)
                        };
                        let own = held != *span.memory.buffer(&gpu);
                        copied |= own;
                        let least = u64::from(*bytes).max(4);
                        let room = held.size() - offset;
                        let size = span.size.next_multiple_of(4).max(least).min(room).min(most);
                        let size = if uniform { size } else { size & !3 };
                        match moves {
                            Some(_) if own => {
                                offsets.push(0);
                                buffer = Some((held, offset, size));
                            }
                            Some(moved) => {
                                offsets.push(moved);
                                buffer = Some((held, offset - u64::from(moved), size));
                            }
                            None => buffer = Some((held, offset, size)),
                        }
                    }
                    UsedKind::Texture { dimension, .. } => {
                        let found = bound_image(sets, one).0.ok_or_else(|| missing(one))?;
                        let own = self.picture(&found, hazard);
                        copied |= !Rc::ptr_eq(&own, &found);
                        let look =
                            Look::Shader(view_dimension(*dimension), one.plane, own.is_stencil());
                        view = Some(own.look(look).ok_or("an image without memory")?);
                    }
                    UsedKind::Image { dimension, .. } => {
                        let found = bound_image(sets, one).0.ok_or_else(|| missing(one))?;
                        let look = Look::Stored(view_dimension(*dimension));
                        view = Some(found.look(look).ok_or("an image without memory")?);
                    }
                    UsedKind::Sampler { .. } => {
                        let found = bound_image(sets, one).1.ok_or_else(|| missing(one))?;
                        let element = (one.set, one.binding, one.element);
                        sampler = Some(if is_plain(stages, seen, element) {
                            found.nearest(&gpu).clone()
                        } else {
                            found.plain.clone()
                        });
                    }
                }
                buffers.push(buffer);
                views.push(view);
                samplers.push(sampler);
            }
            if has_driver && groups.driver_moves {
                if let Some(block) = &block {
                    // Only the uniform one moves; a storage buffer is bound where it lies.
                    if groups.drivers.contains(&crate::shader::DRIVER_BINDING) {
                        offsets.push(block.offset as u32);
                    }
                }
            }
            let keeps = !copied && !has_driver;
            if let (true, Some(set)) = (keeps, set) {
                let known = set.set.groups.borrow();
                if let Some((_, group)) = known.iter().find(|(other, _)| *other == key) {
                    out.push((group.clone(), offsets));
                    continue;
                }
            }
            // The driver's group alone is one for a whole pass where its offset moves.
            let one_for_all = has_driver
                && bound.is_empty()
                && groups.driver_moves
                && !groups
                    .drivers
                    .contains(&crate::shader::STORED_DRIVER_BINDING);
            // The words of a draw are as many as its pipeline layout has images and samplers.
            let shared_key = (block.map_or(0, |one| one.size), Rc::as_ptr(layout));
            if one_for_all {
                if let Some(group) = shared.get(&shared_key) {
                    out.push((group.clone(), offsets));
                    continue;
                }
            }
            let mut entries = Vec::with_capacity(layout.entries.len());
            for (nth, one) in bound.iter().enumerate() {
                let resource = if let Some((buffer, offset, size)) = &buffers[nth] {
                    wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer,
                        offset: *offset,
                        size: std::num::NonZeroU64::new(*size),
                    })
                } else if let Some(view) = &views[nth] {
                    wgpu::BindingResource::TextureView(view)
                } else if let Some(sampler) = &samplers[nth] {
                    wgpu::BindingResource::Sampler(sampler)
                } else {
                    return Err(missing(one));
                };
                entries.push(wgpu::BindGroupEntry {
                    binding: one.slot,
                    resource,
                });
            }
            if has_driver {
                let block = block
                    .as_ref()
                    .ok_or("a pipeline without the driver's words")?;
                for binding in &groups.drivers {
                    let moves = groups.driver_moves && *binding == crate::shader::DRIVER_BINDING;
                    entries.push(wgpu::BindGroupEntry {
                        binding: *binding,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: block.buffer,
                            offset: if moves { 0 } else { block.offset },
                            size: std::num::NonZeroU64::new(block.size),
                        }),
                    });
                }
            }
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &layout.layout,
                entries: &entries,
            });
            if let (true, Some(set)) = (keeps, set) {
                set.set.groups.borrow_mut().push((key, group.clone()));
            }
            if one_for_all {
                shared.insert(shared_key, group.clone());
            }
            out.push((group, offsets));
        }
        Ok(out)
    }

    fn dispatch(&mut self, base: [u32; 3], groups: [u32; 3], indirect: Option<Span>) -> Fail<()> {
        if indirect.is_none() && groups.contains(&0) {
            return Ok(());
        }
        let gpu = self.gpu();
        let pipeline = self
            .state
            .compute
            .clone()
            .ok_or("a dispatch without a pipeline")?;
        let based = base != [0; 3];
        let seen = match &self.state.seen[1] {
            Some((seen, _)) => seen.clone(),
            None => {
                let plain = pipeline.stages(&gpu, &[], false)?;
                let seen = Rc::new(look_at(&gpu, &plain, &self.state.sets[1]));
                self.state.seen[1] = Some((seen.clone(), plain));
                seen
            }
        };
        let variant = pipeline.variant(&gpu, (*seen).clone(), based)?;
        let sets = self.state.sets[1].clone();
        let mut hazard = Hazard::default();
        hazard.add(&variant.stages, &sets);
        for one in &variant.stages.bound {
            if let UsedKind::Storage {
                read_only: false, ..
            } = one.kind
            {
                if let Some(span) = bound_span(&sets, one).0 {
                    span.wrote();
                }
            }
        }
        let mut words = self.words(pipeline.layout.interface.infos, &seen, 1);
        words[4..7].copy_from_slice(&base);
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let size = (bytes.len() as u64).next_multiple_of(16);
        let mut padded = bytes;
        padded.resize(size as usize, 0);
        let driver = variant.stages.uses_driver().then(|| {
            let usage = B::UNIFORM | B::STORAGE;
            self.work.filled(&padded, usage)
        });
        let block = driver.as_ref().map(|buffer| Block {
            buffer,
            offset: 0,
            size,
        });
        let bound = self.groups(
            (&variant.groups, &variant.stages, &seen),
            &sets,
            block,
            &mut hazard,
            &mut HashMap::new(),
        )?;
        let from = indirect.map(|span| self.settle(&Held::Guest(span), &mut hazard));
        let mut pass = self.work.encoder().begin_compute_pass(&Default::default());
        pass.set_pipeline(&variant.pipeline);
        for (at, (group, offsets)) in bound.iter().enumerate() {
            pass.set_bind_group(at as u32, group, offsets);
        }
        match &from {
            Some((buffer, offset)) => pass.dispatch_workgroups_indirect(buffer, *offset),
            None => pass.dispatch_workgroups(groups[0], groups[1], groups[2]),
        }
        Ok(())
    }
}

/// Attributes that are laid out anew, and where they come from.
struct Moved {
    span: Span,
    stride: u64,
    attributes: Vec<(wgpu::VertexFormat, u32, u32)>,
}

enum Sides {
    /// No stencil is used.
    None,
    Same([Face; 2]),
    /// The two differ in what a pipeline of WebGPU's has one of.
    Apart {
        faces: [Face; 2],
        ordered: bool,
    },
}

#[derive(Clone, Copy)]
struct Block<'a> {
    buffer: &'a wgpu::Buffer,
    offset: u64,
    size: u64,
}

impl Hazard {
    fn add(&mut self, stages: &Stages, sets: &Sets) {
        if !stages.writes {
            return;
        }
        for one in &stages.bound {
            match one.kind {
                UsedKind::Storage {
                    read_only: false, ..
                } => {
                    if let Some(span) = bound_span(sets, one).0 {
                        let memory = Rc::as_ptr(&span.memory);
                        if !self.memories.contains(&memory) {
                            self.memories.push(memory);
                        }
                    }
                }
                UsedKind::Image { access, .. } if access != crate::shader::Access::Read => {
                    self.images.extend(bound_image(sets, one).0);
                }
                _ => {}
            }
        }
    }
}

fn missing(one: &Bound) -> String {
    format!(
        "nothing at binding {} of set {}, element {}, which a shader reads",
        one.binding, one.set, one.element
    )
}

/// The bytes at a binding, and the offset given where its set was bound, which they include.
fn bound_span(sets: &Sets, one: &Bound) -> (Option<Span>, Option<u32>) {
    let Some(Some(bound)) = sets.get(one.set as usize) else {
        return (None, None);
    };
    let place = bound.set.layout.bindings.get(&one.binding);
    let moves = place.and_then(|place| place.dynamic).map(|first| {
        bound
            .offsets
            .get((first + one.element) as usize)
            .copied()
            .unwrap_or(0)
    });
    let Descriptor::Buffer {
        buffer,
        offset,
        range,
    } = bound.set.get(one.binding, one.element)
    else {
        return (None, moves);
    };
    let offset = offset + u64::from(moves.unwrap_or(0));
    (buffer.span(offset, range), moves)
}

type Pair = (Option<Rc<ImageView>>, Option<Rc<crate::objects::Sampler>>);

fn bound_image(sets: &Sets, one: &Bound) -> Pair {
    let Some(Some(bound)) = sets.get(one.set as usize) else {
        return (None, None);
    };
    match bound.set.get(one.binding, one.element) {
        Descriptor::Image { view, sampler } => (view, sampler),
        _ => (None, None),
    }
}

/// What the descriptors a pipeline uses hold that it must be made for.
fn look_at(gpu: &Gpu, stages: &Stages, sets: &Sets) -> Seen {
    let mut seen = Seen::default();
    for one in &stages.bound {
        let element = (one.set, one.binding, one.element);
        match &one.kind {
            UsedKind::Texture { depth, .. } => {
                let Some(view) = bound_image(sets, one).0 else {
                    continue;
                };
                if !depth && view.swizzle != IDENTITY && !seen.special.contains(&element) {
                    seen.special.push(element);
                }
                let features = Some(gpu.features);
                let filters = matches!(
                    view.format.sample_type(None, features),
                    Some(wgpu::TextureSampleType::Float { filterable: true })
                );
                let float = scalar(view.format) == Scalar::Float && !view.is_stencil();
                if !depth && float && !filters && !seen.unfilterable.contains(&element) {
                    seen.unfilterable.push(element);
                }
            }
            UsedKind::Sampler { .. } => {
                let special = bound_image(sets, one).1.is_some_and(|one| one.special);
                if special && !seen.special.contains(&element) {
                    seen.special.push(element);
                }
            }
            _ => {}
        }
    }
    seen.special.sort_unstable();
    seen.unfilterable.sort_unstable();
    seen
}

fn reads_any(one: &Draw, images: &[Rc<ImageView>]) -> bool {
    one.variant.stages.bound.iter().any(|bound| {
        matches!(bound.kind, UsedKind::Texture { .. })
            && bound_image(&one.sets, bound)
                .0
                .is_some_and(|view| images.iter().any(|one| one.overlaps(&view)))
    })
}

fn writes_depth(op: &Op) -> bool {
    match op {
        Op::Draw(one) => one.variant.writes_depth || one.back.is_some(),
        Op::Fill(one) => one.depth.is_some() || one.stencil.is_some(),
    }
}

/// Takes from a pipeline the state it does not leave to the commands.
fn take_fixed(moving: &mut Moving, pipeline: &GraphicsPipeline) {
    let fixed = &pipeline.fixed;
    let is = |state: u32| !pipeline.dynamic.contains(&state);
    let mut take = |state: u32, put: &mut dyn FnMut(&mut Moving)| {
        if is(state) {
            put(moving);
        }
    };
    take(vk::DYNAMIC_STATE_PRIMITIVE_TOPOLOGY, &mut |m| {
        m.topology = fixed.topology
    });
    take(vk::DYNAMIC_STATE_CULL_MODE, &mut |m| m.cull = fixed.cull);
    take(vk::DYNAMIC_STATE_FRONT_FACE, &mut |m| m.front = fixed.front);
    take(vk::DYNAMIC_STATE_DEPTH_TEST_ENABLE, &mut |m| {
        m.depth_test = fixed.depth_test
    });
    take(vk::DYNAMIC_STATE_DEPTH_WRITE_ENABLE, &mut |m| {
        m.depth_write = fixed.depth_write
    });
    take(vk::DYNAMIC_STATE_DEPTH_COMPARE_OP, &mut |m| {
        m.depth_compare = fixed.depth_compare
    });
    take(vk::DYNAMIC_STATE_STENCIL_TEST_ENABLE, &mut |m| {
        m.stencil_test = fixed.stencil_test
    });
    take(vk::DYNAMIC_STATE_DEPTH_BIAS, &mut |m| m.bias = fixed.bias);
    take(vk::DYNAMIC_STATE_BLEND_CONSTANTS, &mut |m| {
        m.blend = fixed.blend
    });
    let ports = [
        vk::DYNAMIC_STATE_VIEWPORT,
        vk::DYNAMIC_STATE_VIEWPORT_WITH_COUNT,
    ];
    if ports.into_iter().all(is) {
        moving.viewport = fixed.viewport.clone();
    }
    let scissors = [
        vk::DYNAMIC_STATE_SCISSOR,
        vk::DYNAMIC_STATE_SCISSOR_WITH_COUNT,
    ];
    if scissors.into_iter().all(is) {
        moving.scissor = fixed.scissor.clone();
    }
    for (face, own) in moving.faces.iter_mut().zip(&fixed.faces) {
        if is(vk::DYNAMIC_STATE_STENCIL_OP) {
            face.fail = own.fail;
            face.pass = own.pass;
            face.depth_fail = own.depth_fail;
            face.compare = own.compare;
        }
        if is(vk::DYNAMIC_STATE_STENCIL_COMPARE_MASK) {
            face.compare_mask = own.compare_mask;
        }
        if is(vk::DYNAMIC_STATE_STENCIL_WRITE_MASK) {
            face.write_mask = own.write_mask;
        }
        if is(vk::DYNAMIC_STATE_STENCIL_REFERENCE) {
            face.reference = own.reference;
        }
    }
}

fn samples_of(pass: &Pass) -> u32 {
    let mut slots = pass.colors.iter().flatten().chain(&pass.depth);
    slots.next().map_or(1, |one| one.view.image.samples)
}

fn views_of(mask: u32) -> Vec<u32> {
    if mask == 0 {
        return vec![0];
    }
    (0..32).filter(|bit| mask & (1 << bit) != 0).collect()
}

fn pass_size(pass: &Pass) -> Option<[u32; 2]> {
    let mut slots = pass.colors.iter().flatten().chain(&pass.depth);
    slots.next().map(|one| one.view.size())
}

/// Whether a pass draws on all of an attachment.
fn is_all(pass: &Pass, slot: &Slot) -> bool {
    let [width, height] = slot.view.size();
    pass.area == [0, 0, width, height]
}

/// Whether WebGPU's own end of a pass resolves the attachment as Vulkan does.
fn resolves_itself(gpu: &Gpu, pass: &Pass, from: &Slot, to: &ImageView) -> bool {
    let known = from.view.format.guaranteed_format_features(gpu.features);
    let flag = wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE;
    is_all(pass, from)
        && known.flags.contains(flag)
        && to.size() == from.view.size()
        && to.format == from.view.format
        && !to.image.is_volume()
        && from.view.image.samples > 1
}

fn store(drop: bool) -> wgpu::StoreOp {
    if drop {
        wgpu::StoreOp::Discard
    } else {
        wgpu::StoreOp::Store
    }
}

/// Turns the clears of attachments a pass draws on in part into draws.
fn part_loads(pass: &mut Pass) -> Vec<Op> {
    let mut out = Vec::new();
    let area = pass.area;
    let whole = pass.clone();
    for (at, slot) in pass.colors.iter_mut().enumerate() {
        let Some(slot) = slot else { continue };
        if slot.load == Load::Clear && !is_all(&whole, slot) {
            slot.load = Load::Keep;
            out.push(Op::Fill(Fill {
                colour: Some((at as u32, slot.clear)),
                depth: None,
                stencil: None,
                area,
            }));
        }
    }
    if let Some(slot) = &mut pass.depth {
        if !is_all(&whole, slot) {
            let depth = slot.load == Load::Clear && slot.view.format.has_depth_aspect();
            let stencil = slot.stencil_load == Load::Clear && slot.view.format.has_stencil_aspect();
            if depth || stencil {
                out.push(Op::Fill(Fill {
                    colour: None,
                    depth: depth.then(|| f32::from_bits(slot.clear[0]).clamp(0.0, 1.0)),
                    stencil: stencil.then_some(slot.stencil_clear),
                    area,
                }));
            }
            slot.load = Load::Keep;
            slot.stencil_load = Load::Keep;
        }
    }
    out
}

fn fill_of(gpu: &Gpu, pass: &Pass, op: &Op) -> Vec<(wgpu::RenderPipeline, wgpu::BindGroup)> {
    let Op::Fill(fill) = op else {
        return Vec::new();
    };
    let formats: Vec<Option<T>> = pass
        .colors
        .iter()
        .map(|one| one.as_ref().map(|one| one.view.format))
        .collect();
    let depth = pass.depth.as_ref().map(|one| one.view.format);
    let mut out = Vec::new();
    if let Some((at, bits)) = fill.colour {
        if let Some(Some(format)) = formats.get(at as usize) {
            let what = (at, scalar(*format), bits);
            out.push(gpu.fill_colour(&formats, depth, pass.samples, what));
        }
    }
    if let (Some(format), true) = (depth, fill.depth.is_some() || fill.stencil.is_some()) {
        let value = fill.depth.filter(|_| format.has_depth_aspect());
        let stencil = fill.stencil.is_some() && format.has_stencil_aspect();
        out.push(gpu.fill_depth(&formats, format, pass.samples, value, stencil));
    }
    out
}

fn issue(out: &mut wgpu::RenderPass, args: &Args, indirect: Option<&(wgpu::Buffer, u64)>) {
    match args {
        Args::Plain {
            first,
            count,
            first_instance,
            instances,
        } => out.draw(
            *first..first + count,
            *first_instance..first_instance + instances,
        ),
        Args::Indexed {
            first,
            count,
            base,
            first_instance,
            instances,
        } => out.draw_indexed(
            *first..first + count,
            *base,
            *first_instance..first_instance + instances,
        ),
        Args::Indirect {
            count,
            stride,
            indexed,
            ..
        } => {
            let Some((buffer, offset)) = indirect else {
                return;
            };
            for nth in 0..*count {
                let at = offset + nth as u64 * *stride as u64;
                if *indexed {
                    out.draw_indexed_indirect(buffer, at);
                } else {
                    out.draw_indirect(buffer, at);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_a_viewport_upside_down_or_back_to_front_is_turned_in_the_shader() {
        let plain = VkViewport {
            x: 0.0,
            y: 0.0,
            width: 8.0,
            height: 4.0,
            minDepth: 0.0,
            maxDepth: 1.0,
        };
        assert_eq!(viewport(&plain).1, [-1.0, 1.0, 0.0]);
        let over = VkViewport {
            y: 4.0,
            height: -4.0,
            minDepth: 1.0,
            maxDepth: 0.0,
            ..plain
        };
        let (port, turned) = viewport(&over);
        assert_eq!(port, [0.0, 0.0, 8.0, 4.0, 0.0, 1.0]);
        assert_eq!(turned, [1.0, -1.0, 1.0]);
    }

    #[test]
    fn fr50_a_scissor_that_starts_outside_the_picture_is_cut() {
        let one = VkRect2D {
            offset: VkOffset2D { x: -3, y: 2 },
            extent: VkExtent2D {
                width: 10,
                height: 5,
            },
        };
        assert_eq!(rect(&one), [0, 2, 7, 5]);
        assert_eq!(meet(rect(&one), [4, 0, 10, 4]), [4, 2, 3, 2]);
    }

    #[test]
    fn fr50_a_shadow_volumes_two_sides_may_be_drawn_one_after_the_other() {
        let count = |op| Face {
            depth_fail: op,
            compare: vk::COMPARE_OP_ALWAYS,
            ..Default::default()
        };
        let both = [
            count(vk::STENCIL_OP_INCREMENT_AND_WRAP),
            count(vk::STENCIL_OP_DECREMENT_AND_WRAP),
        ];
        assert!(!order_shows(&both, false));
        // A colour that is drawn as well shows which side came last.
        assert!(order_shows(&both, true));
        assert!(order_shows(&[count(vk::STENCIL_OP_REPLACE); 2], false));
    }

    #[test]
    fn fr50_views_are_the_layers_of_the_mask() {
        assert_eq!(views_of(0), [0]);
        assert_eq!(views_of(0b101), [0, 2]);
    }
}
