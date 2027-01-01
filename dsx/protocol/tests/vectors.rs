//! The checked-in protocol vectors, against the generated Rust codec.
//!
//! `dsx/protocol/vectors/control.vectors` holds, for each named case, the bytes of one
//! Envelope. The Java and C++ tests of a system build the same cases and must produce the same
//! bytes.
//! Set `DSA_WRITE_VECTORS=1` to rewrite the file from the cases below (then rerun every
//! language's tests).

use std::collections::BTreeMap;
use std::path::PathBuf;

use dsx_protocol::control::{
    envelope::Body, AccessibilityAction, AccessibilityActionResult, AccessibilityAnnouncement,
    AccessibilityNode, AccessibilityTree, AccessibilityWatch, AuthChallenge, AuthProof,
    BluetoothAddressType, BluetoothAdvertise, BluetoothCentralAnswer, BluetoothCentralGone,
    BluetoothCentralRequest, BluetoothCentralRequestKind, BluetoothConnect, BluetoothConnectCancel,
    BluetoothGattAttribute, BluetoothGattKind, BluetoothGattValue, BluetoothLinkParameters,
    BluetoothLinkSecurity, BluetoothOutcome, BluetoothRadio, BluetoothRfcommData, BluetoothServe,
    BluetoothServerNotified, BluetoothServerNotify, BluetoothTransport, BluetoothUse, CameraDevice,
    CameraFacing, CameraFrame, CameraList, CameraMode, CameraOpen, CameraStill, CapturedPointer,
    CellularAcknowledge, CellularListening, CellularOutcome, CellularReceived,
    CellularRegistration, CellularRoom, CellularSend, CellularSent, CellularSim,
    CellularTechnology, CloseGuestWindow, ConnectionAddress, ConnectionCarrier, DisplayVsync,
    Envelope, GuestWindowFrames, GuestWindowRemoved, GuestWindowUpdated, Hello, HelloAccepted,
    HelloRejected, HostBluetoothAdapter, HostCellular, HostConnection, ImeCommit, ImeComposition,
    ImeCursor, ImeEditor, ImeInputKind, ImeSetComposingRegion, ImeSetSelection, KeyAction,
    KeyEvent, LocationAccess, LocationFix, LocationRequest, LocationStatus, NodeAction, NodeRange,
    PointerAction, PointerCapture, PointerEvent, PointerTool, PowerState, PrintDocument,
    PrintDuplex, PrintJob, PrintJobChunk, PrintJobResult, PrintLayout, PrintLayoutFailed,
    PrintOutcome, PrintPageRange, Rect, RejectReason, RequestGuestWindowFrame, ResizeWidget, Role,
    ScreenState, SensorActivate, SensorDescription, SensorKind, SensorList, SensorReading,
    SensorReadings, VideoCapabilities, VideoCodec, VideoCodecSupport, VideoDecoderOpen, VideoFlush,
    VideoFrame, VideoPacket, VideoSlotReturned, WidgetFrame, WidgetPointer,
};
use dsx_protocol::{decode, encode};

fn vectors_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors/control.vectors")
}

fn guest_hello() -> Hello {
    Hello {
        protocol_version: 1,
        schema_hash: (0u8..32).collect(),
        role: Role::Guest as i32,
        build: "dsa-guestd 0.1.0".into(),
    }
}

fn host_hello() -> Hello {
    Hello {
        protocol_version: 1,
        schema_hash: (0xa0u8..0xc0).collect(),
        role: Role::Host as i32,
        build: "dsa-host 0.1.0".into(),
    }
}

