/// What the kernel's process hands a guest process when it starts it: the handles of the pool
/// and of the first thread's channel, which the new process inherits, and where in the pool
/// its queue of address space changes is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    pub pool: usize,
    pub pool_len: u64,
    pub channel: [usize; 3],
    pub changes_at: u64,
    pub changes_pages: u64,
}

impl Start {
    /// The arguments that carry this to the new process.
    pub fn to_arguments(&self) -> Vec<String> {
        [
            self.pool as u64,
            self.pool_len,
            self.channel[0] as u64,
            self.channel[1] as u64,
            self.channel[2] as u64,
            self.changes_at,
            self.changes_pages,
        ]
        .map(|value| value.to_string())
        .to_vec()
    }

    /// Reads what [`Start::to_arguments`] wrote. `None` when the arguments are anything else.
    pub fn from_arguments(arguments: impl Iterator<Item = String>) -> Option<Self> {
        let values: Vec<u64> = arguments
            .map(|argument| argument.parse().ok())
            .collect::<Option<_>>()?;
        let [pool, pool_len, call, kernel, caller, changes_at, changes_pages] = values[..] else {
            return None;
        };
        Some(Self {
            pool: pool as usize,
            pool_len,
            channel: [call as usize, kernel as usize, caller as usize],
            changes_at,
            changes_pages,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Start;

    #[test]
    fn fr48_a_start_survives_the_way_through_arguments() {
        let start = Start {
            pool: 0x1F4,
            pool_len: 1 << 40,
            channel: [0x200, 0x204, 0x208],
            changes_at: 0x3000,
            changes_pages: 2,
        };
        assert_eq!(
            Start::from_arguments(start.to_arguments().into_iter()),
            Some(start)
        );
        assert_eq!(Start::from_arguments(["1".to_string()].into_iter()), None);
        assert_eq!(
            Start::from_arguments(std::iter::repeat_n("x".to_string(), 7)),
            None
        );
    }
}
