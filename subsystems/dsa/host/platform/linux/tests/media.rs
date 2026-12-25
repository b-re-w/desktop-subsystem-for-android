//! Sound, codecs and root approval in an ordinary app on the real image, with SELinux enforcing:
//! on the Android that runs ([`boot_check::host`]), a check installs the media probe
//! (`subsystems/dsa/guest/media-probe/`) through adb and runs its instrumentation, which plays sound and encodes and decodes H.264 and AAC in the app's own process.
//!
//! An app runs in the untrusted app domain at an MLS level of its own, and its sound goes
//! through memory it shares with the audio server: a streaming track's control block, which
//! the audio server makes, and a static track's buffer, which the app makes. When the guest's
//! policy refused either, `AudioTrack` failed with "Could not get control block" and no app
//! played a sound, while the platform's own sounds, made at the services' level, still played.
//!
//! Every codec's input buffers are memory the framework allocates in the app's process, the
//! way the device's default codec store says to allocate it. When DSA's store (dsa-codec2)
//! answered that it knew how and then refused to say, every `MediaCodec.start()` failed with
//! NO_MEMORY, the software codecs' too, whatever SELinux's mode. The probe decodes with every
//! decoder the guest lists for each type, so a host that offers its GPU's decoder has that one
//! checked as well.
//!
//! The kernel's program that CI makes for the checks has a host decoder whose pictures are the
//! probe's colour bars in a padded surface (`dsx_hal::video_pattern`), so the guest lists DSA's
//! decoders as it does on a host with a GPU decoder. The probe's video check then decodes
//! clips at 426x240 and 360x640 with those and the guest's own decoders, to buffers and to
//! surfaces on screen, and fails on green or wrong colours, on pictures that stop reaching the
//! screen when a player or a feed of short videos changes surface, and on a sound that stops.
//! The colours are checked twice: in the app's own copy of its surface, and in a capture of the
//! display, where SurfaceFlinger composes the picture from what the composer copied up to the
//! host. Only the second saw YouTube's green video: the composer had copied nothing up, while
//! the app's own graphics driver copied the picture for the first.
//!
//! The test also reads the guest's log for a denial of a media service's shared memory, for
//! the codec HAL losing a picture because its surface gave it no buffer, and for the composer
//! failing to copy a picture up to the host. And for the control daemon failing to watch an app
//! process's cgroup (its `cgroup.events`, which says the process froze, thawed or ended): the
//! probe is an app process that starts after boot, and on Development build 85 SELinux refused
//! every such watch, so the pageout heard no freeze or thaw and looked at every app every 2 s
//! instead, with nothing but a log line to say so.
//!
//! The root certificate check makes a throwaway root and a server certificate for a test name
//! of its own ([`CERTIFICATE_HOST`]) signed by it, serves HTTPS with it on the host
//! (`openssl s_server`), and carries the guest's loopback port 8443 there with `adb reverse`.
//! The probe's HTTPS check connects to that port and checks the server under the test's name,
//! as an app does after a lookup: not under `localhost`, for which Android 17 trusts no
//! certificate at all in an app without a network security config of its own. It is refused
//! at first, then let through once the root is in the host's system store (added with
//! sudo, as an administrator adds one), refused again with the host-certificates setting off,
//! let through with it on, and refused once the root is taken away. Android's own system
//! certificates stay as they were throughout. It needs passwordless sudo, which CI's runners
//! have.
//!
//! The Widevine checks ask the probe whether an app sees Widevine (`MediaDrm`): not before the
//! user installs it; at L3 once `dsa drm widevine install` took the module from Google's
//! emulator image for this Android and Android started again; and not after it is removed and
//! Android started again, with the device certificates it kept gone. The script that starts
//! Android installs and removes it between two starts.
//!
//! The root checks look at a start with root elevation off, then at one with it on, where the
//! service takes each approval from a folder in place of the desktop's prompt
//! ([`Booted::answer_root_requests`]).
//!
//! `DSA_MEDIA_PROBE` names the probe's APK.
#![cfg(target_os = "linux")]

mod boot_check;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use boot_check::host::{run_as_admin, Booted, Followed};
use boot_check::{run_bounded, Process};
use dsa_host_core::android_api::{AndroidClient, SETTINGS_WIRE};

const PROBE_PACKAGE: &str = "io.github.thisisthepy.dsa.mediaprobe";
const PROBE_RUNNER: &str = "io.github.thisisthepy.dsa.mediaprobe/.MediaProbe";
/// `AudioTrack.STATE_INITIALIZED`.
const TRACK_INITIALIZED: i64 = 1;
/// The tone the probe plays: a second at 48 kHz.
const TONE_FRAMES: i64 = 48_000;
/// The tone's amplitude, out of 32768 (`MediaProbe.tone`).
const TONE_PEAK: u32 = 8000;
/// How long the check waits for the probe's sound to go idle on the host, which is when the
/// host logs how loud it arrived: the guest's mixer stands by a few seconds after the last
/// sound.
const LEVEL_WAIT: Duration = Duration::from_secs(30);
/// The guest's own decoders, which every image has.
const SOFTWARE_DECODERS: &[(&str, &str)] = &[
    ("avc", "c2.android.avc.decoder"),
    ("aac", "c2.android.aac.decoder"),
];
/// The memfd types of the media services: a denial naming one means an app or a service could
/// not use memory another process shared with it.
const SHARED_MEMORY_TYPES: &[&str] = &[
    "audioserver_tmpfs",
    "mediaserver_tmpfs",
    "mediaextractor_tmpfs",
    "cameraserver_tmpfs",
    "appdomain_tmpfs",
    // The sensors HAL's event queue, which system_server makes.
    "system_server_tmpfs",
    // The codec services' buffer pool queues.
    "dsa_codec2_tmpfs",
];
/// The media check stays under twelve minutes: the video check decodes four clips with each
/// decoder three ways.
const MEDIA_BUDGET: Duration = Duration::from_secs(720);
/// A check that runs the probe a few times, one of them for the 55 s an unanswered request
/// for root takes.
const BUDGET: Duration = Duration::from_secs(420);
/// The root certificate check waits on four changes of the host's trust.
const CERTIFICATES_BUDGET: Duration = Duration::from_secs(780);
/// How long one of the probe's checks may take. The longest, the video check, encodes four
/// clips and decodes each with every decoder to buffers, to a surface and as a feed.
const PROBE_LIMIT: Duration = Duration::from_secs(420);

/// The Android that runs, with the probe installed, for the check `name`. `None` when there is
/// none to look at.
fn with_probe(name: &'static str, budget: Duration) -> Option<Booted> {
    let booted = Booted::attach(name, budget)?;
    let probe = std::env::var("DSA_MEDIA_PROBE").expect("DSA_MEDIA_PROBE names no probe");
    // The policy is part of what is under test, so it must be in force.
    match booted.adb.shell("getenforce") {
        Ok(mode) if mode.trim() == "Enforcing" => {}
        Ok(mode) => booted.fail(format!(
            "SELinux is {:?} on the image, not enforcing",
            mode.trim()
        )),
        Err(why) => booted.fail(why),
    }
    if let Err(why) = booted.adb.run(&["install", "-r", "-g", &probe]) {
        booted.fail(format!("installing the media probe: {why}"));
    }
    Some(booted)
}

/// Ends the check: well when nothing is wrong.
fn conclude(booted: &Booted, problems: &[String]) {
    if !problems.is_empty() {
        booted.fail(problems.join("\n"));
    }
}

/// Runs one of the probe's checks and returns its results, keeping its output.
fn run_probe(booted: &Booted, check: &str) -> Result<BTreeMap<String, String>, String> {
    let out = booted.adb.shell_for(
        &format!("am instrument -w -r -e check {check} {PROBE_RUNNER}"),
        PROBE_LIMIT,
    )?;
    let _ = std::fs::write(booted.dir.join(format!("probe-{check}.txt")), &out);
    instrumentation_results(&out)
}

/// Everything Android logged since it started.
fn android_log(booted: &Booted) -> Result<String, String> {
    booted.log_is_complete()?;
    Ok(booted.log.since(0).join("\n"))
}

/// The results an instrumentation finished with, from `am instrument -r`'s output: each
/// `INSTRUMENTATION_RESULT: key=value` line. An instrumentation that did not finish (its
/// process died, or it never started) has no `INSTRUMENTATION_CODE: -1` line.
fn instrumentation_results(out: &str) -> Result<BTreeMap<String, String>, String> {
    let mut results = BTreeMap::new();
    let mut finished = false;
    for line in out.lines() {
        let line = line.trim_end();
        if let Some(pair) = line.strip_prefix("INSTRUMENTATION_RESULT: ") {
            if let Some((key, value)) = pair.split_once('=') {
                results.insert(key.to_string(), value.to_string());
            }
        } else if line == "INSTRUMENTATION_CODE: -1" {
            finished = true;
        }
    }
    if !finished {
        return Err(format!("the probe did not finish:\n{out}"));
    }
    if let Some(error) = results.get("error") {
        return Err(format!("the probe failed: {error}"));
    }
    Ok(results)
}

/// The agent's package, whose speech and spelling services the image makes the defaults.
const AGENT: &str = "io.github.thisisthepy.dsa.agent";

/// The secure settings that name the guest's text-to-speech engine, speech recognition
/// service and spell checker, the services' intent actions, and the component each must be.
const LANGUAGE_SERVICES: [(&str, &str, &str); 3] = [
    (
        "tts_default_synth",
        "android.intent.action.TTS_SERVICE",
        ".platform.HostTextToSpeechService",
    ),
    (
        "voice_recognition_service",
        "android.speech.RecognitionService",
        ".platform.HostRecognitionService",
    ),
    (
        "selected_spell_checker",
        "android.service.textservice.SpellCheckerService",
        ".platform.HostSpellCheckerService",
    ),
];

