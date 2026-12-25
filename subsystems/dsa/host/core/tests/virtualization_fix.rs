//! [Fix and restart]: which causes of virtualization being off it changes, the helper's
//! arguments and outcomes, and its words in every language.

use dsa_host_core::host_virtualization::{
    with_reading, HostVirtualization, HypervisorLaunch, Reading, VirtualizationCause,
};
use dsa_host_core::start_failure::host_problem;
use dsa_host_core::ui_language::UiLanguage;
use dsa_host_core::virtualization_fix::{
    all_texts, button_text, change_text, confirm_text, fix_arguments, fixes_in_reason,
    outcome_text, parse_requested, plan, FixOutcome, FIX_COMMAND,
};

const FEATURE: VirtualizationCause = VirtualizationCause::PlatformFeatureOff;
const LAUNCH: VirtualizationCause = VirtualizationCause::HypervisorLaunchOff;
const FIRMWARE: VirtualizationCause = VirtualizationCause::FirmwareOff;

/// The refusal HCS gave in #1065 when no hypervisor ran.
const REFUSED: &str = "HcsCreateComputeSystem failed (HRESULT 0x80370102): Cannot create system \
     'dsa-android' since Hyper-V is not installed on the host.";

fn reading(
    firmware: Reading<bool>,
    feature: Reading<bool>,
    launch: Reading<HypervisorLaunch>,
) -> HostVirtualization {
    HostVirtualization {
        firmware_virtualization: firmware,
        vm_platform_feature: feature,
        hypervisor_launch: launch,
        hypervisor_running: false,
        restart_pending: false,
    }
}

/// #1065: the firmware and the feature on, the boot configuration keeping the hypervisor off.
fn issue_1065() -> HostVirtualization {
    reading(
        Reading::Known(true),
        Reading::Known(true),
        Reading::Known(HypervisorLaunch::Off),
    )
}

fn reason_with(reading: &HostVirtualization) -> String {
    format!(
        "{}\nconsole tail 0xdeadbeef",
        host_problem(&with_reading(REFUSED, reading))
    )
}

#[test]
fn fr1_the_button_shows_only_for_a_fixable_cause_read_as_off() {
    // #1065.
    assert_eq!(fixes_in_reason(&reason_with(&issue_1065())), [LAUNCH]);
    // Both off: the feature first, then the boot configuration.
    let both = reading(
        Reading::Known(true),
        Reading::Known(false),
        Reading::Known(HypervisorLaunch::Off),
    );
    assert_eq!(fixes_in_reason(&reason_with(&both)), [FEATURE, LAUNCH]);
    // Only the firmware off: no button, only the instructions.
    let firmware_off = reading(
        Reading::Known(false),
        Reading::Known(true),
        Reading::Known(HypervisorLaunch::Auto),
    );
    assert!(fixes_in_reason(&reason_with(&firmware_off)).is_empty());
    // The firmware and the feature off: only the feature.
    let firmware_and_feature = reading(
        Reading::Known(false),
        Reading::Known(false),
        Reading::Known(HypervisorLaunch::Auto),
    );
    assert_eq!(
        fixes_in_reason(&reason_with(&firmware_and_feature)),
        [FEATURE]
    );
    // A reason without a reading (an older service, or no reading taken), and any reason that
    // is not virtualization being off, offer nothing.
    assert!(fixes_in_reason(&host_problem(REFUSED)).is_empty());
    assert!(fixes_in_reason("stopped on request").is_empty());
    assert!(fixes_in_reason(&host_problem(
        "the network service refused the VM's adapter"
    ))
    .is_empty());
    // A reading of the boot configuration as off on a line that is not the reason's first is
    // the console's, not the host's.
    let console = format!(
        "stopped on request\n{}",
        with_reading(REFUSED, &issue_1065())
    );
    assert!(fixes_in_reason(&console).is_empty());
}

#[test]
fn fr1_linux_and_macos_offer_no_fix() {
    // Those hosts read none of the three, and say so with the unknown reading.
    let reason = reason_with(&HostVirtualization::unknown());
    assert!(fixes_in_reason(&reason).is_empty());
    for lang in UiLanguage::ALL {
        let plan = plan(lang, &fixes_in_reason(&reason));
        assert!(plan.causes.is_empty());
        assert_eq!(plan.arguments, None);
    }
}

