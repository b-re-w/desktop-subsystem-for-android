//! What a shader does with an image, as a WGSL function of its own for each place that does
//! it, so all that WebGPU's samplers cannot do is worked out there.

use super::stage::shape;
use super::*;
use crate::shader::{Conversion, StorageFormat};
use std::fmt::Write;

/// The view of a cube as six pictures, for the texels a cube texture does not give out.
const FACES: u32 = 6;
const DEPTH_FACES: u32 = 7;

/// An argument of a generated function.
struct Given {
    name: &'static str,
    ty: u32,
    text: String,
    value: u32,
}

#[derive(Default)]
struct Operands {
    bias: Option<u32>,
    lod: Option<u32>,
    grad: Option<(u32, u32)>,
    offset: [i32; 3],
    sample: Option<u32>,
}

/// Which level of detail is looked at.
enum Level {
    Implicit,
    /// The variable `lod` holds it.
    Given,
    /// The first, as far as anyone can tell when the shader is written.
    First,
    /// `dx` and `dy` hold how the place changes.
    Grad,
}

pub(super) fn letter(scalar: Scalar) -> &'static str {
    match scalar {
        Scalar::Float => "f",
        Scalar::Int => "i",
        Scalar::Uint => "u",
    }
}

pub(super) fn texture_name(key: &Key) -> String {
    format!("dsx_t_{}_{}_{}_{}x", key.0, key.1, key.2, key.3)
}

