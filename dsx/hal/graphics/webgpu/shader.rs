//! An app's SPIR-V as the WGSL a browser takes.
//!
//! [`lower`] rewrites the module so that WGSL can say all of it, naga writes the arithmetic as
//! WGSL, and the functions that read images are WGSL from the start.

mod lower;
mod module;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

pub use lower::{
    DRIVER_BINDING, DRIVER_FIXED, DRIVER_GROUP, DRIVER_INFO, DRIVER_PUSH, INFO_WORDS,
    STORED_DRIVER_BINDING,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    Vertex,
    Fragment,
    Compute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Scalar {
    #[default]
    Float,
    Int,
    Uint,
}

/// What crosses between two stages, or into and out of a pipeline, at one location.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Varying {
    pub location: u32,
    pub scalar: Scalar,
    pub count: u32,
    pub flat: bool,
    pub centroid: bool,
    pub sample: bool,
    /// Interpolated without regard to the depth.
    pub straight: bool,
}

/// How a YCbCr image becomes RGB, which its immutable sampler says.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Conversion {
    pub planes: u32,
    /// 3 bits for each component, as in the driver's words.
    pub swizzle: u32,
    pub model: Model,
    /// Whether the numbers use the whole range of the format.
    pub full: bool,
    /// Whether the colour lies on the even texels of the brightness, across and down.
    pub even: [bool; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Model {
    Rgb,
    /// The range is made whole and nothing else.
    Identity,
    Bt709,
    Bt601,
    Bt2020,
}

impl Conversion {
    /// WGSL that turns `v`, with Cr, Y and Cb in its red, green and blue, into the colour.
    fn text(&self) -> String {
        if self.model == Model::Rgb {
            return String::new();
        }
        let mut out = String::new();
        out.push_str(if self.full {
            "    v = vec4<f32>(v.r - 128.0 / 255.0, v.g, v.b - 128.0 / 255.0, v.a);\n"
        } else {
            "    v = vec4<f32>((v.r * 255.0 - 128.0) / 224.0, (v.g * 255.0 - 16.0) / 219.0, \
             (v.b * 255.0 - 128.0) / 224.0, v.a);\n"
        });
        let (red, blue): (f64, f64) = match self.model {
            Model::Bt709 => (0.2126, 0.0722),
            Model::Bt601 => (0.299, 0.114),
            Model::Bt2020 => (0.2627, 0.0593),
            Model::Rgb | Model::Identity => return out,
        };
        let green = 1.0 - red - blue;
        let _ = writeln!(
            out,
            "    v = vec4<f32>(v.g + {:.8} * v.r, v.g - {:.8} * v.b - {:.8} * v.r, \
             v.g + {:.8} * v.b, v.a);",
            2.0 * (1.0 - red),
            2.0 * blue * (1.0 - blue) / green,
            2.0 * red * (1.0 - red) / green,
            2.0 * (1.0 - blue),
        );
        out
    }
}

/// A binding of a pipeline's layout, as far as a shader needs it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Place {
    pub count: u32,
    /// Where the words on its images and samplers begin, after [`DRIVER_INFO`].
    pub info: u32,
    pub conversion: Option<Conversion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Interface {
    pub sets: Vec<BTreeMap<u32, Place>>,
    /// The words on all images and samplers.
    pub infos: u32,
}

/// The set, the binding and the element of a descriptor.
pub type Element = (u32, u32, u32);

pub struct Request<'a> {
    pub code: &'a [u32],
    pub entry: &'a str,
    pub stage: Stage,
    /// The bits given to specialization constants, by their SpecId.
    pub specialized: &'a HashMap<u32, u32>,
    pub interface: &'a Interface,
    /// What the fragment shader reads, for a vertex shader.
    pub wanted: &'a [Varying],
    /// Descriptors that hold an image or a sampler WebGPU cannot use as it is.
    pub special: &'a HashSet<Element>,
    /// Whether the device has 16 bit floating point.
    pub half: bool,
    pub samples: u32,
    /// Whether the fragment shader runs for every sample.
    pub every_sample: bool,
    /// Whether a compute shader's groups may not start at zero.
    pub base_group: bool,
    /// What the pipeline's other stage uses. A descriptor used the same way keeps its number,
    /// so it takes one binding of the few there are.
    pub taken: &'a [Used],
    /// The most uniform buffers a stage may have. When the app's take them all, the driver's
    /// own is a storage buffer.
    pub uniforms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dimension {
    Plane,
    Layers,
    Cube,
    Cubes,
    Volume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    Read,
    Write,
    ReadWrite,
}

/// The formats a WebGPU shader stores to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageFormat {
    Rgba32Float,
    Rgba16Float,
    R32Float,
    Rgba8Unorm,
    Rgba8Snorm,
    Rg32Float,
    Rgba32Sint,
    Rgba16Sint,
    Rgba8Sint,
    R32Sint,
    Rg32Sint,
    Rgba32Uint,
    Rgba16Uint,
    Rgba8Uint,
    R32Uint,
    Rg32Uint,
}