/// Whether `value` names the agent's component `class` (".platform.Name"), in the short or
/// the full form; for the engine, whose setting names only a package, the agent's package.
fn names_agent(value: &str, class: &str) -> bool {
    let value = value.trim();
    if value == AGENT {
        return class.ends_with("TextToSpeechService");
    }
    value == format!("{AGENT}/{class}") || value == format!("{AGENT}/{AGENT}{class}")
}

/// What is wrong with the guest's speech and spelling defaults: each setting with its value
/// (`settings get secure`), and for each service action the components that answer it
/// (`cmd package query-services --brief`). The agent's must be the defaults and the only ones,
/// and spell checking must be on.
fn language_service_problems(
    settings: &BTreeMap<String, String>,
    services: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, action, class) in LANGUAGE_SERVICES {
        let value = settings.get(key).map(String::as_str).unwrap_or("");
        if !names_agent(value, class) {
            problems.push(format!("{key} is {value:?}, not the agent's {class}"));
        }
        let listed = services.get(action).map(String::as_str).unwrap_or("");
        let others: Vec<&str> = listed
            .lines()
            .map(str::trim)
            .filter(|line| line.contains('/') && !line.starts_with(&format!("{AGENT}/")))
            .collect();
        if !others.is_empty() {
            problems.push(format!(
                "the image has another {action}: {}",
                others.join(", ")
            ));
        }
        if !listed.lines().any(|line| names_agent(line, class)) {
            problems.push(format!(
                "the agent's {class} does not answer {action}: {listed:?}"
            ));
        }
    }
    let enabled = settings
        .get("spell_checker_enabled")
        .map(|v| v.trim())
        .unwrap_or("");
    if enabled != "1" {
        problems.push(format!("spell_checker_enabled is {enabled:?}, not 1"));
    }
    problems
}

/// The lines of `log` that record an SELinux denial naming one of `types`.
fn denials<'a>(log: &'a str, types: &[&str]) -> Vec<&'a str> {
    log.lines()
        .filter(|line| line.contains("avc:") && line.contains("denied"))
        .filter(|line| types.iter().any(|kind| line.contains(&format!(":{kind}:"))))
        .collect()
}

/// The control daemon's failures to watch the apps' cgroups: its own "cannot watch" lines, and
/// SELinux refusing it anything of the cgroup hierarchy (cgroup_v2).
fn cgroup_watch_failures(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|line| {
            let refused = line.contains("avc:")
                && line.contains("denied")
                && line.contains("scontext=u:r:dsa_channeld:s0")
                && line.contains("tcontext=u:object_r:cgroup_v2:s0");
            let unwatched = line.contains("dsa-channeld") && line.contains("cannot watch");
            refused || unwatched
        })
        .collect()
}

/// A number the probe reported, or why it is not there.
fn number(results: &BTreeMap<String, String>, key: &str) -> Result<i64, String> {
    let value = results.get(key).ok_or_else(|| {
        let error = results
            .get(
                &key.rsplit_once('.')
                    .map(|(head, _)| format!("{head}.error"))
                    .unwrap_or_default(),
            )
            .cloned()
            .unwrap_or_else(|| "no error was reported".into());
        format!("the probe reported no {key} ({error})")
    })?;
    value
        .parse()
        .map_err(|_| format!("the probe reported {key}={value}, which is not a number"))
}

fn root_absent_problems(results: &BTreeMap<String, String>) -> Vec<String> {
    let mut problems = Vec::new();
    for path in ["/system/bin/su", "/system/xbin/su", "/sbin/su"] {
        for operation in ["stat", "procstat", "access", "exec"] {
            let key = format!("root.{path}.{operation}");
            if results.get(&key).map(String::as_str) != Some("ENOENT") {
                problems.push(format!(
                    "{key} did not report ENOENT: {:?}",
                    results.get(&key)
                ));
            }
        }
    }
    if results.get("root.path_lookup_exit").map(String::as_str) != Some("1") {
        problems.push(format!(
            "PATH found su: {:?}",
            results.get("root.path_lookup_exit")
        ));
    }
    problems
}

/// Android started with root elevation off: su is nowhere, no helper for it ran, and the image
/// says it is a release build.
fn root_off_problems(booted: &Booted) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    // What the su guard and the mounts are, to read when this fails.
    let guard = booted
        .adb
        .shell("ls -ldZ /system/xbin /system/xbin/su; stat /system/xbin /system/xbin/su; cat /proc/filesystems; cat /proc/mounts; cat /sys/kernel/security/lsm; ls -lZ /sys/kernel/security /sys/kernel/security/dsa_su")
        .unwrap_or_else(|error| error);
    let _ = std::fs::write(booted.dir.join("guard.txt"), guard);
    let helper = booted.adb.shell("getprop init.svc.dsa_su")?;
    if !matches!(helper.trim(), "" | "stopped") {
        problems.push(format!(
            "the root helper is running while root elevation is off: {helper}"
        ));
    }
    for (property, wanted) in [("ro.debuggable", "0"), ("ro.build.tags", "release-keys")] {
        let value = booted.adb.shell(&format!("getprop {property}"))?;
        if value.trim() != wanted {
            problems.push(format!("{property} is not {wanted}: {value}"));
        }
    }
    problems.extend(root_absent_problems(&run_probe(booted, "root_absent")?));
    Ok(problems)
}

/// Sets the probe's root level.
fn set_probe_level(booted: &mut Booted, level: &str) -> Result<(), String> {
    let set = booted
        .api
        .set_app_root(PROBE_PACKAGE, level)
        .map_err(|e| e.to_string())?;
    if set.level == level {
        Ok(())
    } else {
        Err(format!(
            "setting the probe's root level to {level}: {}",
            set.message
        ))
    }
}

/// Android started with root elevation on: an allowed app sees su, and each request for root
/// waits for this computer's administrator, who is told which app asks and for what.
fn root_approval_check(booted: &mut Booted) -> Result<(), String> {
    set_probe_level(booted, "ask")?;
    let results = run_probe(booted, "root_visible")?;
    if results.get("root.visible").map(String::as_str) != Some("yes") {
        return Err(format!("the allowed app cannot see su: {results:?}"));
    }
    let before = booted.root_requests()?.len();
    let count =
        |booted: &Booted| -> Result<usize, String> { Ok(booted.root_requests()?.len() - before) };
    booted.answer_root_requests(Some("deny"))?;
    let denied = run_probe(booted, "root_request")?;
    if number(&denied, "root.exit")? == 0 || count(booted)? != 1 {
        return Err(format!("a refused root call did not fail once: {denied:?}"));
    }
    let first = booted.root_requests()?.swap_remove(before);
    if first["package"] != PROBE_PACKAGE
        || first["app_name"] != "DSA media probe"
        || first["command"][0] != "id"
        || first["uid"].as_u64().unwrap_or(0) < 10_000
        || first["icon_bytes"].as_u64().unwrap_or(0) == 0
    {
        return Err(format!(
            "the approval prompt did not identify the calling app and command: {first}"
        ));
    }
    booted.answer_root_requests(None)?;
    let service = Followed::file_from_now(&booted.logs.join("hostd.log"));
    let waited = Instant::now();
    let unanswered = run_probe(booted, "root_request")?;
    if number(&unanswered, "root.exit")? == 0
        || count(booted)? != 2
        || waited.elapsed() < Duration::from_secs(55)
    {
        return Err(format!(
            "an unanswered root call did not time out: {unanswered:?}"
        ));
    }
    // The service looks for an answer until its own deadline, which must be past before there
    // is one for the next request. It says so.
    service
        .wait_for(0, Duration::from_secs(30), |line| {
            line.contains("timed out with no answer within")
                .then_some(())
        })
        .ok_or("the service never said that the request timed out")?;
    booted.answer_root_requests(Some("approve"))?;
    let approved = run_probe(booted, "root_request")?;
    if number(&approved, "root.exit")? != 0
        || !approved
            .get("root.output")
            .is_some_and(|out| out.contains("uid=0"))
        || count(booted)? != 3
    {
        return Err(format!(
            "the approved command did not run as root: {approved:?}"
        ));
    }
    let grace = run_probe(booted, "root_request")?;
    if number(&grace, "root.exit")? != 0 || count(booted)? != 3 {
        return Err(format!(
            "the app's second root call did not use its grace: {grace:?}"
        ));
    }
    let stdin_run = run_probe(booted, "root_stdin")?;
    if number(&stdin_run, "root.exit")? != 0
        || !stdin_run
            .get("root.output")
            .is_some_and(|out| out.contains("uid=0"))
    {
        return Err(format!(
            "su with a command on standard input did not run as root: {stdin_run:?}"
        ));
    }
    let adb_root = booted.adb.shell("su -c id")?;
    if !adb_root.contains("uid=0") || count(booted)? != 4 {
        return Err(format!(
            "adb shell su -c id did not ask the host and run as root: {adb_root:?}"
        ));
    }
    let adb_record = booted.root_requests()?.swap_remove(before + 3);
    if adb_record["package"] != "com.android.shell" || adb_record["app_name"] != "adb shell" {
        return Err(format!(
            "the approval prompt did not identify adb shell: {adb_record}"
        ));
    }
    set_probe_level(booted, "off")?;
    let problems = root_absent_problems(&run_probe(booted, "root_absent")?);
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    set_probe_level(booted, "ask")?;
    let visible = run_probe(booted, "root_visible")?;
    if visible.get("root.visible").map(String::as_str) != Some("yes") {
        return Err(format!("the re-enabled app cannot see su: {visible:?}"));
    }
    Ok(())
}

