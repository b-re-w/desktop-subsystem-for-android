//! What the service end of the local API shares whatever its guest: the streams it carries
//! with a client, the answers it gives every guest's clients alike, and the settings and facts
//! it reports with them.
//!
//! A stream with a client ([`carry_stream`]) runs both ways on two threads until either side
//! ends it: one sends what the host has as it comes ([`Outbox`]), the other hands on what the
//! client sends. Neither wakes for anything else.
//!
//! The settings travel as the local API's settings message ([`settings_to_wire`],
//! [`ServiceSettings::from_wire`]): the settings every guest has here, and the guest's own as
//! its [`GuestSettingsWire`] writes and reads them.
//!
//! The service's dispatch of requests, and the guest a request reaches, stay with the
//! subsystem, which builds on what is here.

use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex};
use std::thread;

use dsx_files::held_folders::{states_from_wire, FolderStates};
use dsx_hal::graphics_state::GraphicsState;
use dsx_hal::host_certificates::ImportedCertificate;
use dsx_protocol::host_api::types::{
    self, envelope::Body, response, Envelope, ErrorCode, Response,
};
use dsx_protocol::host_api::{decode, encode};
use dsx_protocol::queue::{Bell, Receiver};
use dsx_transport::local::Peer;
use dsx_transport::{Connection, FrameSender, TransportError};
use dsx_window::app_windows::{FullScreenDefaults, FullScreenPlace};
use dsx_window::touch_gestures::TouchGesturesState;

use crate::client::{ProgramUpdate, Subsystem};
use crate::settings::{GuestSettings, Settings};

/// Updates the subsystem itself when a user asks.
pub trait UpdateProgram: Send + Sync {
    /// Installs the newest version now. An error says why it cannot.
    fn update_now(&self) -> Result<ProgramUpdate, String>;
}

/// The sending half of a stream to a client, shared by the thread that sends what the host
/// has for the client and the thread that answers what the client sends, so their frames
/// never interleave.
#[derive(Clone)]
pub struct Outbox(Arc<Mutex<Box<dyn FrameSender>>>);

impl Outbox {
    /// Sends `body`. False once the client cannot be reached.
    pub fn send(&self, body: Body) -> bool {
        self.frame(&encode(&Envelope { body: Some(body) }))
    }

    fn frame(&self, frame: &[u8]) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(frame)
            .is_ok()
    }
}

/// Carries a stream with a client both ways until either side ends it.
///
/// `outbound` runs on a thread of its own, once at the start and again each time `bell` rings
/// (every queue it reads rings it, [`Receiver::ring`]): it sends what the host
/// has for the client, and returns false once the stream is over on the host's side, which
/// closes the connection. This thread waits for the client's frames with no time limit and
/// hands each to `inbound`, which returns false to end the stream; the client going away ends
/// it too, and closes the bell, which ends the other thread. Neither thread wakes for anything
/// else. `what` says what the stream does, for the log, and the thread is named after the
/// subsystem `S`.
pub fn carry_stream<S: Subsystem>(
    mut connection: Box<dyn Connection>,
    peer: &Peer,
    what: &str,
    bell: Bell,
    outbound: impl FnMut(&Outbox) -> bool + Send,
    mut inbound: impl FnMut(Vec<u8>, &Outbox) -> bool,
) {
    let split = match (connection.try_clone_sender(), connection.closer()) {
        (Some(sender), Ok(closer)) => Some((sender, closer)),
        _ => None,
    };
    let Some((sender, closer)) = split else {
        eprintln!(
            "local API: the connection of a client of {} that {what} cannot send while it \
             receives; closing it",
            peer.user
        );
        connection.close();
        return;
    };
    let outbox = Outbox(Arc::new(Mutex::new(sender)));
    thread::scope(|scope| {
        let ringing = bell.clone();
        let sending = outbox.clone();
        let mut outbound = outbound;
        let spawned = thread::Builder::new()
            .name(format!(
                "{}-host-api-out",
                S::IDENTITY.short.to_ascii_lowercase()
            ))
            .spawn_scoped(scope, move || {
                let mut seen = 0;
                while outbound(&sending) {
                    if !ringing.wait(&mut seen) {
                        return;
                    }
                }
                closer.close();
            });
        if let Err(why) = spawned {
            eprintln!(
                "local API: could not start the thread that sends to a client of {} that {what} \
                 ({why}); closing its connection",
                peer.user
            );
            return;
        }
        loop {
            match connection.recv(None) {
                Ok(frame) => {
                    if !inbound(frame, &outbox) {
                        break;
                    }
                }
                Err(TransportError::Timeout) => {}
                Err(_) => break,
            }
        }
        bell.close();
    });
    connection.close();
}