impl Lower<'_> {
    /// A call of a WGSL function with this body.
    fn written(&mut self, result: (u32, String), given: Vec<Given>, body: &str, more: &str) -> u32 {
        let mut head = String::new();
        for one in &given {
            let _ = write!(head, "{}: {}, ", one.name, one.text);
        }
        let key = format!("({head}) -> {} {{\n{body}}}\n{more}", result.1);
        let name = match self.bodies.get(&key) {
            Some(name) => name.clone(),
            None => {
                let name = format!("dsx_op{}x", self.bodies.len());
                self.bodies.insert(key, name.clone());
                name
            }
        };
        let types: Vec<u32> = given.iter().map(|one| one.ty).collect();
        let values: Vec<u32> = given.iter().map(|one| one.value).collect();
        self.helper(&name, result.0, &types, &values)
    }

    /// One of the module's values as an argument.
    fn given(&mut self, name: &'static str, id: u32) -> Fail<Given> {
        let from = self.type_of(id)?;
        let value = self.id(id)?;
        let ty = self.ty(from)?;
        let (of, count) = match self.module.ty(from)? {
            Type::Vector { of, count } => (*of, *count),
            _ => (from, 1),
        };
        let scalar = match (self.scalar(of)?, self.wide(of)) {
            (_, true) => Scalar::Uint,
            (scalar, _) => scalar,
        };
        let half = matches!(self.module.ty(of)?, Type::Float { width: 16 });
        let one = if half {
            "f16"
        } else {
            match scalar {
                Scalar::Float => "f32",
                Scalar::Int => "i32",
                Scalar::Uint => "u32",
            }
        };
        let text = match count {
            1 => one.to_string(),
            count => format!("vec{count}<{one}>"),
        };
        Ok(Given {
            name,
            ty,
            text,
            value,
        })
    }

    /// The words the driver gives on an image and its sampler, as `i0` to `i4`.
    fn infos(
        &mut self,
        given: &mut Vec<Given>,
        image: &Handle,
        sampler: Option<&Handle>,
    ) -> Fail<()> {
        let uint = self.uint();
        let names = ["i0", "i1", "i2", "i3", "i4"];
        for (at, name) in names.into_iter().enumerate() {
            let of = match (at, sampler) {
                (0, _) => image,
                (_, Some(sampler)) => sampler,
                (_, None) => break,
            };
            let value = self.info(of, at as u32)?;
            given.push(Given {
                name,
                ty: uint,
                text: "u32".into(),
                value,
            });
        }
        Ok(())
    }

    fn texture(&mut self, of: &Handle, image: &ImageType, part: u32, reads: bool) -> Fail<String> {
        let depth = matches!(part, DEPTH | DEPTH_FACES);
        let mut image = *image;
        if matches!(part, FACES | DEPTH_FACES) {
            image.dim = spirv::Dim::Dim2D;
            image.arrayed = true;
        }
        let key = (of.set, of.binding, of.element.unwrap_or(0), part);
        self.resource(key, Kind::Texture { image, depth })?;
        let one = self.resources.get_mut(&key).expect("a used image");
        one.read |= reads;
        Ok(texture_name(&key))
    }

    fn sampler(&mut self, of: &Handle, comparison: bool) -> Fail<String> {
        let part = if comparison { COMPARISON } else { SAMPLER };
        let key = (of.set, of.binding, of.element.unwrap_or(0), part);
        self.resource(key, Kind::Sampler { comparison })?;
        Ok(texture_name(&key))
    }

    fn operands(&mut self, words: &[u32], dim: spirv::Dim) -> Fail<Operands> {
        let mut out = Operands::default();
        let Some(mask) = words.first() else {
            return Ok(out);
        };
        let mut rest = words[1..].iter().copied();
        let mut next = || rest.next().ok_or("an image's operands are cut short");
        // Which memory accesses come before is told apart by barriers, which WebGPU makes.
        let known = 0x1 | 0x2 | 0x4 | 0x8 | 0x40 | 0x100 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000;
        if mask & !known != 0 {
            return Err("an offset or a least level worked out while the shader runs".into());
        }
        if mask & 0x1 != 0 {
            out.bias = Some(next()?);
        }
        if mask & 0x2 != 0 {
            out.lod = Some(next()?);
        }
        if mask & 0x4 != 0 {
            out.grad = Some((next()?, next()?));
        }
        if mask & 0x8 != 0 {
            let id = next()?;
            let all = self.module.scalars(id)?;
            for (at, one) in all.iter().take(3).enumerate() {
                out.offset[at] = *one as i32;
            }
            if dim == spirv::Dim::DimCube {
                return Err("an offset on a cube".into());
            }
        }
        if mask & 0x40 != 0 {
            out.sample = Some(next()?);
        }
        Ok(out)
    }

    pub(super) fn image(&mut self, op: Op, w: &[u32]) -> Fail<()> {
        if op == Op::ImageWrite {
            return self.image_write(w);
        }
        if w.len() < 3 {
            return Err("an instruction is cut short".into());
        }
        self.types.insert(w[1], w[0]);
        let (project, compare, gather) = match op {
            Op::ImageSampleImplicitLod | Op::ImageSampleExplicitLod => (false, false, false),
            Op::ImageSampleDrefImplicitLod | Op::ImageSampleDrefExplicitLod => (false, true, false),
            Op::ImageSampleProjImplicitLod | Op::ImageSampleProjExplicitLod => (true, false, false),
            Op::ImageSampleProjDrefImplicitLod | Op::ImageSampleProjDrefExplicitLod => {
                (true, true, false)
            }
            Op::ImageGather => (false, false, true),
            Op::ImageDrefGather => (false, true, true),
            Op::ImageFetch | Op::ImageRead => return self.image_read(w),
            Op::ImageQuerySizeLod
            | Op::ImageQuerySize
            | Op::ImageQueryLevels
            | Op::ImageQuerySamples => return self.image_query(op, w),
            Op::ImageQueryLod => return self.image_lod(w),
            _ => return Err("an operation on images WebGPU has nothing for".into()),
        };
        let Val::Sampled(image, ty, sampler) = self.val(w[2])? else {
            return Err("a lookup without a sampler".into());
        };
        let coordinate = *w.get(3).ok_or("a lookup without a place")?;
        let extra = compare || gather;
        let operands = self.operands(&w[if extra { 5 } else { 4 }.min(w.len())..], ty.dim)?;
        let extra = if extra {
            Some(*w.get(4).ok_or("a lookup is cut short")?)
        } else {
            None
        };
        let conversion = self.place(image.set, image.binding)?.conversion.clone();
        if let Some(conversion) = conversion {
            if compare || gather || ty.arrayed {
                return Err("a converted image looked up another way than sampled".into());
            }
            return self.converted(w, &image, &ty, &sampler, &conversion, project);
        }

        let scalar = self.scalar(ty.sampled)?;
        let cube = ty.dim == spirv::Dim::DimCube;
        let fragment = self.request.stage == Stage::Fragment;
        let mut given = vec![self.given("p", coordinate)?];
        let mut level = if fragment {
            Level::Implicit
        } else {
            Level::First
        };
        if let Some(lod) = operands.lod {
            level = if !self.unbounded(lod) && self.is_zero(lod) {
                Level::First
            } else {
                given.push(self.given("lod", lod)?);
                Level::Given
            };
        }
        if let Some((x, y)) = operands.grad {
            given.push(self.given("gx", x)?);
            given.push(self.given("gy", y)?);
            level = Level::Grad;
        }
        let bias = match operands.bias {
            Some(bias) if fragment => {
                given.push(self.given("bias", bias)?);
                true
            }
            _ => false,
        };
        let mut component = 0;
        if compare {
            given.push(self.given("r", extra.expect("read above"))?);
        } else if let Some(id) = extra {
            component = self.literal(id).ok_or("a component that is no constant")?;
        }
        // What no WebGPU sampler does, whatever the sampler is.
        let chosen = compare && !gather && (bias || matches!(level, Level::Given | Level::Grad));
        let by_hand = scalar != Scalar::Float || chosen;
        let special = self.special(&image) || self.special(&sampler);
        if by_hand || special {
            self.infos(&mut given, &image, Some(&sampler))?;
        }

        let mut body = place_text(&ty, project, compare, self.scalar_place(coordinate)?);
        if matches!(level, Level::Grad) {
            let (x, y) = match ty.dim {
                spirv::Dim::Dim1D => (
                    "vec2<f32>(gx, 0.0)".to_string(),
                    "vec2<f32>(gy, 0.0)".to_string(),
                ),
                spirv::Dim::Dim2D => ("gx.xy".into(), "gy.xy".into()),
                _ => ("gx.xyz".into(), "gy.xyz".into()),
            };
            let _ = writeln!(body, "    let dx = {x}; let dy = {y};");
        }
        let mut more = String::new();
        let value = letter(scalar);
        let out = if compare && !gather {
            "f32".to_string()
        } else {
            format!("vec4<{value}32>")
        };
        let hand = if by_hand || special {
            let part = match (cube, compare) {
                (true, true) => DEPTH_FACES,
                (true, false) => FACES,
                (false, true) => DEPTH,
                (false, false) => 0,
            };
            // A cube is only taken apart where it has to be.
            if cube && !by_hand && !compare {
                None
            } else {
                let name = self.texture(&image, &ty, part, true)?;
                let call = by_hand_text(&mut more, &name, &ty, scalar, compare, gather, &operands);
                Some(call)
            }
        } else {
            None
        };
        if let (true, Some(call)) = (by_hand, &hand) {
            if !gather {
                body.push_str(&hand_level(&ty, &level, bias));
            }
            if gather && !compare {
                body.push_str(&gathered_by_hand(call, component, value));
            } else if compare {
                let _ = writeln!(body, "    return {};", compared(call, gather));
            } else {
                let _ = writeln!(body, "    return dsx_swizzle_{value}({call}, i0);");
            }
        } else {
            let texture = self.texture(&image, &ty, if compare { DEPTH } else { 0 }, true)?;
            let name = self.sampler(&sampler, compare)?;
            self.pair(&image, &sampler, compare);
            if let Some(call) = &hand {
                let _ = writeln!(body, "    if (i1 & dsx_by_hand) != 0u {{");
                if !gather {
                    body.push_str(&hand_level(&ty, &level, bias));
                }
                if gather && !compare {
                    body.push_str(&gathered_by_hand(call, component, value));
                } else if compare {
                    let _ = writeln!(body, "    return {};", compared(call, gather));
                } else {
                    let _ = writeln!(body, "    return dsx_swizzle_f({call}, i0);");
                }
                body.push_str("    }\n");
            }
            let layer = if ty.arrayed { ", l" } else { "" };
            let offset = offset_text(&ty, &operands.offset);
            let start = format!("{texture}, {name}, c{layer}");
            if gather && !compare && special {
                // The component a swizzle picks is known only now.
                let _ = writeln!(body, "    let s = (i0 >> {}u) & 7u;", component * 3);
                body.push_str("    switch s {\n");
                for each in 0..4 {
                    let _ = writeln!(
                        body,
                        "    case {each}u: {{ return textureGather({each}, {start}{offset}); }}"
                    );
                }
                body.push_str(
                    "    default: { return vec4<f32>(select(0.0, 1.0, s == 5u)); }\n    }\n",
                );
            } else if gather && !compare {
                let _ = writeln!(
                    body,
                    "    return textureGather({component}, {start}{offset});"
                );
            } else if gather {
                let mut call = format!("textureGatherCompare({start}, d{offset})");
                if special {
                    call = compared(&call, true);
                }
                let _ = writeln!(body, "    return {call};");
            } else if compare {
                let call = match level {
                    Level::Implicit => "textureSampleCompare",
                    _ => "textureSampleCompareLevel",
                };
                let mut call = format!("{call}({start}, d{offset})");
                if special {
                    call = compared(&call, false);
                }
                let _ = writeln!(body, "    return {call};");
            } else {
                // The sampler's own bias, which WebGPU's have none of.
                let own = if special { "bitcast<f32>(i4)" } else { "0.0" };
                let call = match (&level, bias, special) {
                    (Level::Implicit, false, false) => format!("textureSample({start}{offset})"),
                    (Level::Implicit, true, _) => {
                        format!("textureSampleBias({start}, bias + {own}{offset})")
                    }
                    (Level::Implicit, false, true) => {
                        format!("textureSampleBias({start}, {own}{offset})")
                    }
                    (Level::First, ..) => format!("textureSampleLevel({start}, {own}{offset})"),
                    (Level::Given, ..) => {
                        format!("textureSampleLevel({start}, lod + {own}{offset})")
                    }
                    (Level::Grad, _, false) => {
                        format!("textureSampleGrad({start}, dx, dy{offset})")
                    }
                    (Level::Grad, _, true) => {
                        let scale = format!("exp2({own})");
                        format!("textureSampleGrad({start}, dx * {scale}, dy * {scale}{offset})")
                    }
                };
                if special {
                    let _ = writeln!(body, "    return dsx_swizzle_f({call}, i0);");
                } else {
                    let _ = writeln!(body, "    return {call};");
                }
            }
        }
        let result = self.ty(w[0])?;
        let made = self.written((result, out), given, &body, &more);
        self.bind(w[1], result, made);
        Ok(())
    }

    /// Remembers that the two are used together: WebGPU lets an image it cannot filter meet
    /// only samplers that do not.
    fn pair(&mut self, image: &Handle, sampler: &Handle, compare: bool) {
        if compare {
            return;
        }
        let place = |of: &Handle| (of.set, of.binding, of.element.unwrap_or(0));
        self.pairs.insert((place(image), place(sampler)));
    }

    fn is_zero(&self, id: u32) -> bool {
        self.module.bits(id).is_some_and(|bits| bits << 1 == 0)
    }

    /// Whether a place is a single number.
    fn scalar_place(&self, id: u32) -> Fail<bool> {
        let ty = self.type_of(id)?;
        Ok(!matches!(self.module.ty(ty)?, Type::Vector { .. }))
    }

    fn converted(
        &mut self,
        w: &[u32],
        image: &Handle,
        ty: &ImageType,
        sampler: &Handle,
        conversion: &Conversion,
        project: bool,
    ) -> Fail<()> {
        let given = vec![self.given("p", w[3])?];
        let mut body = place_text(ty, project, false, self.scalar_place(w[3])?);
        let name = self.sampler(sampler, false)?;
        self.pair(image, sampler, false);
        let mut planes = Vec::new();
        for plane in 0..conversion.planes {
            planes.push(self.texture(image, ty, plane, true)?);
        }
        let _ = writeln!(
            body,
            "    let y = textureSampleLevel({}, {name}, c, 0.0);",
            planes[0]
        );
        if planes.len() > 1 {
            // Colour that lies on the even texels of the brightness, not between them.
            let quarter = |on: bool| if on { "0.25" } else { "0.0" };
            let _ = writeln!(
                body,
                "    let m = c + vec2<f32>({}, {}) / vec2<f32>(textureDimensions({}));",
                quarter(conversion.even[0]),
                quarter(conversion.even[1]),
                planes[1],
            );
            let _ = writeln!(
                body,
                "    let b = textureSampleLevel({}, {name}, m, 0.0);",
                planes[1]
            );
        }
        match planes.len() {
            1 => body.push_str("    var v = y;\n"),
            2 => body.push_str("    var v = vec4<f32>(b.g, y.r, b.r, 1.0);\n"),
            _ => {
                let _ = writeln!(
                    body,
                    "    let e = textureSampleLevel({}, {name}, m, 0.0);",
                    planes[2]
                );
                body.push_str("    var v = vec4<f32>(e.r, y.r, b.r, 1.0);\n");
            }
        }
        let _ = writeln!(body, "    v = dsx_swizzle_f(v, {}u);", conversion.swizzle);
        body.push_str(&conversion.text());
        body.push_str("    return v;\n");
        let result = self.ty(w[0])?;
        let made = self.written((result, "vec4<f32>".into()), given, &body, "");
        self.bind(w[1], result, made);
        Ok(())
    }

    /// The pixel the fragment is for, kept where any function can read it.
    fn fragment_place(&mut self) -> u32 {
        let float = self.float();
        let four = self.vector(float, 4);
        let id = match self.fragment {
            Some(id) => id,
            None => {
                let pointer = self.pointer(StorageClass::Private, four);
                let id = self.fresh();
                let words = [pointer, id, StorageClass::Private as u32];
                put(&mut self.globals, Op::Variable, &words);
                self.fragment = Some(id);
                id
            }
        };
        self.op(Op::Load, four, &[id])
    }

    fn image_read(&mut self, w: &[u32]) -> Fail<()> {
        let (image, ty) = match self.val(w[2])? {
            Val::Image(image, ty) | Val::Sampled(image, ty, _) => (image, ty),
            _ => return Err("a read from no image".into()),
        };
        let coordinate = *w.get(3).ok_or("a read without a place")?;
        let operands = self.operands(&w[4.min(w.len())..], ty.dim)?;
        if self.place(image.set, image.binding)?.conversion.is_some() {
            return Err("a converted image read texel by texel".into());
        }
        let attachment = ty.dim == spirv::Dim::DimSubpassData;
        let storage = ty.usage == 2 && !attachment;
        let scalar = self.scalar(ty.sampled)?;
        let texture = self.texture(&image, &ty, 0, true)?;
        let mut given = vec![self.given("p", coordinate)?];
        let mut body = texel_text(&ty, self.scalar_place(coordinate)?, &operands.offset);
        if attachment {
            let value = self.fragment_place();
            let float = self.float();
            given.push(Given {
                name: "at",
                ty: self.vector(float, 4),
                text: "vec4<f32>".into(),
                value,
            });
            body = "    let c = vec2<i32>(at.xy) + vec2<i32>(p.xy);\n".into();
        }
        let mut call = format!("textureLoad({texture}, c");
        if ty.arrayed && !attachment || storage && ty.dim == spirv::Dim::DimCube {
            call.push_str(", l");
        }
        if ty.multisampled {
            let sample = operands.sample.ok_or("a sample that is not said")?;
            given.push(self.given("n", sample)?);
            call.push_str(", i32(n)");
        } else if !storage {
            match operands.lod {
                Some(lod) => {
                    given.push(self.given("lod", lod)?);
                    call.push_str(", i32(lod)");
                }
                None => call.push_str(", 0"),
            }
        }
        call.push(')');
        let value = letter(scalar);
        // What the other components of depth and stencil hold is not defined either, so an
        // image that is no colour is special.
        if !storage && self.special(&image) {
            self.infos(&mut given, &image, None)?;
            call = format!("dsx_swizzle_{value}({call}, i0)");
        }
        let _ = writeln!(body, "    return {call};");
        let result = self.ty(w[0])?;
        let made = self.written((result, format!("vec4<{value}32>")), given, &body, "");
        self.bind(w[1], result, made);
        Ok(())
    }

    fn image_write(&mut self, w: &[u32]) -> Fail<()> {
        if w.len() < 3 {
            return Err("an instruction is cut short".into());
        }
        let Val::Image(image, ty) = self.val(w[0])? else {
            return Err("a write to no image".into());
        };
        self.texture(&image, &ty, 0, false)?;
        let key = (image.set, image.binding, image.element.unwrap_or(0), 0);
        let one = self.resources.get_mut(&key).expect("a used image");
        one.written = true;
        self.writes = true;
        let texture = texture_name(&key);
        let given = vec![self.given("p", w[1])?, self.given("v", w[2])?];
        let mut body = texel_text(&ty, self.scalar_place(w[1])?, &[0; 3]);
        let value = letter(self.scalar(ty.sampled)?);
        let count = match self.module.ty(self.type_of(w[2])?)? {
            Type::Vector { count, .. } => *count,
            _ => 1,
        };
        let texel = match count {
            4 => "v".to_string(),
            3 => format!("vec4<{value}32>(v, 0)"),
            2 => format!("vec4<{value}32>(v, 0, 0)"),
            _ => format!("vec4<{value}32>(v, 0, 0, 0)"),
        };
        let layer = if ty.arrayed || ty.dim == spirv::Dim::DimCube {
            ", l"
        } else {
            ""
        };
        let _ = writeln!(body, "    textureStore({texture}, c{layer}, {texel});");
        // A function has to give something back for its stand-in to be written.
        body.push_str("    return 0u;\n");
        let uint = self.uint();
        self.written((uint, "u32".into()), given, &body, "");
        Ok(())
    }

    fn image_query(&mut self, op: Op, w: &[u32]) -> Fail<()> {
        let (image, ty) = match self.val(w[2])? {
            Val::Image(image, ty) | Val::Sampled(image, ty, _) => (image, ty),
            _ => return Err("a question about no image".into()),
        };
        let storage = ty.usage == 2;
        let texture = self.texture(&image, &ty, 0, false)?;
        let mut given = Vec::new();
        let count = match self.module.ty(w[0])? {
            Type::Vector { count, .. } => *count,
            _ => 1,
        };
        let one = match self.module.ty(w[0])?.clone() {
            Type::Vector { of, .. } => self.scalar(of)?,
            _ => self.scalar(w[0])?,
        };
        let out = match count {
            1 => format!("{}32", letter(one)),
            count => format!("vec{count}<{}32>", letter(one)),
        };
        let body = match op {
            Op::ImageQueryLevels => format!("    return {out}(textureNumLevels({texture}));\n"),
            Op::ImageQuerySamples => format!("    return {out}(textureNumSamples({texture}));\n"),
            _ => {
                let mut level = String::new();
                if op == Op::ImageQuerySizeLod {
                    given.push(self.given("lod", *w.get(3).ok_or("a size of no level")?)?);
                    level = ", i32(lod)".into();
                }
                let across = match ty.dim {
                    spirv::Dim::Dim1D => 1,
                    spirv::Dim::Dim3D => 3,
                    _ => 2,
                };
                let parts = ["x", "y", "z"][..across]
                    .iter()
                    .map(|part| format!("s.{part}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let layers = match (ty.arrayed, ty.dim == spirv::Dim::DimCube && storage) {
                    (true, true) => format!(", textureNumLayers({texture}) / 6u"),
                    (true, false) => format!(", textureNumLayers({texture})"),
                    _ => String::new(),
                };
                let whole = across as u32 + ty.arrayed as u32;
                let size = if whole == 1 {
                    format!("{out}({parts})")
                } else {
                    format!("{out}(vec{whole}<u32>({parts}{layers}))")
                };
                format!("    let s = textureDimensions({texture}{level});\n    return {size};\n")
            }
        };
        let result = self.ty(w[0])?;
        let made = self.written((result, out), given, &body, "");
        self.bind(w[1], result, made);
        Ok(())
    }

    fn image_lod(&mut self, w: &[u32]) -> Fail<()> {
        let Val::Sampled(image, ty, sampler) = self.val(w[2])? else {
            return Err("a level without a sampler".into());
        };
        let coordinate = *w.get(3).ok_or("a level of no place")?;
        let texture = self.texture(&image, &ty, 0, false)?;
        let mut given = vec![self.given("p", coordinate)?];
        self.infos(&mut given, &image, Some(&sampler))?;
        // The place here has no layer.
        let flat = ImageType {
            arrayed: false,
            ..ty
        };
        let mut body = place_text(&flat, false, false, self.scalar_place(coordinate)?);
        let _ = writeln!(body, "    let size = textureDimensions({texture}, 0);");
        body.push_str(&steps_text(&ty, "dpdx(c)", "dpdy(c)"));
        body.push_str("    let raw = dsx_lod(x, y) + bitcast<f32>(i4);\n");
        body.push_str("    let near = clamp(raw, bitcast<f32>(i2), bitcast<f32>(i3));\n");
        let _ = writeln!(
            body,
            "    let level = clamp(near, 0.0, f32(textureNumLevels({texture}) - 1u));"
        );
        body.push_str(
            "    let whole = select(ceil(level + 0.5) - 1.0, level, (i1 & dsx_mip_linear) != 0u);\n",
        );
        body.push_str("    return vec2<f32>(whole, raw);\n");
        let result = self.ty(w[0])?;
        let made = self.written((result, "vec2<f32>".into()), given, &body, "");
        self.bind(w[1], result, made);
        Ok(())
    }

    /// The declaration of a texture or a sampler, in WGSL.
    pub(super) fn declaration(key: &Key, slot: (u32, u32), kind: &UsedKind) -> String {
        let one = |scalar: Scalar| format!("{}32", letter(scalar));
        let dimension = |dimension: &Dimension| match dimension {
            Dimension::Plane => "2d",
            Dimension::Layers => "2d_array",
            Dimension::Cube => "cube",
            Dimension::Cubes => "cube_array",
            Dimension::Volume => "3d",
        };
        let ty = match kind {
            UsedKind::Sampler { comparison: true } => "sampler_comparison".to_string(),
            UsedKind::Sampler { .. } => "sampler".to_string(),
            UsedKind::Texture {
                depth: true,
                dimension: of,
                multisampled,
                ..
            } => {
                let many = if *multisampled { "multisampled_" } else { "" };
                format!("texture_depth_{many}{}", dimension(of))
            }
            UsedKind::Texture {
                scalar,
                dimension: of,
                multisampled,
                ..
            } => {
                let many = if *multisampled { "multisampled_" } else { "" };
                format!("texture_{many}{}<{}>", dimension(of), one(*scalar))
            }
            UsedKind::Image {
                format,
                access,
                dimension: of,
            } => {
                let access = match access {
                    Access::Read => "read",
                    Access::Write => "write",
                    Access::ReadWrite => "read_write",
                };
                let format: &StorageFormat = format;
                format!(
                    "texture_storage_{}<{}, {access}>",
                    dimension(of),
                    format.name()
                )
            }
            UsedKind::Uniform { .. } | UsedKind::Storage { .. } => return String::new(),
        };
        format!(
            "@group({}) @binding({}) var {}: {ty};\n",
            slot.0,
            slot.1,
            texture_name(key)
        )
    }

    pub(super) fn used_texture(
        &self,
        one: &Resource,
        image: &ImageType,
        depth: bool,
    ) -> Fail<UsedKind> {
        let scalar = self.scalar(image.sampled)?;
        let storage = image.usage == 2 && image.dim != spirv::Dim::DimSubpassData;
        let dimension = shape(image, storage)?;
        if !storage {
            if image.multisampled && dimension != Dimension::Plane {
                return Err("an array of images with samples".into());
            }
            return Ok(UsedKind::Texture {
                scalar,
                depth,
                dimension,
                multisampled: image.multisampled,
            });
        }
        let format = StorageFormat::from_spirv(image.format)
            .ok_or("a storage image of a format WebGPU cannot store to")?;
        let access = match (one.read, one.written) {
            (true, true) if format.reads_and_writes() => Access::ReadWrite,
            (true, true) => {
                return Err("a storage image both read and written that is not 32 bits".into());
            }
            (_, true) => Access::Write,
            _ => Access::Read,
        };
        Ok(UsedKind::Image {
            format,
            access,
            dimension,
        })
    }
}