/// Root elevation turned off while Android runs: su is gone from the app that was allowed it,
/// and its helper ends.
fn root_turned_off_check(booted: &mut Booted) -> Result<(), String> {
    set_probe_level(booted, "ask")?;
    let visible = run_probe(booted, "root_visible")?;
    if visible.get("root.visible").map(String::as_str) != Some("yes") {
        return Err(format!("the allowed app cannot see su: {visible:?}"));
    }
    let console = booted.console();
    let from = console.now();
    // The whole computer's switch, so an administrator turns it off.
    run_as_admin("/usr/lib/dsa/bin/dsa settings set root-elevation off")?;
    let problems = root_absent_problems(&run_probe(booted, "root_absent")?);
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    // Android's init says when the helper's process is gone.
    console
        .wait_for(from, Duration::from_secs(30), |line| {
            helper_ended(line).then_some(())
        })
        .ok_or("the helper still runs after root elevation is off")
        .map_err(str::to_string)
}

/// Whether `line` is Android's init saying that su's helper has ended. Android 16's init numbers
/// the signal that ended a service, and Android 17's names it.
fn helper_ended(line: &str) -> bool {
    line.contains("Service 'dsa_su' (pid ")
        && [
            ") received signal ",
            ") received SIG",
            ") exited with status ",
        ]
        .iter()
        .any(|end| line.contains(end))
}

#[test]
fn fr35_the_helpers_end_is_known_from_inits_line() {
    assert!(helper_ended(
        "[  312.402517][    T1] init: Service 'dsa_su' (pid 211) received signal 9"
    ));
    assert!(helper_ended(
        "[  312.402517][    T1] init: Service 'dsa_su' (pid 211) exited with status 0 oneshot service took 3.1 seconds in background"
    ));
    assert!(helper_ended(
        "12-24 21:22:13.026     0     0 I init    : Service 'dsa_su' (pid 1145) received SIGKILL"
    ));
    assert!(!helper_ended(
        "[  312.398121][    T1] init: Sending signal 9 to service 'dsa_su' (pid 211) process group..."
    ));
    assert!(!helper_ended(
        "12-24 21:22:12.990     0     0 I init    : Sending SIGKILL to service 'dsa_su' (pid 1145) process group..."
    ));
    assert!(!helper_ended(
        "[  312.402517][    T1] init: Service 'dsa_files' (pid 212) received signal 9"
    ));
}

#[test]
fn fr35_the_boot_check_rejects_a_visible_su() {
    let mut results = BTreeMap::new();
    for path in ["/system/bin/su", "/system/xbin/su", "/sbin/su"] {
        for operation in ["stat", "procstat", "access", "exec"] {
            results.insert(format!("root.{path}.{operation}"), "ENOENT".into());
        }
    }
    results.insert("root.path_lookup_exit".into(), "1".into());
    assert!(root_absent_problems(&results).is_empty());
    results.insert("root./system/bin/su.stat".into(), "visible".into());
    assert_eq!(root_absent_problems(&results).len(), 1);
}

/// What is wrong with the probe's audio results: each track must initialise, take the whole
/// tone and play at least half of it.
fn audio_problems(results: &BTreeMap<String, String>) -> Vec<String> {
    let mut problems = Vec::new();
    for track in ["stream", "static"] {
        if let Some(error) = results.get(&format!("audio.{track}.error")) {
            problems.push(format!("the {track} track failed: {error}"));
            continue;
        }
        match number(results, &format!("audio.{track}.state")) {
            Ok(TRACK_INITIALIZED) => {}
            Ok(state) => problems.push(format!(
                "the {track} track's state is {state}, not initialised"
            )),
            Err(why) => problems.push(why),
        }
        match number(results, &format!("audio.{track}.written")) {
            Ok(TONE_FRAMES) => {}
            Ok(written) => problems.push(format!(
                "the {track} track took {written} of the tone's {TONE_FRAMES} frames"
            )),
            Err(why) => problems.push(why),
        }
        match number(results, &format!("audio.{track}.played")) {
            Ok(played) if played >= TONE_FRAMES / 2 => {}
            Ok(played) => problems.push(format!(
                "the {track} track played {played} frames in three seconds, not half the tone"
            )),
            Err(why) => problems.push(why),
        }
    }
    problems
}

/// The loudest peak an output of the guest's sound reached the host at, as the audio port logs
/// it when the output goes idle or closes ("audio stream primary is idle: 96000 frames
/// received, peak 8000").
fn loudest_peak(log: &str) -> Option<u32> {
    log.lines()
        .filter(|line| line.contains("audio stream "))
        .filter_map(|line| {
            let after = &line[line.find(" peak ")? + " peak ".len()..];
            let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .max()
}

/// What is wrong with how loud the probe's tone reached the host. Android's media volume is
/// left at its default, and the tone must still arrive as the probe made it, within a tenth:
/// the host's volume is the only one the guest's sound has. Before, the guest's mixer applied
/// Android's media volume first, and the sound left the guest some 15 dB down.
fn sound_level_problems(log: &str) -> Vec<String> {
    match loudest_peak(log) {
        None => vec!["no output of the guest's sound said how loud it reached the host".into()],
        Some(peak) if peak * 10 < TONE_PEAK * 9 => vec![format!(
            "the probe's tone reached the host at a peak of {peak}, not its {TONE_PEAK}: the \
             guest turned it down before the host's volume"
        )],
        Some(_) => Vec::new(),
    }
}

/// What is wrong with the probe's decode results: each stream must be encoded, the guest's
/// software decoder must be among the decoders, and every decoder must start and give back at
/// least half of what went in (pictures for H.264, sample frames for AAC).
fn decode_problems(results: &BTreeMap<String, String>) -> Vec<String> {
    let mut problems = Vec::new();
    for (stream, software) in SOFTWARE_DECODERS {
        if let Some(error) = results.get(&format!("encode.{stream}.error")) {
            problems.push(format!("the {stream} encoder failed: {error}"));
            continue;
        }
        let wanted = if *stream == "avc" {
            match number(results, "encode.avc.units") {
                Ok(units) if units > 0 => (units + 1) / 2,
                Ok(_) => {
                    problems.push("the H.264 encoder gave no pictures".into());
                    continue;
                }
                Err(why) => {
                    problems.push(why);
                    continue;
                }
            }
        } else {
            TONE_FRAMES / 2
        };
        let Some(decoders) = results.get(&format!("decode.{stream}.decoders")) else {
            problems.push(format!("the probe decoded no {stream} stream"));
            continue;
        };
        let decoders: Vec<&str> = decoders
            .split(',')
            .filter(|name| !name.is_empty())
            .collect();
        if !decoders.contains(software) {
            problems.push(format!(
                "the guest lists no {software} among its decoders ({decoders:?})"
            ));
        }
        for decoder in decoders {
            if let Some(error) = results.get(&format!("decode.{decoder}.error")) {
                problems.push(format!("{decoder} failed: {error}"));
                continue;
            }
            match number(results, &format!("decode.{decoder}.out")) {
                Ok(out) if out >= wanted => {}
                Ok(out) => problems.push(format!(
                    "{decoder} gave back {out} of the {wanted} it should have"
                )),
                Err(why) => problems.push(why),
            }
        }
    }
    problems
}

/// The probe's video clips, and the guest's own decoder for each format.
const CLIPS: &[(&str, &str)] = &[
    ("avc_426x240", "c2.android.avc.decoder"),
    ("avc_360x640", "c2.android.avc.decoder"),
    ("vp9_426x240", "c2.android.vp9.decoder"),
    ("vp9_360x640", "c2.android.vp9.decoder"),
];

/// The host decoder each clip's format has here: that of the kernel's program made for the
/// checks (`dsx_hal::video_pattern`), which the guest lists as `c2.dsa.<format>.decoder`.
fn host_decoder(clip: &str) -> &'static str {
    if clip.starts_with("vp9") {
        "c2.dsa.vp9.decoder"
    } else {
        "c2.dsa.avc.decoder"
    }
}

/// The guest's codec HAL logging that a picture had no buffer or did not fit one.
fn codec_buffer_errors(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|line| line.contains("dsa-codec2"))
        .filter(|line| {
            line.contains("gave no")
                || line.contains("did not fit")
                || line.contains("cannot write")
        })
        .collect()
}

/// The guest's composer logging that it could not copy what a CPU wrote into a buffer up to
/// the host: a decoder's pictures then reach the screen as the ColorBuffer's untouched memory,
/// which a YUV layer shows as green.
fn copy_up_errors(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|line| line.contains("dsa-hwcomposer"))
        .filter(|line| line.contains("what the CPU wrote") || line.contains("what a CPU wrote"))
        .filter(|line| {
            line.contains("cannot import")
                || line.contains("cannot read")
                || line.contains("did not take")
        })
        .collect()
}