/// What `outbound` of a stream that only passes on a queue does with it: hands each item to
/// `send` until the queue is empty (true: wait for more) or ends (false: the stream is over).
/// `send` returns false when the client cannot be reached.
pub fn pass_on<T>(queue: &Receiver<T>, mut send: impl FnMut(T) -> bool) -> bool {
    loop {
        match queue.try_recv() {
            Ok(item) => {
                if !send(item) {
                    return false;
                }
            }
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => return false,
        }
    }
}

/// What `inbound` of a stream the client sends nothing on does with a frame: one that cannot
/// be read is dropped, anything else closes the connection.
pub fn nothing_expected(frame: &[u8], peer: &Peer, what: &str) -> bool {
    match decode(frame) {
        Ok(_) => {
            eprintln!(
                "local API: a client of {} sent something on a connection that {what}; closing \
                 its connection",
                peer.user
            );
            false
        }
        Err(error) => {
            eprintln!(
                "local API: a client of {} sent an unreadable frame on a connection that {what} \
                 ({error}); dropping it",
                peer.user
            );
            true
        }
    }
}

/// What the service tells a client about itself with the settings, which no client changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceFacts {
    /// The version of the subsystem the service runs.
    pub version: String,
    /// The folder the service writes its log to, if it keeps one.
    pub log_dir: Option<String>,
    /// Whether this installation can update the subsystem itself.
    pub program_updates_available: bool,
    /// Whether this installation follows a release channel: it updates the subsystem itself, or the
    /// package repository entries its package registered follow the channel.
    pub update_channel_available: bool,
    /// Whether this installation can download new guest images.
    pub image_updates_available: bool,
    /// The version of the guest's image the next start boots, if the service knows it.
    pub guest_version: Option<String>,
}

/// The settings as the service reported them, with what it says about itself: what a service
/// reports whatever its guest. The guest's own settings are in `settings`, as its
/// [`GuestSettingsWire`] read them; what else the guest reports comes in the same answer, and its
/// side reads it from there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSettings {
    pub settings: Settings,
    pub facts: ServiceFacts,
    /// The caller's network as it stands now; `None` from a service that does not report it.
    pub network: Option<NetworkStatus>,
    /// Whether the caller's window manager can turn the host's touch gestures off, as it last
    /// told the service. Unknown until it has, and from a service that does not report it.
    pub touch_gestures: TouchGesturesState,
    /// What the caller's graphics renderer runs on, as their window manager last told the
    /// service. Unknown until it has, and from a service that does not report it.
    pub graphics: GraphicsState,
    /// The root certificates added to the computer that the caller's guest is given while
    /// `settings.host_certificates` is on. Empty from a service that does not report them.
    pub imported_certificates: Vec<ImportedCertificate>,
    /// What became of each folder in `settings.shared_folders`, on a host that asks the user for
    /// each. Empty on the others, and from a service that does not report it.
    pub folder_states: FolderStates,
}

impl ServiceSettings {
    /// The settings in a service's answer, with the guest's own part as `guest` reads it.
    pub fn from_wire(settings: types::Settings, guest: &dyn GuestSettingsWire) -> ServiceSettings {
        let guest = guest.read(&settings);
        ServiceSettings {
            settings: Settings {
                render_gpu: settings.render_gpu,
                memory_limit_mb: settings.memory_limit_mb,
                freeze: settings.freeze,
                clipboard: settings.clipboard,
                stop_without_asking: settings.stop_without_asking,
                program_updates: settings.program_updates,
                prerelease_updates: settings.prerelease_updates,
                image_updates: settings.image_updates,
                input_trace: settings.input_trace,
                resize_trace: settings.resize_trace,
                file_sharing: settings.file_sharing,
                shared_folders: settings.shared_folders,
                touch_gestures_off: settings.touch_gestures_off,
                image_auto_restart: settings.image_auto_restart,
                start_at_sign_in: settings.start_at_sign_in,
                host_certificates: settings.host_certificates,
                app_full_screen: app_full_screen_from_wire(
                    settings.app_fullscreen,
                    settings.app_immersive,
                    settings.app_top_edge_reveal,
                ),
                // An older service sends none: its renderer chooses as `auto` does.
                // The refusal is not kept, so it names no subsystem.
                vulkan_driver: crate::settings::normalise_vulkan_driver(
                    &settings.vulkan_driver,
                    "",
                )
                .unwrap_or_else(|_| crate::settings::VULKAN_DRIVERS[0].to_string()),
                guest,
            },
            facts: ServiceFacts {
                version: settings.version,
                log_dir: Some(settings.log_dir).filter(|dir| !dir.is_empty()),
                program_updates_available: settings.program_updates_available,
                update_channel_available: settings.update_channel_available,
                image_updates_available: settings.image_updates_available,
                guest_version: Some(settings.android_version).filter(|v| !v.is_empty()),
            },
            network: settings.network.map(NetworkStatus::from_wire),
            touch_gestures: TouchGesturesState::from_wire(
                &settings.touch_gestures_state,
                &settings.touch_gestures_problem,
            ),
            graphics: GraphicsState::from_wire(&settings.graphics_state, &settings.graphics_detail),
            folder_states: states_from_wire(settings.shared_folder_states),
            imported_certificates: settings
                .imported_certificates
                .into_iter()
                .map(|certificate| ImportedCertificate {
                    subject: certificate.subject,
                    issuer: certificate.issuer,
                    source: certificate.source,
                    location: certificate.location,
                    sha256: certificate.sha256,
                    not_after: certificate.not_after,
                })
                .collect(),
        }
    }
}

