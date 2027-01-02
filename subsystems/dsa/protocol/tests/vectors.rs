//! The checked-in vectors of Android's messages, against the generated Rust codec.
//!
//! `subsystems/dsa/protocol/vectors/android.vectors` holds, for each named case, the bytes of one
//! Envelope. The Java and C++ tests build the same cases and must produce the same bytes.
//! Set `DSA_WRITE_VECTORS=1` to rewrite the file from the cases below (then rerun every
//! language's tests).

use std::collections::BTreeMap;
use std::path::PathBuf;

use dsa_protocol::control::{
    AccessibilityListening, AddWidget, AgentConnected, ApkChunk, AppInfo, CancelInstall,
    ClipboardImage, ClipboardSharing, ClipboardText, ClockAnswer, ClockProbe, CollectDiagnostics,
    DeviceIdle, DevicePortListening, DiagnosticsDone, DiagnosticsFile, DisplaySize, Envelope,
    FileAction, FileChunk, FileProgress, GuestBoot, GuestDiskRoom, GuestDiskSpace,
    GuestDiskSpaceQuery, GuestMemory, GuestNotification, GuestSharedMemory, InstallApk,
    InstallPart, InstallProgress, InstallResult, InstallStatus, InstalledApp, InstalledApps,
    LaunchApp, LinkHandling, ListWidgetProviders, LogBuffer, LogDump, LogRecord, LogRecords,
    LogStream, NotificationButton, NotificationButtonClicked, NotificationClicked,
    NotificationDismissed, NotificationRemoved, OpenFile, OpenLink, PackageState, PowerHint,
    PowerHintKind, PowerOff, PrintJobCancel, ProcessMemory, QueryPackage, RecognitionEvent,
    RecognitionEventKind, ReconfigureWidget, RemoveWidget, RequestGuestMemory, ResizeTask,
    SetOverlayDensity, SetTaskDensity, SpeakText, SpeechAudio, SpellingMistake, SpellingResult,
    SpellingText, UninstallApp, UninstallResult, UninstallStatus, UnlistedApp, WidgetAdded,
    WidgetList, WidgetProvider, WidgetProviders, WidgetReconfigured, WidgetUpdated,
};
use dsa_protocol::{android, decode, encode};

/// The key of the notification in the notification cases.
const CHAT_KEY: &str = "0|com.example.chat|1|null|10100";

fn vectors_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors/android.vectors")
}

/// The clock widget of the widget cases.
fn clock_provider() -> WidgetProvider {
    WidgetProvider {
        provider: "com.example.clock/.ClockWidget".into(),
        package_name: "com.example.clock".into(),
        label: "Clock".into(),
        preview_png: vec![0x89, b'P', b'N', b'G'],
        min_width_dp: 110,
        min_height_dp: 40,
        default_width_dp: 180,
        default_height_dp: 110,
        max_width_dp: 0,
        max_height_dp: 0,
        resize_mode: 3,
        needs_configuration: false,
        app_label: String::new(),
        reconfigurable: false,
    }
}

