//! No guest process runs on these hosts yet, so nobody asks.

use super::Way;

pub fn ways(_url: &str) -> Vec<Way> {
    vec![Way::Direct]
}
