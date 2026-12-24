/// What code in a compartment may do with a range of attached memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

impl Access {
    pub const READ: Access = Access {
        read: true,
        write: false,
        execute: false,
    };
    pub const READ_WRITE: Access = Access {
        read: true,
        write: true,
        execute: false,
    };
    pub const READ_EXECUTE: Access = Access {
        read: true,
        write: false,
        execute: true,
    };

    /// The same, without writing.
    pub fn unwritten(self) -> Access {
        Access {
            write: false,
            ..self
        }
    }
}