impl StorageFormat {
    fn from_spirv(format: u32) -> Option<StorageFormat> {
        use spirv::ImageFormat as F;
        Some(match F::from_u32(format)? {
            F::Rgba32f => Self::Rgba32Float,
            F::Rgba16f => Self::Rgba16Float,
            F::R32f => Self::R32Float,
            F::Rgba8 => Self::Rgba8Unorm,
            F::Rgba8Snorm => Self::Rgba8Snorm,
            F::Rg32f => Self::Rg32Float,
            F::Rgba32i => Self::Rgba32Sint,
            F::Rgba16i => Self::Rgba16Sint,
            F::Rgba8i => Self::Rgba8Sint,
            F::R32i => Self::R32Sint,
            F::Rg32i => Self::Rg32Sint,
            F::Rgba32ui => Self::Rgba32Uint,
            F::Rgba16ui => Self::Rgba16Uint,
            F::Rgba8ui => Self::Rgba8Uint,
            F::R32ui => Self::R32Uint,
            F::Rg32ui => Self::Rg32Uint,
            _ => return None,
        })
    }

    /// The name WGSL has for it.
    fn name(self) -> &'static str {
        match self {
            Self::Rgba32Float => "rgba32float",
            Self::Rgba16Float => "rgba16float",
            Self::R32Float => "r32float",
            Self::Rgba8Unorm => "rgba8unorm",
            Self::Rgba8Snorm => "rgba8snorm",
            Self::Rg32Float => "rg32float",
            Self::Rgba32Sint => "rgba32sint",
            Self::Rgba16Sint => "rgba16sint",
            Self::Rgba8Sint => "rgba8sint",
            Self::R32Sint => "r32sint",
            Self::Rg32Sint => "rg32sint",
            Self::Rgba32Uint => "rgba32uint",
            Self::Rgba16Uint => "rgba16uint",
            Self::Rgba8Uint => "rgba8uint",
            Self::R32Uint => "r32uint",
            Self::Rg32Uint => "rg32uint",
        }
    }

    /// Whether one shader may both read and write an image of it.
    fn reads_and_writes(self) -> bool {
        matches!(self, Self::R32Float | Self::R32Sint | Self::R32Uint)
    }
}

/// How a shader uses a descriptor, which its bind group layout says.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum UsedKind {
    Uniform {
        bytes: u32,
    },
    Storage {
        read_only: bool,
        bytes: u32,
    },
    Texture {
        scalar: Scalar,
        depth: bool,
        dimension: Dimension,
        multisampled: bool,
    },
    Image {
        format: StorageFormat,
        access: Access,
        dimension: Dimension,
    },
    Sampler {
        comparison: bool,
    },
}

impl UsedKind {
    /// The kind that serves both uses, when one does.
    pub fn shared(&self, other: &UsedKind) -> Option<UsedKind> {
        match (self, other) {
            (UsedKind::Uniform { bytes: a }, UsedKind::Uniform { bytes: b }) => {
                Some(UsedKind::Uniform { bytes: *a.max(b) })
            }
            (
                UsedKind::Storage {
                    read_only: a,
                    bytes: x,
                },
                UsedKind::Storage {
                    read_only: b,
                    bytes: y,
                },
            ) if a == b => Some(UsedKind::Storage {
                read_only: *a,
                bytes: *x.max(y),
            }),
            (a, b) => (a == b).then(|| a.clone()),
        }
    }
}

