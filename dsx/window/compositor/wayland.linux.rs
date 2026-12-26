//! The Wayland client: one `xdg_toplevel` per guest task, and the seat's input.
//!
//! Each task window is a toplevel with the app's `app_id` (its launcher entry) and title. It
//! shows the task's frames one to one in shared memory buffers, with the title bar drawn over
//! the app's top inset as on Windows (the app's icon or a back arrow, its name and the caption
//! buttons), and asks the desktop for client-side decorations so no second title bar stacks
//! above it. The icon's cell and a right click on the title bar open the window's menu, a
//! popup with the window's and the guest's items. What the user does goes out as [`Event`]s:
//! reports for the window rules, input for the guest, the desktop's clipboard and dropped
//! files.
//!
//! The widgets placed on the desktop are surfaces of their own on the desktop's layer
//! (`widgets`), which the platform-neutral widget desk drives.

#[path = "wayland/asked.linux.rs"]
mod asked;
#[path = "wayland/data.linux.rs"]
mod data;
#[path = "wayland/drag_files.linux.rs"]
pub mod drag_files;
#[path = "wayland/dropped_files.linux.rs"]
pub mod dropped_files;
#[path = "wayland/framed.linux.rs"]
mod framed;
#[path = "wayland/gpu.linux.rs"]
mod gpu;
#[path = "wayland/key_map.linux.rs"]
mod key_map;
#[path = "wayland/looks.linux.rs"]
mod looks;
#[path = "wayland/menu.linux.rs"]
mod menu;
#[path = "wayland/offers.linux.rs"]
pub mod offers;
#[path = "wayland/outputs.linux.rs"]
mod outputs;
#[path = "wayland/pip.linux.rs"]
pub mod pip;
#[path = "wayland/pointer_lock.linux.rs"]
mod pointer_lock;
#[path = "wayland/popup.linux.rs"]
mod popup;
#[path = "wayland/presented.linux.rs"]
mod presented;
#[path = "wayland/scheme.linux.rs"]
mod scheme;
#[path = "wayland/screenshot_folder.linux.rs"]
pub mod screenshot_folder;
#[path = "wayland/seat.linux.rs"]
mod seat;
#[path = "wayland/shm.linux.rs"]
mod shm;
#[path = "wayland/widgets.linux.rs"]
pub mod widgets;
#[path = "wayland/window.linux.rs"]
mod window;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::compositor::display_model::DisplayModel;
use crate::compositor::window_hosts::FromHost;
use crate::compositor::window_monitor::MonitorScreen;
use crate::guest_model::GuestModel;
use crate::input::InputEvent;
use crate::key_map::KeyMapModel;
use dsx_base::ui_language::UiLanguage;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_compositor::WlCompositor,
    wl_data_device::WlDataDevice,
    wl_data_device_manager::WlDataDeviceManager,
    wl_keyboard::WlKeyboard,
    wl_output::WlOutput,
    wl_pointer::WlPointer,
    wl_seat::WlSeat,
    wl_shm::WlShm,
    wl_surface::WlSurface,
    wl_touch::WlTouch,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_manager_v2::ZwpTabletManagerV2;
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3::ZwpTextInputV3,
};
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

use crate::input::xkb::Keyboard;
use crate::program_names::names;

pub use window::{AppLook, Window};

