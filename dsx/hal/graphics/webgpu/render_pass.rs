//! Vulkan's render passes as what each of WebGPU's passes needs to know: a subpass is a pass of
//! its own, and what an attachment holds goes from one to the next in its texture.

use wgpu::TextureFormat;

use crate::formats;
use crate::vk::{self, *};

/// What happens to an attachment where a pass begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Load {
    #[default]
    Keep,
    Clear,
    /// What it holds does not matter.
    Any,
}

impl Load {
    pub fn from(op: u32) -> Load {
        match op {
            vk::ATTACHMENT_LOAD_OP_CLEAR => Load::Clear,
            vk::ATTACHMENT_LOAD_OP_DONT_CARE => Load::Any,
            _ => Load::Keep,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Attachment {
    pub format: Option<TextureFormat>,
    pub load: Load,
    /// Whether what is drawn may be thrown away at the end.
    pub drop: bool,
    pub stencil_load: Load,
    pub stencil_drop: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Subpass {
    pub inputs: Vec<u32>,
    pub colors: Vec<Option<u32>>,
    pub resolves: Vec<Option<u32>>,
    pub depth: Option<u32>,
    pub depth_resolve: Option<DepthResolve<u32>>,
    pub view_mask: u32,
}

/// Where the first sample of the depth and the stencil go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepthResolve<T> {
    pub to: T,
    pub depth: bool,
    pub stencil: bool,
}

/// The formats a pipeline is made for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Targets {
    pub colors: Vec<Option<TextureFormat>>,
    pub depth: Option<TextureFormat>,
}

impl Targets {
    /// What a pipeline for a pass begun without a render pass draws on.
    pub fn of(info: &VkPipelineRenderingCreateInfo, features: wgpu::Features) -> Targets {
        let format = |one: u32| formats::format(one, features).map(|one| one.texture);
        let colors = info.pColorAttachmentFormats.iter().flatten();
        Targets {
            colors: colors.map(|one| format(*one)).collect(),
            depth: format(info.depthAttachmentFormat)
                .or_else(|| format(info.stencilAttachmentFormat)),
        }
    }
}

#[derive(Debug, Default)]
pub struct RenderPass {
    pub attachments: Vec<Attachment>,
    pub subpasses: Vec<Subpass>,
}

fn named(attachment: u32) -> Option<u32> {
    (attachment != vk::ATTACHMENT_UNUSED).then_some(attachment)
}

fn attachment(
    features: wgpu::Features,
    format: u32,
    (load, store): (u32, u32),
    (stencil_load, stencil_store): (u32, u32),
) -> Attachment {
    let drops = |op| op == vk::ATTACHMENT_STORE_OP_DONT_CARE;
    Attachment {
        format: formats::format(format, features).map(|one| one.texture),
        load: Load::from(load),
        drop: drops(store),
        stencil_load: Load::from(stencil_load),
        stencil_drop: drops(stencil_store),
    }
}

impl RenderPass {
    pub fn new(info: &VkRenderPassCreateInfo, features: wgpu::Features) -> RenderPass {
        let multiview = crate::chained!(info.pNext, VkRenderPassMultiviewCreateInfo);
        let attachments = info.pAttachments.iter().map(|one| {
            attachment(
                features,
                one.format,
                (one.loadOp, one.storeOp),
                (one.stencilLoadOp, one.stencilStoreOp),
            )
        });
        let subpasses = info.pSubpasses.iter().enumerate().map(|(at, one)| Subpass {
            inputs: one
                .pInputAttachments
                .iter()
                .filter_map(|one| named(one.attachment))
                .collect(),
            colors: one
                .pColorAttachments
                .iter()
                .map(|one| named(one.attachment))
                .collect(),
            resolves: one
                .pResolveAttachments
                .iter()
                .flatten()
                .map(|one| named(one.attachment))
                .collect(),
            depth: one
                .pDepthStencilAttachment
                .as_ref()
                .and_then(|one| named(one.attachment)),
            depth_resolve: None,
            view_mask: multiview
                .and_then(|masks| masks.pViewMasks.get(at).copied())
                .unwrap_or(0),
        });
        RenderPass {
            attachments: attachments.collect(),
            subpasses: subpasses.collect(),
        }
    }

    pub fn new2(info: &VkRenderPassCreateInfo2, features: wgpu::Features) -> RenderPass {
        let attachments = info.pAttachments.iter().map(|one| {
            attachment(
                features,
                one.format,
                (one.loadOp, one.storeOp),
                (one.stencilLoadOp, one.stencilStoreOp),
            )
        });
        let subpasses = info.pSubpasses.iter().map(|one| {
            let resolve = crate::chained!(one.pNext, VkSubpassDescriptionDepthStencilResolve);
            Subpass {
                inputs: one
                    .pInputAttachments
                    .iter()
                    .filter_map(|one| named(one.attachment))
                    .collect(),
                colors: one
                    .pColorAttachments
                    .iter()
                    .map(|one| named(one.attachment))
                    .collect(),
                resolves: one
                    .pResolveAttachments
                    .iter()
                    .flatten()
                    .map(|one| named(one.attachment))
                    .collect(),
                depth: one
                    .pDepthStencilAttachment
                    .as_ref()
                    .and_then(|one| named(one.attachment)),
                depth_resolve: resolve.and_then(|one| {
                    let to = one.pDepthStencilResolveAttachment.as_ref()?;
                    Some(DepthResolve {
                        to: named(to.attachment)?,
                        depth: one.depthResolveMode != 0,
                        stencil: one.stencilResolveMode != 0,
                    })
                }),
                view_mask: one.viewMask,
            }
        });
        RenderPass {
            attachments: attachments.collect(),
            subpasses: subpasses.collect(),
        }
    }

    pub fn targets(&self, subpass: u32) -> Targets {
        let Some(subpass) = self.subpasses.get(subpass as usize) else {
            return Targets::default();
        };
        let format = |at: &u32| self.attachments.get(*at as usize)?.format;
        Targets {
            colors: subpass
                .colors
                .iter()
                .map(|one| one.as_ref().and_then(format))
                .collect(),
            depth: subpass.depth.as_ref().and_then(format),
        }
    }

    /// Whether what each subpass draws on, of these sizes, is all of one size.
    pub fn fits(&self, sizes: &[[u32; 2]]) -> bool {
        self.subpasses.iter().all(|one| {
            let drawn = one
                .colors
                .iter()
                .chain(&one.resolves)
                .flatten()
                .chain(&one.depth);
            let mut sizes = drawn.filter_map(|at| sizes.get(*at as usize));
            let first = sizes.next();
            sizes.all(|size| Some(size) == first)
        })
    }

    fn uses(&self, attachment: u32) -> impl Iterator<Item = usize> + '_ {
        let all = self.subpasses.iter().enumerate();
        all.filter(move |(_, one)| {
            one.inputs.contains(&attachment)
                || one.colors.contains(&Some(attachment))
                || one.resolves.contains(&Some(attachment))
                || one.depth == Some(attachment)
                || one.depth_resolve.is_some_and(|one| one.to == attachment)
        })
        .map(|(at, _)| at)
    }

    /// Whether the attachment is first used, and last, in this subpass.
    pub fn is_first(&self, attachment: u32, subpass: u32) -> bool {
        self.uses(attachment).next() == Some(subpass as usize)
    }

    pub fn is_last(&self, attachment: u32, subpass: u32) -> bool {
        self.uses(attachment).last() == Some(subpass as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_an_attachment_begins_and_ends_with_the_subpasses_that_use_it() {
        let reference = |attachment| VkAttachmentReference {
            attachment,
            ..Default::default()
        };
        let info = VkRenderPassCreateInfo {
            pAttachments: vec![Default::default(), Default::default()],
            pSubpasses: vec![
                VkSubpassDescription {
                    pColorAttachments: vec![reference(0)],
                    ..Default::default()
                },
                VkSubpassDescription {
                    pInputAttachments: vec![reference(0)],
                    pColorAttachments: vec![reference(1), reference(vk::ATTACHMENT_UNUSED)],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let pass = RenderPass::new(&info, wgpu::Features::empty());
        assert!(pass.is_first(0, 0) && !pass.is_last(0, 0) && pass.is_last(0, 1));
        assert!(pass.is_first(1, 1) && pass.is_last(1, 1));
        assert_eq!(pass.subpasses[1].colors, [Some(1), None]);
    }
}