/// Every case, by name. The other languages' tests mirror this list exactly.
fn cases() -> BTreeMap<&'static str, Envelope> {
    let wrap = |body| Envelope { body: Some(body) };
    BTreeMap::from([
        (
            "resize_task",
            wrap(android!(ResizeTask(ResizeTask {
                task_id: 42,
                width: 1280,
                height: 720,
                live: false,
            }))),
        ),
        (
            "set_task_density",
            wrap(android!(SetTaskDensity(SetTaskDensity {
                task_id: 42,
                density_dpi: 240,
                recreate: false,
                forced: false,
            }))),
        ),
        (
            "set_task_density_forced",
            wrap(android!(SetTaskDensity(SetTaskDensity {
                task_id: 42,
                density_dpi: 240,
                recreate: false,
                forced: true,
            }))),
        ),
        (
            "set_overlay_density",
            wrap(android!(SetOverlayDensity(SetOverlayDensity {
                overlay_id: 0x4000_0001,
                density_dpi: 262,
            }))),
        ),
        (
            "set_overlay_density_back",
            wrap(android!(SetOverlayDensity(SetOverlayDensity {
                overlay_id: 0x4000_0001,
                density_dpi: 0,
            }))),
        ),
        (
            "guest_shared_memory",
            wrap(android!(GuestSharedMemory(GuestSharedMemory {
                name: "video_pictures".into(),
                guest_physical_address: 0x1_0800_0000,
                length: 64 * 1024 * 1024,
            }))),
        ),
        (
            "guest_shared_memory_graphics",
            wrap(android!(GuestSharedMemory(GuestSharedMemory {
                name: "graphics_memory".into(),
                guest_physical_address: 0x1_1020_0000,
                length: 256 * 1024 * 1024,
            }))),
        ),
        (
            "display_size",
            wrap(android!(DisplaySize(DisplaySize {
                width: 4096,
                height: 4096,
            }))),
        ),
        (
            "launch_app",
            wrap(android!(LaunchApp(LaunchApp {
                package_name: "com.example.notes".into(),
                ..Default::default()
            }))),
        ),
        (
            "app_info",
            wrap(android!(AppInfo(AppInfo {
                package_name: "com.example.notes".into(),
                label: "Notes".into(),
                icon_png: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
                ..Default::default()
            }))),
        ),
        (
            "power_hint_launch_mode",
            wrap(android!(PowerHint(PowerHint {
                kind: PowerHintKind::Mode as i32,
                id: 5,
                enabled: true,
                duration_ms: 0,
            }))),
        ),
        (
            "power_hint_interaction_boost",
            wrap(android!(PowerHint(PowerHint {
                kind: PowerHintKind::Boost as i32,
                id: 0,
                enabled: false,
                duration_ms: 80,
            }))),
        ),
        (
            "device_idle",
            wrap(android!(DeviceIdle(DeviceIdle { idle: true }))),
        ),
        (
            "device_port_listening",
            wrap(android!(DevicePortListening(DevicePortListening {
                port: 5572,
            }))),
        ),
        (
            "power_off",
            wrap(android!(PowerOff(PowerOff { at_once: false }))),
        ),
        (
            "power_off_at_once",
            wrap(android!(PowerOff(PowerOff { at_once: true }))),
        ),
        (
            "clipboard_text",
            wrap(android!(ClipboardText(ClipboardText {
                text: "hello \u{c548}\u{b155}".into(),
            }))),
        ),
        (
            "clipboard_image",
            wrap(android!(ClipboardImage(ClipboardImage {
                clip_id: 7,
                size: 4,
                offset: 0,
                data: vec![0x89, 0x50, 0x4e, 0x47],
            }))),
        ),
        (
            "clipboard_sharing_off",
            wrap(android!(ClipboardSharing(ClipboardSharing { on: false }))),
        ),
        (
            "notification",
            wrap(android!(Notification(GuestNotification {
                key: CHAT_KEY.into(),
                package_name: "com.example.chat".into(),
                app_label: "Chat".into(),
                title: "Ann".into(),
                text: "\u{c548}\u{b155}".into(),
                icon_png: vec![0x89, b'P', b'N', b'G'],
                importance: 4,
                high_priority: true,
                clearable: true,
                when_millis: 1_700_000_000_000,
                buttons: vec![],
                ..GuestNotification::default()
            }))),
        ),
        (
            "notification_buttons",
            wrap(android!(Notification(GuestNotification {
                key: CHAT_KEY.into(),
                title: "Ann".into(),
                buttons: vec![
                    NotificationButton {
                        title: "Reply".into(),
                        reply: true,
                        reply_label: "Reply to Ann".into(),
                        reply_choices: vec!["Yes".into()],
                        reply_choices_only: false,
                        semantic_action: 1,
                    },
                    NotificationButton {
                        title: "Delete".into(),
                        semantic_action: 4,
                        ..NotificationButton::default()
                    },
                ],
                ..GuestNotification::default()
            }))),
        ),
        (
            "notification_button_clicked",
            wrap(android!(NotificationButtonClicked(
                NotificationButtonClicked {
                    key: CHAT_KEY.into(),
                    button: 1,
                    title: "Reply".into(),
                    reply_text: "\u{c548}\u{b155}".into(),
                }
            ))),
        ),
        (
            "notification_removed",
            wrap(android!(NotificationRemoved(NotificationRemoved {
                key: CHAT_KEY.into(),
            }))),
        ),
        (
            "notification_clicked",
            wrap(android!(NotificationClicked(NotificationClicked {
                key: CHAT_KEY.into(),
            }))),
        ),
        (
            "notification_dismissed",
            wrap(android!(NotificationDismissed(NotificationDismissed {
                key: CHAT_KEY.into(),
            }))),
        ),
        (
            "install_apk",
            wrap(android!(InstallApk(InstallApk {
                transfer_id: 3,
                name: "notes.apk".into(),
                size: 1000,
                abi: String::new(),
                parts: vec![],
            }))),
        ),
        (
            "install_apk_split",
            wrap(android!(InstallApk(InstallApk {
                transfer_id: 4,
                name: "notes.xapk".into(),
                size: 13,
                abi: String::new(),
                parts: vec![
                    InstallPart {
                        name: "base.apk".into(),
                        size: 10,
                        obb: false,
                    },
                    InstallPart {
                        name: "main.1.com.example.notes.obb".into(),
                        size: 3,
                        obb: true,
                    },
                ],
            }))),
        ),
        (
            "apk_chunk",
            wrap(android!(ApkChunk(ApkChunk {
                transfer_id: 3,
                offset: 131_072,
                data: vec![1, 2, 3],
            }))),
        ),
        (
            "cancel_install",
            wrap(android!(CancelInstall(CancelInstall { transfer_id: 3 }))),
        ),
        (
            "install_progress",
            wrap(android!(InstallProgress(InstallProgress {
                transfer_id: 3,
                received: 131_072,
            }))),
        ),
        (
            "query_package",
            wrap(android!(QueryPackage(QueryPackage {
                request_id: 7,
                package_name: "com.example.notes".into(),
            }))),
        ),
        (
            "uninstall_app",
            wrap(android!(UninstallApp(UninstallApp {
                request_id: 7,
                package_name: "com.example.notes".into(),
            }))),
        ),
        (
            "uninstall_result",
            wrap(android!(UninstallResult(UninstallResult {
                request_id: 7,
                package_name: "com.example.notes".into(),
                status: UninstallStatus::SystemApp as i32,
                message: "system".into(),
            }))),
        ),
        (
            "installed_app",
            wrap(android!(InstalledApp(InstalledApp {
                package_name: "com.example.notes".into(),
                label: "Notes".into(),
                uid: 10_123,
                ..InstalledApp::default()
            }))),
        ),
        (
            "installed_apps",
            wrap(android!(InstalledApps(InstalledApps {
                package_names: vec!["com.example.notes".into()],
                unlisted_apps: vec![UnlistedApp {
                    package_name: "com.example.server".into(),
                    label: "Server".into(),
                    uid: 10_124,
                }],
                complete: true,
            }))),
        ),
        (
            "package_state_installed",
            wrap(android!(PackageState(PackageState {
                request_id: 7,
                installed: true,
                version_code: 42,
                version_name: "1.2".into(),
                signer_sha256: vec![(0u8..32).collect()],
            }))),
        ),
        (
            "install_result_success",
            wrap(android!(InstallResult(InstallResult {
                transfer_id: 3,
                status: InstallStatus::Success as i32,
                package_name: "com.example.notes".into(),
                message: String::new(),
            }))),
        ),
        (
            "install_result_conflicting_signature",
            wrap(android!(InstallResult(InstallResult {
                transfer_id: 3,
                status: InstallStatus::ConflictingSignature as i32,
                package_name: "com.example.notes".into(),
                message: "INSTALL_FAILED_UPDATE_INCOMPATIBLE".into(),
            }))),
        ),
        (
            "agent_connected",
            wrap(android!(AgentConnected(AgentConnected {}))),
        ),
        (
            "guest_boot",
            wrap(android!(GuestBoot(GuestBoot {
                boot_completed: true,
                agent_connected: true,
            }))),
        ),
        (
            "guest_disk_space_query",
            wrap(android!(GuestDiskSpaceQuery(GuestDiskSpaceQuery {}))),
        ),
        (
            "guest_disk_space",
            wrap(android!(GuestDiskSpace(GuestDiskSpace {
                total_bytes: 1 << 40,
                free_bytes: 500 << 30,
                unwritten_bytes: 64 << 20,
                error: String::new(),
                used_bytes: 12 << 30,
            }))),
        ),
        (
            "guest_disk_space_error",
            wrap(android!(GuestDiskSpace(GuestDiskSpace {
                error: "/data could not be read: Permission denied".into(),
                ..GuestDiskSpace::default()
            }))),
        ),
        (
            "guest_disk_room",
            wrap(android!(GuestDiskRoom(GuestDiskRoom {
                volume_bytes: 1 << 40,
                room_bytes: 300 << 30,
                grow_below_bytes: 4 << 30,
                grow_step_bytes: 64 << 30,
            }))),
        ),
        (
            "clock_probe",
            wrap(android!(ClockProbe(ClockProbe {
                host_sent_ns: 1_234_567_890_123,
            }))),
        ),
        (
            "clock_answer",
            wrap(android!(ClockAnswer(ClockAnswer {
                host_sent_ns: 1_234_567_890_123,
                guest_mono_ns: 987_654_321_098,
            }))),
        ),
        (
            "request_guest_memory",
            wrap(android!(RequestGuestMemory(RequestGuestMemory {}))),
        ),
        (
            "guest_memory",
            wrap(android!(GuestMemory(GuestMemory {
                mem_total_kb: 4015356,
                cached_kb: 1503112,
                zram_used_kb: 30720,
                total_pss_kb: 330000,
                top_processes: vec![ProcessMemory {
                    pid: 500,
                    name: "system".into(),
                    pss_kb: 180000,
                    swap_pss_kb: 1000,
                    google_play: false,
                    dax_pss_kb: 0,
                }],
                ..GuestMemory::default()
            }))),
        ),
        (
            "open_link",
            wrap(android!(OpenLink(OpenLink {
                url: "https://example.com/".into(),
            }))),
        ),
        (
            "link_handling",
            wrap(android!(LinkHandling(LinkHandling { in_guest: true }))),
        ),
        (
            "drag_offer",
            wrap(android!(DragOffer(dsa_protocol::control::DragOffer {
                request_id: 7,
                drag_id: 2,
                items: vec![
                    dsa_protocol::control::DragItem {
                        name: "a.txt".into(),
                        size: 5,
                        size_known: true,
                        mime_type: "text/plain".into(),
                        ..Default::default()
                    },
                    dsa_protocol::control::DragItem {
                        is_text: true,
                        text: "hi".into(),
                        ..Default::default()
                    },
                ],
                error: String::new(),
            }))),
        ),
        (
            "drag_read",
            wrap(android!(DragRead(dsa_protocol::control::DragRead {
                request_id: 7,
                drag_id: 2,
                item: 1,
                offset: 65536,
                length: 65536,
            }))),
        ),
        (
            "open_file",
            wrap(android!(OpenFile(OpenFile {
                transfer_id: 3,
                name: "photo.jpg".into(),
                size: 1000,
                action: FileAction::Send as i32,
                package: String::new(),
            }))),
        ),
        (
            "file_chunk",
            wrap(android!(FileChunk(FileChunk {
                transfer_id: 3,
                offset: 131072,
                data: vec![1, 2, 3],
            }))),
        ),
        (
            "file_progress",
            wrap(android!(FileProgress(FileProgress {
                transfer_id: 3,
                received: 1000,
                error: "storage is full".into(),
            }))),
        ),
        (
            "list_widget_providers",
            wrap(android!(ListWidgetProviders(ListWidgetProviders {
                request_id: 7,
                lazy_previews: false,
            }))),
        ),
        (
            "widget_providers",
            wrap(android!(WidgetProviders(WidgetProviders {
                request_id: 7,
                providers: vec![clock_provider()],
                complete: true,
                app_icons: Vec::new(),
            }))),
        ),
        (
            "add_widget",
            wrap(android!(AddWidget(AddWidget {
                request_id: 8,
                provider: "com.example.clock/.ClockWidget".into(),
            }))),
        ),
        (
            "widget_added",
            wrap(android!(WidgetAdded(WidgetAdded {
                request_id: 8,
                widget_id: 12,
                error: String::new(),
            }))),
        ),
        (
            "widget_added_refused",
            wrap(android!(WidgetAdded(WidgetAdded {
                request_id: 9,
                widget_id: 0,
                error: "the user canceled the widget's setup".into(),
            }))),
        ),
        (
            "widget_updated",
            wrap(android!(WidgetUpdated(WidgetUpdated {
                widget_id: 12,
                provider: Some(clock_provider()),
            }))),
        ),
        (
            "widget_list",
            wrap(android!(WidgetList(WidgetList {
                widget_ids: vec![12, 15],
            }))),
        ),
        (
            "remove_widget",
            wrap(android!(RemoveWidget(RemoveWidget { widget_id: 12 }))),
        ),
        (
            "widget_reconfigure",
            wrap(android!(ReconfigureWidget(ReconfigureWidget {
                request_id: 7,
                widget_id: 12,
            }))),
        ),
        (
            "widget_reconfigured",
            wrap(android!(WidgetReconfigured(WidgetReconfigured {
                request_id: 7,
                widget_id: 12,
                finished: true,
                error: String::new(),
            }))),
        ),
        (
            "accessibility_listening",
            wrap(android!(AccessibilityListening(AccessibilityListening {
                task_id: 42,
                listening: true,
            }))),
        ),
        (
            "log_stream_on",
            wrap(android!(LogStream(LogStream {
                on: true,
                buffers: 50,
                min_priority: 4,
                tail: 500,
            }))),
        ),
        (
            "log_stream_off",
            wrap(android!(LogStream(LogStream::default()))),
        ),
        (
            "log_dump",
            wrap(android!(LogDump(LogDump {
                request_id: 7,
                buffers: 50,
                min_priority: 2,
            }))),
        ),
        (
            "log_records",
            wrap(android!(LogRecords(LogRecords {
                request_id: 0,
                records: vec![
                    LogRecord {
                        buffer: LogBuffer::Main as i32,
                        priority: 4,
                        time_ns: 1_700_000_000_123_456_789,
                        pid: 1234,
                        tid: 1240,
                        uid: 1000,
                        tag: "ActivityManager".into(),
                        message: "Start proc 1234".into(),
                        dropped: 0,
                    },
                    LogRecord {
                        dropped: 12,
                        ..LogRecord::default()
                    },
                ],
                end: false,
                error: String::new(),
            }))),
        ),
        (
            "log_records_dump_end",
            wrap(android!(LogRecords(LogRecords {
                request_id: 7,
                records: Vec::new(),
                end: true,
                error: String::new(),
            }))),
        ),
        (
            "collect_diagnostics",
            wrap(android!(CollectDiagnostics(CollectDiagnostics {
                request_id: 3,
            }))),
        ),
        (
            "diagnostics_file",
            wrap(android!(DiagnosticsFile(DiagnosticsFile {
                request_id: 3,
                name: "android/pstore/console-ramoops-0".into(),
                data: b"boot".to_vec(),
                last: true,
            }))),
        ),
        (
            "diagnostics_done",
            wrap(android!(DiagnosticsDone(DiagnosticsDone {
                request_id: 3,
                error: "the agent did not answer".into(),
            }))),
        ),
        (
            "print_job_cancel",
            wrap(android!(PrintJobCancel(PrintJobCancel { job_id: 5 }))),
        ),
        (
            "speak_text",
            wrap(android!(SpeakText(SpeakText {
                request_id: 3,
                text: "hello".into(),
                voice_id: "aria".into(),
                language_tag: "en-US".into(),
                rate: 1.5,
                pitch: 0.8,
            }))),
        ),
        (
            "speech_audio",
            wrap(android!(SpeechAudio(SpeechAudio {
                request_id: 3,
                sample_rate_hz: 24000,
                channel_count: 1,
                pcm: vec![1, 0, 2, 0],
            }))),
        ),
        (
            "recognition_event",
            wrap(android!(RecognitionEvent(RecognitionEvent {
                request_id: 9,
                kind: RecognitionEventKind::Final as i32,
                texts: vec!["hello world".into()],
                confidences: vec![0.9],
                error: 0,
                message: String::new(),
            }))),
        ),
        (
            "spelling_result",
            wrap(android!(SpellingResult(SpellingResult {
                request_id: 5,
                texts: vec![SpellingText {
                    mistakes: vec![SpellingMistake {
                        start: 6,
                        length: 3,
                        suggestions: vec!["the".into()],
                        recommended: true,
                    }],
                }],
                supported: true,
            }))),
        ),
    ])
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
        .collect()
}