/// What the windows report, for the session to act on.
#[derive(Debug, Clone)]
pub enum Event {
    /// A window's report for the window rules.
    Report(FromHost),
    /// Input for the guest.
    Input(InputEvent),
    /// The desktop's clipboard has this text or image.
    HostClipboard(dsx_hal::clipboard::Clip),
    /// Pointer input on a task's picture-in-picture window outside Wayland (X11).
    PipInput {
        task_id: i32,
        input: crate::input::WindowInput,
    },
    /// The window menu of a picture-in-picture window outside Wayland (X11): Alt+Space, or
    /// input on the open menu.
    X11Menu(crate::compositor::x11_pip::MenuInput),
    /// Input on a widget's X11 desktop window.
    X11Widget {
        widget_id: i32,
        input: crate::compositor::x11_pip::WidgetInput,
    },
    /// Files were dropped on a task's window.
    Dropped {
        task_id: i32,
        package: String,
        paths: Vec<PathBuf>,
    },
    /// A press of the left button left a task's window (`out`), maybe carrying an app's drag;
    /// `serial` is the press's, which a drag on the desktop starts with.
    DragOut {
        out: crate::drag::DragOut,
        serial: u32,
    },
    /// The outputs came, went or changed their scale: the scale of each now, so the guest is
    /// told the title bar band a window shows at each.
    Outputs(Vec<u32>),
    /// The outputs as a guest whose apps are told of the monitors hears of them
    /// ([`GuestModel::follows_windows`]): each one's name, place, size, scale and refresh rate.
    Screens(Vec<MonitorScreen>),
    /// The desktop is done with this image of an app's ([`State::add_app_image`]), which the app
    /// may draw in again.
    BufferReleased { display_id: u32, slot: u32 },
    /// The files of what another program offers are known.
    FilesListed(offers::Listed),
    /// The user has a dark desktop, or a light one (`scheme.linux.rs`).
    Dark(bool),
}

/// Wakes the session's loop when another thread has something for it.
pub trait Wake: Send + Sync {
    fn wake(&self);
}

/// Where the windows' events go.
#[derive(Clone)]
pub struct Events {
    sender: Sender<Event>,
    waker: Arc<dyn Wake>,
}

impl Events {
    pub fn new(sender: Sender<Event>, waker: Arc<dyn Wake>) -> Events {
        Events { sender, waker }
    }

    pub fn send(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            self.waker.wake();
        }
    }
}

/// Records what the subsystem learns from the desktop's outputs, for its service: the outputs'
/// refresh rates, which set the guest display's, and each output's scale and size, which the
/// guest starts at the density of and which its display is large enough for.
pub trait OutputRecords {
    /// The refresh rates of the outputs now, in millihertz.
    fn refresh(&mut self, rates_mhz: Vec<i32>) -> Result<(), String>;
    /// The outputs now.
    fn outputs(&mut self, outputs: Vec<Output>) -> Result<(), String>;
}

/// An output of the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    /// Its global name, which grows with each one announced.
    pub name: u32,
    pub scale: i32,
    /// Its size in physical pixels, 0 by 0 until it says it.
    pub size: (i32, i32),
}

/// What a subsystem names its desktop's surfaces and windows by, and what it opens for them.
#[derive(Clone, Copy)]
pub struct DesktopNames {
    /// What the desktop's surfaces of the subsystem and its threads are named after
    /// (`<namespace>-widget`, `<namespace>-overlay` and so on).
    pub namespace: &'static str,
    /// The `app_id` of an app's windows: its launcher entry's.
    pub app_id: fn(&str) -> String,
    /// The `app_id` of a widget's window.
    pub widget_app_id: &'static str,
    /// The `app_id` of a dialog of the system about no app, whose entry has the product's name
    /// and icon.
    pub dialog_app_id: &'static str,
    /// The name of the subsystem's settings, where a widget is removed when its menu cannot be
    /// drawn.
    pub settings: &'static str,
    /// The guest's display numbers.
    pub model: &'static DisplayModel,
    /// The guest's key maps: their format, the controls and the guest's keys.
    pub key_maps: &'static KeyMapModel,
    /// The guest's name, for what is read of a dragged file.
    pub guest: &'static str,
    /// The guest, which says which dialogs of the system go by the product.
    pub guest_model: &'static GuestModel,
    /// Opens the widget picker to stack a widget on the widget `stack_with`.
    pub open_widget_picker: fn(i32) -> Result<(), String>,
}

static NAMES: OnceLock<DesktopNames> = OnceLock::new();

/// The names [`Desktop::connect`] was given; the first desktop's, as a process has one.
pub(crate) fn desktop_names() -> DesktopNames {
    *NAMES
        .get()
        .expect("the desktop's names are set before it is connected")
}