/// The first Codec 2.0 component name (`c2.<vendor>.<name>`) a log line mentions.
fn component_in(line: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(at) = line[from..].find("c2.") {
        let start = from + at;
        let before = line[..start].chars().next_back();
        let name: &str = {
            let rest = &line[start..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_'))
                .unwrap_or(rest.len());
            rest[..end].trim_end_matches('.')
        };
        if !before.is_some_and(|c| c.is_ascii_alphanumeric()) && name.matches('.').count() >= 2 {
            return Some(name);
        }
        from = start + 3;
    }
    None
}

/// The framework's "config failed => CORRUPTED" lines for one of DSA's decoders: a configure
/// the component's interface refused as corrupted rather than as a bad value or an unknown
/// parameter. The line names no component, so each is put down to the last component its
/// process named before it (the probe and an app create their decoders one at a time). The
/// platform's own decoders answer the same for a surface's pixel format, so theirs are not
/// counted.
fn dsa_config_corrupted(log: &str) -> Vec<&str> {
    let mut last: BTreeMap<&str, &str> = BTreeMap::new();
    let mut found = Vec::new();
    for line in log.lines() {
        // threadtime: date, time, pid, tid, level, tag: message
        let Some(pid) = line.split_whitespace().nth(2) else {
            continue;
        };
        if line.contains("config failed => CORRUPTED") {
            if last
                .get(pid)
                .is_some_and(|name| name.starts_with("c2.dsa."))
            {
                found.push(line);
            }
            continue;
        }
        if let Some(name) = component_in(line) {
            last.insert(pid, name);
        }
    }
    found
}

/// What is wrong with the probe's video results (see `VideoCheck`): each clip must be encoded
/// and decoded by the guest's own decoder and the host's; every decoder's pictures must keep
/// the bars' colours to the edges, in buffers and on screen; pictures must reach both
/// surfaces of a player that moves between them, while its sound plays; and a feed's second
/// clip must show its first picture within seconds.
fn video_problems(results: &BTreeMap<String, String>) -> Vec<String> {
    let mut problems = Vec::new();
    for (clip, software) in CLIPS {
        let key = format!("video.{clip}");
        if let Some(error) = results.get(&format!("{key}.encode_error")) {
            problems.push(format!("{clip}: the encoder failed: {error}"));
            continue;
        }
        let units = match number(results, &format!("{key}.units")) {
            Ok(units) if units > 0 => units,
            Ok(_) => {
                problems.push(format!("{clip}: the encoder gave no pictures"));
                continue;
            }
            Err(why) => {
                problems.push(why);
                continue;
            }
        };
        let Some(decoders) = results.get(&format!("{key}.decoders")) else {
            problems.push(format!("{clip}: the probe decoded nothing"));
            continue;
        };
        let decoders: Vec<&str> = decoders.split(',').filter(|n| !n.is_empty()).collect();
        for wanted in [*software, host_decoder(clip)] {
            if !decoders.contains(&wanted) {
                problems.push(format!(
                    "{clip}: the guest lists no {wanted} among its decoders ({decoders:?})"
                ));
            }
        }
        for decoder in decoders {
            let at = format!("{key}.{decoder}");
            let mut check = |what: &str, found: Result<(), String>| {
                if let Err(why) = found {
                    problems.push(format!("{clip}, {decoder}, {what}: {why}"));
                }
            };
            for way in ["buffer", "surface", "shorts"] {
                if let Some(error) = results.get(&format!("{at}.{way}.error")) {
                    check(way, Err(format!("failed: {error}")));
                    continue;
                }
                let colour = results
                    .get(&format!("{at}.{way}.colour"))
                    .map(String::as_str);
                if colour != Some("ok") {
                    check(
                        way,
                        Err(format!("colours: {}", colour.unwrap_or("not reported"))),
                    );
                }
                // What the display shows, as SurfaceFlinger composes it. The copy of the
                // surface above is read in the probe's own process, which copies the decoder's
                // picture up to the host itself, so it stays right even when the composer's
                // copy fails and the screen is green.
                if way != "buffer" {
                    let screen = results
                        .get(&format!("{at}.{way}.screen"))
                        .map(String::as_str);
                    if screen != Some("ok") {
                        check(
                            way,
                            Err(format!("on screen: {}", screen.unwrap_or("not reported"))),
                        );
                    }
                }
            }
            let at_least = |key: &str, wanted: i64| -> Result<(), String> {
                match number(results, key) {
                    Ok(n) if n >= wanted => Ok(()),
                    Ok(n) => Err(format!("{key} is {n}, below {wanted}")),
                    Err(why) => Err(why),
                }
            };
            if !results.contains_key(&format!("{at}.buffer.error")) {
                check(
                    "buffer",
                    at_least(&format!("{at}.buffer.out"), (units + 1) / 2),
                );
            }
            if !results.contains_key(&format!("{at}.surface.error")) {
                check(
                    "surface",
                    at_least(&format!("{at}.surface.rendered"), (units + 1) / 2),
                );
                // Pictures reached the screen on the first surface and kept coming on the
                // second: a decoder whose surface gives it no buffer shows none.
                check("surface", at_least(&format!("{at}.surface.presented"), 2));
                check("surface", at_least(&format!("{at}.surface.after_swap"), 1));
                check(
                    "surface",
                    at_least(&format!("{at}.surface.audio"), TONE_FRAMES / 4),
                );
            }
            if !results.contains_key(&format!("{at}.shorts.error")) {
                check("shorts", at_least(&format!("{at}.shorts.first"), 1));
                check("shorts", at_least(&format!("{at}.shorts.second"), 1));
                match number(results, &format!("{at}.shorts.first_frame_ms")) {
                    Ok(ms) if (0..=3000).contains(&ms) => {}
                    Ok(ms) => check(
                        "shorts",
                        Err(format!("the second clip's first picture took {ms} ms")),
                    ),
                    Err(why) => check("shorts", Err(why)),
                }
            }
        }
    }
    problems
}

fn video_results() -> BTreeMap<String, String> {
    let mut results = BTreeMap::new();
    for (clip, software) in CLIPS {
        let key = format!("video.{clip}");
        results.insert(format!("{key}.units"), "30".into());
        results.insert(
            format!("{key}.decoders"),
            format!("{},{software}", host_decoder(clip)),
        );
        for decoder in [host_decoder(clip), *software] {
            let at = format!("{key}.{decoder}");
            for (k, v) in [
                ("buffer.out", "30"),
                ("buffer.colour", "ok"),
                ("surface.rendered", "30"),
                ("surface.presented", "30"),
                ("surface.after_swap", "15"),
                ("surface.colour", "ok"),
                ("surface.screen", "ok"),
                ("surface.audio", "48000"),
                ("shorts.first", "30"),
                ("shorts.second", "30"),
                ("shorts.first_frame_ms", "40"),
                ("shorts.colour", "ok"),
                ("shorts.screen", "ok"),
            ] {
                results.insert(format!("{at}.{k}"), v.to_string());
            }
        }
    }
    results
}

#[test]
fn fr26_green_pictures_and_a_stalled_surface_fail_the_video_check() {
    let good = video_results();
    assert!(
        video_problems(&good).is_empty(),
        "{:?}",
        video_problems(&good)
    );
    let at = "video.vp9_426x240.c2.dsa.vp9.decoder";

    // A picture whose chroma was lost.
    let mut green = good.clone();
    green.insert(
        format!("{at}.buffer.colour"),
        "no chroma (green) at 425,120: Y41 Cb0 Cr0".into(),
    );
    let problems = video_problems(&green);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("green"));

    // What YouTube showed: the surface gave the decoder no buffer, so nothing reached the
    // screen, and a feed never started its second clip.
    let mut stalled = good.clone();
    stalled.insert(format!("{at}.surface.presented"), "0".into());
    stalled.insert(format!("{at}.surface.after_swap"), "0".into());
    stalled.insert(format!("{at}.shorts.second"), "0".into());
    stalled.insert(format!("{at}.shorts.first_frame_ms"), "-1".into());
    assert_eq!(
        video_problems(&stalled).len(),
        4,
        "{:?}",
        video_problems(&stalled)
    );

    // The sound stopped while the video played.
    let mut silent = good.clone();
    silent.insert(format!("{at}.surface.audio"), "0".into());
    assert_eq!(video_problems(&silent).len(), 1);

    // A host whose decoder the guest does not list.
    let mut unlisted = good.clone();
    unlisted.insert(
        "video.avc_360x640.decoders".into(),
        "c2.android.avc.decoder".into(),
    );
    assert_eq!(video_problems(&unlisted).len(), 1);

    // What YouTube showed in issue 387: the picture is right in the app's own copy of its
    // surface but green on the display, because the composer never copied it up.
    let mut green_on_screen = good.clone();
    green_on_screen.insert(
        format!("{at}.surface.screen"),
        "wrong colour on screen at 300,410: #008700, not #c1c1c1".into(),
    );
    green_on_screen.insert(
        format!("{at}.shorts.screen"),
        "wrong colour on screen at 300,410: #008700, not #c1c1c1".into(),
    );
    let problems = video_problems(&green_on_screen);
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems.iter().all(|p| p.contains("on screen")));
    let mut unreported = good.clone();
    unreported.remove(&format!("{at}.surface.screen"));
    assert_eq!(video_problems(&unreported).len(), 1);

    // The error the HAL logged on every picture.
    let log = "11-10 05:00:00.000  612  640 E dsa-codec2: c2.dsa.vp9.decoder: the surface gave no 426x240 buffer (1 in a row): Status(-8, EX_SERVICE_SPECIFIC): '14: '\n\
               11-10 05:00:00.010  612  640 I dsa-codec2: c2.dsa.vp9.decoder: decoding 426x240 on the host's GPU\n";
    assert_eq!(codec_buffer_errors(log).len(), 1);
}