#[test]
fn fr1_the_helper_is_asked_for_exactly_the_causes_the_button_offers() {
    assert_eq!(
        fix_arguments(&[LAUNCH]).unwrap(),
        ["virtualization", "fix", "hypervisor_launch_off"]
    );
    // In the order the user fixes them, each once, without the firmware.
    assert_eq!(
        fix_arguments(&[LAUNCH, FIRMWARE, FEATURE, LAUNCH]).unwrap(),
        [
            "virtualization",
            "fix",
            "hypervisor_platform_feature_off",
            "hypervisor_launch_off"
        ]
    );
    assert_eq!(fix_arguments(&[FIRMWARE]), None);
    assert_eq!(fix_arguments(&[]), None);
    // What the helper reads back is what was asked.
    let arguments = fix_arguments(&[FEATURE, LAUNCH]).unwrap();
    assert_eq!(&arguments[..2], FIX_COMMAND);
    let names: Vec<&str> = arguments[2..].iter().map(String::as_str).collect();
    assert_eq!(parse_requested(&names).unwrap(), [FEATURE, LAUNCH]);
}

#[test]
fn fr1_the_question_shows_exactly_what_will_change() {
    for lang in UiLanguage::ALL {
        let launch = change_text(lang, LAUNCH).unwrap();
        let feature = change_text(lang, FEATURE).unwrap();
        assert_eq!(change_text(lang, FIRMWARE), None);
        // #1065: the boot configuration alone.
        let text = confirm_text(lang, &[LAUNCH]);
        assert!(text.contains(launch), "{lang:?}: {text}");
        assert!(!text.contains(feature), "{lang:?}: {text}");
        assert_eq!(text.lines().count(), 2, "{lang:?}: {text}");
        // Both, the feature first.
        let text = confirm_text(lang, &[LAUNCH, FIRMWARE, FEATURE]);
        let (f, l) = (text.find(feature).unwrap(), text.find(launch).unwrap());
        assert!(f < l, "{lang:?}: {text}");
        assert_eq!(text.lines().count(), 3, "{lang:?}: {text}");

        let plan = plan(lang, &[LAUNCH]);
        assert_eq!(plan.causes, [LAUNCH]);
        assert_eq!(plan.confirm_text, confirm_text(lang, &[LAUNCH]));
        assert_eq!(plan.button, button_text(lang));
        assert_eq!(plan.outcomes.len(), FixOutcome::ALL.len());
        for (outcome, text) in &plan.outcomes {
            assert_eq!(*text, outcome_text(lang, *outcome));
        }
    }
}

#[test]
fn fr1_every_language_has_every_text_of_the_fix() {
    let english = all_texts(UiLanguage::English);
    for lang in UiLanguage::ALL {
        let texts = all_texts(lang);
        assert_eq!(texts.len(), english.len());
        for ((name, text), (_, in_english)) in texts.iter().zip(&english) {
            assert!(!text.trim().is_empty(), "{lang:?} {name} is empty");
            assert!(
                !text.contains(char::from_u32(0x2014).unwrap()),
                "{lang:?} {name} has an em dash: {text}"
            );
            assert!(
                !text.contains('{'),
                "{lang:?} {name} has a placeholder: {text}"
            );
            if lang != UiLanguage::English && *name != "confirm_action" {
                assert_ne!(text, in_english, "{lang:?} {name} is not translated");
            }
        }
        let get = |name: &str| texts.iter().find(|(n, _)| *n == name).unwrap().1;
        // The value set and the command words stay as Windows spells them.
        let launch = get("launch_change");
        assert!(
            launch.contains("hypervisorlaunchtype"),
            "{lang:?}: {launch}"
        );
        assert!(launch.contains("Auto"), "{lang:?}: {launch}");
        assert!(launch.contains("Off"), "{lang:?}: {launch}");
        assert!(get("feature_change").contains("Windows"), "{lang:?}");
        for name in ["partly", "failed"] {
            assert!(
                get(name).contains("virtualization-fix.log"),
                "{lang:?} {name}"
            );
        }
    }
    // The feature's name as each language's Windows calls it, as the cause's sentence does.
    assert!(change_text(UiLanguage::Korean, FEATURE)
        .unwrap()
        .contains("Windows 하이퍼바이저 플랫폼"));
    assert!(change_text(UiLanguage::German, FEATURE)
        .unwrap()
        .contains("Windows-Hypervisorplattform"));
    assert_eq!(button_text(UiLanguage::Korean), "고치고 다시 시작");
    assert_eq!(button_text(UiLanguage::English), "Fix and restart");
}

#[test]
fn fr17_korean_fix_sentences_end_formally() {
    let labels = ["button", "confirm_action", "restart_now", "restart_later"];
    for (name, text) in all_texts(UiLanguage::Korean) {
        if labels.contains(&name) {
            continue;
        }
        assert!(
            text.ends_with("니다.")
                || text.ends_with("십시오.")
                || text.ends_with("니까?")
                || text.ends_with("니다)."),
            "{name}: {text}"
        );
    }
}
