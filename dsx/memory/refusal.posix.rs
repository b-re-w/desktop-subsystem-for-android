//! These hosts promise more memory than they have: a call is not refused for that.

pub(super) fn has_room(_len: u64) -> bool {
    true
}

pub(super) fn is_refusal(_why: &std::io::Error) -> bool {
    false
}