/// What a subsystem hands its desktop.
pub struct DesktopSetup {
    pub names: DesktopNames,
    /// The session's interface language, for the window menu's words.
    pub language: UiLanguage,
    /// Records what the outputs say for the subsystem's service.
    pub outputs: Box<dyn OutputRecords>,
}

/// The state every Wayland event is dispatched to.
pub struct State {
    pub(crate) qh: QueueHandle<State>,
    pub(crate) connection: Connection,
    pub(crate) compositor: WlCompositor,
    pub(crate) shm: WlShm,
    pub(crate) wm_base: XdgWmBase,
    pub(crate) decorations: Option<ZxdgDecorationManagerV1>,
    pub(crate) data_manager: Option<WlDataDeviceManager>,
    pub(crate) text_input_manager: Option<ZwpTextInputManagerV3>,
    pub(crate) cursor_shapes: Option<WpCursorShapeManagerV1>,
    /// What locks the pointer to a window and reads the mouse's own motion, for an app's
    /// pointer capture; `None` on a desktop without them.
    pub(crate) pointer_constraints: Option<
        wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    >,
    pub(crate) relative_pointers: Option<
        wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    >,
    pub(crate) tablet_manager: Option<ZwpTabletManagerV2>,
    pub(crate) dmabuf: Option<ZwpLinuxDmabufV1>,
    pub(crate) viewporter: Option<WpViewporter>,
    /// What says a window's scale between two whole ones; only for a guest that draws at one.
    pub(crate) fractional_scales: Option<WpFractionalScaleManagerV1>,
    /// What brings a window to the front when its app asks.
    pub(crate) activation: Option<XdgActivationV1>,
    /// What takes a window's icon, for a guest that gives them, and the side the desktop wants.
    pub(crate) icons: Option<XdgToplevelIconManagerV1>,
    pub(crate) icon_side: Option<u32>,
    pub(crate) subcompositor: Option<WlSubcompositor>,
    /// The desktop's presentation-time protocol, which says when a frame reached the screen,
    /// and the clock its times are on (`wp_presentation`).
    pub(crate) presentation: Option<
        wayland_protocols::wp::presentation_time::client::wp_presentation::WpPresentation,
    >,
    pub(crate) presentation_clock: Option<u32>,
    /// The formats and modifiers of the GPU buffers the desktop shows, for a guest whose apps
    /// draw in buffers of their own ([`GuestModel::apps_own_buffers`]).
    pub(crate) gpu_formats: BTreeSet<(u32, u64)>,
    /// Each display's GPU images, as the desktop's buffers, by display and slot.
    pub(crate) gpu_buffers: HashMap<(u32, u32), gpu::GpuBuffer>,
    /// What reads GPU frames back in a layout the CPU cannot read, made the first time one
    /// is needed.
    pub(crate) dmabuf_reader: gpu::Reader,
    pub(crate) layer_shell: Option<ZwlrLayerShellV1>,
    /// Picture-in-picture windows through XWayland, where the desktop has no layer shell.
    pub(crate) x11: Option<crate::compositor::x11_pip::X11Pip>,
    pub(crate) seat: Option<WlSeat>,
    pub(crate) pointer: Option<WlPointer>,
    pub(crate) cursor_device: Option<WpCursorShapeDeviceV1>,
    pub(crate) keyboard: Option<WlKeyboard>,
    pub(crate) touch: Option<WlTouch>,
    pub(crate) data_device: Option<WlDataDevice>,
    pub(crate) text_input: Option<ZwpTextInputV3>,
    /// Whether the input method is on for the window that has the keyboard: off where the
    /// guest's focused view takes no text.
    pub(crate) text_input_enabled: bool,
    /// The outputs, by global name.
    pub(crate) outputs: BTreeMap<u32, outputs::Known>,
    /// What says where each output is; only for a guest whose apps are told of the monitors.
    pub(crate) output_places: Option<ZxdgOutputManagerV1>,
    /// Records the outputs' rates, scales and sizes for the subsystem's service.
    pub(crate) output_records: Box<dyn OutputRecords>,
    /// Whether the desktop's theme is dark, as last said.
    pub(crate) dark: bool,
    /// The desktop's portal is asked whether it is.
    pub(crate) follows_scheme: bool,
    pub(crate) windows: BTreeMap<i32, Window>,
    pub(crate) seat_state: seat::SeatState,
    pub(crate) looks: looks::Looks,
    pub(crate) data_state: data::DataState,
    /// The offers in every format, for a guest whose apps are desktop apps.
    pub(crate) offers: Option<offers::Offers>,
    pub(crate) xkb: Option<Keyboard>,
    pub(crate) events: Events,
    /// The serial of the user's last input, which moving a window or setting the clipboard
    /// needs.
    pub(crate) serial: u32,
    /// What each app's windows show of it, by package, for the windows that open later.
    pub(crate) app_looks: HashMap<String, AppLook>,
    /// Text for the title bars' names and the window menu; `None` without Pango.
    pub(crate) text: Option<crate::compositor::text::Text>,
    /// The window menu while it is open.
    pub(crate) menu: Option<menu::Menu>,
    /// The pictures of the windows the desktop does not show, each answered from its window's
    /// next frame.
    pub(crate) next: crate::compositor::next_frame::NextFrames,
    /// The widget windows on the desktop.
    pub(crate) widgets: widgets::Widgets,
    /// The session's interface language, for the window menu's words.
    pub(crate) language: UiLanguage,
    /// How the apps want their popups placed, by the popup's task.
    pub(crate) popup_places: BTreeMap<i32, crate::compositor::popup_place::PopupPlace>,
    /// Where each app's overlay windows lie on the desktop, by package.
    pub(crate) overlay_planes:
        HashMap<String, crate::compositor::overlay_windows::OverlayPlane>,
    /// The keyboard to touch maps of the task windows.
    pub(crate) key_maps: key_map::KeyMaps,
    /// The tasks whose windows take no input: a dialog of the system about the task is open
    /// over each ([`State::block_owners`]).
    pub(crate) blocked: HashSet<i32>,
}

