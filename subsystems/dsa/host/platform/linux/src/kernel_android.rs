//! A user's Android, whose kernel is a program of this host (`kernel_process` in the
//! configuration): what each start boots, and what the service serves it.
//!
//! The service runs as root and the kernel as the user whose Android it is, so what is the
//! user's (their disk, the files of a start, the folders their own programs listen in) is made
//! with the user's rights. The sockets the service itself listens at are in a folder of the
//! user's in the service's own runtime folder ([`service_links`]); those of the user's other
//! programs, the renderer and the print dialog, are in the user's own ([`user_links`]). No
//! program relays anything between the kernel and any of them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dsa_host_core::adb_links::AdbLinks;
use dsa_host_core::backup::FileAccess;
use dsa_host_core::boot_signs::BootWords;
use dsa_host_core::data_reset::{TemplateDataDisk, UserDataReset};
use dsa_host_core::device_identity::{BootIdentity, FileDeviceIdentities, ImageBuild};
use dsa_host_core::device_names as device;
use dsa_host_core::direct_mapped_disk::worker::DirectMappedImages;
use dsa_host_core::file_share::ShareHost;
use dsa_host_core::handshake::ControlHandshake;
use dsa_host_core::host_api::UserAndroid;
use dsa_host_core::host_config::HostConfigFile;
use dsa_host_core::hosted_boot::{DATA_FILE, VERSION_EXTENSION};
use dsa_host_core::image_files::{GuestArch, ImageRulesOwned};
use dsa_host_core::input_trace::guest_traces_input;
use dsa_host_core::kernel_boot::{prepare_data_disk, sparse_already, HostedBoot};
use dsa_host_core::power::PowerHub;
use dsa_host_core::session::Session;
use dsa_host_core::update::restart::ImageRestart;
use dsa_host_core::update::service::Updates;
use dsa_host_core::verified_boot::Verifier;
use dsa_host_core::window_manager::WindowManagerKeeper;
use dsa_host_unix::kernel_link::{place, KernelLinkListener};
use dsa_host_unix::kernel_process::{
    links, names, with_rights, KernelBoot, KernelLauncher, KernelSetup, KernelShares, APP_AUDIO,
    KERNEL_MEMORY, LISTENING_PORTS, PIECES, SERVICE_DEVICES,
};
use dsa_host_unix::log_reader::LogReaderPlace;
use dsa_host_unix::paths::volume_bytes;
use dsa_host_unix::users::is_root;
use dsa_transport::Listener;
use dsx_kernel::links::Keeper;
use dsx_memory::host_facts::HostFacts;

use crate::config::{HostConfig, KernelProcess};
use crate::devices::file_share::UserFolders;
use crate::service::{
    approve_root, as_user_android, configured_files, follow_monitors, host_paths, settings_store,
    trace_clocks, ProcFacts,
};
use crate::shell::desktop_entry::{app_id, Folders};
use crate::users::{uid_of, Account};

/// What this host tells the user about a late boot that no other host would.
const BOOT_WORDS: BootWords<'static> = BootWords {
    renderer_note: "The renderer (dsa-gfx) is started by DSA's window manager (dsa-compositor), \
                    which must run in your desktop session.",
    start_over: "run `dsa stop` and move",
};

/// The folder of the service's sockets for the Android of the user `uid`, beside the socket of
/// the local API.
pub fn service_links(config: &HostConfig, uid: u32) -> PathBuf {
    let runtime = config.socket.parent().unwrap_or(Path::new("/run/dsa"));
    runtime.join("kernel").join(uid.to_string())
}

/// The folder where the programs of the user `uid` listen for their Android's kernel. The service
/// and those programs both find it from the account, not from a variable of the user's session.
pub fn user_links(uid: u32) -> Result<PathBuf, String> {
    use dsa_host_core::host_paths::HostPaths;
    Ok(host_paths().user_tmp(&format!("uid:{uid}"))?.join("links"))
}

/// [`user_links`] of the user this program runs as.
pub fn own_links() -> Result<PathBuf, String> {
    // SAFETY: no preconditions.
    user_links(unsafe { libc::geteuid() })
}