/// `c`, the place, `l`, the layer, and `d`, the depth to compare with.
fn place_text(ty: &ImageType, project: bool, compare: bool, scalar: bool) -> String {
    use spirv::Dim;
    let parts = ["x", "y", "z", "w"];
    let count = match ty.dim {
        Dim::Dim1D => 1,
        Dim::Dim2D => 2,
        _ => 3,
    };
    let by = if project {
        format!(" / p.{}", parts[count])
    } else {
        String::new()
    };
    let mut out = match (ty.dim, scalar) {
        (Dim::Dim1D, true) => "    let c = vec2<f32>(p, 0.5);\n".to_string(),
        (Dim::Dim1D, false) => format!("    let c = vec2<f32>(p.x{by}, 0.5);\n"),
        (Dim::Dim2D, _) => format!("    let c = p.xy{by};\n"),
        _ => format!("    let c = p.xyz{by};\n"),
    };
    if ty.arrayed {
        let _ = writeln!(out, "    let l = max(i32(round(p.{})), 0);", parts[count]);
    }
    if compare {
        let _ = writeln!(out, "    let d = r{by};");
    }
    out
}

/// `c`, the texel, and `l`, the layer.
fn texel_text(ty: &ImageType, scalar: bool, offset: &[i32; 3]) -> String {
    use spirv::Dim;
    let [x, y, z] = offset;
    let (mut out, layer) = match ty.dim {
        Dim::Dim1D if scalar => (format!("    let c = vec2<i32>(i32(p) + {x}, 0);\n"), "y"),
        Dim::Dim1D => (format!("    let c = vec2<i32>(i32(p.x) + {x}, 0);\n"), "y"),
        Dim::Dim3D => (
            format!("    let c = vec3<i32>(p.xyz) + vec3<i32>({x}, {y}, {z});\n"),
            "",
        ),
        _ => (
            format!("    let c = vec2<i32>(p.xy) + vec2<i32>({x}, {y});\n"),
            "z",
        ),
    };
    if ty.arrayed || ty.dim == Dim::DimCube {
        let _ = writeln!(out, "    let l = i32(p.{layer});");
    }
    out
}