#[test]
fn fr26_a_composer_that_cannot_copy_a_picture_up_fails_the_media_check() {
    let log = "11-12 06:03:13.682   536   541 E dsa-hwcomposer: cannot import gralloc buffer 72 to copy what the CPU wrote: -22\n\
               11-12 06:03:13.700   536   541 E dsa-hwcomposer: cannot import gralloc buffer 73 (640x360, format 0x37393939) to copy what the CPU wrote: -22 (1 in a row); its layer shows what the host held before\n\
               11-12 06:03:13.710   536   541 D dsa-hwcomposer: copied 4050 KiB that a CPU wrote up to the host in 12 uploads over 1003 ms\n\
               11-12 06:03:13.720   536   541 I dsa-hwcomposer: the host renderer makes YUV ColorBuffers\n";
    assert_eq!(copy_up_errors(log).len(), 2);
    assert!(
        copy_up_errors("11-12 06:03:13.710   536   541 E dsa-codec2: cannot import\n").is_empty()
    );
}

#[test]
fn fr26_a_dsa_decoders_configure_refused_as_corrupted_fails_the_media_check() {
    // What a surface-mode configure logged before the pixel format was settable.
    let log = "11-10 05:00:00.000   738   790 D CCodec  : allocate(c2.dsa.avc.decoder)\n\
               11-10 05:00:00.010   738   790 D CCodecConfig: config failed => CORRUPTED\n\
               11-10 05:00:00.020   738   790 D CCodecConfig: query failed after returning 11 values (BAD_INDEX)\n\
               11-10 05:00:01.000  4650  4670 D CCodec  : allocate(c2.android.avc.decoder)\n\
               11-10 05:00:01.010  4650  4670 D CCodecConfig: config failed => CORRUPTED\n\
               11-10 05:00:01.020   738   790 I MediaCodec: loading /vendor/etc/media_codecs_c2.xml\n";
    let found = dsa_config_corrupted(log);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains(" 738 "));
    assert_eq!(
        component_in("[c2.dsa.vp9.decoder] setting surface generation"),
        Some("c2.dsa.vp9.decoder")
    );
    assert_eq!(component_in("loading media_codecs_c2.xml"), None);
    assert_eq!(component_in("libc2.dsa.so"), None);
}

#[test]
fn pr4_the_probes_results_are_read_from_the_instrumentation_output() {
    let out = "INSTRUMENTATION_RESULT: audio.stream.state=1\r\n\
               INSTRUMENTATION_RESULT: audio.stream.written=48000\r\n\
               INSTRUMENTATION_CODE: -1\r\n";
    let results = instrumentation_results(out).unwrap();
    assert_eq!(results["audio.stream.state"], "1");
    assert_eq!(results["audio.stream.written"], "48000");

    // A probe whose process died never reports its code.
    let died = "INSTRUMENTATION_RESULT: shortMsg=Process crashed.\nINSTRUMENTATION_CODE: 0\n";
    assert!(instrumentation_results(died).is_err());
    // An error the probe caught fails the check.
    let caught =
        "INSTRUMENTATION_RESULT: error=java.lang.IllegalStateException\nINSTRUMENTATION_CODE: -1\n";
    assert!(instrumentation_results(caught).is_err());
}

#[test]
fn pr4_a_track_that_could_not_get_its_control_block_is_a_failure() {
    let good: BTreeMap<String, String> = [
        ("audio.stream.state", "1"),
        ("audio.stream.written", "48000"),
        ("audio.stream.played", "47000"),
        ("audio.static.state", "1"),
        ("audio.static.written", "48000"),
        ("audio.static.played", "48000"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert!(
        audio_problems(&good).is_empty(),
        "{:?}",
        audio_problems(&good)
    );

    // What the image's apps saw: the builder threw, so there is no state.
    let mut refused = good.clone();
    refused.remove("audio.stream.state");
    refused.remove("audio.stream.written");
    refused.remove("audio.stream.played");
    refused.insert(
        "audio.stream.error".into(),
        "java.lang.UnsupportedOperationException: Cannot create AudioTrack".into(),
    );
    let problems = audio_problems(&refused);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("Cannot create AudioTrack"));

    let mut silent = good;
    silent.insert("audio.static.played".into(), "0".into());
    assert_eq!(audio_problems(&silent).len(), 1);
}

#[test]
fn pr4_a_decoder_that_could_not_start_is_a_failure() {
    let good: BTreeMap<String, String> = [
        ("encode.avc.units", "30"),
        (
            "decode.avc.decoders",
            "c2.dsa.avc.decoder,c2.android.avc.decoder",
        ),
        ("decode.c2.dsa.avc.decoder.out", "30"),
        ("decode.c2.android.avc.decoder.out", "30"),
        ("encode.aac.units", "48"),
        ("decode.aac.decoders", "c2.android.aac.decoder"),
        ("decode.c2.android.aac.decoder.out", "47104"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert!(
        decode_problems(&good).is_empty(),
        "{:?}",
        decode_problems(&good)
    );

    // What every app saw: start() failed with NO_MEMORY, the software decoders' too.
    let mut refused = good.clone();
    refused.remove("decode.c2.android.avc.decoder.out");
    refused.insert(
        "decode.c2.android.avc.decoder.error".into(),
        "android.media.MediaCodec$CodecException: Error 0xfffffff4".into(),
    );
    let problems = decode_problems(&refused);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("c2.android.avc.decoder failed"));

    // A decoder that started but gave nothing back.
    let mut empty = good.clone();
    empty.insert("decode.c2.dsa.avc.decoder.out".into(), "0".into());
    assert_eq!(decode_problems(&empty).len(), 1);

    // An encoder that failed leaves nothing to decode.
    let mut no_encoder = good;
    no_encoder.insert(
        "encode.aac.error".into(),
        "java.io.IOException: no encoder".into(),
    );
    assert_eq!(decode_problems(&no_encoder).len(), 1);
}

#[test]
fn pr4_a_denial_of_a_media_services_shared_memory_is_found_in_the_log() {
    let log = "11-08 12:00:01.554  4650  4650 I auditd  : type=1400 audit(0.0:30): avc:  denied  { read write } for  comm=\"binder:772_3\" path=\"/memfd:AudioFlinger::Client (deleted)\" dev=\"tmpfs\" ino=120 scontext=u:r:untrusted_app:s0:c149,c256,c512,c768 tcontext=u:object_r:audioserver_tmpfs:s0 tclass=file permissive=0\n\
               11-08 12:00:02.000  4650  4650 I auditd  : type=1400 audit(0.0:31): avc:  denied  { read } for  comm=\"uiautomator\" scontext=u:r:shell:s0 tcontext=u:object_r:qemu_sf_lcd_density_prop:s0 tclass=file permissive=0\n\
               11-08 12:00:03.000  4650  4650 I AudioTrack: start\n";
    let found = denials(log, SHARED_MEMORY_TYPES);
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("audioserver_tmpfs"));
}

#[test]
fn fr26_the_sensors_hal_refused_its_event_queue_is_found_in_the_log() {
    // What every boot logged before the sensors HAL could use system_server's memfds.
    let log = "11-08 11:53:18.987   772   772 I auditd  : type=1400 audit(0.0:8): avc:  denied  { read write } for  comm=\"system-server-i\" path=2F6D656D66643A4D6573736167655175657565202864656C6574656429 dev=\"tmpfs\" ino=2073 scontext=u:r:hal_sensors_default:s0 tcontext=u:object_r:system_server_tmpfs:s0 tclass=file permissive=0\n";
    assert_eq!(denials(log, SHARED_MEMORY_TYPES).len(), 1);
}

#[test]
fn nfr2_a_refused_watch_of_an_apps_cgroup_events_fails_the_media_check() {
    // What Development build 85 logged for every app process: the denial, then the daemon's own
    // line. Neither failed any check.
    let log = "2026-12-07 14:25:02.800   532   532 I 1003: type=1400 audit(0.0:20): avc:  denied  { read } for  comm=\"dsa-channeld\" name=\"cgroup.events\" dev=\"cgroup2\" ino=5452 scontext=u:r:dsa_channeld:s0 tcontext=u:object_r:cgroup_v2:s0 tclass=file permissive=0\n\
               2026-12-07 14:27:45.810     0     0 W dsa-channeld: cannot watch /sys/fs/cgroup/apps/uid_10081/pid_3889/cgroup.events: Permission denied (os error 13)\n\
               2026-12-07 14:27:46.000   702   702 I ActivityManager: Start proc 3889:com.example/u0a81\n";
    let found = cgroup_watch_failures(log);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[1].contains("cgroup.events"));
    // Another domain's cgroup denial, and the daemon's other lines, are not this.
    let other = "avc:  denied  { read } for  comm=\"app\" scontext=u:r:untrusted_app:s0 tcontext=u:object_r:cgroup_v2:s0 tclass=file permissive=0\n\
                 W dsa-channeld: the pageout of com.example skipped\n";
    assert!(cgroup_watch_failures(other).is_empty());
}

#[test]
fn nfr2_a_watch_a_new_groups_mode_refused_fails_the_media_check_without_a_denial() {
    // What Image test 48232230512 (Android 17, 2026-12-09) logged: libprocessgroup reported the
    // group at its mkdir, the daemon's watch landed before the chown and the chmod, and the
    // folder's mode refused it. SELinux refused nothing, so no denial came with these lines.
    let log = "12-09 05:30:35.945  2648  2648 I libprocessgroup: Created cgroup /sys/fs/cgroup/apps/uid_10037\n\
               12-09 05:30:35.953     0     0 W dsa-channeld: cannot watch /sys/fs/cgroup/apps/uid_10037: Permission denied (os error 13)\n\
               12-09 05:30:36.901  2766  2766 I libprocessgroup: Created cgroup /sys/fs/cgroup/apps/uid_10030\n\
               12-09 05:30:36.909     0     0 W dsa-channeld: cannot watch /sys/fs/cgroup/apps/uid_10030/pid_2766/cgroup.events: Permission denied (os error 13)\n";
    let found = cgroup_watch_failures(log);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].ends_with("uid_10037: Permission denied (os error 13)"));
    assert!(found[1].contains("pid_2766/cgroup.events"));
}