fn read_vectors() -> BTreeMap<String, Vec<u8>> {
    // Tests run in parallel; in write mode the file is rewritten once, before any read.
    static WRITE: std::sync::Once = std::sync::Once::new();
    if std::env::var_os("DSA_WRITE_VECTORS").is_some() {
        WRITE.call_once(write_vectors);
    }
    let text = std::fs::read_to_string(vectors_path()).expect("reading android.vectors");
    text.lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next().unwrap().to_string();
            let hex = parts.next().unwrap_or("-");
            (
                name,
                if hex == "-" {
                    Vec::new()
                } else {
                    from_hex(hex)
                },
            )
        })
        .collect()
}

fn write_vectors() {
    let mut text = String::from(
        "# Vectors of Android's messages on the control channel. Each line: a case name, then the bytes of one Envelope in\n\
         # hex (\"-\" for none). Every language's generated codec must encode each case to\n\
         # exactly these bytes and decode them back to the same message.\n",
    );
    for (name, envelope) in cases() {
        let bytes = encode(&envelope);
        let hex = if bytes.is_empty() {
            "-".to_string()
        } else {
            to_hex(&bytes)
        };
        text.push_str(&format!("{name} {hex}\n"));
    }
    std::fs::write(vectors_path(), text).expect("writing android.vectors");
}