/// Makes the folder of the service's sockets for `account`: the user's own, whose kernel makes
/// its sockets there too, and nobody else's, in one that every user may pass through.
fn make_service_links(folder: &Path, account: &Account) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let failed = |why| format!("making {}: {why}", folder.display());
    let mode = std::fs::Permissions::from_mode;
    if let Some(all) = folder.parent() {
        std::fs::create_dir_all(all).map_err(failed)?;
        std::fs::set_permissions(all, mode(0o755)).map_err(failed)?;
    }
    match std::fs::create_dir(folder) {
        Err(why) if why.kind() != std::io::ErrorKind::AlreadyExists => return Err(failed(why)),
        _ => {}
    }
    std::fs::set_permissions(folder, mode(0o700)).map_err(failed)?;
    account.own(folder)
}

/// Work on the files of `folders`' user, with that user's rights.
pub(crate) fn rights_of(folders: &Arc<UserFolders>) -> FileAccess {
    let folders = Arc::clone(folders);
    Arc::new(move |work: &mut dyn FnMut()| folders.as_user(work))
}

pub(crate) fn folders_of(uid: u32) -> Result<Arc<UserFolders>, String> {
    UserFolders::for_uid(uid)
        .map(Arc::new)
        .map_err(|why| format!("the folders of user {uid}: {why}"))
}