fn agent_language_settings() -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let settings = [
        ("tts_default_synth", AGENT.to_string()),
        (
            "voice_recognition_service",
            format!("{AGENT}/{AGENT}.platform.HostRecognitionService"),
        ),
        (
            "selected_spell_checker",
            format!("{AGENT}/.platform.HostSpellCheckerService"),
        ),
        ("spell_checker_enabled", "1".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let services = LANGUAGE_SERVICES
        .iter()
        .map(|(_, action, class)| (action.to_string(), format!("{AGENT}/{class}\n")))
        .collect();
    (settings, services)
}

#[test]
fn fr36_the_boot_check_finds_the_agents_speech_and_spelling_services_the_defaults() {
    let (settings, services) = agent_language_settings();
    assert_eq!(
        language_service_problems(&settings, &services),
        Vec::<String>::new()
    );
}

#[test]
fn fr36_the_boot_check_rejects_another_default_or_engine() {
    let (mut settings, mut services) = agent_language_settings();
    settings.insert("tts_default_synth".into(), "com.svox.pico".into());
    settings.insert("spell_checker_enabled".into(), "null".into());
    services.insert(
        "android.service.textservice.SpellCheckerService".into(),
        format!("{AGENT}/.platform.HostSpellCheckerService\ncom.android.inputmethod.latin/.spellcheck.AndroidSpellCheckerService\n"),
    );
    let problems = language_service_problems(&settings, &services);
    assert_eq!(problems.len(), 3, "{problems:?}");
}

#[test]
fn fr26_the_boot_check_finds_sound_turned_down_before_the_host() {
    let full = "dsa-devices: audio stream primary opened\n\
                audio stream primary is idle: 96000 frames received, peak 8000\n";
    assert!(sound_level_problems(full).is_empty());
    assert_eq!(loudest_peak(full), Some(8000));
    // Android's media volume at 10 out of 15 took the tone some 15 dB down.
    let turned_down = "audio stream primary is idle: 96000 frames received, peak 1423\n\
                       audio stream app 0 closed (the guest closed it): 0 frames received, \
                       peak 0, 0 frames of underrun\n";
    assert_eq!(loudest_peak(turned_down), Some(1423));
    assert_eq!(sound_level_problems(turned_down).len(), 1);
    assert_eq!(sound_level_problems("nothing about sound").len(), 1);
}

#[test]
fn pr4_an_app_plays_sound_and_decodes_h264_and_aac_with_selinux_enforcing() {
    let Some(booted) = with_probe("media", MEDIA_BUDGET) else {
        return;
    };
    let problems = media_problems(&booted).unwrap_or_else(|why| booted.fail(why));
    conclude(&booted, &problems);
}

#[test]
fn fr35_su_is_hidden_while_root_elevation_is_off() {
    let Some(booted) = with_probe("root-off", BUDGET) else {
        return;
    };
    let problems = root_off_problems(&booted).unwrap_or_else(|why| booted.fail(why));
    conclude(&booted, &problems);
}

#[test]
fn fr35_an_app_needs_approval_for_root() {
    let Some(mut booted) = with_probe("root", BUDGET) else {
        return;
    };
    if let Err(why) = root_approval_check(&mut booted) {
        booted.fail(format!("root elevation: {why}"));
    }
}

#[test]
fn fr35_su_goes_when_root_elevation_is_turned_off() {
    let Some(mut booted) = with_probe("root-turned-off", BUDGET) else {
        return;
    };
    if let Err(why) = root_turned_off_check(&mut booted) {
        booted.fail(format!("root elevation: {why}"));
    }
}

#[test]
fn fr28_android_trusts_the_root_certificates_the_host_added() {
    let Some(mut booted) = with_probe("certificates", CERTIFICATES_BUDGET) else {
        return;
    };
    let mut problems = Vec::new();
    if let Err(why) = certificate_check(&mut booted) {
        problems.push(format!("the host's root certificates: {why}"));
    }
    let log = android_log(&booted).unwrap_or_else(|why| booted.fail(why));
    // The copies' own type, and Android's folders init binds them over.
    for line in denials(&log, &["dsa_cacerts_file", "system_security_cacerts_file"]) {
        problems.push(format!("SELinux refused the host's certificates: {line}"));
    }
    conclude(&booted, &problems);
}

#[test]
fn fr37_an_app_sees_no_widevine_before_it_is_installed() {
    let Some(booted) = with_probe("widevine-absent", BUDGET) else {
        return;
    };
    let before = run_probe(&booted, "drm").unwrap_or_else(|why| booted.fail(why));
    eprintln!("drm before the install: {before:?}");
    conclude(&booted, &drm_problems(&before, false));
}

#[test]
fn fr37_an_app_sees_widevine_at_l3_once_installed() {
    let Some(mut booted) = with_probe("widevine", BUDGET) else {
        return;
    };
    let problems = widevine_problems(&mut booted).unwrap_or_else(|why| booted.fail(why));
    conclude(&booted, &problems);
}

#[test]
fn fr37_widevine_and_its_certificates_are_gone_after_the_removal() {
    let Some(mut booted) = with_probe("widevine-removed", BUDGET) else {
        return;
    };
    let problems = widevine_removed_problems(&mut booted).unwrap_or_else(|why| booted.fail(why));
    conclude(&booted, &problems);
}

/// Speech and spelling, sound, and the codecs, and what Android's log says went wrong with
/// them.
fn media_problems(booted: &Booted) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    // The agent's text-to-speech engine, speech recognition service and spell checker are the
    // image's only ones, and its defaults.
    let mut settings = BTreeMap::new();
    for key in LANGUAGE_SERVICES
        .iter()
        .map(|(key, _, _)| *key)
        .chain(["spell_checker_enabled"])
    {
        let value = booted.adb.shell(&format!("settings get secure {key}"))?;
        settings.insert(key.to_string(), value.trim().to_string());
    }
    let mut services = BTreeMap::new();
    for (_, action, _) in LANGUAGE_SERVICES {
        let listed = booted
            .adb
            .shell(&format!("cmd package query-services --brief -a {action}"))?;
        services.insert(action.to_string(), listed);
    }
    eprintln!("speech and spelling: {settings:?} {services:?}");
    problems.extend(language_service_problems(&settings, &services));

    let console = booted.console();
    let from = console.now();
    match run_probe(booted, "audio") {
        Ok(results) => {
            eprintln!("audio: {results:?}");
            problems.extend(audio_problems(&results));
            // How loud the tone reached the host, at Android's default media volume.
            let loud = console.wait_for(from, LEVEL_WAIT, |line| {
                sound_level_problems(line).is_empty().then_some(())
            });
            let said = console.since(from).join("\n");
            eprintln!("sound level on the host: {:?}", loudest_peak(&said));
            if loud.is_none() {
                problems.extend(sound_level_problems(&said));
            }
        }
        Err(why) => problems.push(why),
    }
    match run_probe(booted, "decode") {
        Ok(results) => {
            eprintln!("decode: {results:?}");
            problems.extend(decode_problems(&results));
        }
        Err(why) => problems.push(why),
    }
    match run_probe(booted, "video") {
        Ok(results) => {
            eprintln!("video: {results:?}");
            problems.extend(video_problems(&results));
        }
        Err(why) => problems.push(why),
    }
    let log = android_log(booted)?;
    for line in denials(&log, SHARED_MEMORY_TYPES) {
        problems.push(format!("SELinux refused shared memory: {line}"));
    }
    for line in codec_buffer_errors(&log) {
        problems.push(format!("the codec HAL lost a picture: {line}"));
    }
    for line in copy_up_errors(&log) {
        problems.push(format!(
            "the composer could not copy a picture up to the host: {line}"
        ));
    }
    for line in dsa_config_corrupted(&log) {
        problems.push(format!(
            "a DSA decoder's configure was refused as corrupted: {line}"
        ));
    }
    for line in cgroup_watch_failures(&log) {
        problems.push(format!(
            "the control daemon could not watch an app's cgroup, so it hears no freeze, \
             thaw or exit of that process: {line}"
        ));
    }
    Ok(problems)
}

/// What the probe's "drm" check says that the acceptance does not allow: with the module, an
/// app sees Widevine at L3; without it, not at all.
fn drm_problems(results: &BTreeMap<String, String>, installed: bool) -> Vec<String> {
    let mut problems = Vec::new();
    let supported = results.get("drm.widevine.supported").map(String::as_str);
    let level = results
        .get("drm.widevine.securityLevel")
        .map(String::as_str);
    match (installed, supported) {
        (true, Some("true")) => {
            if level != Some("L3") {
                problems.push(format!(
                    "Widevine is offered at {level:?}, where the module gives L3"
                ));
            }
        }
        (true, other) => problems.push(format!(
            "with Widevine installed, an app is told it is not supported ({other:?})"
        )),
        (false, Some("false")) => {}
        (false, other) => problems.push(format!(
            "without Widevine installed, an app is told it is supported ({other:?})"
        )),
    }
    if let Some(error) = results.get("error") {
        problems.push(format!("the probe's drm check failed: {error}"));
    }
    problems
}