/// The connection to the desktop and everything shown on it.
pub struct Desktop {
    queue: EventQueue<State>,
    pub state: State,
}

impl Desktop {
    /// Connects to the Wayland display the session names (`WAYLAND_DISPLAY`).
    pub fn connect(events: Events, setup: DesktopSetup) -> Result<Desktop, String> {
        let _ = NAMES.set(setup.names);
        let connection = Connection::connect_to_env()
            .map_err(|error| format!("cannot reach the Wayland display: {error}"))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|error| format!("the Wayland display did not list its globals: {error}"))?;
        let qh = queue.handle();
        let missing = |what: &str| format!("the Wayland display has no {what}");
        let compositor: WlCompositor = globals
            .bind(&qh, 4..=6, ())
            .map_err(|_| missing("wl_compositor"))?;
        let shm: WlShm = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| missing("wl_shm"))?;
        let wm_base: XdgWmBase = globals
            .bind(&qh, 1..=6, ())
            .map_err(|_| missing("xdg_wm_base (xdg-shell)"))?;
        let seat: Option<WlSeat> = globals.bind(&qh, 1..=8, ()).ok();
        let decorations = globals.bind(&qh, 1..=1, ()).ok();
        let data_manager = globals.bind(&qh, 1..=3, ()).ok();
        let text_input_manager = globals.bind(&qh, 1..=1, ()).ok();
        let cursor_shapes = globals.bind(&qh, 1..=1, ()).ok();
        let pointer_constraints = globals.bind(&qh, 1..=1, ()).ok();
        let relative_pointers = globals.bind(&qh, 1..=1, ()).ok();
        let tablet_manager = globals.bind(&qh, 1..=1, ()).ok();
        let icons = (setup.names.guest_model.gives_icons)
            .then(|| globals.bind(&qh, 1..=1, ()).ok())
            .flatten();
        // Version 3 says its formats one by one, for apps that are told of them, and later ones
        // in a table.
        let apps_own_buffers = setup.names.guest_model.apps_own_buffers;
        let versions = 3..=if apps_own_buffers { 3 } else { 4 };
        let dmabuf = globals.bind(&qh, versions, ()).ok();
        let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
        // Shown through the viewporter.
        let fractional_scales = (setup.names.guest_model.fractional_scales && viewporter.is_some())
            .then(|| globals.bind(&qh, 1..=1, ()).ok())
            .flatten();
        let subcompositor = globals.bind(&qh, 1..=1, ()).ok();
        let presentation = globals.bind(&qh, 1..=1, ()).ok();
        let layer_shell: Option<ZwlrLayerShellV1> = globals.bind(&qh, 1..=4, ()).ok();
        // For windows that float over the others, which no desktop app has: it takes them from the
        // desktop as any other. An X server that nothing uses is not started.
        let floats = !setup.names.guest_model.follows_windows;
        let x11 = if floats && layer_shell.is_none() {
            crate::compositor::x11_pip::X11Pip::connect(events.clone())
        } else {
            None
        };
        let output_places = (setup.names.guest_model.follows_windows)
            .then(|| globals.bind(&qh, 2..=3, ()).ok())
            .flatten();
        let xkb = Keyboard::new().ok();
        let text = match crate::compositor::text::Text::load() {
            Ok(text) => Some(text),
            Err(why) => {
                names().log(&format!(
                    "title bars show no names, and windows use the desktop's window menu: {why}"
                ));
                None
            }
        };
        let language = setup.language;
        let widgets = widgets::Widgets::new(layer_shell.is_some(), x11.is_some(), language);
        let mut state = State {
            qh: qh.clone(),
            connection: connection.clone(),
            compositor,
            shm,
            wm_base,
            decorations,
            data_manager,
            text_input_manager,
            cursor_shapes,
            pointer_constraints,
            relative_pointers,
            tablet_manager,
            dmabuf,
            viewporter,
            fractional_scales,
            activation: globals.bind(&qh, 1..=1, ()).ok(),
            icons,
            icon_side: None,
            subcompositor,
            presentation,
            presentation_clock: None,
            gpu_formats: BTreeSet::new(),
            gpu_buffers: HashMap::new(),
            dmabuf_reader: gpu::Reader::default(),
            layer_shell,
            x11,
            seat: None,
            pointer: None,
            cursor_device: None,
            keyboard: None,
            touch: None,
            data_device: None,
            text_input: None,
            text_input_enabled: false,
            outputs: BTreeMap::new(),
            output_places,
            output_records: setup.outputs,
            dark: false,
            follows_scheme: false,
            windows: BTreeMap::new(),
            seat_state: seat::SeatState::default(),
            looks: looks::Looks::default(),
            data_state: data::DataState::default(),
            offers: (setup.names.guest_model.follows_windows)
                .then(|| offers::Offers::new(globals.bind(&qh, 1..=1, ()).ok())),
            xkb,
            events,
            serial: 0,
            app_looks: HashMap::new(),
            text,
            menu: None,
            next: Default::default(),
            widgets,
            language,
            popup_places: BTreeMap::new(),
            overlay_planes: HashMap::new(),
            key_maps: key_map::KeyMaps::new(language),
            blocked: HashSet::new(),
        };
        for global in globals.contents().clone_list() {
            if global.interface == WlOutput::interface().name {
                state.add_output(globals.registry(), global.name, global.version);
            }
        }
        if let Some(seat) = seat {
            state.seat_ready(seat);
        }
        if apps_own_buffers {
            // The first app is told the formats before it draws.
            (queue.roundtrip(&mut state))
                .map_err(|error| format!("the Wayland display does not answer: {error}"))?;
        }
        Ok(Desktop { queue, state })
    }

    /// The file descriptor to wait on for the desktop's events.
    pub fn fd(&self) -> std::os::fd::RawFd {
        self.state.connection.as_fd().as_raw_fd()
    }

    /// Reads and handles whatever the desktop sent, waiting at most `timeout` (with no limit
    /// when `None`) alongside `others` (a file descriptor another thread wakes the loop with,
    /// and the loop's own watches). Returns whether each of `others` became readable.
    pub fn wait(
        &mut self,
        others: &[std::os::fd::RawFd],
        timeout: Option<Duration>,
    ) -> Result<Vec<bool>, String> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|error| format!("a Wayland event could not be handled: {error}"))?;
        self.state
            .connection
            .flush()
            .map_err(|error| format!("the Wayland display went away: {error}"))?;
        let Some(guard) = self.queue.prepare_read() else {
            return Ok(vec![false; others.len()]);
        };
        let mut fds = vec![libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        fds.extend(others.iter().map(|fd| libc::pollfd {
            fd: *fd,
            events: libc::POLLIN,
            revents: 0,
        }));
        let millis = timeout.map_or(-1, |timeout| {
            timeout.as_millis().min(i32::MAX as u128) as i32
        });
        // SAFETY: `fds.len()` valid pollfd entries.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, millis) };
        if ready > 0 && fds[0].revents & libc::POLLIN != 0 {
            let _ = guard.read();
        } else {
            drop(guard);
        }
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|error| format!("a Wayland event could not be handled: {error}"))?;
        Ok(fds[1..]
            .iter()
            .map(|fd| ready > 0 && fd.revents & libc::POLLIN != 0)
            .collect())
    }

    /// Runs what is due: key repeat, a widget's long press, and the size of a widget being
    /// resized.
    pub fn tick(&mut self, now: Instant) {
        self.state.repeat_due(now);
        self.state.widget_tick(now);
        self.state.key_map_tick(now);
    }

    /// When the loop must run [`Desktop::tick`] next if no event comes first: a key map's
    /// step (a swipe's step, a repeat's tap, a note's end), a held key's next repeat, and while
    /// a widget is being pressed or resized, the widget desk's next look. `None` while nothing
    /// waits for a time.
    pub fn next_due(&self) -> Option<Instant> {
        let mut due = self.state.key_map_due();
        crate::compositor::manager_looks::earliest(&mut due, self.state.repeat_next());
        crate::compositor::manager_looks::earliest(&mut due, self.state.widgets_next());
        due
    }

    /// Sends the requests made since the last flush.
    pub fn flush(&mut self) {
        let _ = self.state.connection.flush();
    }
}

