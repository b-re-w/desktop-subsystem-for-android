//! On these hosts the counter a guest's code reads goes on as the host's does through the
//! computer's sleep, or there is none: nobody has to be told.

use super::Sleep;
use std::io;
use std::sync::Arc;

pub(super) struct Told;

impl Told {
    pub(super) fn new(_sleep: &Arc<Sleep>) -> io::Result<Self> {
        Ok(Told)
    }
}