#[test]
fn fr37_the_drm_check_reads_what_the_probe_says() {
    let results = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let none = results(&[("drm.widevine.supported", "false")]);
    let l3 = results(&[
        ("drm.widevine.supported", "true"),
        ("drm.widevine.securityLevel", "L3"),
    ]);
    let l1 = results(&[
        ("drm.widevine.supported", "true"),
        ("drm.widevine.securityLevel", "L1"),
    ]);
    assert!(drm_problems(&none, false).is_empty());
    assert!(drm_problems(&l3, true).is_empty());
    assert_eq!(drm_problems(&none, true).len(), 1);
    assert_eq!(drm_problems(&l3, false).len(), 1);
    assert_eq!(drm_problems(&l1, true).len(), 1);
    assert_eq!(drm_problems(&results(&[]), false).len(), 1);
}

/// What is wrong with an Android that started with Widevine installed: an app must see it at
/// L3, with the module's own files over Android's and nothing refused to it.
fn widevine_problems(booted: &mut Booted) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let status = booted.api.widevine().map_err(|e| e.to_string())?;
    if !status.active || status.restart_needed {
        problems.push(format!("Android did not start with Widevine: {status:?}"));
    }
    let mounts = booted.adb.shell("cat /proc/mounts")?;
    if !mounts
        .lines()
        .any(|line| line.contains(" /vendor/apex overlay "))
    {
        problems.push("nothing is laid over /vendor/apex".into());
    }
    let active = booted
        .adb
        .shell(&format!("ls /apex/{}", dsa_host_core::widevine::MODULE))?;
    let _ = std::fs::write(booted.dir.join("widevine-apex.txt"), &active);
    let with = run_probe(booted, "drm")?;
    eprintln!("drm with Widevine: {with:?}");
    problems.extend(drm_problems(&with, true));
    for line in denials(
        &android_log(booted)?,
        &[
            "dsa_widevine_fs",
            "hal_drm_widevine",
            "hal_drm_widevine_exec",
            "mediadrm_vendor_data_file",
            "vendor_apex_file",
        ],
    ) {
        problems.push(format!("SELinux refused Widevine: {line}"));
    }
    Ok(problems)
}

/// What is wrong with an Android that started after Widevine was removed: an app must see none
/// again, and the device certificates it kept must be gone.
fn widevine_removed_problems(booted: &mut Booted) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let status = booted.api.widevine().map_err(|e| e.to_string())?;
    if status.package.is_some() || status.on_disk || status.active {
        problems.push(format!("the module was not removed: {status:?}"));
    }
    let after = run_probe(booted, "drm")?;
    eprintln!("drm after the removal: {after:?}");
    problems.extend(drm_problems(&after, false));
    let left = booted
        .adb
        .shell("ls -A /data/vendor/mediadrm 2>&1 || true")?;
    if !left.trim().is_empty() && !left.contains("Permission denied") {
        problems.push(format!(
            "the device certificates are still there after the removal: {left}"
        ));
    }
    Ok(problems)
}

/// Where the certificate check adds its test root, as an administrator adds one: the folder
/// of the certificates added to the system's store beside the distribution's bundle.
const ADDED_ROOT: &str = "/usr/local/share/ca-certificates/dsa-fr28-test-root.crt";

/// The port the probe reaches the test's HTTPS server at, on the guest's own loopback address
/// (`adb reverse` carries it to the host's).
const GUEST_HTTPS_PORT: u16 = 8443;

/// The name the test's server certificate is for, and the host the probe checks it under. It
/// is not `localhost`: from Android 17 the network security config of an app without one of
/// its own gives `localhost` and every loopback address a config that trusts no certificate,
/// so a server checked under such a name is refused whatever Android trusts. `.test` is
/// reserved for testing (RFC 6761); the probe connects to the loopback address itself instead
/// of looking the name up.
const CERTIFICATE_HOST: &str = "certificate-check.dsa.test";

/// How long a change on the host may take to reach the apps: the host notices the store
/// changed, sends the guest the roots, the daemon writes them, and every app is told.
const TRUST_WAIT: Duration = Duration::from_secs(120);