/// Every case, by name. The tests of a system's other languages mirror this list exactly.
fn cases() -> BTreeMap<&'static str, Envelope> {
    let wrap = |body| Envelope { body: Some(body) };
    BTreeMap::from([
        ("envelope_empty", Envelope { body: None }),
        ("hello_default", wrap(Body::Hello(Hello::default()))),
        ("hello_guest", wrap(Body::Hello(guest_hello()))),
        (
            "hello_max_version",
            wrap(Body::Hello(Hello {
                protocol_version: u32::MAX,
                role: Role::Guest as i32,
                ..Hello::default()
            })),
        ),
        (
            "hello_accepted",
            wrap(Body::HelloAccepted(HelloAccepted {
                host: Some(host_hello()),
            })),
        ),
        (
            "hello_rejected",
            wrap(Body::HelloRejected(HelloRejected {
                reason: RejectReason::SchemaHashMismatch as i32,
                detail: "스키마가 다릅니다 (schema differs)".into(),
                host: Some(host_hello()),
            })),
        ),
        (
            "auth_challenge",
            wrap(Body::AuthChallenge(AuthChallenge {
                nonce: (0x40u8..0x60).collect(),
            })),
        ),
        (
            "auth_proof",
            wrap(Body::AuthProof(AuthProof {
                mac: (0x60u8..0x80).collect(),
            })),
        ),
        (
            "guest_window_updated",
            wrap(Body::GuestWindowUpdated(GuestWindowUpdated {
                window_id: 42,
                bounds: Some(Rect {
                    left: 100,
                    top: 80,
                    right: 1180,
                    bottom: 800,
                }),
                app_id: "com.example.notes".into(),
                label: "메모 (Notes)".into(),
                focused: true,
                ..GuestWindowUpdated::default()
            })),
        ),
        (
            "task_updated_density",
            wrap(Body::GuestWindowUpdated(GuestWindowUpdated {
                window_id: 42,
                bounds: Some(Rect {
                    left: 0,
                    top: 0,
                    right: 1096,
                    bottom: 1948,
                }),
                app_id: "com.example.notes".into(),
                density_dpi: 320,
                max_width: 3840,
                max_height: 2160,
                ..GuestWindowUpdated::default()
            })),
        ),
        (
            "task_updated_forced_density",
            wrap(Body::GuestWindowUpdated(GuestWindowUpdated {
                window_id: 42,
                forced_density_available: true,
                ..GuestWindowUpdated::default()
            })),
        ),
        (
            "task_updated_overlay_density",
            wrap(Body::GuestWindowUpdated(GuestWindowUpdated {
                window_id: 0x4000_0001,
                overlay: Some(dsx_protocol::control::OverlayWindow {
                    window_type: 2038,
                    density_dpi: 262,
                    ..dsx_protocol::control::OverlayWindow::default()
                }),
                ..GuestWindowUpdated::default()
            })),
        ),
        (
            "task_updated_negative_origin",
            wrap(Body::GuestWindowUpdated(GuestWindowUpdated {
                window_id: 7,
                bounds: Some(Rect {
                    left: -40,
                    top: -10,
                    right: 600,
                    bottom: 400,
                }),
                ..GuestWindowUpdated::default()
            })),
        ),
        (
            "task_updated_overlay",
            wrap(Body::GuestWindowUpdated(GuestWindowUpdated {
                window_id: 0x4000_0001,
                bounds: Some(Rect {
                    left: 158,
                    top: 82,
                    right: 666,
                    bottom: 220,
                }),
                app_id: "skplanet.musicmate".into(),
                label: "FLO".into(),
                density_dpi: 262,
                max_width: 3840,
                max_height: 3840,
                overlay: Some(dsx_protocol::control::OverlayWindow {
                    window_type: 2038,
                    focusable: false,
                    touchable: true,
                    density_dpi: 0,
                    owner_window_id: 0,
                    system_dialog: false,
                }),
                ..GuestWindowUpdated::default()
            })),
        ),
        (
            "guest_window_removed",
            wrap(Body::GuestWindowRemoved(GuestWindowRemoved { window_id: 42 })),
        ),
        (
            "video_capabilities",
            wrap(Body::VideoCapabilities(VideoCapabilities {
                codecs: vec![VideoCodecSupport {
                    codec: VideoCodec::H264 as i32,
                    max_width: 4096,
                    max_height: 2304,
                }],
            })),
        ),
        (
            "video_decoder_open",
            wrap(Body::VideoDecoderOpen(VideoDecoderOpen {
                codec: VideoCodec::H264 as i32,
                width: 1280,
                height: 720,
                picture_region_id: 0,
            })),
        ),
        (
            "video_decoder_open_shared",
            wrap(Body::VideoDecoderOpen(VideoDecoderOpen {
                codec: VideoCodec::H264 as i32,
                width: 1280,
                height: 720,
                picture_region_id: 42,
            })),
        ),
        (
            "video_slot_returned",
            wrap(Body::VideoSlotReturned(VideoSlotReturned { slot: 5 })),
        ),
        ("video_flush", wrap(Body::VideoFlush(VideoFlush {}))),
        (
            "camera_list",
            wrap(Body::CameraList(CameraList {
                cameras: vec![CameraDevice {
                    id: "front".into(),
                    name: "Integrated Camera".into(),
                    facing: CameraFacing::Front as i32,
                    sensor_orientation: 90,
                    modes: vec![CameraMode {
                        width: 1280,
                        height: 720,
                        max_fps: 30,
                        min_fps: 15,
                    }],
                }],
            })),
        ),
        (
            "camera_open",
            wrap(Body::CameraOpen(CameraOpen {
                id: "front".into(),
                width: 1280,
                height: 720,
                fps: 30,
            })),
        ),
        (
            "camera_frame",
            wrap(Body::CameraFrame(CameraFrame {
                sequence: 7,
                timestamp_ns: 33_333_333,
                width: 2,
                height: 2,
                stride: 2,
                nv12: vec![0x10, 0x10, 0x10, 0x10, 0x80, 0x80].into(),
            })),
        ),
        (
            "camera_still",
            wrap(Body::CameraStill(CameraStill {
                request_id: 4,
                width: 1920,
                height: 1080,
                quality: 95,
            })),
        ),
        (
            "video_frame",
            wrap(Body::VideoFrame(VideoFrame {
                frame_index: 3,
                timestamp_us: 100_000,
                width: 2,
                height: 2,
                stride: 2,
                nv12: vec![0x10, 0x10, 0x10, 0x10, 0x80, 0x80],
                end_of_stream: false,
                slot: 0,
                slot_offset: 0,
            })),
        ),
        (
            "video_frame_in_slot",
            wrap(Body::VideoFrame(VideoFrame {
                frame_index: 3,
                timestamp_us: 100_000,
                width: 2,
                height: 2,
                stride: 2,
                nv12: Vec::new(),
                end_of_stream: false,
                slot: 1,
                slot_offset: 65_536,
            })),
        ),
        (
            "video_packet",
            wrap(Body::VideoPacket(VideoPacket {
                frame_index: 3,
                timestamp_us: 100_000,
                data: vec![0, 0, 0, 1, 0x65].into(),
                codec_config: false,
                end_of_stream: false,
            })),
        ),
        (
            "guest_window_frames",
            wrap(Body::GuestWindowFrames(GuestWindowFrames {
                window_id: 42,
                display_id: 3,
            })),
        ),
        (
            "close_guest_window",
            wrap(Body::CloseGuestWindow(CloseGuestWindow { window_id: 42 })),
        ),
        (
            "request_guest_window_frame",
            wrap(Body::RequestGuestWindowFrame(RequestGuestWindowFrame {
                window_id: 42,
            })),
        ),
        (
            "display_vsync",
            wrap(Body::DisplayVsync(DisplayVsync {
                since_vblank_ns: 1_000_000,
                period_ns: 16_666_667,
            })),
        ),
        (
            "pointer_event_mouse_secondary_down",
            wrap(Body::PointerEvent(PointerEvent {
                window_id: 42,
                action: PointerAction::Down as i32,
                tool: PointerTool::Mouse as i32,
                pointer_id: 0,
                x: 120.5,
                y: 64.25,
                buttons: 2,
                pressure: 1.0,
                ..PointerEvent::default()
            })),
        ),
        (
            "pointer_event_touch_move",
            wrap(Body::PointerEvent(PointerEvent {
                window_id: 7,
                action: PointerAction::Move as i32,
                tool: PointerTool::Touch as i32,
                pointer_id: 3,
                x: 10.0,
                y: 1023.75,
                pressure: 0.5,
                ..PointerEvent::default()
            })),
        ),
        (
            "pointer_event_scroll",
            wrap(Body::PointerEvent(PointerEvent {
                window_id: 42,
                action: PointerAction::Scroll as i32,
                tool: PointerTool::Mouse as i32,
                x: 300.0,
                y: 200.0,
                scroll_x: 0.5,
                scroll_y: -1.0,
                ..PointerEvent::default()
            })),
        ),
        (
            "pointer_capture",
            wrap(Body::PointerCapture(PointerCapture {
                window_id: 42,
                captured: true,
            })),
        ),
        (
            "pointer_capture_released",
            wrap(Body::PointerCapture(PointerCapture {
                window_id: 42,
                captured: false,
            })),
        ),
        (
            "captured_pointer",
            wrap(Body::CapturedPointer(CapturedPointer {
                window_id: 42,
                dx: 1.5,
                dy: -2.0,
                buttons: 1,
                scroll_x: 0.0,
                scroll_y: 0.5,
            })),
        ),
        (
            "pointer_event_pen_hover",
            wrap(Body::PointerEvent(PointerEvent {
                window_id: 42,
                action: PointerAction::HoverMove as i32,
                tool: PointerTool::Pen as i32,
                pointer_id: 1,
                x: 0.0,
                y: 599.0,
                buttons: 32,
                ..PointerEvent::default()
            })),
        ),
        (
            "pointer_event_pen_tilt",
            wrap(Body::PointerEvent(PointerEvent {
                window_id: 42,
                action: PointerAction::Down as i32,
                tool: PointerTool::Pen as i32,
                pointer_id: 1,
                x: 100.0,
                y: 200.0,
                pressure: 0.5,
                tilt_x: 30.0,
                tilt_y: -45.0,
                ..PointerEvent::default()
            })),
        ),
        (
            "key_event_ctrl_a_down",
            wrap(Body::KeyEvent(KeyEvent {
                window_id: 42,
                action: KeyAction::Down as i32,
                key_code: 29,
                meta_state: 0x3000,
                event_time_ms: 123_456,
                ..KeyEvent::default()
            })),
        ),
        (
            "key_event_backspace_repeat",
            wrap(Body::KeyEvent(KeyEvent {
                window_id: 42,
                action: KeyAction::Down as i32,
                key_code: 67,
                repeat_count: 3,
                event_time_ms: 500,
                ..KeyEvent::default()
            })),
        ),
        (
            "key_event_canceled_up",
            wrap(Body::KeyEvent(KeyEvent {
                window_id: 7,
                action: KeyAction::Up as i32,
                key_code: 66,
                meta_state: 0x10_0000,
                event_time_ms: 4_294_967_000,
                canceled: true,
                ..KeyEvent::default()
            })),
        ),
        (
            "ime_composition_korean",
            wrap(Body::ImeComposition(ImeComposition {
                window_id: 42,
                text: "\u{d55c}".into(),
                cursor: 1,
            })),
        ),
        (
            "ime_composition_removed",
            wrap(Body::ImeComposition(ImeComposition {
                window_id: 7,
                ..ImeComposition::default()
            })),
        ),
        (
            "ime_commit_korean",
            wrap(Body::ImeCommit(ImeCommit {
                window_id: 42,
                text: "\u{d55c}\u{ae00}".into(),
            })),
        ),
        (
            "ime_cursor",
            wrap(Body::ImeCursor(ImeCursor {
                window_id: 42,
                cursor: Some(Rect {
                    left: 100,
                    top: 200,
                    right: 102,
                    bottom: 240,
                }),
            })),
        ),
        (
            "ime_editor_email",
            wrap(Body::ImeEditor(ImeEditor {
                window_id: 42,
                kind: ImeInputKind::Email as i32,
                text: "\u{d55c}a".into(),
                text_start: 10,
                selection_start: 12,
                selection_end: 12,
                composition_start: 10,
                composition_end: 11,
            })),
        ),
        (
            "ime_editor_none",
            wrap(Body::ImeEditor(ImeEditor {
                window_id: 7,
                kind: ImeInputKind::None as i32,
                ..ImeEditor::default()
            })),
        ),
        (
            "ime_set_selection",
            wrap(Body::ImeSetSelection(ImeSetSelection {
                window_id: 42,
                start: 3,
                end: 7,
            })),
        ),
        (
            "ime_set_composing_region",
            wrap(Body::ImeSetComposingRegion(ImeSetComposingRegion {
                window_id: 42,
                start: 0,
                end: 1,
            })),
        ),
        (
            "screen_state_off",
            wrap(Body::ScreenState(ScreenState { on: false })),
        ),
        (
            "screen_state_on",
            wrap(Body::ScreenState(ScreenState { on: true })),
        ),
        (
            "power_state_on_battery",
            wrap(Body::PowerState(PowerState {
                ac_online: false,
                battery_present: true,
                battery_percent: 57,
                charging: false,
                power_saver: true,
            })),
        ),
        (
            "host_connection_wifi",
            wrap(Body::HostConnection(HostConnection {
                carrier: ConnectionCarrier::Wifi as i32,
                ssid: "home".into(),
                bars: 4,
                metered: true,
                roaming: false,
                signal_known: true,
                addresses: vec![ConnectionAddress {
                    address: vec![10, 0, 0, 7],
                    prefix: 24,
                    gateway: vec![10, 0, 0, 1],
                }],
                mtu: 1500,
                proxied: true,
                bssid: "02:1a:2b:3c:4d:5e".into(),
                rssi_dbm: -57,
                frequency_mhz: 5180,
                tx_mbps: 866,
                rx_mbps: 780,
            })),
        ),
        (
            "host_connection_none",
            wrap(Body::HostConnection(HostConnection::default())),
        ),
        (
            "bluetooth_use_hal",
            wrap(Body::BluetoothUse(BluetoothUse {
                radio: false,
                hal: true,
                busy: false,
            })),
        ),
        (
            "bluetooth_gatt_value",
            wrap(Body::BluetoothGattValue(BluetoothGattValue {
                link: 1,
                handle: 3,
                value: vec![0x57],
                indication: false,
            })),
        ),
        (
            "bluetooth_use_busy",
            wrap(Body::BluetoothUse(BluetoothUse {
                radio: true,
                hal: true,
                busy: true,
            })),
        ),
        (
            "host_bluetooth_adapter_peripheral",
            wrap(Body::HostBluetoothAdapter(HostBluetoothAdapter {
                radio: BluetoothRadio::On as i32,
                address: 0x0011_2233_4455,
                peripheral: true,
                ..Default::default()
            })),
        ),
        (
            "bluetooth_connect_wait",
            wrap(Body::BluetoothConnect(BluetoothConnect {
                request_id: 4,
                address: 0xC47C_8D6A_3301,
                address_type: BluetoothAddressType::Random as i32,
                transport: BluetoothTransport::Le as i32,
                wait: true,
            })),
        ),
        (
            "bluetooth_connect_cancel",
            wrap(Body::BluetoothConnectCancel(BluetoothConnectCancel {
                request_id: 4,
            })),
        ),
        (
            "bluetooth_advertise",
            wrap(Body::BluetoothAdvertise(BluetoothAdvertise {
                on: true,
                connectable: true,
                scannable: true,
                data: vec![2, 0x01, 0x06, 3, 0x03, 0x0D, 0x18],
                scan_response: b"\x05\x09Belt".to_vec(),
                set: 1,
            })),
        ),
        (
            "bluetooth_serve",
            wrap(Body::BluetoothServe(BluetoothServe {
                attributes: vec![
                    BluetoothGattAttribute {
                        handle: 40,
                        kind: BluetoothGattKind::PrimaryService as i32,
                        uuid: bluetooth_uuid(0x180D),
                        end_handle: 45,
                        ..Default::default()
                    },
                    BluetoothGattAttribute {
                        handle: 41,
                        kind: BluetoothGattKind::Characteristic as i32,
                        uuid: bluetooth_uuid(0x2A37),
                        properties: 0x10,
                        value_handle: 42,
                        ..Default::default()
                    },
                    BluetoothGattAttribute {
                        handle: 43,
                        kind: BluetoothGattKind::Descriptor as i32,
                        uuid: bluetooth_uuid(0x2902),
                        ..Default::default()
                    },
                ],
            })),
        ),
        (
            "bluetooth_central_request",
            wrap(Body::BluetoothCentralRequest(BluetoothCentralRequest {
                request_id: 5,
                central: 0x5A10_2233_4455,
                central_type: BluetoothAddressType::Public as i32,
                kind: BluetoothCentralRequestKind::Write as i32,
                handle: 42,
                value: vec![0x01, 0x02],
                mtu: 185,
                ..Default::default()
            })),
        ),
        (
            "bluetooth_central_request_subscribe",
            wrap(Body::BluetoothCentralRequest(BluetoothCentralRequest {
                request_id: 6,
                central: 0x5A10_2233_4455,
                central_type: BluetoothAddressType::Public as i32,
                kind: BluetoothCentralRequestKind::Subscribe as i32,
                handle: 42,
                subscription: 2,
                mtu: 185,
                ..Default::default()
            })),
        ),
        (
            "bluetooth_central_request_secured",
            wrap(Body::BluetoothCentralRequest(BluetoothCentralRequest {
                request_id: 7,
                central: 0x5A10_2233_4455,
                central_type: BluetoothAddressType::Public as i32,
                kind: BluetoothCentralRequestKind::Read as i32,
                handle: 47,
                mtu: 185,
                security: BluetoothLinkSecurity::Authenticated as i32,
                ..Default::default()
            })),
        ),
        (
            "bluetooth_serve_permissions",
            wrap(Body::BluetoothServe(BluetoothServe {
                attributes: vec![BluetoothGattAttribute {
                    handle: 46,
                    kind: BluetoothGattKind::Characteristic as i32,
                    uuid: bluetooth_uuid(0x2A29),
                    properties: 0x02,
                    value_handle: 47,
                    permissions: 0x02,
                    ..Default::default()
                }],
            })),
        ),
        (
            "bluetooth_central_answer",
            wrap(Body::BluetoothCentralAnswer(BluetoothCentralAnswer {
                request_id: 5,
                att_error: 0x0E,
                value: vec![0x00, 0x48],
            })),
        ),
        (
            "bluetooth_central_gone",
            wrap(Body::BluetoothCentralGone(BluetoothCentralGone {
                central: 0x5A10_2233_4455,
            })),
        ),
        (
            "bluetooth_server_notify",
            wrap(Body::BluetoothServerNotify(BluetoothServerNotify {
                request_id: 7,
                central: 0x5A10_2233_4455,
                handle: 42,
                value: vec![0x00, 0x4B],
                indication: true,
            })),
        ),
        (
            "bluetooth_server_notified",
            wrap(Body::BluetoothServerNotified(BluetoothServerNotified {
                request_id: 7,
                outcome: BluetoothOutcome::Ok as i32,
            })),
        ),
        (
            "bluetooth_link_parameters",
            wrap(Body::BluetoothLinkParameters(BluetoothLinkParameters {
                link: 9,
                interval_max: 12,
                latency: 0,
                timeout: 500,
            })),
        ),
        (
            "bluetooth_rfcomm_data",
            wrap(Body::BluetoothRfcommData(BluetoothRfcommData {
                stream: 2,
                data: b"AT".to_vec(),
            })),
        ),
        (
            "cellular_listening",
            wrap(Body::CellularListening(CellularListening {
                listening: true,
            })),
        ),
        (
            "host_cellular_home",
            wrap(Body::HostCellular(HostCellular {
                sim: CellularSim::Ready as i32,
                registration: CellularRegistration::Home as i32,
                technology: CellularTechnology::Lte as i32,
                network: "00101".into(),
                network_name: "Test network".into(),
                has_signal: true,
                signal: 20,
                sim_id: "8900100000000000013".into(),
                subscriber: "001010000000001".into(),
                number: "+15550100".into(),
                device_id: "004400000000001".into(),
            })),
        ),
        (
            "host_cellular_absent",
            wrap(Body::HostCellular(HostCellular {
                sim: CellularSim::Absent as i32,
                registration: CellularRegistration::None as i32,
                technology: CellularTechnology::Unknown as i32,
                ..Default::default()
            })),
        ),
        (
            "cellular_received",
            wrap(Body::CellularReceived(CellularReceived {
                id: 7,
                pdu: from_hex("05915155109904089151551032000462216221000000024f4b"),
            })),
        ),
        (
            "cellular_acknowledge",
            wrap(Body::CellularAcknowledge(CellularAcknowledge {
                id: 7,
                has_it: true,
            })),
        ),
        (
            "cellular_acknowledge_no_room",
            wrap(Body::CellularAcknowledge(CellularAcknowledge {
                id: 300,
                ..Default::default()
            })),
        ),
        ("cellular_room", wrap(Body::CellularRoom(CellularRoom {}))),
        (
            "cellular_send",
            wrap(Body::CellularSend(CellularSend {
                id: 8,
                pdu: from_hex("0001000891515510320004024f4b"),
            })),
        ),
        (
            "cellular_sent",
            wrap(Body::CellularSent(CellularSent {
                id: 8,
                outcome: CellularOutcome::Sent as i32,
                reference: 42,
                ..Default::default()
            })),
        ),
        (
            "cellular_sent_failed",
            wrap(Body::CellularSent(CellularSent {
                id: 9,
                outcome: CellularOutcome::Failed as i32,
                has_cause: true,
                cause: 38,
                ..Default::default()
            })),
        ),
        (
            "location_request_active",
            wrap(Body::LocationRequest(LocationRequest {
                active: true,
                interval_ms: 1000,
            })),
        ),
        (
            "location_status_denied",
            wrap(Body::LocationStatus(LocationStatus {
                access: LocationAccess::Denied as i32,
                detail: String::new(),
            })),
        ),
        (
            "location_fix",
            wrap(Body::LocationFix(LocationFix {
                latitude_degrees: 37.5,
                longitude_degrees: 127.0,
                horizontal_accuracy_meters: 10.0,
                has_altitude: true,
                altitude_meters: 50.0,
                vertical_accuracy_meters: 3.0,
                has_speed: true,
                speed_meters_per_second: 2.5,
                has_bearing: true,
                bearing_degrees: 90.0,
                unix_time_ms: 1_700_000_000_000,
            })),
        ),
        (
            "hello_rejected_authentication",
            wrap(Body::HelloRejected(HelloRejected {
                reason: RejectReason::AuthenticationFailed as i32,
                detail: "no proof".into(),
                host: None,
            })),
        ),
        (
            "resize_widget",
            wrap(Body::ResizeWidget(ResizeWidget {
                widget_id: 12,
                width: 360,
                height: 220,
                density_dpi: 240,
                width_dp: 240,
                height_dp: 146,
            })),
        ),
        (
            "widget_frame",
            wrap(Body::WidgetFrame(WidgetFrame {
                widget_id: 12,
                width: 2,
                height: 1,
                png: vec![0x89, b'P', b'N', b'G'],
            })),
        ),
        (
            "widget_pointer",
            wrap(Body::WidgetPointer(WidgetPointer {
                widget_id: 12,
                action: PointerAction::Down as i32,
                pointer_id: 0,
                x: 10.5,
                y: 20.25,
            })),
        ),
        (
            "accessibility_watch_on",
            wrap(Body::AccessibilityWatch(AccessibilityWatch {
                window_id: 42,
                on: true,
                widget_id: 0,
            })),
        ),
        (
            "accessibility_watch_off",
            wrap(Body::AccessibilityWatch(AccessibilityWatch {
                window_id: 42,
                on: false,
                widget_id: 0,
            })),
        ),
        (
            "accessibility_tree_full",
            wrap(Body::AccessibilityTree(AccessibilityTree {
                window_id: 42,
                epoch: 1,
                full: true,
                root_ids: vec![1],
                nodes: vec![
                    AccessibilityNode {
                        id: 1,
                        child_ids: vec![2, 3],
                        class_name: "android.widget.FrameLayout".into(),
                        bounds: Some(Rect {
                            left: 0,
                            top: 0,
                            right: 400,
                            bottom: 600,
                        }),
                        enabled: true,
                        ..AccessibilityNode::default()
                    },
                    AccessibilityNode {
                        id: 2,
                        class_name: "android.widget.TextView".into(),
                        text: "Network & internet".into(),
                        bounds: Some(Rect {
                            left: 0,
                            top: 0,
                            right: 400,
                            bottom: 80,
                        }),
                        enabled: true,
                        clickable: true,
                        actions: vec![
                            NodeAction::Click as i32,
                            NodeAction::AccessibilityFocus as i32,
                        ],
                        ..AccessibilityNode::default()
                    },
                    AccessibilityNode {
                        id: 3,
                        class_name: "android.widget.SeekBar".into(),
                        content_description: "Volume".into(),
                        bounds: Some(Rect {
                            left: 16,
                            top: 100,
                            right: 384,
                            bottom: 140,
                        }),
                        enabled: true,
                        focusable: true,
                        range: Some(NodeRange {
                            min: 0.0,
                            max: 100.0,
                            current: 50.0,
                        }),
                        actions: vec![
                            NodeAction::ScrollForward as i32,
                            NodeAction::ScrollBackward as i32,
                        ],
                        state_description: "50 percent".into(),
                        ..AccessibilityNode::default()
                    },
                ],
                removed_ids: vec![],
                focused_id: 3,
                accessibility_focused_id: 0,
                widget_id: 0,
            })),
        ),
        (
            "accessibility_tree_delta",
            wrap(Body::AccessibilityTree(AccessibilityTree {
                window_id: 42,
                epoch: 1,
                full: false,
                root_ids: vec![1],
                nodes: vec![AccessibilityNode {
                    id: 2,
                    child_ids: vec![],
                    class_name: "android.widget.EditText".into(),
                    text: "Wi-Fi".into(),
                    content_description: String::new(),
                    hint: "Name".into(),
                    view_id: "com.android.settings:id/title".into(),
                    bounds: Some(Rect {
                        left: 0,
                        top: 0,
                        right: 400,
                        bottom: 80,
                    }),
                    checkable: true,
                    checked: true,
                    selected: true,
                    enabled: true,
                    focusable: true,
                    focused: true,
                    scrollable: true,
                    clickable: true,
                    long_clickable: true,
                    editable: true,
                    password: true,
                    heading: true,
                    range: None,
                    actions: vec![
                        NodeAction::Click as i32,
                        NodeAction::LongClick as i32,
                        NodeAction::SetText as i32,
                        NodeAction::Focus as i32,
                        NodeAction::Select as i32,
                    ],
                    state_description: String::new(),
                    ..AccessibilityNode::default()
                }],
                removed_ids: vec![3],
                focused_id: 0,
                accessibility_focused_id: 0,
                widget_id: 0,
            })),
        ),
        (
            "accessibility_tree_text",
            wrap(Body::AccessibilityTree(AccessibilityTree {
                window_id: 42,
                epoch: 1,
                root_ids: vec![1],
                nodes: vec![AccessibilityNode {
                    id: 2,
                    class_name: "android.widget.EditText".into(),
                    text: "hi".into(),
                    editable: true,
                    accessibility_focused: true,
                    text_selection_start: 1,
                    text_selection_end: 2,
                    has_text_selection: true,
                    ..AccessibilityNode::default()
                }],
                focused_id: 2,
                accessibility_focused_id: 2,
                ..AccessibilityTree::default()
            })),
        ),
        (
            "accessibility_announcement",
            wrap(Body::AccessibilityAnnouncement(AccessibilityAnnouncement {
                window_id: 42,
                text: "Saved".into(),
                assertive: false,
                toast: true,
            })),
        ),
        (
            "accessibility_set_selection",
            wrap(Body::AccessibilityAction(AccessibilityAction {
                window_id: 42,
                epoch: 1,
                node_id: 2,
                action: NodeAction::SetSelection as i32,
                request_id: 8,
                selection_start: 3,
                selection_end: 5,
                ..AccessibilityAction::default()
            })),
        ),
        (
            "accessibility_action",
            wrap(Body::AccessibilityAction(AccessibilityAction {
                window_id: 42,
                epoch: 1,
                node_id: 2,
                action: NodeAction::SetText as i32,
                text: "hello".into(),
                request_id: 7,
                ..AccessibilityAction::default()
            })),
        ),
        (
            "accessibility_action_result",
            wrap(Body::AccessibilityActionResult(AccessibilityActionResult {
                window_id: 42,
                request_id: 7,
                done: false,
                error: "the node is gone".into(),
                widget_id: 0,
            })),
        ),
        (
            "print_document",
            wrap(Body::PrintDocument(PrintDocument {
                job_id: 5,
                layout_id: 2,
                size: 1000,
                page_count: 3,
                written: vec![PrintPageRange { first: 3, last: 3 }],
                in_slot: false,
            })),
        ),
        (
            "print_document_in_slot",
            wrap(Body::PrintDocument(PrintDocument {
                job_id: 5,
                layout_id: 2,
                size: 1000,
                page_count: 3,
                written: Vec::new(),
                in_slot: true,
            })),
        ),
        (
            "print_job",
            wrap(Body::PrintJob(PrintJob {
                job_id: 5,
                app_id: "com.example.docs".into(),
                app_label: "Docs".into(),
                document_name: "Report".into(),
            })),
        ),
        (
            "print_job_chunk",
            wrap(Body::PrintJobChunk(PrintJobChunk {
                job_id: 5,
                offset: 262_144,
                data: vec![1, 2, 3],
                layout_id: 2,
            })),
        ),
        (
            "print_job_result",
            wrap(Body::PrintJobResult(PrintJobResult {
                job_id: 5,
                outcome: PrintOutcome::Failed as i32,
                message: "out of paper".into(),
            })),
        ),
        (
            "print_layout",
            wrap(Body::PrintLayout(PrintLayout {
                job_id: 5,
                layout_id: 2,
                media_width_mils: 8268,
                media_height_mils: 11693,
                landscape: true,
                color: true,
                duplex: PrintDuplex::LongEdge as i32,
                dpi: 300,
                preview: true,
                pages: vec![
                    PrintPageRange { first: 0, last: 1 },
                    PrintPageRange { first: 3, last: 3 },
                ],
                region_id: 0,
                slot_offset: 0,
                slot_length: 0,
            })),
        ),
        (
            "print_layout_failed",
            wrap(Body::PrintLayoutFailed(PrintLayoutFailed {
                job_id: 5,
                layout_id: 2,
                message: "the app failed".into(),
            })),
        ),
        (
            "print_layout_slot",
            wrap(Body::PrintLayout(PrintLayout {
                job_id: 5,
                layout_id: 2,
                media_width_mils: 8268,
                media_height_mils: 11693,
                landscape: false,
                color: true,
                duplex: PrintDuplex::None as i32,
                dpi: 300,
                preview: false,
                pages: Vec::new(),
                region_id: 0x1122_3344_5566_7788,
                slot_offset: 65_536,
                slot_length: 4_194_304,
            })),
        ),
        (
            "sensor_list",
            wrap(Body::SensorList(SensorList {
                sensors: vec![SensorDescription {
                    kind: SensorKind::Gyroscope as i32,
                    name: "Gyro".into(),
                    vendor: String::new(),
                    max_range: 2.0,
                    resolution: 0.0,
                    min_interval_us: 16000,
                }],
            })),
        ),
        (
            "sensor_activate",
            wrap(Body::SensorActivate(SensorActivate {
                kind: SensorKind::Accelerometer as i32,
                enabled: true,
                interval_us: 20000,
            })),
        ),
        (
            "sensor_readings",
            wrap(Body::SensorReadings(SensorReadings {
                readings: vec![SensorReading {
                    kind: SensorKind::Light as i32,
                    timestamp_us: 1000,
                    values: vec![2.5],
                }],
            })),
        ),
        (
            "sensor_list_more_kinds",
            wrap(Body::SensorList(SensorList {
                sensors: vec![
                    SensorDescription {
                        kind: SensorKind::MagneticField as i32,
                        name: "Magnetometer".into(),
                        vendor: String::new(),
                        max_range: 4912.0,
                        resolution: 0.15,
                        min_interval_us: 20000,
                    },
                    SensorDescription {
                        kind: SensorKind::Pressure as i32,
                        name: "Barometer".into(),
                        vendor: String::new(),
                        max_range: 1100.0,
                        resolution: 0.0,
                        min_interval_us: 100000,
                    },
                    SensorDescription {
                        kind: SensorKind::Proximity as i32,
                        name: "Proximity".into(),
                        vendor: String::new(),
                        max_range: 5.0,
                        resolution: 0.0,
                        min_interval_us: 0,
                    },
                    SensorDescription {
                        kind: SensorKind::HingeAngle as i32,
                        name: "Hinge".into(),
                        vendor: String::new(),
                        max_range: 360.0,
                        resolution: 1.0,
                        min_interval_us: 0,
                    },
                ],
            })),
        ),
        (
            "sensor_activate_hinge_angle",
            wrap(Body::SensorActivate(SensorActivate {
                kind: SensorKind::HingeAngle as i32,
                enabled: true,
                interval_us: 100000,
            })),
        ),
        (
            "sensor_readings_more_kinds",
            wrap(Body::SensorReadings(SensorReadings {
                readings: vec![
                    SensorReading {
                        kind: SensorKind::MagneticField as i32,
                        timestamp_us: 1000,
                        values: vec![12.5, -20.0, -40.25, 2.0],
                    },
                    SensorReading {
                        kind: SensorKind::Pressure as i32,
                        timestamp_us: 1000,
                        values: vec![1013.25],
                    },
                    SensorReading {
                        kind: SensorKind::Proximity as i32,
                        timestamp_us: 2000,
                        values: vec![0.0],
                    },
                    SensorReading {
                        kind: SensorKind::HingeAngle as i32,
                        timestamp_us: 3000,
                        values: vec![135.0],
                    },
                ],
            })),
        ),
    ])
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A UUID on the Bluetooth base, as the messages carry one: 16 octets in printed order.
fn bluetooth_uuid(short: u16) -> Vec<u8> {
    let [high, low] = short.to_be_bytes();
    vec![
        0, 0, high, low, 0, 0, 0x10, 0, 0x80, 0, 0, 0x80, 0x5F, 0x9B, 0x34, 0xFB,
    ]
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
    let text = std::fs::read_to_string(vectors_path()).expect("reading control.vectors");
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
        "# Control protocol vectors. Each line: a case name, then the bytes of one Envelope in\n\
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
    std::fs::write(vectors_path(), text).expect("writing control.vectors");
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
