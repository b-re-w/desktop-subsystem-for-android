//! A SPIR-V module as its instructions, and the tables its types, constants and decorations
//! are looked up in.

use std::collections::{HashMap, HashSet};

use spirv::{Decoration, Op, StorageClass};

/// One instruction: its opcode and every word after the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inst {
    pub op: Op,
    pub words: Vec<u32>,
}

impl Inst {
    pub fn new(op: Op, words: &[u32]) -> Inst {
        Inst {
            op,
            words: words.to_vec(),
        }
    }
}

/// What a type is. The ids are the module's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Void,
    Bool,
    Int { width: u32, signed: bool },
    Float { width: u32 },
    Vector { of: u32, count: u32 },
    Matrix { column: u32, count: u32 },
    Array { of: u32, count: u32 },
    RuntimeArray { of: u32 },
    Struct { members: Vec<u32> },
    Image(ImageType),
    Sampler,
    SampledImage { image: u32 },
    Pointer { class: StorageClass, to: u32 },
    Function { result: u32, parameters: Vec<u32> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageType {
    /// The type of one component: float, int or unsigned int.
    pub sampled: u32,
    pub dim: spirv::Dim,
    pub arrayed: bool,
    pub multisampled: bool,
    /// 1: read through a sampler or fetched; 2: a storage image or an input attachment.
    pub usage: u32,
    pub format: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    /// The bits of a number of 32 bits or fewer.
    Bits(u32),
    Composite(Vec<u32>),
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constant {
    pub ty: u32,
    pub value: Value,
}

#[derive(Debug, Clone)]
pub struct Global {
    pub class: StorageClass,
    /// The type it holds, not the pointer to it.
    pub ty: u32,
    pub initial: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub result: u32,
    pub control: u32,
    /// Each parameter's type and id.
    pub parameters: Vec<(u32, u32)>,
    pub body: Vec<Inst>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub function: u32,
    /// Each execution mode and its operands.
    pub modes: Vec<(u32, Vec<u32>)>,
}

/// Each decoration and its operands.
type Decorations = Vec<(Decoration, Vec<u32>)>;

#[derive(Debug, Default)]
pub struct Module {
    pub bound: u32,
    pub types: HashMap<u32, Type>,
    pub constants: HashMap<u32, Constant>,
    pub globals: HashMap<u32, Global>,
    pub functions: HashMap<u32, Function>,
    pub decorations: HashMap<u32, Vec<(Decoration, Vec<u32>)>>,
    pub members: HashMap<(u32, u32), Decorations>,
    pub glsl: HashSet<u32>,
    pub entry: Option<Entry>,
}

type Fail<T> = Result<T, String>;

/// The words of an instruction, `at` checked, since a module comes from the app as it is.
fn word(words: &[u32], at: usize) -> Fail<u32> {
    words
        .get(at)
        .copied()
        .ok_or_else(|| "an instruction is cut short".to_string())
}

fn text(words: &[u32]) -> String {
    let bytes: Vec<u8> = words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .take_while(|byte| *byte != 0)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Module {
    /// Reads a module for the entry point `name` of `model`. `specialized` holds the bits the
    /// pipeline gives specialization constants, by their SpecId; the module that comes out has
    /// only plain constants.
    pub fn read(
        code: &[u32],
        name: &str,
        model: spirv::ExecutionModel,
        specialized: &HashMap<u32, u32>,
    ) -> Fail<Module> {
        if code.len() < 5 || code[0] != spirv::MAGIC_NUMBER {
            return Err("not a SPIR-V module".into());
        }
        let mut module = Module {
            bound: code[3],
            ..Module::default()
        };
        let mut insts = Vec::new();
        let mut at = 5;
        while at < code.len() {
            let count = (code[at] >> 16) as usize;
            let opcode = code[at] & 0xffff;
            if count == 0 || at + count > code.len() {
                return Err("an instruction runs past the end of the module".into());
            }
            let op = Op::from_u32(opcode).ok_or(format!("the unknown instruction {opcode}"))?;
            insts.push(Inst::new(op, &code[at + 1..at + count]));
            at += count;
        }
        // The decorations come first: a specialization constant's SpecId is one.
        for inst in &insts {
            let w = &inst.words;
            match inst.op {
                Op::Decorate => {
                    let kind = word(w, 1)?;
                    if let Some(kind) = Decoration::from_u32(kind) {
                        let one = (kind, w[2..].to_vec());
                        module.decorations.entry(w[0]).or_default().push(one);
                    }
                }
                Op::MemberDecorate => {
                    let kind = word(w, 2)?;
                    if let Some(kind) = Decoration::from_u32(kind) {
                        let one = (kind, w[3..].to_vec());
                        module.members.entry((w[0], w[1])).or_default().push(one);
                    }
                }
                Op::GroupDecorate | Op::GroupMemberDecorate => {
                    return Err("decoration groups".into());
                }
                _ => {}
            }
        }
        let mut open: Option<(u32, Function)> = None;
        for inst in insts {
            if let Some((_, function)) = &mut open {
                match inst.op {
                    Op::FunctionParameter => {
                        let one = (word(&inst.words, 0)?, word(&inst.words, 1)?);
                        function.parameters.push(one);
                    }
                    Op::FunctionEnd => {
                        let (id, function) = open.take().expect("the open function");
                        module.functions.insert(id, function);
                    }
                    // Where a line came from says nothing to a pipeline.
                    Op::Line | Op::NoLine | Op::Nop => {}
                    _ => function.body.push(inst),
                }
                continue;
            }
            module.read_global(inst, name, model, specialized, &mut open)?;
        }
        if module.entry.is_none() {
            return Err(format!("there is no entry point {name} for this stage"));
        }
        Ok(module)
    }

    fn read_global(
        &mut self,
        inst: Inst,
        name: &str,
        model: spirv::ExecutionModel,
        specialized: &HashMap<u32, u32>,
        open: &mut Option<(u32, Function)>,
    ) -> Fail<()> {
        let w = &inst.words;
        let ty = match inst.op {
            Op::TypeVoid => Some(Type::Void),
            Op::TypeBool => Some(Type::Bool),
            Op::TypeInt => Some(Type::Int {
                width: word(w, 1)?,
                signed: word(w, 2)? != 0,
            }),
            Op::TypeFloat => Some(Type::Float { width: word(w, 1)? }),
            Op::TypeVector => Some(Type::Vector {
                of: word(w, 1)?,
                count: word(w, 2)?,
            }),
            Op::TypeMatrix => Some(Type::Matrix {
                column: word(w, 1)?,
                count: word(w, 2)?,
            }),
            Op::TypeArray => Some(Type::Array {
                of: word(w, 1)?,
                count: self
                    .bits(word(w, 2)?)
                    .ok_or("an array of an unknown length")?,
            }),
            Op::TypeRuntimeArray => Some(Type::RuntimeArray { of: word(w, 1)? }),
            Op::TypeStruct => Some(Type::Struct {
                members: w[1..].to_vec(),
            }),
            Op::TypeImage => Some(Type::Image(ImageType {
                sampled: word(w, 1)?,
                dim: spirv::Dim::from_u32(word(w, 2)?).ok_or("an unknown image dimension")?,
                arrayed: word(w, 4)? != 0,
                multisampled: word(w, 5)? != 0,
                usage: word(w, 6)?,
                format: word(w, 7)?,
            })),
            Op::TypeSampler => Some(Type::Sampler),
            Op::TypeSampledImage => Some(Type::SampledImage { image: word(w, 1)? }),
            Op::TypePointer => Some(Type::Pointer {
                class: StorageClass::from_u32(word(w, 1)?).ok_or("an unknown storage class")?,
                to: word(w, 2)?,
            }),
            Op::TypeFunction => Some(Type::Function {
                result: word(w, 1)?,
                parameters: w[2..].to_vec(),
            }),
            _ => None,
        };
        if let Some(ty) = ty {
            self.types.insert(word(w, 0)?, ty);
            return Ok(());
        }
        let spec = |module: &Module, id: u32| {
            let id = module.decoration(id, Decoration::SpecId)?.first()?;
            specialized.get(id).copied()
        };
        let value = match inst.op {
            Op::ConstantTrue => Some(Value::Bool(true)),
            Op::ConstantFalse => Some(Value::Bool(false)),
            Op::SpecConstantTrue => Some(Value::Bool(spec(self, w[1]).is_none_or(|v| v != 0))),
            Op::SpecConstantFalse => Some(Value::Bool(spec(self, w[1]).is_some_and(|v| v != 0))),
            Op::Constant | Op::SpecConstant => {
                if w.len() > 3 {
                    return Err("a constant of 64 bits".into());
                }
                let given = match inst.op {
                    Op::SpecConstant => spec(self, w[1]),
                    _ => None,
                };
                Some(Value::Bits(given.unwrap_or(word(w, 2)?)))
            }
            Op::ConstantComposite | Op::SpecConstantComposite => {
                Some(Value::Composite(w[2..].to_vec()))
            }
            // Nothing is known of an undefined value, so zero is as good as any.
            Op::ConstantNull | Op::Undef => Some(Value::Null),
            Op::SpecConstantOp => {
                let value = self.evaluate(word(w, 0)?, word(w, 2)?, &w[3..])?;
                Some(value)
            }
            _ => None,
        };
        if let Some(value) = value {
            let one = Constant {
                ty: word(w, 0)?,
                value,
            };
            self.constants.insert(word(w, 1)?, one);
            return Ok(());
        }
        match inst.op {
            Op::ExtInstImport if text(&w[1..]) == "GLSL.std.450" => {
                self.glsl.insert(w[0]);
            }
            Op::EntryPoint => {
                let found = spirv::ExecutionModel::from_u32(word(w, 0)?);
                if found == Some(model) && text(&w[2..]) == name {
                    self.entry = Some(Entry {
                        function: word(w, 1)?,
                        modes: Vec::new(),
                    });
                }
            }
            Op::ExecutionMode | Op::ExecutionModeId => {
                if let Some(entry) = &mut self.entry {
                    if entry.function == w[0] {
                        entry.modes.push((word(w, 1)?, w[2..].to_vec()));
                    }
                }
            }
            Op::Variable => {
                let Some(Type::Pointer { class, to }) = self.types.get(&word(w, 0)?) else {
                    return Err("a variable that is no pointer".into());
                };
                let one = Global {
                    class: *class,
                    ty: *to,
                    initial: w.get(3).copied(),
                };
                self.globals.insert(word(w, 1)?, one);
            }
            Op::Function => {
                let one = Function {
                    result: word(w, 0)?,
                    control: word(w, 2)?,
                    parameters: Vec::new(),
                    body: Vec::new(),
                };
                *open = Some((word(w, 1)?, one));
            }
            _ => {}
        }
        Ok(())
    }

    pub fn decoration(&self, id: u32, kind: Decoration) -> Option<&[u32]> {
        let all = self.decorations.get(&id)?;
        let one = all.iter().find(|one| one.0 == kind)?;
        Some(&one.1)
    }

    pub fn member(&self, ty: u32, member: u32, kind: Decoration) -> Option<&[u32]> {
        let all = self.members.get(&(ty, member))?;
        let one = all.iter().find(|one| one.0 == kind)?;
        Some(&one.1)
    }

    pub fn ty(&self, id: u32) -> Fail<&Type> {
        self.types.get(&id).ok_or(format!("%{id} is no type"))
    }

    /// The bits of a scalar constant; a null one's are 0.
    pub fn bits(&self, id: u32) -> Option<u32> {
        match &self.constants.get(&id)?.value {
            Value::Bits(bits) => Some(*bits),
            Value::Bool(value) => Some(*value as u32),
            Value::Null => Some(0),
            Value::Composite(_) => None,
        }
    }

    /// The scalars of a constant, a vector's one by one.
    pub fn scalars(&self, id: u32) -> Fail<Vec<u32>> {
        let one = self.constants.get(&id).ok_or("an unknown constant")?;
        if let Value::Composite(parts) = &one.value {
            let mut all = Vec::new();
            for part in parts {
                all.extend(self.scalars(*part)?);
            }
            return Ok(all);
        }
        let count = match self.ty(one.ty)? {
            Type::Vector { count, .. } => *count,
            _ => 1,
        };
        let bits = self.bits(id).ok_or("a constant that is no number")?;
        Ok(vec![bits; count as usize])
    }

    /// The value of an operation on specialization constants. Vulkan's shaders use only those
    /// on integers and booleans here.
    fn evaluate(&mut self, ty: u32, opcode: u32, operands: &[u32]) -> Fail<Value> {
        let op = Op::from_u32(opcode).ok_or("an unknown operation on constants")?;
        let args: Vec<Vec<u32>> = match op {
            Op::CompositeExtract => {
                // The rest are literals.
                let mut at = word(operands, 0)?;
                for index in &operands[1..] {
                    match &self.constants.get(&at).ok_or("an unknown constant")?.value {
                        Value::Composite(parts) => at = word(parts, *index as usize)?,
                        _ => return Ok(Value::Null),
                    }
                }
                return Ok(self
                    .constants
                    .get(&at)
                    .ok_or("an unknown constant")?
                    .value
                    .clone());
            }
            Op::VectorShuffle => {
                let mut all = self.scalars(word(operands, 0)?)?;
                all.extend(self.scalars(word(operands, 1)?)?);
                let picked: Vec<u32> = operands[2..]
                    .iter()
                    .map(|index| all.get(*index as usize).copied().unwrap_or(0))
                    .collect();
                return self.compose(ty, &picked);
            }
            _ => operands
                .iter()
                .map(|id| self.scalars(*id))
                .collect::<Fail<_>>()?,
        };
        let count = args.iter().map(Vec::len).max().unwrap_or(0);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let get = |n: usize| -> Fail<u32> {
                let all = args
                    .get(n)
                    .ok_or("an operation on constants is cut short")?;
                Ok(*all.get(i).or(all.first()).unwrap_or(&0))
            };
            let a = get(0)?;
            let b = get(1).unwrap_or(0);
            let (sa, sb) = (a as i32, b as i32);
            // The result of a division by zero is not defined.
            let nonzero = |v: u32| if b == 0 { 0 } else { v };
            out.push(match op {
                Op::SNegate => sa.wrapping_neg() as u32,
                Op::Not => !a,
                Op::IAdd => a.wrapping_add(b),
                Op::ISub => a.wrapping_sub(b),
                Op::IMul => a.wrapping_mul(b),
                Op::UDiv => nonzero(a.checked_div(b).unwrap_or(0)),
                Op::SDiv => nonzero(sa.checked_div(sb).unwrap_or(0) as u32),
                Op::UMod => nonzero(a.checked_rem(b).unwrap_or(0)),
                Op::SRem => nonzero(sa.checked_rem(sb).unwrap_or(0) as u32),
                Op::SMod => {
                    let rest = sa.checked_rem(sb).unwrap_or(0);
                    nonzero(if rest != 0 && (rest < 0) != (sb < 0) {
                        rest.wrapping_add(sb) as u32
                    } else {
                        rest as u32
                    })
                }
                Op::ShiftLeftLogical => a.wrapping_shl(b),
                Op::ShiftRightLogical => a.wrapping_shr(b),
                Op::ShiftRightArithmetic => sa.wrapping_shr(b) as u32,
                Op::BitwiseOr | Op::LogicalOr => a | b,
                Op::BitwiseXor => a ^ b,
                Op::BitwiseAnd | Op::LogicalAnd => a & b,
                Op::LogicalNot => (a == 0) as u32,
                Op::LogicalEqual | Op::IEqual => (a == b) as u32,
                Op::LogicalNotEqual | Op::INotEqual => (a != b) as u32,
                Op::ULessThan => (a < b) as u32,
                Op::SLessThan => (sa < sb) as u32,
                Op::UGreaterThan => (a > b) as u32,
                Op::SGreaterThan => (sa > sb) as u32,
                Op::ULessThanEqual => (a <= b) as u32,
                Op::SLessThanEqual => (sa <= sb) as u32,
                Op::UGreaterThanEqual => (a >= b) as u32,
                Op::SGreaterThanEqual => (sa >= sb) as u32,
                Op::Select => {
                    if a != 0 {
                        b
                    } else {
                        get(2)?
                    }
                }
                Op::UConvert | Op::SConvert | Op::FConvert => a,
                other => return Err(format!("{other:?} on specialization constants")),
            });
        }
        self.compose(ty, &out)
    }

    /// A constant of type `ty` with these scalars.
    fn compose(&mut self, ty: u32, scalars: &[u32]) -> Fail<Value> {
        match self.ty(ty)?.clone() {
            Type::Bool => Ok(Value::Bool(word(scalars, 0)? != 0)),
            Type::Vector { of, .. } => {
                let mut parts = Vec::with_capacity(scalars.len());
                for scalar in scalars {
                    let value = self.compose(of, &[*scalar])?;
                    let id = self.fresh();
                    self.constants.insert(id, Constant { ty: of, value });
                    parts.push(id);
                }
                Ok(Value::Composite(parts))
            }
            _ => Ok(Value::Bits(word(scalars, 0)?)),
        }
    }

    pub fn fresh(&mut self) -> u32 {
        self.bound += 1;
        self.bound - 1
    }
}
