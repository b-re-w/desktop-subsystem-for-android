// What a copy or a draw of Vulkan's needs done to a buffer first.

struct Params {
    a: vec4<u32>,
    b: vec4<u32>,
    c: vec4<u32>,
}
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> source: array<u32>;
@group(0) @binding(2) var<storage, read_write> target_words: array<u32>;
@group(0) @binding(3) var<storage, read> second: array<u32>;

// Copies rows of bytes from one spacing to another, and leaves every other byte as it is.
// a: where the source begins, its bytes from row to row and from layer to layer, and the bytes
// of a row. b: the same of the target, and the rows of a layer. c: the layers, the first word
// written, how many, and the words of a row of groups.
@compute @workgroup_size(64)
fn restride(@builtin(global_invocation_id) id: vec3<u32>) {
    let nth = id.y * p.c.w + id.x;
    if nth >= p.c.z { return; }
    let word = p.c.y + nth;
    var value = target_words[word];
    var changed = false;
    for (var i = 0u; i < 4u; i++) {
        let at = word * 4u + i;
        if at < p.b.x { continue; }
        let place = at - p.b.x;
        let layer = place / p.b.z;
        let row = (place % p.b.z) / p.b.y;
        let column = (place % p.b.z) % p.b.y;
        if layer >= p.c.x || row >= p.b.w || column >= p.a.w { continue; }
        let from_byte = p.a.x + layer * p.a.z + row * p.a.y + column;
        let byte = (source[from_byte / 4u] >> (from_byte % 4u * 8u)) & 0xffu;
        value = (value & ~(0xffu << (i * 8u))) | (byte << (i * 8u));
        changed = true;
    }
    if changed { target_words[word] = value; }
}

// The indices of a fan or a strip as those of a list. a: the first index in the source, how
// many, the bytes of one, and whether the largest starts anew. b: how many are written, and
// whether it is a fan.
@compute @workgroup_size(1)
fn triangles() {
    var center = 0u;
    var before = 0u;
    var last = 0u;
    var had = 0u;
    var out = 0u;
    for (var i = 0u; i < p.a.y; i++) {
        let at = p.a.x + i;
        var index: u32;
        if p.a.z == 2u {
            index = (source[at / 2u] >> (at % 2u * 16u)) & 0xffffu;
        } else {
            index = source[at];
        }
        if p.a.w != 0u && index == select(0xffffffffu, 0xffffu, p.a.z == 2u) {
            had = 0u;
            continue;
        }
        if had == 0u { center = index; }
        if had >= 2u {
            var one = vec3<u32>(before, last, index);
            if p.b.y != 0u {
                one = vec3<u32>(last, index, center);
            } else if had % 2u == 1u {
                one = vec3<u32>(before, index, last);
            }
            target_words[out] = one.x;
            target_words[out + 1u] = one.y;
            target_words[out + 2u] = one.z;
            out += 3u;
        }
        before = last;
        last = index;
        had += 1u;
    }
    // Triangles without an area for what a new start left out.
    for (; out < p.b.x; out++) {
        target_words[out] = center;
    }
}

// a: the first word, how many, the words of a row of groups, and what they become.
@compute @workgroup_size(64)
fn fill(@builtin(global_invocation_id) id: vec3<u32>) {
    let nth = id.y * p.a.z + id.x;
    if nth < p.a.y { target_words[p.a.x + nth] = p.a.w; }
}

// The arguments of as many draws as the count says; the rest draw nothing. a: the first word of
// the arguments, the words between two, the words of one, and the most draws. b: the word the
// count is in.
@compute @workgroup_size(1)
fn counted() {
    let count = second[p.b.x];
    for (var i = 0u; i < p.a.w; i++) {
        for (var k = 0u; k < p.a.z; k++) {
            target_words[i * p.a.z + k] = select(0u, source[p.a.x + i * p.a.y + k], i < count);
        }
    }
}

// Adds the parts of queries to their results. A result is 4 words: its low and high half, and
// whether it is there. source holds a part's low and high half; second the query of each part,
// with the highest bit when the part is a time and replaces what was there. a.x: the parts.
@compute @workgroup_size(1)
fn gather() {
    for (var i = 0u; i < p.a.x; i++) {
        // A part of another pool's.
        if second[i] == 0xffffffffu { continue; }
        let to = (second[i] & 0x7fffffffu) * 4u;
        if (second[i] & 0x80000000u) != 0u {
            target_words[to] = source[i * 2u];
            target_words[to + 1u] = source[i * 2u + 1u];
        } else if (source[i * 2u] | source[i * 2u + 1u]) != 0u {
            // Vulkan's imprecise answer: not zero when any sample passed.
            target_words[to] = 1u;
        }
        target_words[to + 2u] = 1u;
    }
}

// Writes the results of queries as vkCmdCopyQueryPoolResults asks. a: the first query, how
// many, the first word written and the words between two. b: Vulkan's flags.
@compute @workgroup_size(1)
fn answer() {
    let wide = (p.b.x & 1u) != 0u;
    let says = (p.b.x & 4u) != 0u;
    let part = (p.b.x & 8u) != 0u;
    for (var i = 0u; i < p.a.y; i++) {
        let from_word = (p.a.x + i) * 4u;
        let to = p.a.z + i * p.a.w;
        let there = source[from_word + 2u];
        if there != 0u || part {
            target_words[to] = source[from_word];
            if wide { target_words[to + 1u] = source[from_word + 1u]; }
        }
        if says {
            if wide {
                target_words[to + 2u] = there;
                target_words[to + 3u] = 0u;
            } else {
                target_words[to + 1u] = there;
            }
        }
    }
}