/// The user's Android: its kernel's launcher and its session, with everything the service
/// serves it.
pub(crate) fn create(
    config: &HostConfig,
    build: &str,
    user: &str,
    updates: Option<&Updates>,
    power: Option<&PowerHub>,
    images: &Arc<DirectMappedImages>,
) -> Result<Arc<dyn UserAndroid>, String> {
    let process = config.kernel_process()?;
    let uid = uid_of(user)?;
    let account = Account::of_uid(uid)?;
    let files = configured_files(config, user)?;
    let store = settings_store(config);
    let folders = folders_of(uid)?;
    let access = rights_of(&folders);
    let removed = with_rights(Some(&access), || {
        let leftovers = crate::vm_leftovers::of_user(&files);
        Ok(dsa_host_core::vm_leftovers::remove(leftovers))
    });
    match removed {
        Ok(notes) => notes.iter().for_each(|note| eprintln!("{user}: {note}")),
        Err(why) => eprintln!("{user}: what only Android's VM used stays: {why}"),
    }
    // The kernel runs as the user: only a service that runs as another account names it, and
    // only such a one is known to the kernel as the host's service.
    let by_service = is_root() && uid != 0;

    let image_restart = Arc::<ImageRestart>::default();
    // Which apps wait for a part of the image, whom the session tells of.
    let waiting = Arc::<dsa_host_core::notices::WaitingApps>::default();
    let next_boot = Arc::new(HostedBoot {
        id: user.to_owned(),
        host_user: uid.to_string(),
        next: Default::default(),
        waiting: Arc::clone(&waiting),
        store: updates.map(|updates| Arc::clone(&updates.store)),
        image_restart: Arc::clone(&image_restart),
        configured: config.image_dir.clone(),
        rules: image_rules(config, process),
        images: Arc::clone(images),
        // The hashes of the image's files, kept in the machine's folder, which only the service
        // writes, so each is made once per file.
        verifier: Verifier::built_in(Some(
            (config.machine_dir.join("verified-boot")).join(format!("{uid}.json")),
        )),
        user_disks: files.kernel_disk.clone(),
        addon_disk: crate::service::addon_disk(config, user)?,
        data_disk_size_gb: config.data_disk_size_gb,
        make_sparse: sparse_already,
        volume_bytes,
    });
    let get_ready = {
        let (boot, access) = (Arc::clone(&next_boot), Arc::clone(&access));
        Box::new(move |change| boot.get_ready(Some(&access), change))
    };
    eprintln!("{}", next_boot.verifier.describe_key());
    // What this computer says it is, with what the user chose, read at each start.
    let identity = BootIdentity::new(
        Arc::new(FileDeviceIdentities::new(config.settings_dir())),
        user,
        Arc::new(crate::computer_identity::read),
    );
    let user_links = user_links(uid)?;
    let programs = Folders::of_user(None, Some(account.home.clone()))
        .ok_or_else(|| format!("{user} has no folder for their apps' icons"))?
        .theme_icons;
    let trace_on = Arc::new(AtomicBool::new(false));
    let boot = {
        let (identity, store) = (Arc::clone(&identity), Arc::clone(&store));
        let (traced, access) = (Arc::clone(&trace_on), Arc::clone(&access));
        let (owner, home) = (user.to_owned(), account.home.clone());
        let run_dir = files.run_dir.clone();
        let in_session = crate::devices::settings::languages_of(account.clone());
        // What the kernel looks into has to be there when its container is made.
        let theirs = [user_links.clone(), programs.clone()];
        Box::new(move || {
            with_rights(Some(&access), || {
                (theirs.iter()).try_for_each(|folder| {
                    std::fs::create_dir_all(folder)
                        .map_err(|why| format!("creating {}: {why}", folder.display()))
                })
            })?;
            let image = next_boot.boot_as(Some(&access))?;
            let initrd =
                (image.initrd.clone()).ok_or_else(dsa_host_core::start_failure::no_initrd)?;
            let dir = initrd.parent().map(Path::to_path_buf).unwrap_or_default();
            // The guest sees this computer's memory and processors as its own: the kernel takes
            // pages from the host only as Android uses them, so all of it is offered unless the user set
            // a limit.
            let memory_kb = ProcFacts.physical_memory_kb().unwrap_or(0);
            let memory_mb =
                dsa_host_core::kernel_launch::user_memory_mb(&*store, &owner, memory_kb);
            // Every app starts at the density of the user's main monitor, so the windows that open
            // there ask for no other, and the display holds a window on any monitor. The user's
            // window manager records them.
            let cmdline = crate::monitors::with_boot_display(&image.cmdline, &run_dir);
            traced.store(guest_traces_input(&cmdline), Ordering::Relaxed);
            let bootconfig = image.bootconfig
                + &dsa_host_core::bootconfig::for_boot(
                    &*store,
                    &owner,
                    Some(dir.as_path()),
                    &image.addons,
                    &ProcFacts,
                    &in_session,
                )
                + &with_rights(Some(&access), || {
                    let files = dsa_host_core::adb_keys::key_files(&home, None);
                    Ok(dsa_host_core::adb_keys::bootconfig(&files))
                })?;
            Ok(KernelBoot {
                kernel: image.kernel,
                initrd,
                cmdline,
                version: image.version,
                memory_mb,
                processors: u32::try_from(dsx_kernel::processors::count()).unwrap_or(u32::MAX),
                folders: image.folders,
                bootconfig,
                coming: image.coming,
                properties: Some(
                    identity.boot_properties(ImageBuild::from_image_dir(&dir).as_ref()),
                ),
            })
        })
    };

    let served = service_links(config, uid);
    make_service_links(&served, &account)?;
    let sensor_buffers = crate::sensor_buffers::socket_beside(&config.socket);
    let mut device_names = names(&served);
    device_names.extend([
        (
            "--sound-name",
            dsa_host_core::app_audio::SHARED_LABEL.to_owned(),
        ),
        (
            "--sound-identity",
            crate::root_approval::ICON_NAME.to_owned(),
        ),
        ("--app-prefix", app_id("")),
        ("--app-programs", programs.display().to_string()),
        ("--sensor-buffers", sensor_buffers.display().to_string()),
    ]);
    let shares = KernelShares::new(folders);
    let launcher = KernelLauncher::new(
        KernelSetup {
            id: user.to_owned(),
            account: by_service.then(|| account.name.clone()),
            program: process.program.clone(),
            console_log: files.console_log.clone(),
            words: BOOT_WORDS,
            boot_dir: files.run_dir.join("boot"),
            links: links(
                &served,
                by_service,
                |device, _| place(&user_links, device),
                &user_links,
            ),
            link_folders: vec![served.clone(), user_links.clone()],
            names: device_names,
            log_reader: LogReaderPlace {
                folder: served.clone(),
                // As for the service's own sockets above.
                keeper: match by_service {
                    true => Keeper::Service,
                    false => Keeper::User,
                },
            },
            reads: vec![programs],
            sockets: vec![sensor_buffers],
            as_user: Some(Arc::clone(&access)),
        },
        boot,
    )
    .with_shares(shares.clone())
    .with_pieces(place(&served, PIECES), by_service)
    .with_get_ready(get_ready)
    .with_data_disk_key({
        let keys = crate::host_services::root_keys(&config.settings_dir(), &account);
        Box::new(move || {
            let root = dsa_host_core::keymint_root::root_key(&keys)?;
            Ok(dsa_host_core::data_disk::data_disk_key(&root))
        })
    });
    let launcher = match config.window_manager.clone().filter(|c| !c.is_empty()) {
        Some(command) => {
            let keeper = WindowManagerKeeper::new(
                crate::window_manager::CommandWindowManager::new(account.clone(), command),
                dsa_host_core::IDENTITY,
            );
            launcher.with_prerequisite(Box::new(keeper))
        }
        None => launcher,
    };

    // The service's sockets, which take the connections of the running kernel alone. Each file is
    // the user's, whose kernel connects to it, while its other end is known as the service's.
    let (kernel, orders) = (launcher.kernel_process(), launcher.orders());
    let log_signs = launcher.log_signs();
    let mut listeners: HashMap<&str, Box<dyn Listener>> = HashMap::new();
    for (name, form) in SERVICE_DEVICES {
        let listener = with_rights(Some(&access), || {
            KernelLinkListener::bind(&place(&served, name), form, kernel.clone())
                .map_err(|why| format!("Android's {name} cannot be served: {why}"))
        })?;
        listeners.insert(name, Box::new(listener));
    }
    let mut take = |name: &str| {
        (listeners.remove(name)).expect("every device of the service has its listener")
    };

    let session_config = config.session_config();
    let handshake = ControlHandshake::new(build, session_config.connect_timeout);
    let session = Session::new(launcher, take(device::CONTROL), handshake, session_config);
    session.serve_log_port(take(device::LOG), build);
    // The shells of the user's terminal, each on a connection of its own.
    session.serve_shells(take(device::SHELL), build);
    session.tells_of(&waiting);
    // The computer's name becomes the guest's device name.
    session.set_device_name_source(Arc::new(move || identity.device_name()));
    crate::host_services::serve(
        &session,
        &account,
        take(device::KEYMINT),
        build,
        user,
        &config.settings_dir(),
    )?;
    // adb's connections come from the guest, as the kernel opens them for developer mode.
    let adb = AdbLinks::start(take(device::ADB))
        .map_err(|why| format!("adb's connections cannot be taken: {why}"))?;
    session.set_adb_connect(Arc::new(move |_| adb.take(Duration::from_secs(5))));
    // The user's adb key as it is when adb connects: adb may have made it since Android started.
    session.set_adb_key(crate::adb_discovery::adb_key_of(
        &account.home,
        Arc::clone(&access),
    ));
    // Developer mode's port is attached to the user's own adb server, and advertised over mDNS on
    // the loopback address, so adb finds it without `adb connect`.
    session.set_adb_server(crate::adb_discovery::adb_server_of(uid));
    session.set_adb_server_starts(crate::adb_discovery::adb_server_starts_of(
        account.home.clone(),
        Arc::clone(&access),
    ));
    session.set_adb_advertise(crate::adb_discovery::advertiser());
    // The user's folders are the kernel's own, used with the user's rights while they share them:
    // no file server is in between.
    session.share_through_the_kernel(
        dsa_host_core::file_share::LOCATION.to_owned(),
        Arc::new(move |sharing| shares.follow(sharing)),
    );
    // Its apps' connections are this computer's own, so Android shows them the same one.
    if let Err(why) = session.follow_host_connection(user) {
        eprintln!("{user}: Android cannot show this computer's connection: {why}");
    }
    // The kernel's process plays each app's sound as that app, and hears from here which app each
    // output plays.
    session.serve_app_audio_player(take(APP_AUDIO), build);
    // The network page shows where Android's apps listen, which the kernel's process says.
    session.serve_listening_ports(take(LISTENING_PORTS), build);
    // It says too, when the user's memory is counted, what Android's memory is.
    session.serve_kernel_memory(take(KERNEL_MEMORY), build, user);
    trace_clocks(&session, user, trace_on);
    approve_root(&session, config, user, &account, &store)?;
    // How fast Android works follows its power HAL's hints and the user's input: the kernel's
    // process hears each change, and has the host treat Android's processes so.
    let hints = session.watch_power_hints();
    let hint_user = user.to_owned();
    if let Err(error) = std::thread::Builder::new()
        .name("dsa-guest-power".into())
        .spawn(move || {
            dsa_host_core::power_hints::follow(hints, &hint_user, |wanted| {
                orders.work(wanted.into())
            })
        })
    {
        eprintln!("{user}: power: cannot follow Android's power hints: {error}");
    }
    // A computer that cannot run Android's programs says so before the first start is refused.
    if let Some(why) = dsa_host_unix::kernel_process::cannot_run() {
        session.report_host_unready(&why);
    }
    let session = Arc::new(session);
    // What Android's log shows while it boots, for the reason of a boot that is late.
    let watched = Arc::downgrade(&session);
    if let Err(error) = std::thread::Builder::new()
        .name("dsa-boot-signs".into())
        .spawn(move || dsa_host_core::boot_signs::watch_boot_signs(watched, log_signs))
    {
        eprintln!("{user}: guest log: cannot read Android's boot for its problems: {error}");
    }
    if let Some(power) = power {
        power.attach(&session);
    }
    follow_monitors(&session, user);
    Ok(as_user_android(session, updates, image_restart))
}

