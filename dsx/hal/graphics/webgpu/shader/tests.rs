//! Shaders as naga's own SPIR-V writer makes them, translated and read back as WGSL. What
//! glslang makes of an app's is in the browser's test.

use std::collections::{BTreeMap, HashMap, HashSet};

use naga::front::{glsl, wgsl};
use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::{back::spv, ShaderStage};

use super::*;

fn spirv(stage: ShaderStage, code: &str) -> Vec<u32> {
    let module = glsl::Frontend::default()
        .parse(&glsl::Options::from(stage), code)
        .expect("the test's GLSL");
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .expect("the test's module");
    // Vulkan's own y, as glslang leaves it.
    let options = spv::Options {
        flags: spv::WriterFlags::empty(),
        ..Default::default()
    };
    spv::write_vec(&module, &info, &options, None).expect("the test's SPIR-V")
}

fn request<'a>(
    stage: Stage,
    code: &'a [u32],
    interface: &'a Interface,
    none: &'a (HashMap<u32, u32>, HashSet<Element>),
) -> Request<'a> {
    Request {
        code,
        entry: "main",
        stage,
        specialized: &none.0,
        interface,
        wanted: &[],
        special: &none.1,
        half: false,
        samples: 1,
        every_sample: false,
        base_group: false,
        taken: &[],
        uniforms: 12,
    }
}

fn interface(bindings: &[u32]) -> Interface {
    let place = |(at, binding): (usize, &u32)| {
        let place = Place {
            count: 1,
            info: at as u32 * INFO_WORDS,
            conversion: None,
        };
        (*binding, place)
    };
    Interface {
        sets: vec![bindings
            .iter()
            .enumerate()
            .map(place)
            .collect::<BTreeMap<_, _>>()],
        infos: bindings.len() as u32 * INFO_WORDS,
    }
}

/// Reads the WGSL as a browser does.
fn checked(one: &Translated) {
    let module = match wgsl::parse_str(&one.wgsl) {
        Ok(module) => module,
        Err(why) => panic!("{}\n{}", why.emit_to_string(&one.wgsl), one.wgsl),
    };
    let checked = Validator::new(ValidationFlags::all(), Capabilities::default()).validate(&module);
    if let Err(why) = checked {
        panic!("{}\n{}", why.emit_to_string(&one.wgsl), one.wgsl);
    }
}

#[test]
fn fr50_a_vertex_shader_reads_push_constants_from_the_drivers_buffer() {
    let code = spirv(
        ShaderStage::Vertex,
        "#version 450
        layout(location = 0) in vec2 place;
        layout(location = 1) in vec4 colour;
        layout(push_constant) uniform Told { vec4 tint; } told;
        layout(location = 0) out vec4 shade;
        void main() { shade = colour * told.tint; gl_Position = vec4(place, 0.5, 1.0); }",
    );
    let (interface, none) = (Interface::default(), Default::default());
    let one = translate(&request(Stage::Vertex, &code, &interface, &none)).expect("WGSL");
    checked(&one);
    assert_eq!(one.driver, Some(Driver::Uniform));
    let mut inputs: Vec<_> = one
        .inputs
        .iter()
        .map(|one| (one.location, one.count))
        .collect();
    inputs.sort();
    assert_eq!(inputs, [(0, 2), (1, 4)]);
    assert!(!one.writes);
}

#[test]
fn fr50_an_image_and_its_sampler_are_told_with_the_pair_they_make() {
    let code = spirv(
        ShaderStage::Fragment,
        "#version 450
        layout(set = 0, binding = 2) uniform texture2D picture;
        layout(set = 0, binding = 5) uniform sampler how;
        layout(location = 0) in vec2 place;
        layout(location = 0) out vec4 colour;
        void main() { colour = texture(sampler2D(picture, how), place); }",
    );
    let interface = interface(&[2, 5]);
    let mut none: (HashMap<_, _>, HashSet<_>) = Default::default();
    let plain = translate(&request(Stage::Fragment, &code, &interface, &none)).expect("WGSL");
    checked(&plain);
    assert_eq!(plain.pairs, [((0, 2, 0), (0, 5, 0))]);
    let kinds: Vec<_> = plain
        .used
        .iter()
        .map(|one| (one.binding, &one.kind))
        .collect();
    let picture = UsedKind::Texture {
        scalar: Scalar::Float,
        depth: false,
        dimension: Dimension::Plane,
        multisampled: false,
    };
    let sampler = UsedKind::Sampler { comparison: false };
    assert!(kinds.contains(&(2, &picture)) && kinds.contains(&(5, &sampler)));
    // One whose components are swapped is read by a longer way.
    none.1.insert((0, 2, 0));
    let special = translate(&request(Stage::Fragment, &code, &interface, &none)).expect("WGSL");
    checked(&special);
    assert_ne!(special.wgsl, plain.wgsl);
    assert!(special.driver.is_some(), "the driver's words say how");
}

#[test]
fn fr50_a_compute_shader_says_what_it_writes() {
    let code = spirv(
        ShaderStage::Compute,
        "#version 450
        layout(local_size_x = 4, local_size_y = 2) in;
        layout(set = 0, binding = 0) buffer Numbers { uint numbers[]; };
        void main() { numbers[gl_GlobalInvocationID.x] *= 3u; }",
    );
    let (interface, none) = (interface(&[0]), Default::default());
    let one = translate(&request(Stage::Compute, &code, &interface, &none)).expect("WGSL");
    checked(&one);
    assert_eq!(one.group, [4, 2, 1]);
    assert!(one.writes);
    let stored = |one: &Used| {
        matches!(
            one.kind,
            UsedKind::Storage {
                read_only: false,
                ..
            }
        )
    };
    assert!(one.used.iter().any(stored));
}

#[test]
fn fr50_a_shader_that_is_none_is_refused() {
    let (interface, none) = (Interface::default(), Default::default());
    assert!(translate(&request(Stage::Vertex, &[0; 8], &interface, &none)).is_err());
}

#[test]
fn fr50_a_colour_conversion_makes_white_of_white() {
    let white = Conversion {
        planes: 3,
        swizzle: 0,
        model: Model::Bt709,
        full: false,
        even: [true; 2],
    };
    let code = format!(
        "@fragment fn main() -> @location(0) vec4<f32> {{
    var v = vec4<f32>(128.0 / 255.0, 235.0 / 255.0, 128.0 / 255.0, 1.0);
{}    return v;\n}}",
        white.text()
    );
    // The brightest brightness is a whole 1, and no colour adds nothing to it.
    assert!(code.contains("(v.g * 255.0 - 16.0) / 219.0"));
    wgsl::parse_str(&code).expect("WGSL");
}
