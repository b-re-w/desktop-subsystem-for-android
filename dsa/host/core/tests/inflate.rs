//! The shared core's DEFLATE decoder on the compressed manifest lines of an APK.

use dsa_host_core::apk_info::inflate::inflate;

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn fr11_a_block_with_dynamic_codes_is_decoded() {
    let text: String = (0..200)
        .map(|i| format!("<uses-permission android:name=\"p{}\"/>", i % 37))
        .collect();
    let data = from_hex(DYNAMIC);
    assert_eq!(inflate(&data, 100_000).unwrap(), text.as_bytes());
}

/// zlib's raw deflate (level 9) of the permission lines in the test above.
const DYNAMIC: &str = include_str!("../src/apk_info/testdata/dynamic.hex");