/// What a start reads from an image folder: the kernel is this host's own, and the system disk is
/// the one the copies are made from.
fn image_rules(config: &HostConfig, process: &KernelProcess) -> ImageRulesOwned {
    ImageRulesOwned {
        kernel: process.kernel.clone(),
        disk_extensions: vec!["vhdx".into(), "img".into()],
        arch: Some(GuestArch::HOST),
        extra_cmdline: config.kernel_cmdline.clone(),
    }
}

/// Puts an empty disk in place of a user's, the way a new user's is made: the kernel makes its file
/// system at the next start.
pub(crate) struct DataReset {
    config: HostConfig,
}

impl DataReset {
    pub(crate) fn new(config: &HostConfig) -> DataReset {
        DataReset {
            config: config.clone(),
        }
    }
}

impl UserDataReset for DataReset {
    fn replace_disk(&self, user: &str) -> Result<(), String> {
        let folder = configured_files(&self.config, user)?.kernel_disk;
        let size_gb = self.config.data_disk_size_gb;
        let access = rights_of(&folders_of(uid_of(user)?)?);
        with_rights(Some(&access), || {
            // What the disk's files held is beside it, and goes with it.
            if folder.is_dir() {
                dsa_host_core::hosted_boot::erase_user_disk(&folder)?;
            }
            std::fs::create_dir_all(&folder)
                .map_err(|why| format!("creating {}: {why}", folder.display()))?;
            let (disk, made_in) = (folder.join(DATA_FILE), folder.clone());
            TemplateDataDisk::new(
                Box::new(move |_: &str| Ok(disk.clone())),
                Box::new(move |disk: &Path| {
                    let volume = volume_bytes(disk)?;
                    prepare_data_disk(&made_in, size_gb, volume, sparse_already).map(|_| ())
                }),
            )
            .with_beside(VERSION_EXTENSION)
            .replace_disk(user)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(json: &str) -> HostConfig {
        HostConfig::parse(json).unwrap()
    }

    #[test]
    fn fr48_each_users_kernel_reaches_the_service_in_a_folder_of_that_user() {
        let config = config(r#"{ "image_dir": "/a", "socket": "/run/dsa/host.sock" }"#);
        assert_eq!(
            service_links(&config, 1000),
            Path::new("/run/dsa/kernel/1000")
        );
        assert_ne!(service_links(&config, 1000), service_links(&config, 1001));
    }

    #[test]
    fn fr48_the_service_and_the_users_programs_find_the_same_folder() {
        // SAFETY: no preconditions.
        let uid = unsafe { libc::geteuid() };
        let links = own_links().unwrap();
        assert_eq!(links, user_links(uid).unwrap());
        assert!(links.starts_with(Account::of_uid(uid).unwrap().home));
    }

    #[test]
    fn fr48_the_folder_of_the_services_sockets_is_the_users_alone() {
        use std::os::unix::fs::MetadataExt;
        let root = std::env::temp_dir().join(format!("dsa-kernel-links-{}", std::process::id()));
        let folder = root.join("kernel").join("1");
        let account = Account::current().unwrap();
        // Again for a service that starts anew.
        for _ in 0..2 {
            make_service_links(&folder, &account).unwrap();
            let made = std::fs::metadata(&folder).unwrap();
            assert_eq!((made.mode() & 0o777, made.uid()), (0o700, account.uid));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn fr48_the_kernel_is_the_hosts_own_and_never_the_images() {
        let config = config(
            r#"{ "image_dir": "/a", "kernel_cmdline": "more=1",
                 "kernel_process": { "program": "/p/dsa-kernel", "kernel": "/k/Image" } }"#,
        );
        let rules = image_rules(&config, config.kernel_process.as_ref().unwrap());
        assert_eq!(rules.kernel, Path::new("/k/Image"));
        assert_eq!(rules.extra_cmdline, "more=1");
    }
}