/// Runs a program the check needs and fails with what it said when it does not succeed.
fn run_tool(command: &mut Command) -> Result<String, String> {
    let shown = format!("{command:?}");
    let out = run_bounded(command, Duration::from_secs(120), usize::MAX)?;
    match out.status {
        Some(status) if status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        _ => Err(format!(
            "{shown} failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )),
    }
}

/// The test's root in the host's system store, put there with sudo as an administrator would
/// and taken away when dropped, so a failed check leaves the runner's store as it found it.
struct AddedRoot;

impl AddedRoot {
    fn add(root: &Path) -> Result<AddedRoot, String> {
        run_tool(
            Command::new("sudo")
                .args(["-n", "install", "-m", "0644"])
                .arg(root)
                .arg(ADDED_ROOT),
        )?;
        run_tool(Command::new("sudo").args(["-n", "update-ca-certificates"]))?;
        Ok(AddedRoot)
    }

    fn remove(&self) -> Result<(), String> {
        run_tool(Command::new("sudo").args(["-n", "rm", "-f", ADDED_ROOT]))?;
        run_tool(Command::new("sudo").args(["-n", "update-ca-certificates", "--fresh"]))?;
        Ok(())
    }
}

impl Drop for AddedRoot {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// Makes a throwaway root and a server certificate for `localhost` signed by it, in `dir`.
fn make_test_certificates(dir: &Path) -> Result<(), String> {
    let openssl = || {
        let mut command = Command::new("openssl");
        command.current_dir(dir);
        command
    };
    run_tool(openssl().args([
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-keyout",
        "root.key",
        "-out",
        "root.crt",
        "-days",
        "2",
        "-subj",
        "/O=DSA Test/CN=DSA Host Certificates Test Root",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
    ]))?;
    run_tool(openssl().args([
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
        "-subj",
        &format!("/CN={CERTIFICATE_HOST}"),
    ]))?;
    std::fs::write(
        dir.join("server.ext"),
        format!(
            "subjectAltName=DNS:{CERTIFICATE_HOST}\nbasicConstraints=CA:FALSE\n\
             keyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n"
        ),
    )
    .map_err(|e| e.to_string())?;
    run_tool(openssl().args([
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "root.crt",
        "-CAkey",
        "root.key",
        "-CAcreateserial",
        "-out",
        "server.crt",
        "-days",
        "2",
        "-extfile",
        "server.ext",
    ]))?;
    Ok(())
}

/// What the probe's HTTPS check found at the test's server ("connected", "untrusted",
/// "misnamed" or "unreachable"), and what the probe's process saw of Android's certificate
/// folders, of the file `certificate` among them, and of its mount table (its `certs.*`
/// results, one line each).
fn https(booted: &Booted, name: &str, certificate: &str) -> Result<(String, String), String> {
    let out = booted.adb.shell_for(
        &format!(
            "am instrument -w -r -e check https \
             -e url https://{CERTIFICATE_HOST}:{GUEST_HTTPS_PORT}/ -e address 127.0.0.1 \
             -e certificate {certificate} {PROBE_RUNNER}"
        ),
        PROBE_LIMIT,
    )?;
    let _ = std::fs::write(booted.dir.join(format!("probe-https-{name}.txt")), &out);
    let results = instrumentation_results(&out)?;
    let seen = results
        .iter()
        .filter(|(key, _)| key.starts_with("certs."))
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n");
    let outcome = results
        .get("outcome")
        .cloned()
        .ok_or_else(|| format!("the HTTPS check said no outcome: {results:?}"))?;
    Ok((outcome, seen))
}

/// The probe's HTTPS check finds `wanted`. `certificate` is the test root's file name in
/// Android's folders, which the probe looks for in the app's own view of them, and `name` says
/// which of the checks this is.
fn https_finds(booted: &Booted, name: &str, certificate: &str, wanted: &str) -> Result<(), String> {
    let (outcome, seen) = https(booted, name, certificate)?;
    eprintln!("HTTPS check, {name}: {outcome}");
    if outcome == wanted {
        return Ok(());
    }
    Err(match outcome.as_str() {
        "unreachable" => format!(
            "{name}: the probe did not reach the test's server at all (probe-https-{name}.txt)"
        ),
        "misnamed" => format!(
            "{name}: the test's server certificate does not name {CERTIFICATE_HOST} \
             (probe-https-{name}.txt)"
        ),
        _ => format!(
            "{name}: the HTTPS check found {outcome}, not {wanted}; the probe's process saw \
             (probe-https-{name}.txt):\n{seen}\nand adb's shell mounts:\n{}",
            certificate_mounts(&booted.adb)
        ),
    })
}

/// What Android's control daemon did with the host's root certificates, from the line it says
/// it in: how many it added and how many it took away.
fn certificates_changed(line: &str) -> Option<(usize, usize)> {
    let said = line.split_once("the host's root certificates: ")?.1;
    let mut counts = said.split(", ").map(|part| part.split_once(' '));
    let mut count = |what: &str| -> Option<usize> {
        let (count, said) = counts.next()??;
        (said == what).then(|| count.parse().ok())?
    };
    let added = count("added")?;
    count("kept")?;
    Some((added, count("taken away")?))
}

#[test]
fn fr28_the_daemons_line_tells_how_the_certificates_changed() {
    let line = "12-25 10:00:00.000  1000   300   300 I dsa-channeld: the host's root \
                certificates: 1 added, 2 kept, 0 taken away, 3 already trusted";
    assert_eq!(certificates_changed(line), Some((1, 0)));
    assert_eq!(
        certificates_changed("the host's root certificates: cannot write a file"),
        None
    );
}

/// What Android's log says of one change of the host's roots, as its lines come: the daemon
/// writes the certificates and says so, and only then lets the agent know, which tells the apps
/// and says so too. The two lines stand in the log in either order all the same: the daemon's
/// goes through the kernel's log and the agent's does not, and Android puts the two together as
/// they reach it. So both are waited for, and not one after the other.
struct TrustChange {
    /// Whether there is to be a root more, and not one less.
    added: bool,
    written: bool,
    told: bool,
}

impl TrustChange {
    fn new(added: bool) -> Self {
        TrustChange {
            added,
            written: false,
            told: false,
        }
    }

    /// Takes one more line, and says whether both have come.
    fn hears(&mut self, line: &str) -> bool {
        if let Some((more, fewer)) = certificates_changed(line) {
            self.written |= if self.added { more > 0 } else { fewer > 0 };
        }
        if line.contains("Android trusts ") && line.contains("root certificates") {
            let none = line.contains("trusts none ") || line.contains(" 0 added ");
            self.told |= !(self.added && none);
        }
        self.written && self.told
    }
}

#[test]
fn fr28_a_change_of_the_roots_is_known_in_either_order_of_its_two_lines() {
    let hears = |added: bool, lines: &[&str]| {
        let mut change = TrustChange::new(added);
        lines.iter().any(|line| change.hears(line))
    };
    let added = "12-24 21:09:51.122     0     0 W dsa-channeld: the host's root certificates: 2 added, 0 kept, 0 taken away, 0 already trusted";
    let trusted = "12-24 21:09:51.530   976  1006 I DsaAgent: Android trusts the host's 1 added root certificates";
    let untrusted = "12-24 21:09:57.338   976  1006 I DsaAgent: Android trusts none of the host's root certificates";
    let taken = "12-24 21:09:57.339     0     0 W dsa-channeld: the host's root certificates: 0 added, 0 kept, 2 taken away, 0 already trusted";
    assert!(hears(true, &[added, trusted]));
    assert!(hears(true, &[trusted, added]));
    assert!(hears(false, &[taken, untrusted]));
    // As the two stood in a log of Android 17.
    assert!(hears(false, &[untrusted, taken]));
    // One of the two alone is not the change, nor is the other change.
    for (change, line) in [
        (true, added),
        (true, trusted),
        (false, taken),
        (false, untrusted),
    ] {
        assert!(!hears(change, &[line, line]), "{line}");
    }
    assert!(!hears(true, &[untrusted, taken]));
    assert!(!hears(true, &[untrusted, added]));
    assert!(!hears(false, &[added, trusted]));
}

/// Returns once Android trusts a root more (`added`) or a root less than before, as a change
/// on the host made after its log had `from` lines says ([TrustChange]), and the apps have
/// heard it.
fn trust_changed(booted: &Booted, from: usize, added: bool) -> Result<(), String> {
    let mut change = TrustChange::new(added);
    booted
        .log
        .wait_for(from, TRUST_WAIT, |line| change.hears(line).then_some(()))
        .ok_or_else(|| {
            format!(
                "Android's certificates did not change within {} s after the host's did ({})",
                TRUST_WAIT.as_secs(),
                match (change.written, change.told) {
                    (false, false) => "neither the daemon nor the agent said so",
                    (false, true) => "the daemon did not say so",
                    _ => "the agent did not say so",
                }
            )
        })?;
    booted.broadcasts_are_handled(TRUST_WAIT)
}

/// The lines of adb's shell's mount table that name a certificate folder, to set beside the
/// probe's own when the HTTPS check does not find what it should.
fn certificate_mounts(adb: &boot_check::adb::Adb) -> String {
    match adb.shell("cat /proc/self/mountinfo") {
        Ok(table) => {
            let lines: Vec<&str> = table.lines().filter(|l| l.contains("cacerts")).collect();
            if lines.is_empty() {
                "none".to_string()
            } else {
                lines.join("\n")
            }
        }
        Err(why) => format!("unreadable: {why}"),
    }
}

/// The folder of Android's system certificates that apps read: the APEX's, which Android
/// prefers to its own folder under /system whenever it holds any certificate. The image binds
/// a copy over it that holds Android's certificates and the host's roots.
const APPS_CERTIFICATES: &str = "/apex/com.android.conscrypt/cacerts";

/// How many certificates the folder apps read holds, and whether `name` is among them.
fn guest_certificates(adb: &boot_check::adb::Adb, name: &str) -> Result<(usize, bool), String> {
    let listed = adb.shell(&format!("ls {APPS_CERTIFICATES}"))?;
    let names: Vec<&str> = listed.split_whitespace().collect();
    Ok((names.len(), names.contains(&name)))
}

/// The root certificate check: an app reaches a local HTTPS server signed by a root the host
/// added, and is refused once the root is taken away or the setting is off; Android's own
/// certificates stay as they were throughout, and a root the host did not add is not trusted.
fn certificate_check(booted: &mut Booted) -> Result<(), String> {
    let dir = booted.dir.clone();
    let dir = dir.as_path();
    let adb = &booted.adb;
    // The probe stands in for an app the user has open, but it shows no window, so DSA puts
    // Android into Doze partway through the check, and Doze cuts an app off the network: its
    // lookup of "localhost" then fails and the check reads as "unreachable". An app with a
    // window keeps Android out of Doze; the probe is exempted from it instead.
    adb.shell(&format!("cmd deviceidle whitelist +{PROBE_PACKAGE}"))
        .map_err(|why| format!("exempting the probe from Doze: {why}"))?;
    make_test_certificates(dir)?;
    let hash = run_tool(Command::new("openssl").current_dir(dir).args([
        "x509",
        "-noout",
        "-subject_hash_old",
        "-in",
        "root.crt",
    ]))?;
    let file = format!("{}.0", hash.trim());
    let fingerprint = run_tool(Command::new("openssl").current_dir(dir).args([
        "x509",
        "-noout",
        "-fingerprint",
        "-sha256",
        "-in",
        "root.crt",
    ]))?;
    let fingerprint = fingerprint
        .trim()
        .rsplit('=')
        .next()
        .unwrap_or_default()
        .replace(':', "")
        .to_ascii_lowercase();

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map_err(|e| e.to_string())?
        .port();
    let server_log = dir.join("https-server.log");
    let _server = Process::spawn(
        Command::new("openssl").current_dir(dir).args([
            "s_server",
            "-accept",
            &format!("127.0.0.1:{port}"),
            "-cert",
            "server.crt",
            "-key",
            "server.key",
            "-www",
        ]),
        server_log.clone(),
    );
    // The server listens before the probe looks, so "unreachable" means the way to it is
    // broken, not that it was still starting. It says so once it does.
    Followed::file(&server_log)
        .wait_for(0, Duration::from_secs(20), |line| {
            line.starts_with("ACCEPT").then_some(())
        })
        .ok_or("the test's HTTPS server did not start (https-server.log)")?;
    adb.run(&[
        "reverse",
        &format!("tcp:{GUEST_HTTPS_PORT}"),
        &format!("tcp:{port}"),
    ])?;

    let (android_count, present) = guest_certificates(adb, &file)?;
    if present {
        return Err(format!(
            "{file} is among Android's certificates before the root was added"
        ));
    }
    eprintln!("Android has {android_count} system certificates of its own");
    https_finds(booted, "before-the-root", &file, "untrusted")?;

    let from = booted.log.now();
    let added = AddedRoot::add(&dir.join("root.crt"))?;
    trust_changed(booted, from, true)?;
    https_finds(booted, "root-added", &file, "connected").map_err(
        |why| match guest_certificates(adb, &file) {
            Ok((count, present)) => format!(
                "{why}; Android's folder holds {count} certificates (it had {android_count}), \
                 and {file} is {}there",
                if present { "" } else { "not " }
            ),
            Err(listing) => format!("{why}; Android's folder could not be listed: {listing}"),
        },
    )?;
    match guest_certificates(adb, &file)? {
        (count, true) if count == android_count + 1 => {}
        (count, present) => {
            return Err(format!(
                "with the root added, Android's folder holds {count} certificates (it had \
                 {android_count}), and {file} is {}there",
                if present { "" } else { "not " }
            ))
        }
    }
    let mut api = booted.client();
    let report = api.settings(&SETTINGS_WIRE).map_err(|e| e.to_string())?;
    if !report
        .imported_certificates
        .iter()
        .any(|certificate| certificate.sha256 == fingerprint)
    {
        return Err(format!(
            "the settings do not list the added root ({fingerprint}): {:?}",
            report.imported_certificates
        ));
    }

    // Off: the root goes, and Android's own stay.
    let mut wanted = report.settings;
    wanted.host_certificates = false;
    let from = booted.log.now();
    api.set_settings(&wanted, &SETTINGS_WIRE)
        .map_err(|e| e.to_string())?;
    trust_changed(booted, from, false)?;
    https_finds(booted, "setting-off", &file, "untrusted")?;
    if guest_certificates(adb, &file)? != (android_count, false) {
        return Err("with the setting off, Android's folder is not as it was".into());
    }

    // On again, then the root taken away on the host.
    wanted.host_certificates = true;
    let from = booted.log.now();
    api.set_settings(&wanted, &SETTINGS_WIRE)
        .map_err(|e| e.to_string())?;
    trust_changed(booted, from, true)?;
    https_finds(booted, "setting-on-again", &file, "connected")?;
    let from = booted.log.now();
    added.remove()?;
    drop(added);
    trust_changed(booted, from, false)?;
    https_finds(booted, "root-taken-away", &file, "untrusted")?;
    if guest_certificates(adb, &file)? != (android_count, false) {
        return Err("with the root taken away, Android's folder is not as it was".into());
    }
    let _ = adb.run(&["reverse", "--remove-all"]);
    Ok(())
}