pub use types::HostConnectionKind;

/// How a user's guest reaches the network.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkStatus {
    /// `host`, `nat`, `advanced` or `off`.
    pub mode: String,
    /// The guest's addresses, IPv4 and IPv6.
    pub addresses: Vec<String>,
    pub dns_servers: Vec<String>,
    pub gateway: String,
    /// Why the network is not what the settings ask for, if it is not.
    pub problem: Option<String>,
    /// Who answers the guest's DNS queries: [`NetworkStatus::DNS_HOST`],
    /// [`NetworkStatus::DNS_NETWORK`], or empty when nobody can say yet.
    pub dns_resolver: String,
    /// What connects the host, with [`NetworkStatus::HOST`].
    pub connection: types::HostConnectionKind,
    /// The TCP ports the guest's apps listen on, with [`NetworkStatus::HOST`].
    pub listening_ports: Vec<u16>,
    /// The ports the user can open at the host's localhost ([`crate::guest_ports`]).
    pub ports: Vec<types::GuestPort>,
}

impl NetworkStatus {
    /// The host's own network, which the guest's programs use as any program of the host does.
    pub const HOST: &'static str = "host";
    /// Behind the NAT network the service makes for the VM.
    pub const NAT: &'static str = "nat";
    /// On the host's LAN as a device of its own, which only the Linux host's VM can be. Nobody
    /// can choose it any more.
    pub const ADVANCED: &'static str = "advanced";
    /// No network, because the guest is not running.
    pub const OFF: &'static str = "off";
    /// The host's resolver answers the guest's names, so the host's hosts file, VPN and DNS
    /// filters apply to the guest's apps.
    pub const DNS_HOST: &'static str = "host";
    /// The host's resolver does not answer, so the guest asks `dns_servers` itself.
    pub const DNS_NETWORK: &'static str = "network";

    pub fn off() -> NetworkStatus {
        NetworkStatus {
            mode: NetworkStatus::OFF.into(),
            ..NetworkStatus::default()
        }
    }

    pub fn to_wire(&self) -> types::NetworkStatus {
        types::NetworkStatus {
            mode: self.mode.clone(),
            addresses: self.addresses.clone(),
            dns_servers: self.dns_servers.clone(),
            gateway: self.gateway.clone(),
            problem: self.problem.clone().unwrap_or_default(),
            dns_resolver: self.dns_resolver.clone(),
            connection: self.connection.into(),
            listening_ports: self.listening_ports.iter().map(|&it| it.into()).collect(),
            ports: self.ports.clone(),
        }
    }

    pub fn from_wire(status: types::NetworkStatus) -> NetworkStatus {
        NetworkStatus {
            connection: status.connection(),
            listening_ports: (status.listening_ports.iter())
                .filter_map(|&it| it.try_into().ok())
                .collect(),
            ports: status.ports,
            mode: status.mode,
            addresses: status.addresses,
            dns_servers: status.dns_servers,
            gateway: status.gateway,
            problem: Some(status.problem).filter(|p| !p.is_empty()),
            dns_resolver: status.dns_resolver,
        }
    }
}

/// Says how a user's guest reaches the network now, given the user's settings: `None` while
/// it has no network (it is not running). The platform asks its network service.
pub type NetworkSource = Arc<dyn Fn(&str, &Settings) -> Option<NetworkStatus> + Send + Sync>;