fn offset_text(ty: &ImageType, offset: &[i32; 3]) -> String {
    let [x, y, z] = offset;
    if *offset == [0; 3] {
        return String::new();
    }
    match ty.dim {
        spirv::Dim::Dim1D => format!(", vec2<i32>({x}, 0)"),
        spirv::Dim::Dim3D => format!(", vec3<i32>({x}, {y}, {z})"),
        _ => format!(", vec2<i32>({x}, {y})"),
    }
}

/// `x` and `y`: how many texels of `size` the place moves by for these changes of it.
fn steps_text(ty: &ImageType, dx: &str, dy: &str) -> String {
    match ty.dim {
        spirv::Dim::Dim3D => {
            format!("    let x = {dx} * vec3<f32>(size); let y = {dy} * vec3<f32>(size);\n")
        }
        spirv::Dim::DimCube => format!(
            "    let x = dsx_face_step(c, {dx}) * f32(size.x);\n    \
             let y = dsx_face_step(c, {dy}) * f32(size.x);\n"
        ),
        // A line is one texel high and does not move across it.
        spirv::Dim::Dim1D => format!(
            "    let x = vec3<f32>(({dx}).x * f32(size.x), 0.0, 0.0);\n    \
             let y = vec3<f32>(({dy}).x * f32(size.x), 0.0, 0.0);\n"
        ),
        _ => format!(
            "    let x = vec3<f32>({dx} * vec2<f32>(size.xy), 0.0);\n    \
             let y = vec3<f32>({dy} * vec2<f32>(size.xy), 0.0);\n"
        ),
    }
}

