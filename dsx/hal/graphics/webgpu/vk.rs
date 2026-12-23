//! Vulkan's structs and calls as the guest's stream carries them, made from `stream.schema`.
//!
//! The names are the registry's own, so what is written here reads like the specification.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]
#![allow(clippy::all)]

use crate::wire::{Reader, WireError, Writer};

/// A count another field needs, which the guest may point at or leave out.
trait Count {
    fn count(&self) -> u64;
}

impl Count for u32 {
    fn count(&self) -> u64 {
        *self as u64
    }
}

impl Count for u64 {
    fn count(&self) -> u64 {
        *self
    }
}

impl<T: Count> Count for Option<T> {
    fn count(&self) -> u64 {
        self.as_ref().map_or(0, T::count)
    }
}

include!(concat!(env!("OUT_DIR"), "/vk.rs"));

/// The struct of `$name` in a chain, when it is there.
#[macro_export]
macro_rules! chained {
    ($chain:expr, $name:ident) => {{
        let mut at = $chain.as_deref();
        loop {
            match at {
                Some($crate::vk::Chained::$name(found)) => break Some(found),
                Some(other) => at = other.next(),
                None => break None,
            }
        }
    }};
}
