//! Rewrites a SPIR-V module into one WGSL can say.
//!
//! WebGPU has no combined image samplers, no descriptor arrays, no push constants, no memory
//! layouts of the shader's choosing, no matrices or arrays between stages and no pointers to
//! resources. So the module is written again from the entry point, a function at a time:
//!
//! - A buffer's block becomes an array of 32 bit words, and each load and store works out its
//!   place from the offsets the module declares. Any layout reads right that way.
//! - An image and the sampler it is combined with become two variables, an array of them a
//!   variable for each element used, and a function that is handed one is written once for
//!   each it is handed.
//! - Every input and output becomes a private variable, which a new entry point fills from and
//!   copies to variables of single scalars and vectors.
//!
//! What cannot be said right is refused with the reason, which fails the pipeline.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use spirv::{BuiltIn, Decoration, GlslStd450Op as Gl, Op, StorageClass};

use super::module::{ImageType, Inst, Module, Type, Value};
use super::{Access, Dimension, Driver, Place, Request, Scalar, Stage, Used, UsedKind, Varying};

type Fail<T> = Result<T, String>;

/// The words of the driver's own uniform buffer before the push constants.
pub const DRIVER_FIXED: u32 = 8;
/// The words of push constants a pipeline layout may have (128 bytes).
pub const DRIVER_PUSH: u32 = 32;
/// Where the words on each image and sampler begin.
pub const DRIVER_INFO: u32 = DRIVER_FIXED + DRIVER_PUSH;
/// The words on each: the image's swizzle, then the sampler's modes, least and greatest level
/// and bias.
pub const INFO_WORDS: u32 = 5;
/// The driver's buffer is bound beside the last set's resources, under this number.
pub const DRIVER_BINDING: u32 = 999;
/// Its number when it is a storage buffer.
pub const STORED_DRIVER_BINDING: u32 = 998;
/// The group it is bound in.
pub const DRIVER_GROUP: u32 = 3;

/// A resource of the module: its set, its binding, the element of the array, and which part of
/// it. Planes of a YCbCr image are parts 0 to 2.
type Key = (u32, u32, u32, u32);
/// An image and a sampler it is read with, each as its set, its binding and its element.
pub type Pair = ((u32, u32, u32), (u32, u32, u32));
const SAMPLER: u32 = 3;
/// The same image and sampler, as a shader that compares reads them.
const DEPTH: u32 = 4;
const COMPARISON: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Block {
    set: u32,
    binding: u32,
    /// `None` until an array of blocks is indexed.
    element: Option<u32>,
    push: bool,
    uniform: bool,
    /// In words from the block's start: a constant part, and an id that holds the rest.
    offset: u32,
    rest: Option<u32>,
    /// Whether `rest` is a multiple of 4.
    aligned: bool,
    /// What it points at, of the module's types.
    ty: u32,
    /// The words between a matrix' columns (or rows, when `true`).
    matrix: Option<(u32, bool)>,
    /// The words between a vector's components.
    step: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Handle {
    set: u32,
    binding: u32,
    element: Option<u32>,
    ty: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Val {
    Id(u32),
    Block(Block),
    /// A pointer to an image, a sampler or an array of them.
    Handle(Handle),
    Image(Handle, ImageType),
    Sampler(Handle),
    Sampled(Handle, ImageType, Handle),
}

#[derive(Debug, Clone)]
enum Kind {
    Words { uniform: bool },
    Texture { image: ImageType, depth: bool },
    Sampler { comparison: bool },
}

#[derive(Debug, Clone)]
struct Resource {
    variable: u32,
    ty: u32,
    pointer: u32,
    /// The type of the image with a sampler.
    sampled: u32,
    kind: Kind,
    read: bool,
    written: bool,
    atomic: bool,
    words: u32,
}

/// A leaf of an input or an output: where in the variable, and as what it crosses.
struct Leaf {
    path: Vec<u32>,
    ty: u32,
    location: u32,
    component: u32,
    flat: bool,
    centroid: bool,
    sample: bool,
    straight: bool,
}

pub struct Lowered {
    pub code: Vec<u32>,
    pub used: Vec<Used>,
    pub inputs: Vec<Varying>,
    pub outputs: Vec<Varying>,
    pub driver: Option<Driver>,
    pub group: [u32; 3],
    pub writes: bool,
    /// The names of the functions whose bodies are given in WGSL.
    pub helpers: BTreeSet<String>,
    /// The textures and samplers, declared in WGSL.
    pub declared: String,
    /// Functions written for one use of an image: the name, and the text after it.
    pub bodies: Vec<(String, String)>,
    /// Each image sampled with each sampler, both as set, binding and element.
    pub pairs: Vec<Pair>,
}

pub struct Lower<'a> {
    module: Module,
    request: &'a Request<'a>,
    next: u32,
    names: Vec<u32>,
    decorations: Vec<u32>,
    globals: Vec<u32>,
    functions: Vec<u32>,
    /// Types and constants written so far, by what they are.
    known: HashMap<(u32, Vec<u32>), u32>,
    /// The module's constants, as written.
    constants: HashMap<u32, u32>,
    resources: BTreeMap<Key, Resource>,
    /// Private variables for the module's own, for its inputs and for its outputs.
    variables: BTreeMap<u32, u32>,
    /// The built-in members of output blocks something is stored to.
    members: HashSet<(u32, u32)>,
    instances: HashMap<(u32, Vec<Option<Val>>), u32>,
    helpers: BTreeMap<String, u32>,
    driver: Option<u32>,
    /// Whether the driver's words are in a storage buffer.
    stored: bool,
    /// Buffers whose atomics compare signed numbers.
    signed: HashSet<(u32, u32, u32)>,
    writes: bool,
    glsl: u32,
    /// The words of each uniform block, by its set and binding.
    sizes: HashMap<(u32, u32), u32>,
    /// Where the fragment is, for reads of input attachments.
    fragment: Option<u32>,
    /// The built-in inputs the entry point has loaded.
    crossed: HashMap<u32, u32>,
    declared: String,
    /// The names of the functions written for images, by their text.
    bodies: HashMap<String, String>,
    pairs: BTreeSet<Pair>,
    // The function being written.
    body: Vec<u32>,
    env: HashMap<u32, Val>,
    types: HashMap<u32, u32>,
}

fn put(out: &mut Vec<u32>, op: Op, words: &[u32]) {
    out.push(((words.len() as u32 + 1) << 16) | op as u32);
    out.extend_from_slice(words);
}

fn text(name: &str) -> Vec<u32> {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().expect("4 bytes")))
        .collect()
}