#[test]
fn pr2_the_rust_codec_encodes_every_vector_byte_for_byte() {
    let vectors = read_vectors();
    let cases = cases();
    assert_eq!(
        vectors.keys().map(String::as_str).collect::<Vec<_>>(),
        cases.keys().copied().collect::<Vec<_>>(),
        "the vector file and the cases list different names"
    );
    for (name, envelope) in &cases {
        assert_eq!(
            to_hex(&encode(envelope)),
            to_hex(&vectors[*name]),
            "encoding {name}"
        );
    }
}

#[test]
fn pr2_the_rust_codec_decodes_every_vector_to_the_same_message() {
    let vectors = read_vectors();
    for (name, envelope) in cases() {
        assert_eq!(
            decode(&vectors[name]).expect(name),
            envelope,
            "decoding {name}"
        );
    }
}

#[test]
fn pr2_a_broken_message_of_android_makes_the_frame_an_error() {
    // The envelope and its place for a system are whole; the message in it is cut short.
    let whole = encode(&Envelope {
        body: Some(android!(ClipboardText(ClipboardText {
            text: "hello".into(),
        }))),
    });
    let mut broken = whole.clone();
    // The length of the text, after the envelope's tag and length, the message's, and its own tag.
    let at = broken.len() - "hello".len() - 1;
    assert_eq!(broken[at], 5);
    broken[at] = 6;
    assert!(decode(&whole).is_ok());
    assert!(decode(&broken).is_err());
    assert!(decode(&whole[..whole.len() - 1]).is_err());
}