/// `near`: the level of detail before the image's own levels bound it.
fn hand_level(ty: &ImageType, level: &Level, bias: bool) -> String {
    let mut out = String::new();
    let raw = match level {
        Level::First => "0.0",
        Level::Given => "lod",
        Level::Implicit | Level::Grad => {
            out.push_str("    let size = dsx_hand_size();\n");
            let (dx, dy) = match level {
                Level::Grad => ("dx", "dy"),
                _ => ("dpdx(c)", "dpdy(c)"),
            };
            out.push_str(&steps_text(ty, dx, dy));
            "dsx_lod(x, y)"
        }
    };
    let bias = if bias { " + bias" } else { "" };
    let _ = writeln!(
        out,
        "    let near = clamp({raw}{bias} + bitcast<f32>(i4), bitcast<f32>(i2), bitcast<f32>(i3));"
    );
    out
}

/// A comparison's result with the image's swizzle, for which it is the red component.
fn compared(call: &str, gather: bool) -> String {
    if !gather {
        return format!("dsx_pick_f(vec4<f32>({call}, 0.0, 0.0, 1.0), i0 & 7u)");
    }
    format!("select({call}, vec4<f32>(select(0.0, 1.0, (i0 & 7u) == 5u)), (i0 & 7u) != 0u)")
}

