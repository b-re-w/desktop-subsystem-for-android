//! When Android writes its half of the input trace: the boot setting DSA gives it.

use dsa_host_core::input_trace::guest_traces_input;

#[test]
fn d9_guest_traces_input_only_with_the_exact_word() {
    assert!(guest_traces_input(
        "androidboot.hardware=dsa androidboot.hardware.dsa_input_trace=1"
    ));
    assert!(!guest_traces_input("androidboot.hardware=dsa"));
    assert!(!guest_traces_input(
        "androidboot.hardware.dsa_input_trace=0"
    ));
    assert!(!guest_traces_input(
        "androidboot.hardware.dsa_input_trace=10"
    ));
}
