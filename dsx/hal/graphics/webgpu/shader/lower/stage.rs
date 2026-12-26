//! What a stage is given and gives on, and the module put together.

use super::*;

impl Lower<'_> {
    /// Takes what an earlier pass over the module found out: which buffers hold signed
    /// atomics, and whether the driver's words need a storage buffer.
    pub fn knowing(mut self, signed: HashSet<(u32, u32, u32)>, stored: bool) -> Self {
        self.signed = signed;
        self.stored = stored;
        self
    }

    pub fn known_now(self) -> (HashSet<(u32, u32, u32)>, bool) {
        (self.signed, self.stored)
    }

    pub fn lower(&mut self) -> Fail<Lowered> {
        let entry = self.module.entry.clone().ok_or("no entry point")?;
        let inner = self.instance(entry.function, Vec::new())?;

        let main = self.fresh();
        let void = self.void();
        let kind = self.known(Op::TypeFunction, &[void]);
        self.act(Op::Function, &[void, main, 0, kind]);
        let label = self.fresh();
        self.act(Op::Label, &[label]);
        let mut interface = Vec::new();
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        self.inputs(&mut interface, &mut inputs)?;
        self.op(Op::FunctionCall, void, &[inner]);
        self.outputs(&mut interface, &mut outputs)?;
        self.act(Op::Return, &[]);
        self.act(Op::FunctionEnd, &[]);
        let body = std::mem::take(&mut self.body);
        self.functions.extend(body);

        let mut modes = Vec::new();
        for (mode, _) in &entry.modes {
            let early = spirv::ExecutionMode::EarlyFragmentTests as u32;
            if *mode == early && self.writes {
                // The writes of a fragment the depth test hides would be made all the same.
                return Err("early fragment tests in a shader that stores".into());
            }
        }
        let uniforms = self
            .resources
            .values()
            .filter(|one| matches!(one.kind, Kind::Words { uniform: true }));
        if uniforms.count() as u32 >= self.request.uniforms && self.driver.is_some() && !self.stored
        {
            self.stored = true;
            return Err(AGAIN.into());
        }
        let mut group = [1; 3];
        let model = match self.request.stage {
            Stage::Vertex => spirv::ExecutionModel::Vertex,
            Stage::Fragment => {
                let mode = spirv::ExecutionMode::OriginUpperLeft as u32;
                put(&mut modes, Op::ExecutionMode, &[main, mode]);
                spirv::ExecutionModel::Fragment
            }
            Stage::Compute => {
                group = self.workgroup()?;
                let [x, y, z] = group;
                let mode = spirv::ExecutionMode::LocalSize as u32;
                put(&mut modes, Op::ExecutionMode, &[main, mode, x, y, z]);
                spirv::ExecutionModel::GLCompute
            }
        };
        let used = self.bindings()?;

        let mut code = vec![spirv::MAGIC_NUMBER, 0x0001_0300, 0, self.next, 0];
        let mut capabilities = vec![spirv::Capability::Shader];
        if self.request.half {
            capabilities.push(spirv::Capability::Float16);
        }
        for capability in capabilities {
            put(&mut code, Op::Capability, &[capability as u32]);
        }
        if self.glsl != 0 {
            let mut words = vec![self.glsl];
            words.extend(text("GLSL.std.450"));
            put(&mut code, Op::ExtInstImport, &words);
        }
        put(&mut code, Op::MemoryModel, &[0, 1]);
        let mut words = vec![model as u32, main];
        words.extend(text("main"));
        words.extend(interface);
        put(&mut code, Op::EntryPoint, &words);
        code.extend(modes);
        code.append(&mut self.names);
        code.append(&mut self.decorations);
        code.append(&mut self.globals);
        code.append(&mut self.functions);
        Ok(Lowered {
            code,
            used,
            inputs,
            outputs,
            driver: match (self.driver, self.stored) {
                (None, _) => None,
                (_, false) => Some(Driver::Uniform),
                (_, true) => Some(Driver::Storage),
            },
            group,
            writes: self.writes,
            helpers: self.helpers.keys().cloned().collect(),
            declared: std::mem::take(&mut self.declared),
            bodies: std::mem::take(&mut self.bodies)
                .into_iter()
                .map(|(body, name)| (name, body))
                .collect(),
            pairs: std::mem::take(&mut self.pairs).into_iter().collect(),
        })
    }

    /// The size of a compute shader's group: the constant that carries it wins over the mode.
    fn workgroup(&self) -> Fail<[u32; 3]> {
        for (id, all) in &self.module.decorations {
            let size = BuiltIn::WorkgroupSize as u32;
            let is_size = |one: &(Decoration, Vec<u32>)| {
                one.0 == Decoration::BuiltIn && one.1.first() == Some(&size)
            };
            let constant = self.module.constants.get(id);
            if let (true, Some(one)) = (all.iter().any(is_size), constant) {
                if let Value::Composite(parts) = &one.value {
                    let get = |at: usize| parts.get(at).and_then(|id| self.module.bits(*id));
                    return Ok([
                        get(0).unwrap_or(1),
                        get(1).unwrap_or(1),
                        get(2).unwrap_or(1),
                    ]);
                }
            }
        }
        let entry = self.module.entry.as_ref().ok_or("no entry point")?;
        for (mode, words) in &entry.modes {
            if words.len() < 3 {
                continue;
            }
            if *mode == spirv::ExecutionMode::LocalSize as u32 {
                return Ok([words[0], words[1], words[2]]);
            }
            if *mode == spirv::ExecutionMode::LocalSizeId as u32 {
                let get = |at: usize| self.module.bits(words[at]).unwrap_or(1);
                return Ok([get(0), get(1), get(2)]);
            }
        }
        Err("a compute shader without a group size".into())
    }

    /// Declares the resources that were used, in the order of their sets and bindings.
    fn bindings(&mut self) -> Fail<Vec<Used>> {
        let mut used = Vec::new();
        let taken = self.request.taken;
        let mut next = taken.iter().map(|one| one.slot + 1).max().unwrap_or(0);
        for (key, one) in std::mem::take(&mut self.resources) {
            let kind = match &one.kind {
                Kind::Words { uniform: true } => {
                    let words = self.sizes.get(&(key.0, key.1)).copied().unwrap_or(4);
                    UsedKind::Uniform {
                        bytes: words.div_ceil(4).max(1) * 16,
                    }
                }
                Kind::Words { uniform: false } => UsedKind::Storage {
                    read_only: !one.written,
                    bytes: one.words.max(1) * 4,
                },
                Kind::Sampler { comparison } => UsedKind::Sampler {
                    comparison: *comparison,
                },
                Kind::Texture { image, depth } => self.used_texture(&one, image, *depth)?,
            };
            let plane = if key.3 < SAMPLER { key.3 } else { 0 };
            let same = taken.iter().find(|other| {
                (other.set, other.binding, other.element, other.plane)
                    == (key.0, key.1, key.2, plane)
                    && other.kind.shared(&kind).is_some()
            });
            let slot = match same {
                Some(same) => same.slot,
                None => {
                    next += 1;
                    next - 1
                }
            };
            match kind {
                UsedKind::Uniform { bytes } => {
                    let uint = self.uint();
                    let four = self.vector(uint, 4);
                    let count = self.number(bytes / 16);
                    let class = StorageClass::Uniform;
                    let array = [four, count];
                    let at = (key.0, slot);
                    self.block_variable(Op::TypeArray, &array, 16, class, at, Some(&one));
                }
                UsedKind::Storage { read_only, .. } => {
                    let signed = self.signed.contains(&(key.0, key.1, key.2));
                    let element = if signed { self.int() } else { self.uint() };
                    let class = StorageClass::StorageBuffer;
                    let at = (key.0, slot);
                    self.block_variable(Op::TypeRuntimeArray, &[element], 4, class, at, Some(&one));
                    if read_only {
                        let words = [one.variable, Decoration::NonWritable as u32];
                        put(&mut self.decorations, Op::Decorate, &words);
                    }
                }
                _ => {
                    let text = Self::declaration(&key, (key.0, slot), &kind);
                    self.declared.push_str(&text);
                }
            }
            used.push(Used {
                set: key.0,
                binding: key.1,
                element: key.2,
                plane,
                slot,
                kind,
            });
        }
        Ok(used)
    }

    pub(super) fn scalar(&self, ty: u32) -> Fail<Scalar> {
        Ok(match self.module.ty(ty)? {
            Type::Float { .. } => Scalar::Float,
            Type::Int { signed: true, .. } => Scalar::Int,
            Type::Int { .. } => Scalar::Uint,
            other => return Err(format!("{other:?} where a number is due")),
        })
    }

    pub(super) fn scalar_type(&mut self, scalar: Scalar) -> u32 {
        match scalar {
            Scalar::Float => self.float(),
            Scalar::Int => self.int(),
            Scalar::Uint => self.uint(),
        }
    }

    // Inputs and outputs.

    fn variables_of(&self, class: StorageClass) -> Vec<(u32, u32, u32)> {
        let all = self.variables.iter();
        all.filter_map(|(id, made)| {
            let global = &self.module.globals[id];
            (global.class == class).then_some((*id, *made, global.ty))
        })
        .collect()
    }

    fn built_in(&self, id: u32) -> Option<BuiltIn> {
        let words = self.module.decoration(id, Decoration::BuiltIn)?;
        BuiltIn::from_u32(*words.first()?)
    }

    fn member_built_in(&self, ty: u32, member: u32) -> Option<BuiltIn> {
        let words = self.module.member(ty, member, Decoration::BuiltIn)?;
        BuiltIn::from_u32(*words.first()?)
    }

    /// Declares a variable the stage is really given or gives on.
    fn crossing(
        &mut self,
        class: StorageClass,
        ty: u32,
        decorations: &[(Decoration, Option<u32>)],
        interface: &mut Vec<u32>,
    ) -> u32 {
        let pointer = self.pointer(class, ty);
        let id = self.fresh();
        put(
            &mut self.globals,
            Op::Variable,
            &[pointer, id, class as u32],
        );
        for (kind, value) in decorations {
            let mut words = vec![id, *kind as u32];
            words.extend(value);
            put(&mut self.decorations, Op::Decorate, &words);
        }
        interface.push(id);
        id
    }

    fn given_value(&mut self, built_in: BuiltIn, ty: u32, interface: &mut Vec<u32>) -> u32 {
        if let Some(value) = self.crossed.get(&(built_in as u32)) {
            return *value;
        }
        let decorations = [(Decoration::BuiltIn, Some(built_in as u32))];
        let id = self.crossing(StorageClass::Input, ty, &decorations, interface);
        let value = self.op(Op::Load, ty, &[id]);
        self.crossed.insert(built_in as u32, value);
        value
    }

    fn inputs(&mut self, interface: &mut Vec<u32>, inputs: &mut Vec<Varying>) -> Fail<()> {
        let mut leaves = Vec::new();
        let mut sampled = false;
        for (id, made, ty) in self.variables_of(StorageClass::Input) {
            if let Some(built_in) = self.built_in(id) {
                let out = self.ty(ty)?;
                let value = self.input_value(built_in, ty, interface)?;
                sampled |= built_in == BuiltIn::SampleId;
                let from = self.value_type(built_in);
                let value = if from.is_some_and(|from| from != out) {
                    self.op(Op::Bitcast, out, &[value])
                } else {
                    value
                };
                self.act(Op::Store, &[made, value]);
                continue;
            }
            for leaf in self.leaves(id, ty)? {
                leaves.push((made, leaf));
            }
        }
        if let Some(to) = self.fragment {
            let float = self.float();
            let four = self.vector(float, 4);
            let value = self.given_value(BuiltIn::FragCoord, four, interface);
            self.act(Op::Store, &[to, value]);
        }
        if self.request.every_sample && !sampled {
            // Asking which sample it is makes a shader run for each.
            let uint = self.uint();
            self.given_value(BuiltIn::SampleId, uint, interface);
        }
        let mut places: BTreeMap<u32, Vec<(u32, Leaf)>> = BTreeMap::new();
        for (made, leaf) in leaves {
            places.entry(leaf.location).or_default().push((made, leaf));
        }
        for (location, leaves) in places {
            let (scalar, count) = self.span(leaves.iter().map(|(_, leaf)| leaf))?;
            let first = &leaves[0].1;
            let flat = scalar != Scalar::Float || first.flat;
            let varying = Varying {
                location,
                scalar,
                count,
                flat,
                centroid: first.centroid && !flat,
                sample: first.sample && !flat,
                straight: first.straight && !flat,
            };
            let one = self.scalar_type(scalar);
            let ty = self.vector(one, count);
            let decorations = if self.request.stage == Stage::Fragment {
                varying.decorations()
            } else {
                vec![(Decoration::Location, Some(location))]
            };
            let variable = self.crossing(StorageClass::Input, ty, &decorations, interface);
            let value = self.op(Op::Load, ty, &[variable]);
            for (made, leaf) in leaves {
                let part = self.part(value, one, count, &leaf)?;
                let to = self.leaf_pointer(made, &leaf)?;
                self.act(Op::Store, &[to, part]);
            }
            inputs.push(varying);
        }
        Ok(())
    }

    /// A leaf's own components of all that crosses at its location.
    fn part(&mut self, value: u32, scalar: u32, count: u32, leaf: &Leaf) -> Fail<u32> {
        let own = self.components(leaf.ty)?;
        if own == count {
            return Ok(value);
        }
        if own == 1 {
            return Ok(self.op(Op::CompositeExtract, scalar, &[value, leaf.component]));
        }
        let ty = self.vector(scalar, own);
        let mut words = vec![value, value];
        words.extend(leaf.component..leaf.component + own);
        Ok(self.op(Op::VectorShuffle, ty, &words))
    }

    fn components(&self, ty: u32) -> Fail<u32> {
        Ok(match self.module.ty(ty)? {
            Type::Vector { count, .. } => *count,
            _ => 1,
        })
    }

    /// The kind of number at a location and how many components are used of it.
    fn span<'b>(&self, leaves: impl Iterator<Item = &'b Leaf>) -> Fail<(Scalar, u32)> {
        let mut found: Option<Scalar> = None;
        let mut count = 0;
        for leaf in leaves {
            let of = match self.module.ty(leaf.ty)? {
                Type::Vector { of, .. } => *of,
                _ => leaf.ty,
            };
            let scalar = self.scalar(of)?;
            if found.is_some_and(|found| found != scalar) {
                return Err("numbers of two kinds share a location".into());
            }
            found = Some(scalar);
            count = count.max(leaf.component + self.components(leaf.ty)?);
        }
        Ok((found.ok_or("nothing at a location")?, count))
    }

    fn leaf_pointer(&mut self, variable: u32, leaf: &Leaf) -> Fail<u32> {
        if leaf.path.is_empty() {
            return Ok(variable);
        }
        let ty = self.ty(leaf.ty)?;
        let pointer = self.pointer(StorageClass::Private, ty);
        let mut words = vec![variable];
        for index in &leaf.path {
            words.push(self.number(*index));
        }
        Ok(self.op(Op::AccessChain, pointer, &words))
    }

    /// The scalars and vectors of a variable of the module's, each with its location.
    fn leaves(&self, id: u32, ty: u32) -> Fail<Vec<Leaf>> {
        let number = |kind| {
            let words = self.module.decoration(id, kind)?;
            words.first().copied()
        };
        let has = |kind| self.module.decoration(id, kind).is_some();
        let mut location = number(Decoration::Location).unwrap_or(0);
        if number(Decoration::Index).unwrap_or(0) != 0 {
            return Err("a second colour for blending".into());
        }
        let whole = Leaf {
            path: Vec::new(),
            ty,
            location,
            component: number(Decoration::Component).unwrap_or(0),
            flat: has(Decoration::Flat),
            centroid: has(Decoration::Centroid),
            sample: has(Decoration::Sample),
            straight: has(Decoration::NoPerspective),
        };
        let mut out = Vec::new();
        self.walk(whole, &mut location, &mut out)?;
        Ok(out)
    }

    fn walk(&self, at: Leaf, location: &mut u32, out: &mut Vec<Leaf>) -> Fail<()> {
        let within = |ty: u32, index: u32| {
            let mut path = at.path.clone();
            path.push(index);
            Leaf { path, ty, ..at }
        };
        match self.module.ty(at.ty)? {
            Type::Matrix { column, count } => {
                for index in 0..*count {
                    self.walk(within(*column, index), location, out)?;
                }
            }
            Type::Array { of, count } => {
                for index in 0..*count {
                    self.walk(within(*of, index), location, out)?;
                }
            }
            Type::Struct { members } => {
                for (index, member) in members.iter().enumerate() {
                    let index = index as u32;
                    let get = |kind| self.module.member(at.ty, index, kind);
                    if get(Decoration::BuiltIn).is_some() {
                        continue;
                    }
                    if let Some([place, ..]) = get(Decoration::Location) {
                        *location = *place;
                    }
                    let mut leaf = within(*member, index);
                    leaf.component = get(Decoration::Component)
                        .and_then(|w| w.first().copied())
                        .unwrap_or(at.component);
                    leaf.flat |= get(Decoration::Flat).is_some();
                    leaf.centroid |= get(Decoration::Centroid).is_some();
                    leaf.sample |= get(Decoration::Sample).is_some();
                    leaf.straight |= get(Decoration::NoPerspective).is_some();
                    self.walk(leaf, location, out)?;
                }
            }
            _ => {
                let place = *location;
                *location += 1;
                out.push(Leaf {
                    location: place,
                    path: at.path.clone(),
                    ..at
                });
            }
        }
        Ok(())
    }

    /// The type a built-in input comes as, where the module may name it with another sign.
    fn value_type(&mut self, built_in: BuiltIn) -> Option<u32> {
        let uint = self.uint();
        match built_in {
            BuiltIn::VertexIndex
            | BuiltIn::InstanceIndex
            | BuiltIn::SampleId
            | BuiltIn::ViewIndex
            | BuiltIn::DeviceIndex
            | BuiltIn::LocalInvocationIndex
            | BuiltIn::SubgroupSize
            | BuiltIn::SubgroupLocalInvocationId
            | BuiltIn::NumSubgroups
            | BuiltIn::SubgroupId => Some(uint),
            BuiltIn::NumWorkgroups
            | BuiltIn::WorkgroupId
            | BuiltIn::LocalInvocationId
            | BuiltIn::GlobalInvocationId => Some(self.vector(uint, 3)),
            _ => None,
        }
    }

    fn input_value(&mut self, built_in: BuiltIn, ty: u32, interface: &mut Vec<u32>) -> Fail<u32> {
        let uint = self.uint();
        let three = self.vector(uint, 3);
        Ok(match built_in {
            BuiltIn::VertexIndex | BuiltIn::InstanceIndex | BuiltIn::LocalInvocationIndex => {
                self.given_value(built_in, uint, interface)
            }
            BuiltIn::SampleId => self.given_value(built_in, uint, interface),
            BuiltIn::FragCoord => {
                let float = self.float();
                let four = self.vector(float, 4);
                self.given_value(built_in, four, interface)
            }
            BuiltIn::FrontFacing => {
                let bool = self.bool();
                self.given_value(built_in, bool, interface)
            }
            BuiltIn::NumWorkgroups | BuiltIn::LocalInvocationId => {
                self.given_value(built_in, three, interface)
            }
            BuiltIn::WorkgroupId | BuiltIn::GlobalInvocationId => {
                let value = self.given_value(built_in, three, interface);
                if !self.request.base_group {
                    return Ok(value);
                }
                let size = self.workgroup()?;
                let mut parts = Vec::new();
                for (at, size) in size.into_iter().enumerate() {
                    let mut base = self.driver_word(4 + at as u32);
                    if built_in == BuiltIn::GlobalInvocationId {
                        let size = self.number(size);
                        base = self.op(Op::IMul, uint, &[base, size]);
                    }
                    parts.push(base);
                }
                let base = self.op(Op::CompositeConstruct, three, &parts);
                self.op(Op::IAdd, three, &[value, base])
            }
            // The size is the module's own constant, which this variable stands for.
            BuiltIn::WorkgroupSize => {
                let mut words = vec![three];
                for size in self.workgroup()? {
                    words.push(self.number(size));
                }
                self.known(Op::ConstantComposite, &words)
            }
            BuiltIn::ViewIndex => self.driver_word(3),
            // There is one device, and a subgroup of one.
            BuiltIn::DeviceIndex | BuiltIn::SubgroupLocalInvocationId => self.number(0),
            BuiltIn::SubgroupSize => self.number(1),
            BuiltIn::NumSubgroups => {
                let [x, y, z] = self.workgroup()?;
                self.number(x * y * z)
            }
            BuiltIn::SubgroupId => self.given_value(BuiltIn::LocalInvocationIndex, uint, interface),
            BuiltIn::PointCoord => {
                // A point is one pixel, and this is its middle.
                let float = self.float();
                let two = self.vector(float, 2);
                let half = self.real(0.5);
                self.known(Op::ConstantComposite, &[two, half, half])
            }
            BuiltIn::SamplePosition => {
                let float = self.float();
                let two = self.vector(float, 2);
                let index = self.given_value(BuiltIn::SampleId, uint, interface);
                let count = self.number(self.request.samples);
                self.helper("dsx_sample_place", two, &[uint, uint], &[index, count])
            }
            BuiltIn::SampleMask => {
                let value = self.given_value(built_in, uint, interface);
                let Type::Array { of, .. } = self.module.ty(ty)?.clone() else {
                    return Err("a sample mask that is no array".into());
                };
                let one = self.ty(of)?;
                let value = if one == uint {
                    value
                } else {
                    self.op(Op::Bitcast, one, &[value])
                };
                let out = self.ty(ty)?;
                self.op(Op::CompositeConstruct, out, &[value])
            }
            other => return Err(format!("the input {other:?}")),
        })
    }

    fn outputs(&mut self, interface: &mut Vec<u32>, outputs: &mut Vec<Varying>) -> Fail<()> {
        let mut leaves: BTreeMap<u32, Vec<(u32, Leaf)>> = BTreeMap::new();
        let mut position = None;
        for (id, made, ty) in self.variables_of(StorageClass::Output) {
            if let Some(built_in) = self.built_in(id) {
                match built_in {
                    BuiltIn::Position => {
                        let ty = self.ty(ty)?;
                        position = Some(self.op(Op::Load, ty, &[made]));
                    }
                    // A point is one pixel, the only size the device says it has.
                    BuiltIn::PointSize => {}
                    BuiltIn::FragDepth => {
                        let float = self.float();
                        let value = self.op(Op::Load, float, &[made]);
                        let decorations = [(Decoration::BuiltIn, Some(built_in as u32))];
                        let class = StorageClass::Output;
                        let to = self.crossing(class, float, &decorations, interface);
                        self.act(Op::Store, &[to, value]);
                    }
                    BuiltIn::SampleMask => {
                        let Type::Array { of, .. } = self.module.ty(ty)?.clone() else {
                            return Err("a sample mask that is no array".into());
                        };
                        let uint = self.uint();
                        let one = self.ty(of)?;
                        let pointer = self.pointer(StorageClass::Private, one);
                        let zero = self.number(0);
                        let at = self.op(Op::AccessChain, pointer, &[made, zero]);
                        let mut value = self.op(Op::Load, one, &[at]);
                        if one != uint {
                            value = self.op(Op::Bitcast, uint, &[value]);
                        }
                        let decorations = [(Decoration::BuiltIn, Some(built_in as u32))];
                        let class = StorageClass::Output;
                        let to = self.crossing(class, uint, &decorations, interface);
                        self.act(Op::Store, &[to, value]);
                    }
                    other => return Err(format!("the output {other:?}")),
                }
                continue;
            }
            if let Type::Struct { members } = self.module.ty(ty)?.clone() {
                for (member, of) in members.iter().enumerate() {
                    let member = member as u32;
                    let Some(built_in) = self.member_built_in(ty, member) else {
                        continue;
                    };
                    let stored = self.members.contains(&(id, member));
                    match built_in {
                        BuiltIn::Position => {
                            let ty = self.ty(*of)?;
                            let pointer = self.pointer(StorageClass::Private, ty);
                            let index = self.number(member);
                            let at = self.op(Op::AccessChain, pointer, &[made, index]);
                            position = Some(self.op(Op::Load, ty, &[at]));
                        }
                        BuiltIn::PointSize => {}
                        // Every module declares these; one that uses them asks for a feature
                        // the device does not have.
                        other if stored => return Err(format!("the output {other:?}")),
                        _ => {}
                    }
                }
            }
            for leaf in self.leaves(id, ty)? {
                leaves.entry(leaf.location).or_default().push((made, leaf));
            }
        }
        match self.request.stage {
            Stage::Vertex => {
                self.position(position, interface);
                // Exactly what the next stage reads, as it reads it. What nothing stored to a
                // location it reads is not defined, so it is zero.
                for varying in self.request.wanted {
                    let found = leaves.remove(&varying.location).unwrap_or_default();
                    self.output(varying, found, interface)?;
                }
            }
            Stage::Fragment => {
                for (location, found) in leaves {
                    let (scalar, count) = self.span(found.iter().map(|(_, leaf)| leaf))?;
                    let own = Varying {
                        location,
                        scalar,
                        count,
                        ..Varying::default()
                    };
                    // WebGPU asks for as many components as the attachment has.
                    let whole = Varying {
                        count: 4,
                        ..own.clone()
                    };
                    self.output(&whole, found, interface)?;
                    outputs.push(own);
                }
            }
            Stage::Compute => {}
        }
        Ok(())
    }

    fn output(
        &mut self,
        varying: &Varying,
        leaves: Vec<(u32, Leaf)>,
        interface: &mut Vec<u32>,
    ) -> Fail<()> {
        let one = self.scalar_type(varying.scalar);
        let ty = self.vector(one, varying.count);
        let blank = |lower: &mut Self, at: u32| match (varying.scalar, at == 3) {
            (Scalar::Float, last) => lower.real(if last { 1.0 } else { 0.0 }),
            (Scalar::Int, last) => lower.signed_number(last as i32),
            (Scalar::Uint, last) => lower.number(last as u32),
        };
        let mut parts: Vec<u32> = (0..varying.count).map(|at| blank(self, at)).collect();
        for (made, leaf) in leaves {
            let from = self.ty(leaf.ty)?;
            let at = self.leaf_pointer(made, &leaf)?;
            let value = self.op(Op::Load, from, &[at]);
            let own = self.components(leaf.ty)?;
            let (scalar, _) = self.span(std::iter::once(&leaf))?;
            if scalar != varying.scalar {
                return Err("two stages disagree on the kind of a location's numbers".into());
            }
            for i in 0..own {
                let Some(place) = parts.get_mut((leaf.component + i) as usize) else {
                    continue;
                };
                *place = if own == 1 {
                    value
                } else {
                    let id = self.next;
                    self.next += 1;
                    put(&mut self.body, Op::CompositeExtract, &[one, id, value, i]);
                    id
                };
            }
        }
        let value = if varying.count == 1 {
            parts[0]
        } else {
            self.op(Op::CompositeConstruct, ty, &parts)
        };
        let decorations = if self.request.stage == Stage::Vertex {
            varying.decorations()
        } else {
            vec![(Decoration::Location, Some(varying.location))]
        };
        let to = self.crossing(StorageClass::Output, ty, &decorations, interface);
        self.act(Op::Store, &[to, value]);
        Ok(())
    }

    /// Vulkan's y goes down where WebGPU's goes up, and a viewport may be upside down or have
    /// its depth reversed, which WebGPU's may not: the driver says which for each draw.
    fn position(&mut self, position: Option<u32>, interface: &mut Vec<u32>) {
        let float = self.float();
        let four = self.vector(float, 4);
        let position = match position {
            Some(position) => position,
            None => self.known(Op::ConstantNull, &[four]),
        };
        let part =
            |lower: &mut Self, at: u32| lower.op(Op::CompositeExtract, float, &[position, at]);
        let (x, y, z, w) = (part(self, 0), part(self, 1), part(self, 2), part(self, 3));
        let (up, scale, offset) = (
            self.driver_real(0),
            self.driver_real(1),
            self.driver_real(2),
        );
        let y = self.op(Op::FMul, float, &[y, up]);
        let z = self.op(Op::FMul, float, &[z, scale]);
        let offset = self.op(Op::FMul, float, &[w, offset]);
        let z = self.op(Op::FAdd, float, &[z, offset]);
        let value = self.op(Op::CompositeConstruct, four, &[x, y, z, w]);
        let decorations = [
            (Decoration::BuiltIn, Some(BuiltIn::Position as u32)),
            (Decoration::Invariant, None),
        ];
        let to = self.crossing(StorageClass::Output, four, &decorations, interface);
        self.act(Op::Store, &[to, value]);
    }
}

