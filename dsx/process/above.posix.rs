//! On a host whose processes are shown each on its own, or by other means than their parent, none is
//! put above others.

use std::convert::Infallible;
use std::io::{Error, ErrorKind, Result};

pub(crate) struct Above(Infallible);

impl Above {
    pub(crate) fn open(_id: u32) -> Result<Self> {
        Err(Error::new(
            ErrorKind::Unsupported,
            "this host gives a process no other parent than the one that starts it",
        ))
    }

    pub(crate) fn is_above(&self, _id: u32) -> Result<bool> {
        match self.0 {}
    }

    pub(crate) fn runs(&self) -> bool {
        match self.0 {}
    }

    pub(crate) fn id(&self) -> u32 {
        match self.0 {}
    }
}