/// Where the driver's own words are, when a shader reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Driver {
    Uniform,
    Storage,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Used {
    pub set: u32,
    pub binding: u32,
    pub element: u32,
    /// Which plane of a YCbCr image.
    pub plane: u32,
    /// The binding's number in the WGSL. The group is the set.
    pub slot: u32,
    pub kind: UsedKind,
}

#[derive(Debug, Clone)]
pub struct Translated {
    pub wgsl: String,
    pub used: Vec<Used>,
    pub inputs: Vec<Varying>,
    pub outputs: Vec<Varying>,
    pub driver: Option<Driver>,
    /// A compute shader's group.
    pub group: [u32; 3],
    /// Whether it stores to a buffer or an image.
    pub writes: bool,
    /// The images sampled with the samplers.
    pub pairs: Vec<(Element, Element)>,
}

const HELPERS: &str = include_str!("shader/helpers.wgsl");

/// Translates one stage. The error says what the shader asks for that WebGPU cannot give.
pub fn translate(request: &Request) -> Result<Translated, String> {
    let model = match request.stage {
        Stage::Vertex => spirv::ExecutionModel::Vertex,
        Stage::Fragment => spirv::ExecutionModel::Fragment,
        Stage::Compute => spirv::ExecutionModel::GLCompute,
    };
    let mut signed = HashSet::new();
    let mut stored = false;
    let lowered = loop {
        let module = module::Module::read(request.code, request.entry, model, request.specialized)?;
        let mut one = lower::Lower::new(module, request).knowing(signed, stored);
        match one.lower() {
            // What it learned about a buffer changes what it wrote before.
            Err(why) if why.starts_with(lower::AGAIN) => (signed, stored) = one.known_now(),
            other => break other?,
        }
    };
    let text = written(&lowered.code)?;
    let mut wgsl = String::from("diagnostic(off, derivative_uniformity);\n");
    let mut text = text;
    for name in &lowered.helpers {
        cut(&mut text, name)?;
    }
    wgsl.push_str(&text);
    if !lowered.helpers.is_empty() {
        wgsl.push_str(HELPERS);
    }
    wgsl.push_str(&lowered.declared);
    for (name, body) in &lowered.bodies {
        let body = body.replace("dsx_hand", &format!("{name}_hand"));
        let _ = writeln!(wgsl, "fn {name}{body}");
    }
    Ok(Translated {
        wgsl,
        used: lowered.used,
        inputs: lowered.inputs,
        outputs: lowered.outputs,
        driver: lowered.driver,
        group: lowered.group,
        writes: lowered.writes,
        pairs: lowered.pairs,
    })
}

fn written(code: &[u32]) -> Result<String, String> {
    let options = naga::front::spv::Options {
        adjust_coordinate_space: false,
        strict_capabilities: false,
        block_ctx_dump_prefix: None,
    };
    let module = naga::front::spv::Frontend::new(code.iter().copied(), &options)
        .parse()
        .map_err(|why| format!("naga cannot read the module: {why}"))?;
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    let info = validator
        .validate(&module)
        .map_err(|why| format!("naga finds the module wrong: {:?}", why.as_inner()))?;
    let flags = naga::back::wgsl::WriterFlags::empty();
    naga::back::wgsl::write_string(&module, &info, flags)
        .map_err(|why| format!("naga cannot write the module: {why}"))
}

/// Takes the function that stands in for `name` out of the text.
fn cut(text: &mut String, name: &str) -> Result<(), String> {
    let start = text
        .find(&format!("fn {name}("))
        .ok_or(format!("the stand-in for {name} was not written"))?;
    let end = text[start..]
        .find("\n}\n")
        .ok_or(format!("the stand-in for {name} has no end"))?;
    text.replace_range(start..start + end + 3, "");
    Ok(())
}