impl State {
    /// What `each` makes of every task window, in task order.
    pub fn task_windows<T>(&self, mut each: impl FnMut(i32, &Window) -> T) -> Vec<T> {
        self.windows
            .iter()
            .map(|(task_id, window)| each(*task_id, window))
            .collect()
    }

    pub(crate) fn report(&self, report: FromHost) {
        self.events.send(Event::Report(report));
    }

    pub(crate) fn input(&self, input: impl Into<InputEvent>) {
        let input = input.into();
        // The window of a task a dialog of the system is about is modal to that dialog: none
        // of its input reaches the app until the dialog goes.
        if self.blocked.contains(&input.task_id()) {
            return;
        }
        self.events.send(Event::Input(input));
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore wayland_client::protocol::wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore WpFractionalScaleManagerV1);
delegate_noop!(State: ignore ZxdgDecorationManagerV1);
delegate_noop!(State: ignore WlDataDeviceManager);
delegate_noop!(State: ignore ZwpTextInputManagerV3);
delegate_noop!(State: ignore WpCursorShapeManagerV1);
delegate_noop!(State: ignore WpCursorShapeDeviceV1);
delegate_noop!(State: ignore ZwpTabletManagerV2);

impl Dispatch<WlBuffer, Arc<AtomicBool>> for State {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
}

/// The task a surface shows, from the user data it was made with.
pub(crate) fn task_of(surface: &WlSurface) -> Option<i32> {
    surface.data::<i32>().copied()
}