fn gathered_by_hand(call: &str, component: u32, value: &str) -> String {
    let texel = |at: u32| format!("dsx_pick_{value}({call}[{at}], s)");
    format!(
        "    let s = (i0 >> {}u) & 7u;\n    let g = {call};\n    \
         return vec4<{value}32>({}, {}, {}, {});\n",
        component * 3,
        texel(0).replace(call, "g"),
        texel(1).replace(call, "g"),
        texel(2).replace(call, "g"),
        texel(3).replace(call, "g"),
    )
}

/// Writes the functions that read an image texel by texel, and gives the call that does. The
/// names they are given end in `NAME`, which becomes the function's own.
fn by_hand_text(
    more: &mut String,
    texture: &str,
    ty: &ImageType,
    scalar: Scalar,
    compare: bool,
    gather: bool,
    operands: &Operands,
) -> String {
    use spirv::Dim;
    let cube = ty.dim == Dim::DimCube;
    let volume = ty.dim == Dim::Dim3D;
    let n = if volume { 3 } else { 2 };
    let value = letter(scalar);
    let texel = if compare {
        "f32".to_string()
    } else {
        format!("vec4<{value}32>")
    };
    let zero = format!("{texel}()");
    let place = if cube { 3 } else { n };
    let layered = ty.arrayed || cube;
    let _ = writeln!(
        more,
        "fn dsx_hand_size() -> vec{n}<u32> {{ return textureDimensions({texture}, 0); }}"
    );

    // One texel, wherever the address modes put it.
    let _ = writeln!(
        more,
        "fn dsx_hand_texel(at: vec{n}<i32>, face: i32, l: i32, level: i32, f: u32, r: f32) -> {texel} {{"
    );
    let _ = writeln!(
        more,
        "    let size = vec{n}<i32>(textureDimensions({texture}, level));"
    );
    let give = |load: &str| {
        if compare {
            format!("dsx_compare(f, r, {load})")
        } else {
            load.to_string()
        }
    };
    if cube {
        // Past an edge the texel is the next face's.
        more.push_str(
            "    var i = at;\n    var on = face;\n    \
             if any(at < vec2<i32>(0)) || any(at >= size) {\n        \
             let q = dsx_face(dsx_direction((vec2<f32>(at) + 0.5) / vec2<f32>(size), face));\n        \
             on = i32(q.z);\n        \
             i = clamp(vec2<i32>(floor(q.xy * vec2<f32>(size))), vec2<i32>(0), size - 1);\n    }\n",
        );
        let load = format!("textureLoad({texture}, i, l * 6 + on, level)");
        let _ = writeln!(more, "    return {};\n}}", give(&load));
    } else {
        let mode = |axis: u32| match (ty.dim, axis) {
            (Dim::Dim1D, 1) => "2u".to_string(),
            _ => format!("(f >> {}u) & 7u", axis * 3),
        };
        let parts = ["x", "y", "z"][..n]
            .iter()
            .enumerate()
            .map(|(axis, part)| format!("dsx_wrap(at.{part}, size.{part}, {})", mode(axis as u32)))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(more, "    let i = vec{n}<i32>({parts});");
        let border = if compare {
            "dsx_compare(f, r, dsx_border(f).x)".to_string()
        } else {
            format!("{texel}(dsx_border(f))")
        };
        let _ = writeln!(
            more,
            "    if any(i < vec{n}<i32>(0)) {{ return {border}; }}"
        );
        let layer = if layered { "l, " } else { "" };
        let load = format!("textureLoad({texture}, i, {layer}level)");
        let _ = writeln!(more, "    return {};\n}}", give(&load));
    }

    let [ox, oy, oz] = operands.offset;
    let offset = match (ty.dim, n) {
        (Dim::Dim1D, _) => format!("vec2<i32>({ox}, 0)"),
        (_, 3) => format!("vec3<i32>({ox}, {oy}, {oz})"),
        _ => format!("vec2<i32>({ox}, {oy})"),
    };
    let start = |more: &mut String| {
        let _ = writeln!(
            more,
            "    let size = vec{n}<f32>(textureDimensions({texture}, level));"
        );
        if cube {
            more.push_str(
                "    let q = dsx_face(c);\n    let face = i32(q.z);\n    let p = q.xy * size;\n",
            );
        } else {
            more.push_str("    let face = 0;\n");
            if ty.dim == Dim::Dim1D {
                more.push_str(
                    "    var p = c * size;\n    if (f & dsx_unnormalized) != 0u { p.x = c.x; }\n",
                );
            } else {
                more.push_str("    let p = select(c * size, c, (f & dsx_unnormalized) != 0u);\n");
            }
        }
    };
    if gather {
        let out = if compare {
            "vec4<f32>".to_string()
        } else {
            format!("array<{texel}, 4>")
        };
        let _ = writeln!(
            more,
            "fn dsx_hand_gather(c: vec{place}<f32>, l: i32, f: u32, r: f32) -> {out} {{\n    let level = 0;"
        );
        start(more);
        let _ = writeln!(more, "    let b = vec{n}<i32>(floor(p - 0.5)) + {offset};");
        let each = [(0, 1), (1, 1), (1, 0), (0, 0)]
            .map(|(x, y)| format!("dsx_hand_texel(b + vec2<i32>({x}, {y}), face, l, level, f, r)"))
            .join(", ");
        let _ = writeln!(more, "    return {out}({each});\n}}");
    } else {
        let _ = writeln!(
            more,
            "fn dsx_hand_level(c: vec{place}<f32>, l: i32, level: i32, linear: bool, f: u32, r: f32) -> {texel} {{"
        );
        start(more);
        if scalar == Scalar::Float {
            let _ = writeln!(more, "    if linear {{");
            let _ = writeln!(more, "    let b = vec{n}<i32>(floor(p - 0.5)) + {offset};");
            let _ = writeln!(more, "    let w = fract(p - 0.5);");
            let _ = writeln!(more, "    var sum = {zero};");
            let _ = writeln!(more, "    var all = 0.0;");
            let _ = writeln!(more, "    for (var k = 0; k < {}; k++) {{", 1 << n);
            let bits = ["k & 1", "(k >> 1u) & 1", "(k >> 2u) & 1"][..n].join(", ");
            let _ = writeln!(more, "        let o = vec{n}<i32>({bits});");
            let _ = writeln!(
                more,
                "        let part = select(1.0 - w, w, o == vec{n}<i32>(1));"
            );
            let product = ["part.x", "part.y", "part.z"][..n].join(" * ");
            let _ = writeln!(more, "        let much = {product};");
            if cube {
                // At a corner only three texels meet.
                more.push_str(
                    "        let out = (b + o < vec2<i32>(0)) | (b + o >= vec2<i32>(size));\n        \
                     if all(out) { continue; }\n",
                );
            }
            more.push_str(
                "        if much > 0.0 { sum += much * dsx_hand_texel(b + o, face, l, level, f, r); }\n        \
                 all += much;\n    }\n",
            );
            more.push_str(if cube {
                "    return sum / max(all, 1e-6);\n    }\n"
            } else {
                "    return sum;\n    }\n"
            });
        }
        let _ = writeln!(
            more,
            "    return dsx_hand_texel(vec{n}<i32>(floor(p)) + {offset}, face, l, level, f, r);\n}}"
        );
        // The levels of detail, as the sampler's filters say.
        let _ = writeln!(
            more,
            "fn dsx_hand(c: vec{place}<f32>, l: i32, near: f32, f: u32, r: f32) -> {texel} {{"
        );
        more.push_str(
            "    let linear = (f & select(dsx_min_linear, dsx_mag_linear, near <= 0.0)) != 0u;\n",
        );
        let _ = writeln!(
            more,
            "    let level = clamp(near, 0.0, f32(textureNumLevels({texture}) - 1u));"
        );
        if scalar == Scalar::Float {
            more.push_str(
                "    if (f & dsx_mip_linear) != 0u {\n        \
                 let a = dsx_hand_level(c, l, i32(floor(level)), linear, f, r);\n        \
                 if fract(level) == 0.0 { return a; }\n        \
                 let b = dsx_hand_level(c, l, i32(floor(level)) + 1, linear, f, r);\n        \
                 return mix(a, b, fract(level));\n    }\n",
            );
        }
        more.push_str(
            "    return dsx_hand_level(c, l, i32(ceil(level + 0.5)) - 1, linear, f, r);\n}\n",
        );
    }
    let layer = if ty.arrayed {
        format!(
            "min(l, i32(textureNumLayers({texture}){}) - 1)",
            if cube { " / 6u" } else { "" }
        )
    } else {
        "0".into()
    };
    let depth = if compare { "d" } else { "0.0" };
    if gather {
        format!("dsx_hand_gather(c, {layer}, i1, {depth})")
    } else {
        format!("dsx_hand(c, {layer}, near, i1, {depth})")
    }
}