impl<'a> Lower<'a> {
    pub fn new(module: Module, request: &'a Request<'a>) -> Lower<'a> {
        Lower {
            module,
            request,
            next: 1,
            names: Vec::new(),
            decorations: Vec::new(),
            globals: Vec::new(),
            functions: Vec::new(),
            known: HashMap::new(),
            constants: HashMap::new(),
            resources: BTreeMap::new(),
            variables: BTreeMap::new(),
            members: HashSet::new(),
            instances: HashMap::new(),
            helpers: BTreeMap::new(),
            driver: None,
            stored: false,
            signed: HashSet::new(),
            writes: false,
            glsl: 0,
            sizes: HashMap::new(),
            fragment: None,
            crossed: HashMap::new(),
            declared: String::new(),
            bodies: HashMap::new(),
            pairs: BTreeSet::new(),
            body: Vec::new(),
            env: HashMap::new(),
            types: HashMap::new(),
        }
    }

    fn fresh(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }

    // Types and constants, each written once.

    fn known(&mut self, op: Op, words: &[u32]) -> u32 {
        let key = (op as u32, words.to_vec());
        if let Some(id) = self.known.get(&key) {
            return *id;
        }
        let id = self.fresh();
        let mut all = Vec::with_capacity(words.len() + 1);
        if op as u32 >= Op::ConstantTrue as u32 {
            // A constant's type comes before its id.
            all.push(words[0]);
            all.push(id);
            all.extend_from_slice(&words[1..]);
        } else {
            all.push(id);
            all.extend_from_slice(words);
        }
        put(&mut self.globals, op, &all);
        self.known.insert(key, id);
        id
    }

    fn void(&mut self) -> u32 {
        self.known(Op::TypeVoid, &[])
    }
    fn bool(&mut self) -> u32 {
        self.known(Op::TypeBool, &[])
    }
    fn uint(&mut self) -> u32 {
        self.known(Op::TypeInt, &[32, 0])
    }
    fn int(&mut self) -> u32 {
        self.known(Op::TypeInt, &[32, 1])
    }
    fn float(&mut self) -> u32 {
        self.known(Op::TypeFloat, &[32])
    }
    fn vector(&mut self, of: u32, count: u32) -> u32 {
        if count == 1 {
            return of;
        }
        self.known(Op::TypeVector, &[of, count])
    }
    fn pointer(&mut self, class: StorageClass, to: u32) -> u32 {
        self.known(Op::TypePointer, &[class as u32, to])
    }
    fn number(&mut self, value: u32) -> u32 {
        let uint = self.uint();
        self.known(Op::Constant, &[uint, value])
    }
    fn signed_number(&mut self, value: i32) -> u32 {
        let int = self.int();
        self.known(Op::Constant, &[int, value as u32])
    }
    fn real(&mut self, value: f32) -> u32 {
        let float = self.float();
        self.known(Op::Constant, &[float, value.to_bits()])
    }

    /// The type as it is written: without a layout, 16 bit integers as 32 bit ones, and
    /// pointers to inputs and outputs as pointers to private variables.
    fn ty(&mut self, id: u32) -> Fail<u32> {
        Ok(match self.module.ty(id)?.clone() {
            Type::Void => self.void(),
            Type::Bool => self.bool(),
            Type::Int { width: 32, signed } => self.known(Op::TypeInt, &[32, signed as u32]),
            Type::Int { width: 16, .. } => self.uint(),
            Type::Int { width, .. } => return Err(format!("integers of {width} bits")),
            Type::Float { width: 32 } => self.float(),
            Type::Float { width: 16 } if self.request.half => self.known(Op::TypeFloat, &[16]),
            Type::Float { width } => return Err(format!("floating point of {width} bits")),
            Type::Vector { of, count } => {
                let of = self.ty(of)?;
                self.vector(of, count)
            }
            Type::Matrix { column, count } => {
                let column = self.ty(column)?;
                self.known(Op::TypeMatrix, &[column, count])
            }
            Type::Array { of, count } => {
                let of = self.ty(of)?;
                let count = self.number(count);
                self.known(Op::TypeArray, &[of, count])
            }
            Type::Struct { members } => {
                let members = members
                    .iter()
                    .map(|member| self.ty(*member))
                    .collect::<Fail<Vec<_>>>()?;
                self.known(Op::TypeStruct, &members)
            }
            Type::Pointer { class, to } => {
                let class = match class {
                    StorageClass::Input | StorageClass::Output => StorageClass::Private,
                    class => class,
                };
                let to = self.ty(to)?;
                self.pointer(class, to)
            }
            other => return Err(format!("a value of type {other:?}")),
        })
    }

    fn wide(&self, ty: u32) -> bool {
        match self.module.types.get(&ty) {
            Some(Type::Int { width: 16, .. }) => true,
            Some(Type::Vector { of, .. }) => self.wide(*of),
            _ => false,
        }
    }

    /// Whether a constant holds an infinity or a NaN, which WGSL has no way to write.
    fn unbounded(&self, id: u32) -> bool {
        let Some(one) = self.module.constants.get(&id) else {
            return false;
        };
        match &one.value {
            Value::Bits(bits) => {
                matches!(
                    self.module.types.get(&one.ty),
                    Some(Type::Float { width: 32 })
                ) && !f32::from_bits(*bits).is_finite()
            }
            Value::Composite(parts) => parts.iter().any(|part| self.unbounded(*part)),
            _ => false,
        }
    }

    fn constant(&mut self, id: u32) -> Fail<u32> {
        if let Some(id) = self.constants.get(&id) {
            return Ok(*id);
        }
        let one = self
            .module
            .constants
            .get(&id)
            .cloned()
            .ok_or(format!("%{id} is not defined"))?;
        let ty = self.ty(one.ty)?;
        let made = match one.value {
            Value::Bool(true) => self.known(Op::ConstantTrue, &[ty]),
            Value::Bool(false) => self.known(Op::ConstantFalse, &[ty]),
            Value::Bits(bits) => {
                let bits = if self.wide(one.ty) {
                    bits & 0xffff
                } else {
                    bits
                };
                self.known(Op::Constant, &[ty, bits])
            }
            Value::Null => self.known(Op::ConstantNull, &[ty]),
            Value::Composite(parts) => {
                let mut words = vec![ty];
                for part in parts {
                    words.push(self.constant(part)?);
                }
                self.known(Op::ConstantComposite, &words)
            }
        };
        self.constants.insert(id, made);
        Ok(made)
    }

    // Values of the function being written.

    /// Writes an instruction with a result.
    fn op(&mut self, op: Op, ty: u32, words: &[u32]) -> u32 {
        let id = self.fresh();
        let mut all = vec![ty, id];
        all.extend_from_slice(words);
        put(&mut self.body, op, &all);
        id
    }

    fn act(&mut self, op: Op, words: &[u32]) {
        put(&mut self.body, op, words);
    }

    /// What the module's `id` is here.
    fn val(&mut self, id: u32) -> Fail<Val> {
        if let Some(val) = self.env.get(&id) {
            return Ok(val.clone());
        }
        if self.module.constants.contains_key(&id) {
            if self.unbounded(id) {
                return Ok(Val::Id(self.infinity(id)?));
            }
            return Ok(Val::Id(self.constant(id)?));
        }
        if let Some(global) = self.module.globals.get(&id).cloned() {
            return self.global(id, global.class, global.ty, global.initial);
        }
        // Named before it is made: a label, or a value a loop carries round.
        let made = self.fresh();
        self.env.insert(id, Val::Id(made));
        Ok(Val::Id(made))
    }

    fn id(&mut self, id: u32) -> Fail<u32> {
        match self.val(id)? {
            Val::Id(id) => Ok(id),
            _ => Err("a resource is used as a value".into()),
        }
    }

    fn ids(&mut self, ids: &[u32]) -> Fail<Vec<u32>> {
        ids.iter().map(|id| self.id(*id)).collect()
    }

    /// An infinity made while the shader runs, from bits the compiler does not see through.
    fn infinity(&mut self, id: u32) -> Fail<u32> {
        let one = self.module.constants[&id].clone();
        let ty = self.ty(one.ty)?;
        match one.value {
            Value::Bits(bits) if !f32::from_bits(bits).is_finite() => {
                let uint = self.uint();
                let pointer = self.pointer(StorageClass::Private, uint);
                let bits = self.number(bits);
                let class = StorageClass::Private as u32;
                let variable = self.known_variable(&[pointer, class, bits]);
                let bits = self.op(Op::Load, uint, &[variable]);
                Ok(self.op(Op::Bitcast, ty, &[bits]))
            }
            Value::Composite(parts) => {
                let mut all = Vec::new();
                for part in parts {
                    all.push(self.id(part)?);
                }
                Ok(self.op(Op::CompositeConstruct, ty, &all))
            }
            _ => self.constant(id),
        }
    }

    fn known_variable(&mut self, words: &[u32]) -> u32 {
        let key = (Op::Variable as u32, words.to_vec());
        if let Some(id) = self.known.get(&key) {
            return *id;
        }
        let id = self.fresh();
        let mut all = vec![words[0], id];
        all.extend_from_slice(&words[1..]);
        put(&mut self.globals, Op::Variable, &all);
        self.known.insert(key, id);
        id
    }

    /// Makes `made` what the module's `id` is.
    fn bind(&mut self, id: u32, ty: u32, made: u32) {
        match self.env.get(&id) {
            // Something before it already names it.
            Some(Val::Id(named)) => {
                let named = *named;
                self.act(Op::CopyObject, &[ty, named, made]);
            }
            _ => {
                self.env.insert(id, Val::Id(made));
            }
        }
    }

    fn global(&mut self, id: u32, class: StorageClass, ty: u32, initial: Option<u32>) -> Fail<Val> {
        let set = |lower: &Self, kind| {
            let words = lower.module.decoration(id, kind)?;
            words.first().copied()
        };
        match class {
            StorageClass::Private | StorageClass::Workgroup => {
                if let Some(id) = self.variables.get(&id) {
                    return Ok(Val::Id(*id));
                }
                let to = self.ty(ty)?;
                let pointer = self.pointer(class, to);
                let made = self.fresh();
                let mut words = vec![pointer, made, class as u32];
                if let Some(initial) = initial {
                    words.push(self.constant(initial)?);
                }
                put(&mut self.globals, Op::Variable, &words);
                self.variables.insert(id, made);
                Ok(Val::Id(made))
            }
            StorageClass::Input | StorageClass::Output => {
                if let Some(id) = self.variables.get(&id) {
                    return Ok(Val::Id(*id));
                }
                let to = self.ty(ty)?;
                let pointer = self.pointer(StorageClass::Private, to);
                let made = self.fresh();
                let mut words = vec![pointer, made, StorageClass::Private as u32];
                if let Some(initial) = initial {
                    words.push(self.constant(initial)?);
                }
                put(&mut self.globals, Op::Variable, &words);
                self.variables.insert(id, made);
                Ok(Val::Id(made))
            }
            StorageClass::PushConstant | StorageClass::Uniform | StorageClass::StorageBuffer => {
                let push = class == StorageClass::PushConstant;
                let (block, array) = match self.module.ty(ty)? {
                    Type::Array { of, .. } => (*of, true),
                    _ => (ty, false),
                };
                let old_storage = self
                    .module
                    .decoration(block, Decoration::BufferBlock)
                    .is_some();
                let uniform = push || (class == StorageClass::Uniform && !old_storage);
                let place = (
                    set(self, Decoration::DescriptorSet).unwrap_or(0),
                    set(self, Decoration::Binding).unwrap_or(0),
                );
                if uniform && !push {
                    let words = self.extent(block, None)?;
                    self.sizes.insert(place, words);
                }
                Ok(Val::Block(Block {
                    set: place.0,
                    binding: place.1,
                    element: (!array).then_some(0),
                    push,
                    uniform,
                    offset: 0,
                    rest: None,
                    aligned: true,
                    ty,
                    matrix: None,
                    step: 1,
                }))
            }
            StorageClass::UniformConstant => {
                let array = matches!(
                    self.module.ty(ty)?,
                    Type::Array { .. } | Type::RuntimeArray { .. }
                );
                Ok(Val::Handle(Handle {
                    set: set(self, Decoration::DescriptorSet).unwrap_or(0),
                    binding: set(self, Decoration::Binding).unwrap_or(0),
                    element: (!array).then_some(0),
                    ty,
                }))
            }
            other => Err(format!("variables of {other:?}")),
        }
    }

    // Buffers as words.

    fn place(&self, set: u32, binding: u32) -> Fail<&'a Place> {
        let sets = &self.request.interface.sets;
        sets.get(set as usize)
            .and_then(|set| set.get(&binding))
            .ok_or(format!(
                "set {set} binding {binding} is not in the pipeline's layout"
            ))
    }

    fn resource(&mut self, key: Key, kind: Kind) -> Fail<Resource> {
        if let Some(one) = self.resources.get(&key) {
            return Ok(one.clone());
        }
        let place = self.place(key.0, key.1)?;
        if key.2 >= place.count {
            return Err(format!(
                "set {} binding {} has no element {}",
                key.0, key.1, key.2
            ));
        }
        let one = Resource {
            variable: self.fresh(),
            ty: self.fresh(),
            pointer: self.fresh(),
            sampled: self.fresh(),
            kind,
            read: false,
            written: false,
            atomic: false,
            words: 0,
        };
        self.resources.insert(key, one.clone());
        Ok(one)
    }

    fn block_key(block: &Block) -> Fail<Key> {
        let element = block.element.ok_or("an array of buffers used whole")?;
        Ok((block.set, block.binding, element, 0))
    }

    /// The variable `block` lies in, and the class of pointers into it.
    fn words(&mut self, block: &Block) -> Fail<(u32, StorageClass)> {
        if block.push {
            return Ok((self.driver_variable(), self.driver_class()));
        }
        let key = Self::block_key(block)?;
        let uniform = block.uniform;
        let one = self.resource(key, Kind::Words { uniform })?;
        let class = if uniform {
            StorageClass::Uniform
        } else {
            StorageClass::StorageBuffer
        };
        Ok((one.variable, class))
    }

    fn driver_class(&self) -> StorageClass {
        if self.stored {
            StorageClass::StorageBuffer
        } else {
            StorageClass::Uniform
        }
    }

    fn driver_variable(&mut self) -> u32 {
        if let Some(id) = self.driver {
            return id;
        }
        let uint = self.uint();
        let four = self.vector(uint, 4);
        let words = DRIVER_INFO + self.request.interface.infos;
        let count = self.number(words.div_ceil(4));
        let binding = if self.stored {
            STORED_DRIVER_BINDING
        } else {
            DRIVER_BINDING
        };
        let id = self.block_variable(
            Op::TypeArray,
            &[four, count],
            16,
            self.driver_class(),
            (DRIVER_GROUP, binding),
            None,
        );
        if self.stored {
            let words = [id, Decoration::NonWritable as u32];
            put(&mut self.decorations, Op::Decorate, &words);
        }
        self.driver = Some(id);
        id
    }

    /// A buffer of words: a struct that holds the array, and a variable of it.
    fn block_variable(
        &mut self,
        op: Op,
        array: &[u32],
        stride: u32,
        class: StorageClass,
        (group, binding): (u32, u32),
        named: Option<&Resource>,
    ) -> u32 {
        let ids: Vec<u32> = match named {
            Some(one) => vec![one.sampled, one.ty, one.pointer, one.variable],
            None => (0..4).map(|_| self.fresh()).collect(),
        };
        let mut words = vec![ids[0]];
        words.extend_from_slice(array);
        put(&mut self.globals, op, &words);
        put(&mut self.globals, Op::TypeStruct, &[ids[1], ids[0]]);
        put(
            &mut self.globals,
            Op::TypePointer,
            &[ids[2], class as u32, ids[1]],
        );
        put(
            &mut self.globals,
            Op::Variable,
            &[ids[2], ids[3], class as u32],
        );
        for words in [
            vec![ids[0], Decoration::ArrayStride as u32, stride],
            vec![ids[1], Decoration::Block as u32],
            vec![ids[3], Decoration::DescriptorSet as u32, group],
            vec![ids[3], Decoration::Binding as u32, binding],
        ] {
            put(&mut self.decorations, Op::Decorate, &words);
        }
        put(
            &mut self.decorations,
            Op::MemberDecorate,
            &[ids[1], 0, Decoration::Offset as u32, 0],
        );
        ids[3]
    }

    /// The index of the word `add` after where `block` points.
    fn index(&mut self, block: &Block, add: u32) -> u32 {
        let base = if block.push { DRIVER_FIXED } else { 0 };
        let at = self.number(base + block.offset + add);
        match block.rest {
            None => at,
            Some(rest) => {
                let uint = self.uint();
                self.op(Op::IAdd, uint, &[rest, at])
            }
        }
    }

    /// Remembers how much of the buffer the shader needs to be there.
    fn reach(&mut self, block: &Block, words: u32) -> Fail<()> {
        if block.push {
            if block.offset + words > DRIVER_PUSH {
                return Err("push constants past 128 bytes".into());
            }
            return Ok(());
        }
        let key = Self::block_key(block)?;
        if let Some(one) = self.resources.get_mut(&key) {
            one.words = one.words.max(block.offset + words);
        }
        Ok(())
    }

    fn word_pointer(&mut self, block: &Block, add: u32) -> Fail<u32> {
        let (variable, class) = self.words(block)?;
        self.reach(block, add + 1)?;
        let element = self.element_type(block);
        let pointer = self.pointer(class, element);
        let zero = self.number(0);
        if !block.uniform {
            let at = self.index(block, add);
            return Ok(self.op(Op::AccessChain, pointer, &[variable, zero, at]));
        }
        let base = if block.push { DRIVER_FIXED } else { 0 };
        if block.rest.is_none() {
            let at = base + block.offset + add;
            let (row, column) = (self.number(at / 4), self.number(at % 4));
            return Ok(self.op(Op::AccessChain, pointer, &[variable, zero, row, column]));
        }
        let uint = self.uint();
        let at = self.index(block, add);
        let (two, three) = (self.number(2), self.number(3));
        let row = self.op(Op::ShiftRightLogical, uint, &[at, two]);
        let column = self.op(Op::BitwiseAnd, uint, &[at, three]);
        Ok(self.op(Op::AccessChain, pointer, &[variable, zero, row, column]))
    }

    fn element_type(&mut self, block: &Block) -> u32 {
        let element = block.element.unwrap_or(0);
        if !block.uniform && self.signed.contains(&(block.set, block.binding, element)) {
            self.int()
        } else {
            self.uint()
        }
    }

    /// Loads `count` words that lie `block.step` apart, as a vector or scalar of `scalar`.
    fn load_words(&mut self, block: &Block, count: u32, scalar: u32) -> Fail<u32> {
        let out = self.vector(scalar, count);
        let element = self.element_type(block);
        let base = if block.push { DRIVER_FIXED } else { 0 };
        // Four words that lie together in a uniform buffer are one of its vectors.
        if block.uniform
            && count == 4
            && block.step == 1
            && block.aligned
            && (base + block.offset).is_multiple_of(4)
        {
            let (variable, class) = self.words(block)?;
            self.reach(block, 4)?;
            let four = self.vector(element, 4);
            let pointer = self.pointer(class, four);
            let zero = self.number(0);
            let mut row = self.number((base + block.offset) / 4);
            if let Some(rest) = block.rest {
                let uint = self.uint();
                let two = self.number(2);
                let rest = self.op(Op::ShiftRightLogical, uint, &[rest, two]);
                row = self.op(Op::IAdd, uint, &[rest, row]);
            }
            let at = self.op(Op::AccessChain, pointer, &[variable, zero, row]);
            let loaded = self.op(Op::Load, four, &[at]);
            return Ok(if four == out {
                loaded
            } else {
                self.op(Op::Bitcast, out, &[loaded])
            });
        }
        let mut parts = Vec::new();
        for i in 0..count {
            let at = self.word_pointer(block, i * block.step)?;
            parts.push(self.op(Op::Load, element, &[at]));
        }
        let raw = self.vector(element, count);
        let loaded = if count == 1 {
            parts[0]
        } else {
            self.op(Op::CompositeConstruct, raw, &parts)
        };
        Ok(if raw == out {
            loaded
        } else {
            self.op(Op::Bitcast, out, &[loaded])
        })
    }

    /// The words from one element of an array to the next.
    fn stride(&self, array: u32) -> Fail<u32> {
        let words = self.module.decoration(array, Decoration::ArrayStride);
        let bytes = words
            .and_then(|w| w.first())
            .ok_or("an array in a buffer without a stride")?;
        self.in_words(*bytes)
    }

    /// The words a type takes up in a buffer.
    fn extent(&self, ty: u32, matrix: Option<(u32, bool)>) -> Fail<u32> {
        Ok(match self.module.ty(ty)? {
            Type::Vector { count, .. } => *count,
            Type::Matrix { column, count } => {
                let (stride, rows) = matrix.ok_or("a matrix without a stride")?;
                let column = self.extent(*column, None)?;
                if rows {
                    (column - 1) * stride + count
                } else {
                    (count - 1) * stride + column
                }
            }
            Type::Array { count, .. } => count * self.stride(ty)?,
            Type::Struct { members } => {
                let mut end = 0;
                for (index, member) in members.iter().enumerate() {
                    let get = |kind| self.module.member(ty, index as u32, kind);
                    let offset = get(Decoration::Offset)
                        .and_then(|w| w.first().copied())
                        .ok_or("a member of a buffer without an offset")?;
                    let matrix = match get(Decoration::MatrixStride) {
                        Some([stride, ..]) => {
                            Some((self.in_words(*stride)?, get(Decoration::RowMajor).is_some()))
                        }
                        _ => None,
                    };
                    end = end.max(self.in_words(offset)? + self.extent(*member, matrix)?);
                }
                end
            }
            _ => 1,
        })
    }

    fn in_words(&self, bytes: u32) -> Fail<u32> {
        if !bytes.is_multiple_of(4) {
            return Err("a buffer's layout of less than 4 bytes".into());
        }
        Ok(bytes / 4)
    }

    /// The part of `block` a constant index says.
    fn member(&mut self, block: &Block, index: u32) -> Fail<Block> {
        let mut to = block.clone();
        match self.module.ty(block.ty)?.clone() {
            Type::Struct { members } => {
                let ty = *members
                    .get(index as usize)
                    .ok_or("a member a struct does not have")?;
                let offset = self
                    .module
                    .member(block.ty, index, Decoration::Offset)
                    .and_then(|w| w.first().copied())
                    .ok_or("a member of a buffer without an offset")?;
                to.offset += self.in_words(offset)?;
                to.ty = ty;
                to.matrix = None;
                let stride = self
                    .module
                    .member(block.ty, index, Decoration::MatrixStride)
                    .and_then(|w| w.first().copied());
                if let Some(stride) = stride {
                    let rows = self
                        .module
                        .member(block.ty, index, Decoration::RowMajor)
                        .is_some();
                    to.matrix = Some((self.in_words(stride)?, rows));
                }
            }
            Type::Array { of, .. } | Type::RuntimeArray { of } => {
                to.offset += index * self.stride(block.ty)?;
                to.ty = of;
            }
            Type::Matrix { column, .. } => {
                let (stride, rows) = block.matrix.ok_or("a matrix without a stride")?;
                to.offset += index * if rows { 1 } else { stride };
                to.step = if rows { stride } else { 1 };
                to.ty = column;
                to.matrix = None;
            }
            Type::Vector { of, .. } => {
                to.offset += index * block.step;
                to.step = 1;
                to.ty = of;
            }
            other => return Err(format!("an index into {other:?} in a buffer")),
        }
        Ok(to)
    }

    fn load_block(&mut self, block: &Block) -> Fail<u32> {
        let ty = self.module.ty(block.ty)?.clone();
        let (parts, whole) = match ty {
            Type::Vector { of, count } => {
                self.whole_words(of)?;
                let scalar = self.ty(of)?;
                return self.load_words(block, count, scalar);
            }
            Type::Int { .. } | Type::Float { .. } => {
                self.whole_words(block.ty)?;
                let scalar = self.ty(block.ty)?;
                return self.load_words(block, 1, scalar);
            }
            Type::Matrix { count, .. } => (count, self.ty(block.ty)?),
            Type::Array { count, .. } => {
                if count > 4096 {
                    return Err("a very long array loaded from a buffer at once".into());
                }
                (count, self.ty(block.ty)?)
            }
            Type::Struct { members } => (members.len() as u32, self.ty(block.ty)?),
            other => return Err(format!("{other:?} loaded from a buffer")),
        };
        let mut all = Vec::new();
        for i in 0..parts {
            let part = self.member(block, i)?;
            all.push(self.load_block(&part)?);
        }
        Ok(self.op(Op::CompositeConstruct, whole, &all))
    }

    fn whole_words(&self, scalar: u32) -> Fail<()> {
        match self.module.ty(scalar)? {
            Type::Int { width: 32, .. } | Type::Float { width: 32 } => Ok(()),
            other => Err(format!("{other:?} in a buffer")),
        }
    }

    fn store_block(&mut self, block: &Block, value: u32) -> Fail<()> {
        if block.uniform {
            return Err("a store to a uniform buffer".into());
        }
        let ty = self.module.ty(block.ty)?.clone();
        let (count, scalar) = match ty {
            Type::Vector { of, count } => (count, of),
            Type::Int { .. } | Type::Float { .. } => (1, block.ty),
            Type::Matrix { count, .. } | Type::Array { count, .. } => {
                return self.store_parts(block, count, value);
            }
            Type::Struct { members } => {
                return self.store_parts(block, members.len() as u32, value);
            }
            other => return Err(format!("{other:?} stored to a buffer")),
        };
        self.whole_words(scalar)?;
        let part = self.ty(scalar)?;
        let element = self.element_type(block);
        self.writes = true;
        for i in 0..count {
            let mut one = value;
            if count > 1 {
                one = self.op(Op::CompositeExtract, part, &[value, i]);
            }
            if part != element {
                one = self.op(Op::Bitcast, element, &[one]);
            }
            let at = self.word_pointer(block, i * block.step)?;
            self.act(Op::Store, &[at, one]);
        }
        let key = Self::block_key(block)?;
        self.resources.get_mut(&key).expect("a used buffer").written = true;
        Ok(())
    }

    fn store_parts(&mut self, block: &Block, count: u32, value: u32) -> Fail<()> {
        for i in 0..count {
            let part = self.member(block, i)?;
            let ty = self.ty(part.ty)?;
            let one = self.op(Op::CompositeExtract, ty, &[value, i]);
            self.store_block(&part, one)?;
        }
        Ok(())
    }

    /// The bits of a constant index, when it is one.
    fn literal(&self, id: u32) -> Option<u32> {
        self.module.bits(id)
    }

    fn chain(&mut self, mut block: Block, indices: &[u32]) -> Fail<Block> {
        let mut indices = indices;
        if block.element.is_none() {
            let first = indices.first().ok_or("an array of buffers used whole")?;
            let element = self
                .literal(*first)
                .ok_or("an array of buffers indexed while the shader runs")?;
            block.element = Some(element);
            if let Type::Array { of, .. } = self.module.ty(block.ty)?.clone() {
                block.ty = of;
            }
            indices = &indices[1..];
        }
        for index in indices {
            if let Some(index) = self.literal(*index) {
                block = self.member(&block, index)?;
                continue;
            }
            // What an index known only while the shader runs steps over.
            let zero = self.member(&block, 0)?;
            let one = self.member(&block, 1)?;
            let step = one.offset - zero.offset;
            let uint = self.uint();
            let mut at = self.unsigned(*index)?;
            let step_id = self.number(step);
            if step != 1 {
                at = self.op(Op::IMul, uint, &[at, step_id]);
            }
            let mut to = zero;
            to.rest = Some(match block.rest {
                Some(rest) => self.op(Op::IAdd, uint, &[rest, at]),
                None => at,
            });
            to.aligned = block.aligned && step.is_multiple_of(4);
            block = to;
        }
        Ok(block)
    }

    /// An integer of the module's as an unsigned one of 32 bits.
    fn unsigned(&mut self, id: u32) -> Fail<u32> {
        let made = self.id(id)?;
        let uint = self.uint();
        let ty = self.type_of(id)?;
        if self.ty(ty)? == uint {
            return Ok(made);
        }
        Ok(self.op(Op::Bitcast, uint, &[made]))
    }

    /// The module's type of one of its values.
    fn type_of(&self, id: u32) -> Fail<u32> {
        if let Some(ty) = self.types.get(&id) {
            return Ok(*ty);
        }
        let constant = self.module.constants.get(&id);
        constant
            .map(|one| one.ty)
            .ok_or(format!("%{id} has no type"))
    }

    // What the driver tells a shader for each draw.

    fn driver_word(&mut self, at: u32) -> u32 {
        let variable = self.driver_variable();
        let uint = self.uint();
        let pointer = self.pointer(self.driver_class(), uint);
        let (zero, row, column) = (self.number(0), self.number(at / 4), self.number(at % 4));
        let at = self.op(Op::AccessChain, pointer, &[variable, zero, row, column]);
        self.op(Op::Load, uint, &[at])
    }

    fn driver_real(&mut self, at: u32) -> u32 {
        let bits = self.driver_word(at);
        let float = self.float();
        self.op(Op::Bitcast, float, &[bits])
    }

    /// One of the words on an element.
    fn info(&mut self, of: &Handle, which: u32) -> Fail<u32> {
        let place = self.place(of.set, of.binding)?;
        let element = of.element.unwrap_or(0);
        Ok(self.driver_word(DRIVER_INFO + place.info + element * INFO_WORDS + which))
    }

    fn special(&self, of: &Handle) -> bool {
        let key = (of.set, of.binding, of.element.unwrap_or(0));
        self.request.special.contains(&key)
    }

    /// Calls a function whose body is WGSL. What is written here stands in for it: it has the
    /// same parameters and result, so the module can be checked.
    fn helper(&mut self, name: &str, result: u32, types: &[u32], arguments: &[u32]) -> u32 {
        let id = match self.helpers.get(name) {
            Some(id) => *id,
            None => {
                let id = self.fresh();
                let mut words = vec![result];
                words.extend_from_slice(types);
                let kind = self.known(Op::TypeFunction, &words);
                let null = self.known(Op::ConstantNull, &[result]);
                let mut out = Vec::new();
                put(&mut out, Op::Function, &[result, id, 0, kind]);
                for ty in types {
                    let parameter = self.fresh();
                    put(&mut out, Op::FunctionParameter, &[*ty, parameter]);
                }
                let label = self.fresh();
                put(&mut out, Op::Label, &[label]);
                put(&mut out, Op::ReturnValue, &[null]);
                put(&mut out, Op::FunctionEnd, &[]);
                self.functions.extend(out);
                let mut words = vec![id];
                words.extend(text(name));
                put(&mut self.names, Op::Name, &words);
                self.helpers.insert(name.to_string(), id);
                id
            }
        };
        let mut words = vec![id];
        words.extend_from_slice(arguments);
        self.op(Op::FunctionCall, result, &words)
    }

    // Functions.

    /// The function `id` written for these resources, once for each different set of them.
    fn instance(&mut self, id: u32, handed: Vec<Option<Val>>) -> Fail<u32> {
        let key = (id, handed);
        if let Some(made) = self.instances.get(&key) {
            return Ok(*made);
        }
        let handed = key.1.clone();
        let made = self.fresh();
        self.instances.insert(key, made);
        let function = self
            .module
            .functions
            .get(&id)
            .cloned()
            .ok_or("a call to a function that is not there")?;
        let outer = (
            std::mem::take(&mut self.body),
            std::mem::take(&mut self.env),
            std::mem::take(&mut self.types),
        );
        let result = self.ty(function.result)?;
        let mut kind = vec![result];
        let mut parameters = Vec::new();
        for (at, (ty, parameter)) in function.parameters.iter().enumerate() {
            self.types.insert(*parameter, *ty);
            if let Some(Some(val)) = handed.get(at) {
                self.env.insert(*parameter, val.clone());
                continue;
            }
            let ty = self.ty(*ty)?;
            let made = self.fresh();
            self.env.insert(*parameter, Val::Id(made));
            kind.push(ty);
            parameters.push([ty, made]);
        }
        let kind = self.known(Op::TypeFunction, &kind);
        self.act(Op::Function, &[result, made, function.control, kind]);
        for parameter in parameters {
            self.act(Op::FunctionParameter, &parameter);
        }
        for inst in &function.body {
            self.inst(inst)
                .map_err(|why| format!("{why} (Op{:?})", inst.op))?;
        }
        self.act(Op::FunctionEnd, &[]);
        let body = std::mem::replace(&mut self.body, outer.0);
        self.functions.extend(body);
        self.env = outer.1;
        self.types = outer.2;
        Ok(made)
    }

    fn inst(&mut self, inst: &Inst) -> Fail<()> {
        let w = &inst.words;
        let need = |count: usize| {
            if w.len() < count {
                Err("an instruction is cut short".to_string())
            } else {
                Ok(())
            }
        };
        match inst.op {
            Op::Label => {
                need(1)?;
                let id = self.id(w[0])?;
                self.act(Op::Label, &[id]);
            }
            Op::Branch => {
                need(1)?;
                let id = self.id(w[0])?;
                self.act(Op::Branch, &[id]);
            }
            Op::SelectionMerge => {
                need(1)?;
                let id = self.id(w[0])?;
                self.act(Op::SelectionMerge, &[id, 0]);
            }
            Op::LoopMerge => {
                need(2)?;
                let ids = self.ids(&w[..2])?;
                self.act(Op::LoopMerge, &[ids[0], ids[1], 0]);
            }
            Op::BranchConditional => {
                need(3)?;
                let ids = self.ids(&w[..3])?;
                self.act(Op::BranchConditional, &ids);
            }
            Op::Switch => {
                need(2)?;
                let mut words = self.ids(&w[..2])?;
                for case in w[2..].chunks_exact(2) {
                    words.push(case[0]);
                    words.push(self.id(case[1])?);
                }
                self.act(Op::Switch, &words);
            }
            Op::Return | Op::Kill | Op::Unreachable => self.act(inst.op, &[]),
            Op::ReturnValue => {
                need(1)?;
                let id = self.id(w[0])?;
                self.act(Op::ReturnValue, &[id]);
            }
            Op::Variable => {
                need(3)?;
                self.types.insert(w[1], w[0]);
                let ty = self.ty(w[0])?;
                let id = self.id(w[1])?;
                let mut words = vec![ty, id, w[2]];
                if let Some(initial) = w.get(3) {
                    words.push(self.constant(*initial)?);
                }
                self.act(Op::Variable, &words);
            }
            Op::Undef => {
                need(2)?;
                self.types.insert(w[1], w[0]);
                let ty = self.ty(w[0])?;
                let null = self.known(Op::ConstantNull, &[ty]);
                self.bind(w[1], ty, null);
            }
            Op::Phi => {
                need(2)?;
                self.types.insert(w[1], w[0]);
                let ty = self.ty(w[0])?;
                let id = self.id(w[1])?;
                if w[2..].iter().any(|id| self.unbounded(*id)) {
                    return Err("an infinity chosen by a branch".into());
                }
                let mut words = vec![ty, id];
                words.extend(self.ids(&w[2..])?);
                self.act(Op::Phi, &words);
            }
            Op::Load => {
                need(3)?;
                self.load(w[0], w[1], w[2])?;
            }
            Op::Store => {
                need(2)?;
                let value = self.id(w[1])?;
                match self.val(w[0])? {
                    Val::Id(to) => {
                        self.whole_output(w[0]);
                        self.act(Op::Store, &[to, value]);
                    }
                    Val::Block(block) => self.store_block(&block, value)?,
                    _ => return Err("a store to a resource".into()),
                }
            }
            Op::CopyMemory => {
                need(2)?;
                let value = match self.val(w[1])? {
                    Val::Block(block) => self.load_block(&block)?,
                    Val::Id(from) => {
                        let Type::Pointer { to, .. } = self.module.ty(self.pointer_of(w[1])?)?
                        else {
                            return Err("a copy from no pointer".into());
                        };
                        let ty = self.ty(*to)?;
                        self.op(Op::Load, ty, &[from])
                    }
                    _ => return Err("a copy of a resource".into()),
                };
                match self.val(w[0])? {
                    Val::Id(to) => {
                        self.whole_output(w[0]);
                        self.act(Op::Store, &[to, value]);
                    }
                    Val::Block(block) => self.store_block(&block, value)?,
                    _ => return Err("a copy of a resource".into()),
                }
            }
            Op::AccessChain | Op::InBoundsAccessChain => {
                need(3)?;
                self.types.insert(w[1], w[0]);
                match self.val(w[2])? {
                    Val::Id(base) => {
                        if let (Some(member), true) = (
                            w.get(3).and_then(|id| self.literal(*id)),
                            self.module.globals.contains_key(&w[2]),
                        ) {
                            self.members.insert((w[2], member));
                        }
                        let ty = self.ty(w[0])?;
                        let mut words = vec![base];
                        words.extend(self.ids(&w[3..])?);
                        let made = self.op(Op::AccessChain, ty, &words);
                        self.bind(w[1], ty, made);
                    }
                    Val::Block(block) => {
                        let to = self.chain(block, &w[3..])?;
                        self.env.insert(w[1], Val::Block(to));
                    }
                    Val::Handle(mut handle) => {
                        need(4)?;
                        let element = self
                            .literal(w[3])
                            .ok_or("an array of images indexed while the shader runs")?;
                        match self.module.ty(handle.ty)? {
                            Type::Array { of, .. } | Type::RuntimeArray { of } => handle.ty = *of,
                            _ => return Err("an index into an image".into()),
                        }
                        handle.element = Some(element);
                        self.env.insert(w[1], Val::Handle(handle));
                    }
                    _ => return Err("an index into a resource".into()),
                }
            }
            Op::ArrayLength => {
                need(4)?;
                self.types.insert(w[1], w[0]);
                let Val::Block(block) = self.val(w[2])? else {
                    return Err("the length of no buffer".into());
                };
                let array = self.member(&block, w[3])?;
                let stride = self.stride(array.ty)?;
                let (variable, _) = self.words(&block)?;
                let uint = self.uint();
                let words = self.op(Op::ArrayLength, uint, &[variable, 0]);
                let start = self.number(array.offset);
                let left = self.op(Op::ISub, uint, &[words, start]);
                let stride = self.number(stride);
                let made = self.op(Op::UDiv, uint, &[left, stride]);
                let ty = self.ty(w[0])?;
                let made = if ty == uint {
                    made
                } else {
                    self.op(Op::Bitcast, ty, &[made])
                };
                self.bind(w[1], ty, made);
            }
            Op::CopyObject => {
                need(3)?;
                self.types.insert(w[1], w[0]);
                match self.val(w[2])? {
                    Val::Id(from) => {
                        let ty = self.ty(w[0])?;
                        self.bind(w[1], ty, from);
                    }
                    val => {
                        self.env.insert(w[1], val);
                    }
                }
            }
            Op::FunctionCall => {
                need(3)?;
                self.types.insert(w[1], w[0]);
                let mut handed = Vec::new();
                let mut arguments = Vec::new();
                for argument in &w[3..] {
                    match self.val(*argument)? {
                        Val::Id(id) => {
                            handed.push(None);
                            arguments.push(id);
                        }
                        Val::Block(block) if block.rest.is_some() => {
                            return Err("a function handed a place in a buffer".into());
                        }
                        val => handed.push(Some(val)),
                    }
                }
                let function = self.instance(w[2], handed)?;
                let ty = self.ty(w[0])?;
                let mut words = vec![function];
                words.extend(arguments);
                let made = self.op(Op::FunctionCall, ty, &words);
                self.bind(w[1], ty, made);
            }
            Op::CompositeExtract => {
                need(3)?;
                self.types.insert(w[1], w[0]);
                let ty = self.ty(w[0])?;
                let mut words = vec![self.id(w[2])?];
                words.extend_from_slice(&w[3..]);
                let made = self.op(Op::CompositeExtract, ty, &words);
                self.bind(w[1], ty, made);
            }
            Op::CompositeInsert | Op::VectorShuffle => {
                need(4)?;
                self.types.insert(w[1], w[0]);
                let ty = self.ty(w[0])?;
                let mut words = self.ids(&w[2..4])?;
                words.extend_from_slice(&w[4..]);
                let made = self.op(inst.op, ty, &words);
                self.bind(w[1], ty, made);
            }
            Op::ExtInst => {
                need(4)?;
                self.types.insert(w[1], w[0]);
                if self.module.glsl.contains(&w[2]) {
                    self.extended(w)?;
                }
                // Another set says nothing the picture depends on (debug information).
            }
            Op::IsNan | Op::IsInf => {
                need(3)?;
                self.types.insert(w[1], w[0]);
                self.unbounded_test(inst.op, w)?;
            }
            Op::ControlBarrier | Op::MemoryBarrier => {
                // The scope that matters is the last one named before the semantics.
                let scope = *w.first().ok_or("a barrier without a scope")?;
                let subgroup = self.literal(scope) == Some(spirv::Scope::Subgroup as u32);
                // A subgroup has one member here, and a barrier outside a compute shader orders
                // nothing WebGPU lets one draw see of another.
                if self.request.stage == Stage::Compute && !subgroup {
                    let ids = self.ids(w)?;
                    self.act(inst.op, &ids);
                }
            }
            Op::GroupNonUniformElect => {
                need(2)?;
                self.types.insert(w[1], w[0]);
                let ty = self.bool();
                let made = self.known(Op::ConstantTrue, &[ty]);
                self.bind(w[1], ty, made);
            }
            Op::SampledImage => {
                need(4)?;
                let (Val::Image(image, ty), Val::Sampler(sampler)) =
                    (self.val(w[2])?, self.val(w[3])?)
                else {
                    return Err("an image and a sampler that are neither".into());
                };
                self.env.insert(w[1], Val::Sampled(image, ty, sampler));
            }
            Op::Image => {
                need(3)?;
                let Val::Sampled(image, ty, _) = self.val(w[2])? else {
                    return Err("the image of no sampled image".into());
                };
                self.env.insert(w[1], Val::Image(image, ty));
            }
            op if is_atomic(op) => self.atomic(op, w)?,
            op if format!("{op:?}").starts_with("Image") => self.image(op, w)?,
            op if is_plain(op) => {
                need(2)?;
                self.types.insert(w[1], w[0]);
                self.plain(op, w)?;
            }
            _ => return Err("an instruction WebGPU has nothing for".into()),
        }
        Ok(())
    }

    /// The type of a pointer of the module's, a variable's too.
    fn pointer_of(&self, id: u32) -> Fail<u32> {
        if let Some(ty) = self.types.get(&id) {
            return Ok(*ty);
        }
        let global = self.module.globals.get(&id).ok_or("a pointer to nothing")?;
        self.module
            .types
            .iter()
            .find(|(_, ty)| {
                **ty == Type::Pointer {
                    class: global.class,
                    to: global.ty,
                }
            })
            .map(|(id, _)| *id)
            .ok_or("a pointer to nothing".into())
    }

    /// A store to a whole variable stores each of its members.
    fn whole_output(&mut self, id: u32) {
        let Some(global) = self.module.globals.get(&id) else {
            return;
        };
        if let Ok(Type::Struct { members }) = self.module.ty(global.ty) {
            for member in 0..members.len() as u32 {
                self.members.insert((id, member));
            }
        }
    }

    fn load(&mut self, ty: u32, id: u32, from: u32) -> Fail<()> {
        self.types.insert(id, ty);
        match self.val(from)? {
            Val::Id(from) => {
                let ty = self.ty(ty)?;
                let made = self.op(Op::Load, ty, &[from]);
                self.bind(id, ty, made);
            }
            Val::Block(block) => {
                let made = self.load_block(&block)?;
                let key = (!block.push).then(|| Self::block_key(&block)).transpose()?;
                if let Some(one) = key.and_then(|key| self.resources.get_mut(&key)) {
                    one.read = true;
                }
                let ty = self.ty(ty)?;
                self.bind(id, ty, made);
            }
            Val::Handle(handle) => {
                if handle.element.is_none() {
                    return Err("an array of images loaded at once".into());
                }
                let val = match self.module.ty(handle.ty)?.clone() {
                    Type::Image(image) => Val::Image(handle, image),
                    Type::Sampler => Val::Sampler(handle),
                    Type::SampledImage { image } => {
                        let Type::Image(image) = self.module.ty(image)?.clone() else {
                            return Err("a sampled image of no image".into());
                        };
                        Val::Sampled(handle.clone(), image, handle)
                    }
                    other => return Err(format!("{other:?} as a resource")),
                };
                self.env.insert(id, val);
            }
            _ => return Err("a load from a resource".into()),
        }
        Ok(())
    }

    // Arithmetic. 16 bit integers are kept in 32 bits with the upper half clear.

    fn plain(&mut self, op: Op, w: &[u32]) -> Fail<()> {
        let ty = self.ty(w[0])?;
        let mut arguments = Vec::new();
        for id in &w[2..] {
            let mut made = self.id(*id)?;
            let from = self.type_of(*id)?;
            if self.wide(from) {
                if op == Op::Bitcast {
                    let same = |ty: u32| matches!(self.module.ty(ty), Ok(Type::Int { .. }));
                    if !same(from) || !same(w[0]) {
                        return Err("the bits of 16 bit integers as something else".into());
                    }
                }
                if is_signed(op) {
                    made = self.extend(from, made)?;
                }
            }
            arguments.push(made);
        }
        let from_wide = w.get(2).is_some_and(|id| {
            let ty = self.type_of(*id);
            ty.is_ok_and(|ty| self.wide(ty))
        });
        let to_wide = self.wide(w[0]);
        let mut made = match op {
            // Between widths that are both kept in 32 bits only the type changes.
            Op::UConvert | Op::SConvert if from_wide || to_wide => {
                let from = self.id_type(w[2], is_signed(op))?;
                if from == ty {
                    arguments[0]
                } else {
                    self.op(Op::Bitcast, ty, &arguments)
                }
            }
            Op::Bitcast => {
                let from = self.id_type(w[2], false)?;
                if from == ty {
                    arguments[0]
                } else {
                    self.op(Op::Bitcast, ty, &arguments)
                }
            }
            _ => {
                let signed_result = to_wide && is_signed(op);
                let out = if signed_result {
                    self.signed_like(w[0])?
                } else {
                    ty
                };
                let made = self.op(op, out, &arguments);
                if signed_result {
                    self.op(Op::Bitcast, ty, &[made])
                } else {
                    made
                }
            }
        };
        if to_wide {
            made = self.narrow(w[0], made)?;
        }
        self.bind(w[1], ty, made);
        Ok(())
    }

    /// The written type of a value once `plain` has taken it as a signed operand.
    fn id_type(&mut self, id: u32, signed: bool) -> Fail<u32> {
        let ty = self.type_of(id)?;
        if signed && self.wide(ty) {
            return self.signed_like(ty);
        }
        self.ty(ty)
    }

    fn signed_like(&mut self, ty: u32) -> Fail<u32> {
        let int = self.int();
        Ok(match self.module.ty(ty)? {
            Type::Vector { count, .. } => {
                let count = *count;
                self.vector(int, count)
            }
            _ => int,
        })
    }

    fn splat(&mut self, ty: u32, value: u32) -> Fail<u32> {
        let one = self.number(value);
        if let Type::Vector { count, .. } = self.module.ty(ty)?.clone() {
            let uint = self.uint();
            let out = self.vector(uint, count);
            let mut words = vec![out];
            words.extend(std::iter::repeat_n(one, count as usize));
            return Ok(self.known(Op::ConstantComposite, &words));
        }
        Ok(one)
    }

    /// A 16 bit integer's sign carried through 32 bits.
    fn extend(&mut self, ty: u32, value: u32) -> Fail<u32> {
        let int = self.signed_like(ty)?;
        let sixteen = self.splat(ty, 16)?;
        let value = self.op(Op::Bitcast, int, &[value]);
        let value = self.op(Op::ShiftLeftLogical, int, &[value, sixteen]);
        Ok(self.op(Op::ShiftRightArithmetic, int, &[value, sixteen]))
    }

    fn narrow(&mut self, ty: u32, value: u32) -> Fail<u32> {
        let out = self.ty(ty)?;
        let mask = self.splat(ty, 0xffff)?;
        Ok(self.op(Op::BitwiseAnd, out, &[value, mask]))
    }

    fn unbounded_test(&mut self, op: Op, w: &[u32]) -> Fail<()> {
        let from = self.type_of(w[2])?;
        let value = self.id(w[2])?;
        let count = match self.module.ty(from)? {
            Type::Vector { count, .. } => *count,
            Type::Float { width: 32 } => 1,
            _ => return Err("a test for infinity of another width".into()),
        };
        let uint = self.uint();
        let out = self.vector(uint, count);
        let same = |lower: &mut Self, value: u32| {
            let one = lower.number(value);
            if count == 1 {
                return one;
            }
            let mut words = vec![out];
            words.extend(std::iter::repeat_n(one, count as usize));
            lower.known(Op::ConstantComposite, &words)
        };
        let (mask, infinity) = (same(self, 0x7fff_ffff), same(self, 0x7f80_0000));
        let bits = self.op(Op::Bitcast, out, &[value]);
        let bits = self.op(Op::BitwiseAnd, out, &[bits, mask]);
        let ty = self.ty(w[0])?;
        let test = if op == Op::IsNan {
            Op::UGreaterThan
        } else {
            Op::IEqual
        };
        let made = self.op(test, ty, &[bits, infinity]);
        self.bind(w[1], ty, made);
        Ok(())
    }

    fn extended(&mut self, w: &[u32]) -> Fail<()> {
        let which = Gl::from_u32(w[3]).ok_or("an unknown built-in function")?;
        let ty = self.ty(w[0])?;
        let signed = matches!(
            which,
            Gl::SAbs | Gl::SSign | Gl::SMin | Gl::SMax | Gl::SClamp | Gl::FindSMsb
        );
        match which {
            Gl::Modf | Gl::Frexp => {
                // The second result goes where a pointer says: the form that gives both back.
                let value = self.id(w[4])?;
                let from = self.type_of(w[4])?;
                let from = self.ty(from)?;
                let Type::Pointer { to, .. } = self.module.ty(self.pointer_of(w[5])?)? else {
                    return Err("a result for no pointer".into());
                };
                let second = self.ty(*to)?;
                let both = self.known(Op::TypeStruct, &[ty, second]);
                let _ = from;
                let form = if which == Gl::Modf {
                    Gl::ModfStruct
                } else {
                    Gl::FrexpStruct
                };
                let set = self.glsl_set();
                let made = self.op(Op::ExtInst, both, &[set, form as u32, value]);
                let first = self.op(Op::CompositeExtract, ty, &[made, 0]);
                let other = self.op(Op::CompositeExtract, second, &[made, 1]);
                match self.val(w[5])? {
                    Val::Id(to) => self.act(Op::Store, &[to, other]),
                    Val::Block(block) => self.store_block(&block, other)?,
                    _ => return Err("a result for a resource".into()),
                }
                self.bind(w[1], ty, first);
                return Ok(());
            }
            Gl::MatrixInverse => {
                let Type::Matrix { count, .. } = self.module.ty(w[0])? else {
                    return Err("the inverse of no matrix".into());
                };
                let name = match count {
                    2 => "dsx_inverse_two",
                    3 => "dsx_inverse_three",
                    _ => "dsx_inverse_four",
                };
                let value = self.id(w[4])?;
                let made = self.helper(name, ty, &[ty], &[value]);
                self.bind(w[1], ty, made);
                return Ok(());
            }
            Gl::InterpolateAtCentroid | Gl::InterpolateAtSample | Gl::InterpolateAtOffset => {
                return Err("an input interpolated again".into());
            }
            _ => {}
        }
        let set = self.glsl_set();
        let mut words = vec![set, w[3]];
        for id in &w[4..] {
            let mut made = self.id(*id)?;
            let from = self.type_of(*id)?;
            if self.wide(from) && signed {
                made = self.extend(from, made)?;
            }
            words.push(made);
        }
        let made = if self.wide(w[0]) {
            let out = if signed { self.signed_like(w[0])? } else { ty };
            let mut made = self.op(Op::ExtInst, out, &words);
            if out != ty {
                made = self.op(Op::Bitcast, ty, &[made]);
            }
            self.narrow(w[0], made)?
        } else {
            self.op(Op::ExtInst, ty, &words)
        };
        self.bind(w[1], ty, made);
        Ok(())
    }

    fn glsl_set(&mut self) -> u32 {
        if self.glsl == 0 {
            self.glsl = self.fresh();
        }
        self.glsl
    }

    fn atomic(&mut self, op: Op, w: &[u32]) -> Fail<()> {
        let store = op == Op::AtomicStore;
        let at = if store { 0 } else { 2 };
        let from = *w.get(at).ok_or("an atomic is cut short")?;
        let block = match self.val(from)? {
            Val::Id(id) => {
                let mut words = vec![id];
                words.extend(self.ids(&w[at + 1..])?);
                if store {
                    self.act(op, &words);
                } else {
                    self.types.insert(w[1], w[0]);
                    let ty = self.ty(w[0])?;
                    let made = self.op(op, ty, &words);
                    self.bind(w[1], ty, made);
                }
                return Ok(());
            }
            Val::Block(block) => block,
            _ => return Err("an atomic on an image".into()),
        };
        self.whole_words(block.ty)?;
        if matches!(self.module.ty(block.ty)?, Type::Float { .. }) {
            return Err("an atomic on floating point".into());
        }
        let key = Self::block_key(&block)?;
        if matches!(op, Op::AtomicSMin | Op::AtomicSMax) {
            let place = (key.0, key.1, key.2);
            if self.signed.insert(place) && self.resources.contains_key(&key) {
                // Written as unsigned words so far: begin again, now that it is known.
                return Err(AGAIN.into());
            }
        }
        let element = self.element_type(&block);
        let int = self.int();
        if matches!(op, Op::AtomicUMin | Op::AtomicUMax) && element == int {
            return Err("a buffer whose atomics compare both signed and unsigned".into());
        }
        let pointer = self.word_pointer(&block, 0)?;
        // The scope and the order come as they are, then the values as the buffer's words.
        let orders = match op {
            Op::AtomicCompareExchange => 3,
            _ => 2,
        };
        let mut words = vec![pointer];
        for (i, id) in w[at + 1..].iter().enumerate() {
            let mut made = self.id(*id)?;
            if i >= orders {
                let ty = self.type_of(*id)?;
                if self.ty(ty)? != element {
                    made = self.op(Op::Bitcast, element, &[made]);
                }
            }
            words.push(made);
        }
        if !store {
            self.types.insert(w[1], w[0]);
            let ty = self.ty(w[0])?;
            let mut made = self.op(op, element, &words);
            if ty != element {
                made = self.op(Op::Bitcast, ty, &[made]);
            }
            self.bind(w[1], ty, made);
        } else {
            self.act(op, &words);
        }
        let one = self.resources.get_mut(&key).expect("a used buffer");
        one.read = true;
        one.atomic = true;
        if op != Op::AtomicLoad {
            one.written = true;
            self.writes = true;
        }
        Ok(())
    }
}