impl Varying {
    /// Both sides of a location say how it is interpolated, as WebGPU asks.
    fn decorations(&self) -> Vec<(Decoration, Option<u32>)> {
        let mut all = vec![(Decoration::Location, Some(self.location))];
        for (is, kind) in [
            (self.flat, Decoration::Flat),
            (self.centroid, Decoration::Centroid),
            (self.sample, Decoration::Sample),
            (self.straight, Decoration::NoPerspective),
        ] {
            if is {
                all.push((kind, None));
            }
        }
        all
    }
}

/// The dimension an image is bound with: a line is a picture one pixel high, an input
/// attachment is a picture, and a cube's faces are stored to as layers.
pub(super) fn shape(image: &ImageType, storage: bool) -> Fail<Dimension> {
    use spirv::Dim;
    Ok(match (image.dim, image.arrayed) {
        (Dim::Dim1D | Dim::Dim2D | Dim::DimSubpassData, false) => Dimension::Plane,
        (Dim::Dim1D | Dim::Dim2D | Dim::DimSubpassData, true) => Dimension::Layers,
        (Dim::DimCube, _) if storage => Dimension::Layers,
        (Dim::DimCube, false) => Dimension::Cube,
        (Dim::DimCube, true) => Dimension::Cubes,
        (Dim::Dim3D, _) => Dimension::Volume,
        (other, _) => return Err(format!("images of {other:?}")),
    })
}