/// How one kind of guest's own settings travel in the local API's settings message: the
/// fields of it only that guest has. The guest's side supplies it to its part of the service
/// and to the clients that read and change the settings, so a client that changes a setting every guest has sends the
/// guest's own back as it read them.
pub trait GuestSettingsWire: Sync {
    /// The guest's own settings in `wire`.
    fn read(&self, wire: &types::Settings) -> GuestSettings;

    /// Why the guest's own settings in a request cannot be saved; `None` when they can.
    fn refusal(&self, wire: &types::Settings) -> Option<String> {
        let _ = wire;
        None
    }

    /// Puts the guest's own settings `settings` into `wire`.
    fn write(&self, settings: &GuestSettings, wire: &mut types::Settings);
}

/// The settings of a guest with none of its own: the message carries only the settings every
/// guest has.
pub struct NoGuestSettings;

impl GuestSettingsWire for NoGuestSettings {
    fn read(&self, wire: &types::Settings) -> GuestSettings {
        let _ = wire;
        GuestSettings::default()
    }

    fn write(&self, settings: &GuestSettings, wire: &mut types::Settings) {
        let _ = (settings, wire);
    }
}

/// The answer to request `id` of a kind the service does not know.
pub fn unknown_request(id: u64) -> Response {
    Response {
        id,
        body: Some(error(
            ErrorCode::UnknownRequest,
            "the request is empty or of a kind this service does not know; update the service"
                .into(),
        )),
    }
}

/// The full screen choices for every app a local API message carries; a part left to the
/// default is the default for it.
pub fn app_full_screen_from_wire(
    fullscreen: i32,
    immersive: i32,
    top_edge_reveal: bool,
) -> FullScreenDefaults {
    FullScreenDefaults {
        fullscreen: FullScreenPlace::from_wire(fullscreen),
        immersive: FullScreenPlace::from_wire(immersive),
        top_edge_reveal,
    }
    .resolved()
}

/// The settings `settings` as a local API message, with what `facts` says of the service and the
/// guest's own settings as `guest` writes them.
pub fn settings_to_wire(
    settings: &Settings,
    facts: &ServiceFacts,
    guest: &dyn GuestSettingsWire,
) -> types::Settings {
    let mut wire = types::Settings {
        render_gpu: settings.render_gpu.clone(),
        freeze: settings.freeze,
        memory_limit_mb: settings.memory_limit_mb,
        program_updates: settings.program_updates,
        prerelease_updates: settings.prerelease_updates,
        image_updates: settings.image_updates,
        clipboard: settings.clipboard,
        stop_without_asking: settings.stop_without_asking,
        input_trace: settings.input_trace,
        resize_trace: settings.resize_trace,
        file_sharing: settings.file_sharing,
        shared_folders: settings.shared_folders.clone(),
        touch_gestures_off: settings.touch_gestures_off,
        image_auto_restart: settings.image_auto_restart,
        start_at_sign_in: settings.start_at_sign_in,
        host_certificates: settings.host_certificates,
        app_fullscreen: settings.app_full_screen.resolved().fullscreen.to_wire(),
        app_immersive: settings.app_full_screen.resolved().immersive.to_wire(),
        app_top_edge_reveal: settings.app_full_screen.top_edge_reveal,
        imported_certificates: Vec::new(),
        shared_folder_states: Vec::new(),
        touch_gestures_state: String::new(),
        touch_gestures_problem: String::new(),
        vulkan_driver: settings.vulkan_driver.clone(),
        graphics_state: String::new(),
        graphics_detail: String::new(),
        install_policy: String::new(),
        install_allowlist: Vec::new(),
        managed: Vec::new(),
        alternative_stores_allowed: true,
        google_play_allowed: true,
        network: None,
        program_updates_available: facts.program_updates_available,
        update_channel_available: facts.update_channel_available,
        image_updates_available: facts.image_updates_available,
        version: facts.version.clone(),
        log_dir: facts.log_dir.clone().unwrap_or_default(),
        android_version: facts.guest_version.clone().unwrap_or_default(),
        // The guest's own settings, which its part writes.
        ..Default::default()
    };
    guest.write(&settings.guest, &mut wire);
    wire
}

/// An error answer of kind `code`, with `detail` saying why.
pub fn error(code: ErrorCode, detail: String) -> response::Body {
    response::Body::Error(types::Error {
        code: code as i32,
        detail,
    })
}