/// The reason that is none: the module is to be written again with what was learned.
pub const AGAIN: &str = "again";

fn is_atomic(op: Op) -> bool {
    matches!(
        op,
        Op::AtomicLoad
            | Op::AtomicStore
            | Op::AtomicExchange
            | Op::AtomicCompareExchange
            | Op::AtomicIIncrement
            | Op::AtomicIDecrement
            | Op::AtomicIAdd
            | Op::AtomicISub
            | Op::AtomicSMin
            | Op::AtomicUMin
            | Op::AtomicSMax
            | Op::AtomicUMax
            | Op::AtomicAnd
            | Op::AtomicOr
            | Op::AtomicXor
    )
}

/// Operations that take their operands as signed.
fn is_signed(op: Op) -> bool {
    matches!(
        op,
        Op::SConvert
            | Op::ConvertSToF
            | Op::SDiv
            | Op::SRem
            | Op::SMod
            | Op::ShiftRightArithmetic
            | Op::SGreaterThan
            | Op::SGreaterThanEqual
            | Op::SLessThan
            | Op::SLessThanEqual
            | Op::BitFieldSExtract
    )
}

/// Operations whose operands are all values and that mean the same in WGSL.
fn is_plain(op: Op) -> bool {
    matches!(
        op,
        Op::VectorExtractDynamic
            | Op::VectorInsertDynamic
            | Op::CompositeConstruct
            | Op::Transpose
            | Op::ConvertFToU
            | Op::ConvertFToS
            | Op::ConvertSToF
            | Op::ConvertUToF
            | Op::UConvert
            | Op::SConvert
            | Op::FConvert
            | Op::Bitcast
            | Op::SNegate
            | Op::FNegate
            | Op::IAdd
            | Op::FAdd
            | Op::ISub
            | Op::FSub
            | Op::IMul
            | Op::FMul
            | Op::UDiv
            | Op::SDiv
            | Op::FDiv
            | Op::UMod
            | Op::SRem
            | Op::SMod
            | Op::FRem
            | Op::FMod
            | Op::VectorTimesScalar
            | Op::MatrixTimesScalar
            | Op::VectorTimesMatrix
            | Op::MatrixTimesVector
            | Op::MatrixTimesMatrix
            | Op::OuterProduct
            | Op::Dot
            | Op::Any
            | Op::All
            | Op::LogicalEqual
            | Op::LogicalNotEqual
            | Op::LogicalOr
            | Op::LogicalAnd
            | Op::LogicalNot
            | Op::Select
            | Op::IEqual
            | Op::INotEqual
            | Op::UGreaterThan
            | Op::SGreaterThan
            | Op::UGreaterThanEqual
            | Op::SGreaterThanEqual
            | Op::ULessThan
            | Op::SLessThan
            | Op::ULessThanEqual
            | Op::SLessThanEqual
            | Op::FOrdEqual
            | Op::FUnordEqual
            | Op::FOrdNotEqual
            | Op::FUnordNotEqual
            | Op::FOrdLessThan
            | Op::FUnordLessThan
            | Op::FOrdGreaterThan
            | Op::FUnordGreaterThan
            | Op::FOrdLessThanEqual
            | Op::FUnordLessThanEqual
            | Op::FOrdGreaterThanEqual
            | Op::FUnordGreaterThanEqual
            | Op::ShiftRightLogical
            | Op::ShiftRightArithmetic
            | Op::ShiftLeftLogical
            | Op::BitwiseOr
            | Op::BitwiseXor
            | Op::BitwiseAnd
            | Op::Not
            | Op::BitFieldInsert
            | Op::BitFieldSExtract
            | Op::BitFieldUExtract
            | Op::BitReverse
            | Op::BitCount
            | Op::DPdx
            | Op::DPdy
            | Op::Fwidth
            | Op::DPdxFine
            | Op::DPdyFine
            | Op::FwidthFine
            | Op::DPdxCoarse
            | Op::DPdyCoarse
            | Op::FwidthCoarse
    )
}

mod images;
mod stage;
