//! Which causes of virtualization being off are changed, how the helper is asked and answers, and
//! the shared words of every language.

use dsx_base::ui_language::UiLanguage;
use dsx_setup::virtualization::{
    HostVirtualization, HypervisorLaunch, Reading, VirtualizationCause,
};
use dsx_setup::virtualization_fix::{
    decide, fixable_causes, log_line, outcome, parse_requested, plan, ChangeResult, Decision,
    FixOutcome, OwnWords,
};

const FEATURE: VirtualizationCause = VirtualizationCause::PlatformFeatureOff;
const LAUNCH: VirtualizationCause = VirtualizationCause::HypervisorLaunchOff;
const FIRMWARE: VirtualizationCause = VirtualizationCause::FirmwareOff;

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

#[test]
fn fr1_only_a_cause_that_was_read_as_off_is_changed() {
    // Nothing read: the surfaces name all three causes, but nothing is offered or changed.
    let unknown = HostVirtualization::unknown();
    assert!(fixable_causes(&unknown).is_empty());
    assert_eq!(
        decide(&[FEATURE, LAUNCH], &unknown),
        [(FEATURE, Decision::NotRead), (LAUNCH, Decision::NotRead)]
    );

    // #1065: only the boot configuration was read as off, so only it changes, even when the
    // helper is asked for both.
    assert_eq!(fixable_causes(&issue_1065()), [LAUNCH]);
    assert_eq!(
        decide(&[FEATURE, LAUNCH], &issue_1065()),
        [(FEATURE, Decision::AlreadyOn), (LAUNCH, Decision::Change)]
    );

    // A cause read as off but not asked for is left alone: the user approved only the others.
    let both_off = reading(
        Reading::Known(true),
        Reading::Known(false),
        Reading::Known(HypervisorLaunch::Off),
    );
    assert_eq!(decide(&[LAUNCH], &both_off), [(LAUNCH, Decision::Change)]);

    // The feature read as off and the boot configuration not read: only the feature changes.
    let feature_off = reading(Reading::Unknown, Reading::Known(false), Reading::Unknown);
    assert_eq!(fixable_causes(&feature_off), [FEATURE]);
    assert_eq!(
        decide(&[FEATURE, LAUNCH], &feature_off),
        [(FEATURE, Decision::Change), (LAUNCH, Decision::NotRead)]
    );

    // A boot entry that sets another value, or none, does not turn the hypervisor off.
    let other = reading(
        Reading::Unknown,
        Reading::Known(true),
        Reading::Known(HypervisorLaunch::Other),
    );
    assert_eq!(decide(&[LAUNCH], &other), [(LAUNCH, Decision::AlreadyOn)]);

    // The firmware is never changed, whatever is read and asked.
    let firmware_off = reading(
        Reading::Known(false),
        Reading::Known(true),
        Reading::Known(HypervisorLaunch::Auto),
    );
    assert!(fixable_causes(&firmware_off).is_empty());
    assert!(decide(&[FIRMWARE], &firmware_off).is_empty());
}

#[test]
fn fr1_the_helper_reads_what_it_is_asked_for_and_refuses_the_rest() {
    assert_eq!(
        parse_requested(&["hypervisor_launch_off"]).unwrap(),
        [LAUNCH]
    );
    // Setup passes its property as one word, names separated by commas, or "1" or "all".
    assert_eq!(
        parse_requested(&["hypervisor_launch_off,hypervisor_platform_feature_off"]).unwrap(),
        [FEATURE, LAUNCH]
    );
    assert_eq!(parse_requested(&["1"]).unwrap(), [FEATURE, LAUNCH]);
    assert_eq!(parse_requested(&["all"]).unwrap(), [FEATURE, LAUNCH]);
    // Nothing named, the firmware, or a name this build does not know: refused, and nothing
    // runs.
    assert!(parse_requested(&[]).is_err());
    assert!(parse_requested(&[""]).is_err());
    let firmware = parse_requested(&["firmware_virtualization_off"]).unwrap_err();
    assert!(firmware.contains("firmware"), "{firmware}");
    assert!(parse_requested(&["hypervisor_launch_off", "secure_boot_off"]).is_err());
    assert!(parse_requested(&["0"]).is_err());
}

#[test]
fn fr1_the_outcome_says_whether_to_ask_for_a_restart() {
    let changed = (LAUNCH, ChangeResult::Changed);
    let on = (FEATURE, ChangeResult::AlreadyOn);
    let failed = (
        FEATURE,
        ChangeResult::Failed("DismEnableFeature: 0x800f0922".into()),
    );
    let unread = (FEATURE, ChangeResult::NotRead);
    assert_eq!(outcome(&[on.clone(), changed.clone()]), FixOutcome::Changed);
    assert_eq!(
        outcome(std::slice::from_ref(&on)),
        FixOutcome::NothingToChange
    );
    assert_eq!(outcome(&[]), FixOutcome::NothingToChange);
    assert_eq!(
        outcome(&[failed.clone(), changed.clone()]),
        FixOutcome::PartlyChanged
    );
    assert_eq!(
        outcome(&[unread.clone(), changed]),
        FixOutcome::PartlyChanged
    );
    assert_eq!(outcome(std::slice::from_ref(&failed)), FixOutcome::Failed);
    assert_eq!(outcome(&[unread, on]), FixOutcome::Failed);

    for each in FixOutcome::ALL {
        assert_eq!(
            FixOutcome::from_exit_code(i32::from(each.exit_code())),
            each
        );
    }
    // The codes dsa ends with on its own, and anything unknown, are failures.
    for code in [1, 2, 3, -1, 3010] {
        assert_eq!(FixOutcome::from_exit_code(code), FixOutcome::Failed);
    }
    assert_eq!(FixOutcome::Changed.exit_code(), 0);
    assert!(FixOutcome::Changed.asks_restart());
    assert!(FixOutcome::PartlyChanged.asks_restart());
    assert!(FixOutcome::NothingToChange.asks_restart());
    assert!(!FixOutcome::Failed.asks_restart());
    assert!(!FixOutcome::NotAdministrator.asks_restart());
    assert!(!FixOutcome::Unsupported.asks_restart());

    let line = log_line(&[failed], FixOutcome::Failed);
    assert!(
        line.contains("hypervisor_platform_feature_off: failed: DismEnableFeature"),
        "{line}"
    );
    assert!(line.contains("exit code 22"), "{line}");
}

#[test]
fn fr1_a_subsystems_own_words_and_command_are_in_the_plan() {
    let own = OwnWords {
        confirm_intro: "Only these change.",
        restart_question: "The guest can start after it.",
        partly: "Some were changed.",
        failed: "None could be changed.",
        unsupported: "Nothing to change here.",
    };
    for lang in UiLanguage::ALL {
        let plan = plan(lang, &own, &["fix"], &[LAUNCH, FIRMWARE]);
        assert_eq!(plan.causes, [LAUNCH]);
        assert_eq!(plan.arguments.unwrap(), ["fix", "hypervisor_launch_off"]);
        assert!(plan.confirm_text.starts_with(own.confirm_intro), "{lang:?}");
        assert_eq!(plan.restart_question, own.restart_question);
        for (outcome, said) in [
            (FixOutcome::PartlyChanged, own.partly),
            (FixOutcome::Failed, own.failed),
            (FixOutcome::Unsupported, own.unsupported),
        ] {
            assert!(plan.outcomes.contains(&(outcome, said)), "{lang:?}");
        }
    }
}