#[test]
fn pr2_the_core_skips_what_only_android_says() {
    use dsx_protocol::control::envelope::Body as Core;
    for (name, envelope) in cases() {
        let read = dsx_protocol::decode(&encode(&envelope)).expect(name);
        assert!(matches!(read.body, Some(Core::System(_))), "{name}");
    }
}

#[test]
fn pr2_a_message_of_the_core_is_the_same_bytes_in_both_envelopes() {
    use dsa_protocol::control::envelope::Body;
    use dsx_protocol::control::{self as core, envelope::Body as Core};
    let bodies = [
        Core::PointerEvent(core::PointerEvent {
            task_id: 42,
            x: 1.5,
            ..Default::default()
        }),
        Core::AudioPcm(core::AudioPcm {
            position: 7,
            data: vec![1, 2, 3, 4].into(),
        }),
        Core::GuestWindowFrames(core::GuestWindowFrames {
            task_id: 42,
            display_id: 3,
        }),
    ];
    for body in bodies {
        let of_the_core = encode(&core::Envelope {
            body: Some(body.clone()),
        });
        let ours = Body::from(body.clone());
        assert_eq!(
            encode(&Envelope {
                body: Some(ours.clone()),
            }),
            of_the_core
        );
        assert_eq!(decode(&of_the_core).unwrap().body, Some(ours.clone()));
        assert_eq!(Core::try_from(ours), Ok(body));
    }
    let ours = android!(AgentConnected(AgentConnected {}));
    assert!(Core::try_from(ours).is_err());
}

#[test]
fn pr2_malformed_frames_are_errors_not_panics() {
    for frame in [
        vec![0xff],
        vec![0x0a, 0x05, 0x01],
        vec![0x0a; 64],
        vec![0x80; 11],
    ] {
        assert!(decode(&frame).is_err(), "{frame:?} should not decode");
    }
}
