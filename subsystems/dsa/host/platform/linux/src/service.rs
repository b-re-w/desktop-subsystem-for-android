//! The DSA service on Linux: the local API on a Unix socket, and one Android VM per user
//! behind it.
//!
//! `dsa-hostd` runs this as a systemd system service (`dsa-hostd.service`). Each caller's
//! user ID, as the kernel reports it for the socket connection, picks the VM: the first
//! request of a user creates their disk and their session, and every later one reaches the
//! same session. The service runs as root so it can serve the vsock ports every guest shares
//! and make a user's LAN link; each user's crosvm, passt and files are the user's own.
//!
//! With `images_dir`, every VM boots the image the update store calls current, and with
//! `update` a background thread checks the signed release list and downloads new images. The
//! next start of a user's Android boots a new image on trial and goes back to the previous
//! one when it does not finish booting. DSA itself is updated by the system's package manager.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dsa_host_core::addon_disk::{AddonDisk, Format};
use dsa_host_core::android_api::AndroidService;
use dsa_host_core::android_settings::AndroidOptionsOf;
use dsa_host_core::backup::FileAccess;
use dsa_host_core::boot_signs::{watch_boot_signs, BootSigns};
use dsa_host_core::clock_trace::{ClockTrace, HostClock};
use dsa_host_core::data_reset::TemplateDataDisk;
use dsa_host_core::device_identity::{BootIdentity, FileDeviceIdentities, ImageBuild};
use dsa_host_core::diagnostics::HostFile;
use dsa_host_core::direct_mapped_disk::{DirectMappedImages, Store};
use dsa_host_core::file_share::ShareHost;
use dsa_host_core::handshake::ControlHandshake;
use dsa_host_core::host_api::{NetworkStatus, PerUser, ServiceFacts, UserAndroid, UserGuests};
use dsa_host_core::host_config::{service_file_settings, updates_config, HostConfigFile};
use dsa_host_core::host_paths::HostPaths;
use dsa_host_core::input_trace::guest_traces_input;
use dsa_host_core::memory::{log_memory, HostMemory};
use dsa_host_core::power::PowerHub;
use dsa_host_core::root_approval::RootApproval;
use dsa_host_core::session::Session;
use dsa_host_core::settings::SettingsStore;
use dsa_host_core::update::current::{current_image, CurrentImage};
use dsa_host_core::update::service::{
    follow_waiting_image, open_updates_or_disable, run_update_checks, StoreVersions, UpdateCheck,
    Updates, UpdatingAndroid,
};
use dsa_host_core::update::web;
use dsa_host_core::window_manager::WindowManagerKeeper;
use dsa_host_unix::paths::{Layout, UnixHostPaths};
use dsa_host_unix::socket::UnixLocalListener;
use dsa_host_vm::boot::{BootPlanner, MemoryInputs};
use dsa_host_vm::vm_memory::GrowthCeiling;
use dsa_transport::Stop;

use crate::config::HostConfig;
use crate::crosvm::guest_cid;
use crate::devices::file_share::UserFolders;
use crate::image::{ImageFiles, UserDisks};
use crate::launcher::{BootPlan, LauncherSetup, LinuxVmLauncher, SharedNetworkStatus};
use crate::users::{uid_of, Account};
use crate::vsock::{connect_stream, VsockHub};
pub use dsx_memory::host_facts::host::ProcFacts;

/// The host's monotonic clock, for the clock lines.
struct MonotonicClock;

impl HostClock for MonotonicClock {
    fn now(&self) -> Duration {
        // SAFETY: timespec is plain data that clock_gettime fills in.
        let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
        // SAFETY: a valid clock and a timespec to write.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    }
}

/// Where each user's files are.
pub fn host_paths() -> UnixHostPaths {
    UnixHostPaths::standard(
        Layout::Linux,
        Box::new(|user: &str| -> Result<PathBuf, String> {
            Ok(Account::of_uid(uid_of(user)?)?.home)
        }),
    )
}

/// The user's Android disk in their data folder `root`: the qcow2 disk an earlier DSA made, when
/// they have one, else the raw disk DSA makes now.
pub fn user_disk(root: &Path) -> PathBuf {
    let earlier = root.join("data.qcow2");
    if earlier.exists() {
        earlier
    } else {
        root.join("data.img")
    }
}

/// The folder in a user's DSA folder that holds the disk of an Android whose kernel is a program
/// of this host.
const KERNEL_DISK: &str = "kernel-disk";

const ADDON_DISK: &str = "addons.img";

/// The largest add-on disk of an earlier DSA that is taken over. The user could have put any
/// file in its place, and the machine's folder is not theirs to fill.
const EARLIER_ADDONS_MAX: u64 = 8 << 30;

/// The files of one user's Android.
pub struct UserFiles {
    pub data_disk: PathBuf,
    pub pstore_disk: PathBuf,
    /// Where an earlier DSA kept the disk of the add-ons the user installed ([`addon_disk`]).
    pub earlier_addon_disk: PathBuf,
    /// The folder of the user's disk, where Android's kernel is a program of this host.
    pub kernel_disk: PathBuf,
    /// The disk the guest's zram writes its coldest pages to, made new at each start.
    pub zram_disk: PathBuf,
    pub console_log: PathBuf,
    pub run_dir: PathBuf,
}

impl UserFiles {
    pub fn of(paths: &dyn HostPaths, user: &str) -> Result<UserFiles, String> {
        let root = paths.user_data(user)?;
        Ok(UserFiles {
            data_disk: user_disk(&root),
            pstore_disk: root.join("pstore.img"),
            earlier_addon_disk: root.join(ADDON_DISK),
            kernel_disk: root.join(KERNEL_DISK),
            zram_disk: root.join("zram-backing.img"),
            console_log: paths.user_logs(user)?.join("android-console.log"),
            run_dir: paths.user_tmp(user)?,
        })
    }
}

/// The disk of the add-ons `user` installed, which their Android only reads. The service writes
/// it, so it is in the machine's folder and not in one of the user's, where a link they made could
/// lead the service's writing anywhere. It has a folder of its own, the only one a kernel that is
/// a program of this host is let into for it. A disk an earlier DSA kept in the user's folder is
/// moved here once.
pub(crate) fn addon_disk(config: &HostConfig, user: &str) -> Result<AddonDisk, String> {
    let uid = uid_of(user)?;
    let folder = config.machine_dir.join("addons").join(uid.to_string());
    let disk = AddonDisk::new(folder.join(ADDON_DISK), Format::Raw);
    let earlier = AddonDisk::new(
        UserFiles::of(&host_paths(), user)?.earlier_addon_disk,
        Format::Raw,
    );
    static MOVING: Mutex<()> = Mutex::new(());
    let _moving = MOVING.lock().unwrap_or_else(|e| e.into_inner());
    let theirs =
        UserFolders::for_uid(uid).map_err(|why| format!("the folders of {user}: {why}"))?;
    let (mut left, mut failed) = (false, false);
    for (from, to, pending) in [
        (earlier.path().to_owned(), disk.path().to_owned(), false),
        (earlier.pending_path(), disk.pending_path(), true),
    ] {
        match take_over(&theirs, &from, &disk, &to, pending) {
            Ok(false) => {}
            Ok(true) => {
                eprintln!("add-ons: moved {} to {}", from.display(), to.display());
                left = true;
            }
            Err(why) => {
                eprintln!(
                    "add-ons: {} is not moved, and Android starts without the add-ons on it: {why}",
                    from.display()
                );
                failed = true;
            }
        }
    }
    if left && !failed {
        // What was beside them: the digests, and a disk that was never finished.
        theirs.as_user(&mut || earlier.delete())?;
    }
    Ok(disk)
}

/// Moves the disk at `from`, which is opened and removed with the rights of the user it is of, to
/// `to`, a place of `disk`. A disk that is there already wins. Whether there was one to move.
fn take_over(
    theirs: &dyn ShareHost,
    from: &Path,
    disk: &AddonDisk,
    to: &Path,
    pending: bool,
) -> Result<bool, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut opened = None;
    theirs.as_user(&mut || {
        // What is there may be anything, and opening a pipe would wait for its other end.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(from);
        opened = Some(file.and_then(|file| Ok((file.metadata()?, file))));
    })?;
    let (about, file) = match opened {
        Some(Ok(opened)) => opened,
        Some(Err(why)) if why.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Some(Err(why)) => return Err(why.to_string()),
        None => return Err("it was not opened".to_owned()),
    };
    if !about.is_file() || about.len() > EARLIER_ADDONS_MAX {
        return Err("it is no add-on disk".to_owned());
    }
    if !to.exists() {
        disk.take_over(&mut std::io::Read::take(file, EARLIER_ADDONS_MAX), pending)?;
    }
    let mut removed = Ok(());
    theirs.as_user(&mut || removed = std::fs::remove_file(from))?;
    removed.map_err(|why| format!("the earlier one stays: {why}"))?;
    Ok(true)
}

/// The files of `user`'s Android under `config`, whose data disk a boot check may name.
pub(crate) fn configured_files(config: &HostConfig, user: &str) -> Result<UserFiles, String> {
    let mut files = UserFiles::of(&host_paths(), user)?;
    if let Some(disk) = &config.test_data_disk {
        files.data_disk = disk.clone();
        files.kernel_disk = disk.with_file_name(KERNEL_DISK);
    }
    Ok(files)
}

pub(crate) fn settings_store(config: &HostConfig) -> Arc<dyn SettingsStore> {
    dsa_host_core::host_config::settings_store(config.settings_dir(), None, None)
}

/// The service's settings: a computer whose settings record no release channel yet starts on
/// the channel of the repository entry the package wrote (else the one this version was
/// published on), and records it now so upgrades keep it; from then on the entries follow
/// the setting.
fn service_settings_store(config: &HostConfig, build: &str) -> Arc<dyn SettingsStore> {
    use crate::package_updates::{ChannelFollowingSettings, RepositoryEntries};
    use dsa_host_core::update::program::ReleaseChannel;
    let entries = RepositoryEntries::system();
    let first = entries
        .channel()
        .unwrap_or_else(|| ReleaseChannel::of_version(crate::VERSION));
    let files = service_file_settings(config.settings_dir(), first, None, build);
    let store = ChannelFollowingSettings::new(Arc::new(files), entries);
    match store.bring_entries_in_line() {
        Ok(changed) => {
            for path in changed {
                eprintln!(
                    "{build}: {} now follows the chosen release channel",
                    path.display()
                );
            }
        }
        Err(why) => eprintln!("{build}: {why}"),
    }
    Arc::new(store)
}

/// Starts the maker of direct-mapped system disks when Android's kernel is a program of this host,
/// which boots from them alone, or a VM's direct-mapped mode is on: it keeps the uncompressed copy
/// of the current image's system disk in `direct-mapped` in the machine's folder, made in the
/// background after the image was installed or downloaded and checked. The folder is the service's (root's when it runs as root) and its files are
/// readable by every user, whose kernel or crosvm maps them read only.
fn start_direct_mapped(
    config: &HostConfig,
    updates: Option<&Updates>,
    build: &str,
) -> Option<Arc<DirectMappedImages>> {
    if !config.direct_mapped_images && config.kernel_process.is_none() {
        return None;
    }
    let store = open_system_disks(config, build);
    let (config, updates, log_build) = (config.clone(), updates.cloned(), build.to_string());
    Some(DirectMappedImages::start(
        store,
        Box::new(move || {
            let CurrentImage { dir, version, .. } = current_image(
                updates.as_ref().map(|u| u.store.as_ref()),
                config.image_dir.as_deref(),
            )
            .ok()?;
            let version = version
                .or_else(|| dsa_host_core::direct_mapped_disk::worker::image_version(&dir))?;
            Some((version, dir))
        }),
        Box::new(lower_this_thread),
        Arc::new(move |line: &str| eprintln!("{log_build}: {line}")),
    ))
}

/// The uncompressed system disks, in the machine's folder.
fn open_system_disks(config: &HostConfig, build: &str) -> Store {
    let folder = config.machine_dir.join("direct-mapped");
    if let Err(why) = std::fs::create_dir_all(&folder) {
        eprintln!(
            "{build}: direct-mapped: creating {}: {why}",
            folder.display()
        );
    }
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755));
    }
    Store::raw(folder)
}

/// Makes the system disk of the image the installed package brought, before the service is started
/// with it (`dsa_host_core::direct_mapped_disk::worker::ready_installed_image`).
pub fn ready_image(config: &HostConfig, build: &str) -> Result<(), String> {
    let (Some(root), Some(image), Some(_)) = (
        &config.images_dir,
        &config.first_image,
        &config.kernel_process,
    ) else {
        return Ok(());
    };
    dsa_host_core::direct_mapped_disk::worker::ready_installed_image(
        &open_system_disks(config, build),
        root,
        image,
        &|line: &str| eprintln!("{build}: {line}"),
    )
}

/// Checks the raw copy of the current image's system disk byte by byte, in the background at
/// the lowest priority: one that changed while the service was not running is removed, and the
/// next boot makes it again from the image's checked VHDX.
fn check_raw_system_disk(config: &HostConfig, updates: Option<&Updates>, build: &str) {
    let label = build.to_string();
    let (config, updates, build) = (config.clone(), updates.cloned(), build.to_string());
    let spawned = thread::Builder::new()
        .name("dsa-check-system-disk".into())
        .spawn(move || {
            if let Err(why) = lower_this_thread() {
                eprintln!("{build}: checking the raw system disk at normal priority: {why}");
            }
            let Ok(CurrentImage { dir, .. }) = current_image(
                updates.as_ref().map(|u| u.store.as_ref()),
                config.image_dir.as_deref(),
            ) else {
                return;
            };
            dsa_host_vm::disk::raw_copy::verify_raw_copy_logged(
                &dir.join("system.img"),
                &dir.join("system.vhdx"),
                &dir,
                &build,
            );
        });
    if let Err(why) = spawned {
        eprintln!("{label}: the raw system disk is not checked: {why}");
    }
}

/// Takes the calling thread to the lowest CPU priority (nice 19) and the idle I/O class, for
/// as long as it runs.
fn lower_this_thread() -> Result<(), String> {
    // SAFETY: plain system calls on the calling thread (0 names it for both).
    unsafe {
        if libc::setpriority(libc::PRIO_PROCESS, 0, 19) != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // ioprio_set(IOPRIO_WHO_PROCESS, this thread, IOPRIO_CLASS_IDLE << 13).
        let (who, this, idle): (libc::c_long, libc::c_long, libc::c_long) = (1, 0, 3 << 13);
        if libc::syscall(libc::SYS_ioprio_set, who, this, idle) != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}

fn vm_cid(vm_id: &str) -> std::io::Result<u32> {
    vm_id.parse().map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{vm_id} is not a VM's vsock address"),
        )
    })
}

/// The user's Android: their disk, VM and session, created on their first request.
pub fn create_user_android(
    config: &HostConfig,
    build: &str,
    user: &str,
    updates: Option<&Updates>,
    power: Option<&PowerHub>,
    network_status: SharedNetworkStatus,
    direct_mapped: Option<&Arc<DirectMappedImages>>,
) -> Result<Arc<dyn UserAndroid>, String> {
    if let Some(process) = &config.kernel_process {
        return crate::kernel_android::create(
            config,
            process,
            build,
            user,
            updates,
            power,
            direct_mapped,
        );
    }
    let uid = uid_of(user)?;
    let account = Account::of_uid(uid)?;
    let files = configured_files(config, user)?;
    let addons = addon_disk(config, user)?;
    let crosvm = match &config.crosvm {
        Some(crosvm) => crosvm.clone(),
        None => dsa_host_unix::programs::find_program("crosvm")
            .unwrap_or_else(|| PathBuf::from("/usr/lib/dsa/bin/crosvm")),
    };
    let store = settings_store(config);
    let trace_on = Arc::new(AtomicBool::new(false));
    // The most this start's VM may grow to, in MiB, which the boot tells the guest so that apps
    // see it as the device's memory. Set by each start's plan, read by its bootconfig.
    let apps_memory_mb: Arc<Mutex<Option<u64>>> = Arc::default();
    let plan = {
        let apps_memory = Arc::clone(&apps_memory_mb);
        let grow_memory = config.grow_memory;
        let (disk, run_dir, traced) = (
            files.data_disk.clone(),
            files.run_dir.clone(),
            Arc::clone(&trace_on),
        );
        let planner = BootPlanner {
            store: updates.map(|u| Arc::clone(&u.store)),
            configured_dir: config.image_dir.clone(),
            rules: crate::image::image_rules(config.kernel.as_deref(), &config.kernel_cmdline),
            check: None,
            data_disk: files.data_disk.clone(),
            data_disk_size_gb: config.data_disk_size_gb,
            image_cache: None,
            backend: UserDisks(account.clone()),
            memory: MemoryInputs {
                fixed_mb: config.memory_mb,
                settings: Arc::clone(&store),
                user: user.to_string(),
                ceiling: GrowthCeiling::HostLessReserve,
                facts: Arc::new(ProcFacts),
                hypervisor_max_mb: None,
            },
        };
        Box::new(move || -> Result<BootPlan, String> {
            crate::image::adopt_legacy_version_record(&disk);
            let boot = planner.plan()?;
            let mut image = boot.files;
            // Every app starts at the density of the user's main monitor, so the windows that open
            // there ask for no other, and the display holds a window on any monitor. The user's
            // window manager records them.
            image.kernel_cmdline =
                crate::monitors::with_boot_display(&image.kernel_cmdline, &run_dir);
            traced.store(guest_traces_input(&image.kernel_cmdline), Ordering::Relaxed);
            let grows_to = if grow_memory {
                boot.memory.grows_to_mb()
            } else {
                u64::from(boot.memory.start_mb)
            };
            *apps_memory.lock().unwrap_or_else(|e| e.into_inner()) = Some(grows_to);
            Ok(BootPlan {
                files: image,
                image_version: boot.image_version,
                memory_mb: boot.memory.start_mb,
                memory_max_mb: boot
                    .memory
                    .max_mb
                    .map(|mb| u32::try_from(mb).unwrap_or(u32::MAX)),
            })
        })
    };
    let cid = guest_cid(uid);
    // What this computer says it is, with what the user chose, read at each start.
    let boot_identity = BootIdentity::new(
        Arc::new(FileDeviceIdentities::new(config.settings_dir())),
        user,
        Arc::new(crate::computer_identity::read),
    );
    let mut launcher = LinuxVmLauncher::new(
        LauncherSetup {
            account: account.clone(),
            name: format!("{}-{uid}", config.vm_name),
            guest_cid: cid,
            crosvm,
            sandbox: config.sandbox,
            processors: config.processors,
            page_reporting_order: config.page_reporting_order,
            data_disk: files.data_disk.clone(),
            pstore_disk: Some(files.pstore_disk.clone()),
            addon_disk: Some(addons.path().to_owned()),
            zram_disk: Some(files.zram_disk.clone()),
            run_dir: files.run_dir.clone(),
            console_log: files.console_log.clone(),
            grow_memory: config.grow_memory,
            print_shared_memory_mb: config.print_shared_memory_mb,
        },
        plan,
    )
    .with_bootconfig({
        // An ARM translator (the package the user installed, else the image's default one) is
        // used only while the user's setting is on; the Google apps the user installed, while
        // they are installed. Their images are on the add-on disk this boot attaches, which
        // the launcher has readied by now.
        let (store, user) = (Arc::clone(&store), user.to_string());
        let apps_memory = Arc::clone(&apps_memory_mb);
        let home = account.home.clone();
        let data_space = config.test_data_space;
        let in_session = crate::devices::settings::languages_of(account.clone());
        Box::new(move |image: &ImageFiles| {
            let dir = image.initrd.as_deref().and_then(Path::parent);
            let attached = addons.attached().into();
            // The memory the VM may grow to, which apps see as the device's memory; set by
            // this start's plan. The user's adb public key, so developer mode's adb connects
            // without a prompt the guest cannot show.
            dsa_host_core::bootconfig::for_boot(
                &*store,
                &user,
                dir,
                &attached,
                &ProcFacts,
                *apps_memory.lock().unwrap_or_else(|e| e.into_inner()),
                &in_session,
            ) + &dsa_host_core::adb_keys::bootconfig(&dsa_host_core::adb_keys::key_files(
                &home, None,
            )) + &data_space
                .map(|space| space.bootconfig())
                .unwrap_or_default()
        })
    })
    .with_verified_boot({
        // The hashes of the image's files, kept in the machine's folder, which only the
        // service writes, so each is made once per file.
        let verifier = dsa_host_core::verified_boot::Verifier::built_in(Some(
            config
                .machine_dir
                .join("verified-boot")
                .join(format!("{uid}.json")),
        ));
        eprintln!("{}", verifier.describe_key());
        Arc::new(verifier)
    })
    .with_boot_properties({
        // The user's device identity on this computer, which Android reads once while it
        // boots. The computer is read again at each start, so a renamed one is followed.
        let identity = Arc::clone(&boot_identity);
        Box::new(move |image: &ImageFiles| {
            Some(identity.boot_properties_of_initrd(image.initrd.as_deref()))
        })
    })
    .with_direct_mapped(direct_mapped.cloned());
    if config.network {
        // Never a device of its own on the computer's network.
        launcher = launcher.with_networking(Box::new(|| false), network_status);
    }
    if let Some(command) = config.window_manager.clone().filter(|c| !c.is_empty()) {
        let mut keeper = WindowManagerKeeper::new(
            crate::window_manager::CommandWindowManager::new(account.clone(), command),
            dsa_host_core::IDENTITY,
        );
        launcher = launcher.with_prerequisite(Box::new(move || keeper.check(Instant::now())));
    }
    let boot_signs = Arc::new(Mutex::new(BootSigns::default()));
    let launcher = launcher.with_signs(Arc::clone(&boot_signs));

    let hub = |port: u32| VsockHub::shared(port).map_err(|e| format!("vsock port {port}: {e}"));
    let listener = hub(config.control_port)?.listener(cid, false);
    let log_listener = hub(config.log_port)?.listener(cid, false);
    let shell_listener = hub(dsa_host_core::terminal::SHELL_PORT)?.listener(cid, false);
    let share_listener = hub(dsa_host_core::file_share::SHARE_PORT)?.listener(cid, true);

    let session_config = config.session_config();
    let handshake = ControlHandshake::new(build, session_config.connect_timeout);
    let session = Session::new(launcher, Box::new(listener), handshake, session_config);
    // The computer's name becomes the guest's device name.
    session.set_device_name_source(Arc::new(move || boot_identity.device_name()));
    // Developer mode's bridge reaches the guest's adbd on its vsock port.
    session.set_adb_connect(Arc::new(|vm_id: Option<&str>| {
        connect_stream(
            vm_cid(vm_id.ok_or_else(|| std::io::Error::other("the VM has no vsock address"))?)?,
            dsa_host_core::adb_bridge::GUEST_ADB_PORT,
            Duration::from_secs(5),
        )
    }));
    // The user's adb key as it is when adb connects: adb may have made it since Android started.
    let theirs = crate::kernel_android::rights_of(&crate::kernel_android::folders_of(uid)?);
    session.set_adb_key(crate::adb_discovery::adb_key_of(
        &account.home,
        Arc::clone(&theirs),
    ));
    // Developer mode's port is attached to the user's own adb server, and advertised over
    // mDNS on the loopback address, so adb finds it without `adb connect`.
    session.set_adb_server(crate::adb_discovery::adb_server_of(uid));
    session.set_adb_server_starts(crate::adb_discovery::adb_server_starts_of(
        account.home.clone(),
        theirs,
    ));
    session.set_adb_advertise(crate::adb_discovery::advertiser());
    session.serve_log_port(Box::new(log_listener), build);
    // The shells of the user's terminal, each on a connection of its own.
    session.serve_shells(Box::new(shell_listener), build);
    // The user's folders, served with the user's own rights.
    let folders = crate::devices::file_share::UserFolders::for_uid(uid)
        .map_err(|e| format!("the folders of {user}: {e}"))?;
    session.serve_file_shares(Box::new(share_listener), Arc::new(folders));
    // App data backups in the user's own folder (once they turn backup on), the passkey
    // check, and KeyMint's root key, sealed by the TPM first.
    crate::host_services::serve(
        &session,
        &account,
        Box::new(hub(dsa_host_core::keymint_root::KEYMINT_PORT)?.listener(cid, false)),
        Some(Box::new(
            hub(dsa_host_core::dns::DNS_PORT)?.listener(cid, false),
        )),
        build,
        user,
        &config.settings_dir(),
    )?;
    // The guest's sound, cameras and sensors, passed on to the user's own device lender.
    for port in crate::devices::relay::RELAYED_PORTS {
        let listener = hub(port)?.listener(cid, true);
        if let Err(error) = crate::devices::relay::relay(listener, port, uid, user.to_string()) {
            eprintln!("{user}: vsock port {port}: cannot start its relay: {error}");
        }
    }
    trace_clocks(&session, user, trace_on);
    approve_root(&session, config, user, &account, &store)?;
    let session = Arc::new(session);
    {
        let watched = Arc::downgrade(&session);
        if let Err(error) = thread::Builder::new()
            .name("dsa-boot-signs".into())
            .spawn(move || watch_boot_signs(watched, boot_signs))
        {
            eprintln!("{user}: guest log: cannot read Android's boot for its problems: {error}");
        }
    }
    if let Some(power) = power {
        power.attach(&session);
    }
    follow_monitors(&session, user);
    // The guest's power HAL: its hints set how hard Linux runs the guest's processors.
    let hints = session.watch_power_hints();
    let (watched, hint_user) = (Arc::downgrade(&session), user.to_string());
    if let Err(error) = thread::Builder::new()
        .name("dsa-guest-power".into())
        .spawn(move || crate::performance::follow(hints, watched, hint_user))
    {
        eprintln!("{user}: power: cannot follow Android's power hints: {error}");
    }
    Ok(as_user_android(session, updates))
}

/// Has `session` write its clock lines, while `trace_on` says the guest traces input.
pub(crate) fn trace_clocks(session: &Session, user: &str, trace_on: Arc<AtomicBool>) {
    let line_user = user.to_string();
    session.set_clock_trace(Some(ClockTrace::new(
        trace_on,
        Arc::new(MonotonicClock),
        Arc::new(move |line: &str| eprintln!("{line_user}: {line}")),
    )));
}

/// Has the root requests of `user`'s apps decided by their settings in `store`, and asked of the
/// administrator.
pub(crate) fn approve_root(
    session: &Session,
    config: &HostConfig,
    user: &str,
    account: &Account,
    store: &Arc<dyn SettingsStore>,
) -> Result<(), String> {
    let uid = account.uid;
    // An app's root request that needs the administrator is asked through polkit, in the
    // user's desktop session, by the levels in the user's settings; in a boot check that
    // names a private folder approver, it is asked through that folder instead.
    // Polkit's dialog has longer to be answered while a screen reader runs in the user's
    // session, as hearing it read out takes longer than reading it; that is asked as each
    // prompt opens.
    let mut screen_reader: Option<dsa_host_core::root_approval::ScreenReader> = None;
    let prompt: Option<Arc<dyn dsa_host_core::root_approval::ApprovalPrompt>> = match config
        .test_root_approver()
        .map_err(|e| e.to_string())?
    {
        Some(folder) => Some(Arc::new(folder)),
        None => match crate::root_approval::SystemBusAuthority::connect() {
            Ok(authority) => {
                let reader = account.clone();
                screen_reader = Some(Arc::new(move || crate::screen_reader::running_for(&reader)));
                Some(Arc::new(
                    crate::root_approval::PolkitPrompt::new(authority, uid)
                        .with_home(&account.home),
                ))
            }
            Err(why) => {
                eprintln!(
                    "{user}: root: polkit cannot be reached, so every root request is refused: {why}"
                );
                None
            }
        },
    };
    if let Some(prompt) = prompt {
        let log_user = user.to_string();
        // No owner keys here: the owner check is polkit's `auth_self`, which polkitd answers
        // this service directly, so its answer is verified already.
        let mut approval = RootApproval::new(
            user,
            Arc::clone(store),
            prompt,
            Arc::new(move |line: &str| eprintln!("{log_user}: {line}")),
        );
        if let Some(screen_reader) = screen_reader {
            approval = approval.with_screen_reader(screen_reader);
        }
        session.set_root_approval(Arc::new(approval));
    }
    Ok(())
}

/// Has the guest's display follow the monitors of `user`, for as long as `session` lives.
pub(crate) fn follow_monitors(session: &Arc<Session>, user: &str) {
    // The display grows to the monitors connected as a window opens.
    let display_user = user.to_string();
    session.set_monitor_source(Arc::new(move || {
        let files = UserFiles::of(&host_paths(), &display_user).ok()?;
        crate::monitors::read_record(&files.run_dir)
    }));
    // The guest's display refreshes as fast as the user's fastest monitor, which their window
    // manager records; the power saver profile, which comes with the power, caps it at 60 Hz.
    let followed = UserFiles::of(&host_paths(), user).and_then(|files| {
        let tmp = files.run_dir;
        session
            .follow_monitor_refresh(tmp.clone(), move || {
                dsa_host_core::guest_refresh::read_record(&tmp)
            })
            .map_err(|error| error.to_string())
    });
    if let Err(why) = followed {
        eprintln!("{user}: display: cannot follow the monitors' refresh rate: {why}");
    }
}

/// `session` as the user's Android, which follows the image updates where the service has them.
pub(crate) fn as_user_android(
    session: Arc<Session>,
    updates: Option<&Updates>,
) -> Arc<dyn UserAndroid> {
    match updates {
        None => session as Arc<dyn UserAndroid>,
        Some(updates) => {
            let android = Arc::new(UpdatingAndroid {
                session,
                store: Arc::clone(&updates.store),
                notices: Arc::clone(&updates.notices),
                boot_timeout: updates.boot_timeout,
                trial_running: Arc::clone(&updates.trial_running),
                rollback: Default::default(),
                image_restart: Default::default(),
                check_now: Arc::clone(&updates.check_now),
            });
            // An image downloaded while the user's Android runs is applied by restarting it.
            follow_waiting_image(&android);
            android as Arc<dyn UserAndroid>
        }
    }
}

/// The host's logs that go in a user's diagnostics: the console of their Android, crosvm's own
/// log where it runs in a VM (`vm`), and what is kept of the boots that ended.
pub fn host_logs_of(user: &str, vm: bool) -> Vec<HostFile> {
    let Ok(files) = UserFiles::of(&host_paths(), user) else {
        return Vec::new();
    };
    let rights = uid_of(user)
        .and_then(crate::kernel_android::folders_of)
        .map(|folders| crate::kernel_android::rights_of(&folders));
    let crosvm_logs = vm.then(|| {
        let log = crate::launcher::crosvm_log_of(&files.console_log);
        let old = dsa_host_core::console_log::old_copy_path(&log);
        [("host/crosvm.1.log", old), ("host/crosvm.log", log)]
    });
    let logs = dsa_host_core::console_log::diagnostic_files(&files.console_log)
        .into_iter()
        .chain(crosvm_logs.into_iter().flatten());
    let mut opened = open_logs(&logs.collect::<Vec<_>>(), &rights);
    opened.extend(boot_records(&files.console_log, rights));
    opened
}

/// Opens `logs`, each its name in the archive and where it is. They
/// are opened with the user's `rights`.
fn open_logs(logs: &[(&str, PathBuf)], rights: &Result<FileAccess, String>) -> Vec<HostFile> {
    let mut opened = Vec::new();
    let done = rights.clone().and_then(|as_user| {
        as_user(&mut || {
            opened = (logs.iter())
                .map(|(name, path)| HostFile::open(*name, path, None))
                .collect();
        })
    });
    if let Err(why) = done {
        eprintln!("the logs of the user's Android are left out: {why}");
    }
    opened
}

/// What is kept of the boots whose console is in `console_log`. The folder is the user's, so it is
/// looked into with their `rights` and never with the service's own.
fn boot_records(console_log: &Path, rights: Result<FileAccess, String>) -> Vec<HostFile> {
    match rights {
        Ok(as_user) => dsa_host_unix::kernel_process::records(console_log, Some(as_user)).files(),
        Err(why) => {
            eprintln!("what is kept of the boots that ended is left out: {why}");
            Vec::new()
        }
    }
}

/// The network status of each user's running VM.
type Networks = Arc<Mutex<std::collections::HashMap<String, SharedNetworkStatus>>>;

fn network_of(networks: &Networks, user: &str) -> SharedNetworkStatus {
    Arc::clone(
        networks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(user.to_string())
            .or_default(),
    )
}

/// Serves the local API until `stop` is set, then stops every user's VM.
pub fn serve(config: HostConfig, build: &str, stop_signal: Stop) -> Result<(), String> {
    // The workers below read the flag between pieces of work; the local API's accept is
    // ended by `stop_signal` itself, at once.
    let stop = stop_signal.shared_flag();
    if let Some(folder) = config.socket.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("creating {}: {e}", folder.display()))?;
    }
    // Every user may connect; the service acts on each caller's own VM.
    let listener = UnixLocalListener::bind(&config.socket, 0o666)
        .map_err(|e| format!("opening the socket {}: {e}", config.socket.display()))?;
    eprintln!(
        "{build}: serving the local API on {}",
        config.socket.display()
    );
    // A client that connects from now on is answered, at the latest once the loop below runs.
    if let Err(why) = crate::service_ready::say() {
        eprintln!("{build}: the service manager was not told that the service answers: {why}");
    }
    // The IIO sensors' buffers, which only root may set up, lent to each user's device lender.
    let sensor_socket = crate::sensor_buffers::socket_beside(&config.socket);
    if let Err(why) = crate::sensor_buffers::serve(&sensor_socket, build) {
        eprintln!(
            "{build}: {why}; the sensors the guest shares are read at the rate an app asks \
             for, and a hinge is not shared"
        );
    }
    if !crate::users::is_root() {
        eprintln!(
            "{build}: running without root: only this user's Android can run, and advanced \
             networking cannot be set up"
        );
    }
    let grace = Duration::from_secs(config.stop_timeout_secs + 15);
    let store = service_settings_store(&config, build);
    // The organization's policy files win over what users choose, and are followed without
    // a restart.
    let org_policy = dsa_host_core::org_policy::OrganizationPolicy::follow(
        &dsa_host_core::android_policy::ENTRIES,
        Arc::new(crate::org_policy::PolicyFiles),
    );
    let store: Arc<dyn SettingsStore> = Arc::new(dsa_host_core::org_policy::ManagedSettings::new(
        store,
        Arc::clone(&org_policy),
    ));
    // A store that cannot be opened turns image updates off; Android still starts from the
    // image it has, and the reason is shown with the Android version.
    let preset_dir = installer_preset_dir();
    let (updates, updates_disabled) = match open_updates_or_disable(
        dsa_host_core::update::service::UpdatesConfig {
            preset_dir: preset_dir.as_deref(),
            ..updates_config(&config)
        },
        build,
    ) {
        Ok(updates) => (updates, None),
        Err(disabled) => (None, Some(disabled)),
    };
    // Images an older build blamed for this computer's fault are tried again: a start that
    // fails for the computer's sake now is not blamed on them.
    if let Some(line) = updates.as_ref().and_then(|updates| {
        dsa_host_core::update::service::retry_host_failures(&updates.store, true)
    }) {
        eprintln!("{build}: {line}");
    }
    let direct_mapped = start_direct_mapped(&config, updates.as_ref(), build);
    // The direct-mapped system disk of a new image is made as soon as the image is there, in
    // the background, before the next start of Android needs it.
    if let (Some(images), Some(updates)) = (&direct_mapped, &updates) {
        if config.kernel_process.is_some() {
            images.keep_only_copies(&updates.store);
        } else {
            images.follow(&updates.store);
        }
    }
    if config.kernel_process.is_none() {
        check_raw_system_disk(&config, updates.as_ref(), build);
    } else if let Some(store) = &config.images_dir {
        let leftovers = crate::vm_leftovers::of_machine(store);
        for note in dsa_host_core::vm_leftovers::remove(leftovers) {
            eprintln!("{build}: {note}");
        }
    }
    if let (Some(updates), Some(settings)) = (&updates, config.update.clone()) {
        let check = UpdateCheck {
            settings,
            updates: updates.clone(),
            store: Arc::clone(&store),
            build: build.to_string(),
        };
        let stop = stop_signal.clone();
        if let Err(error) = thread::Builder::new()
            .name("dsa-updates".into())
            .spawn(move || run_update_checks(check, &web(crate::VERSION), &stop))
        {
            eprintln!("{build}: starting the update check failed: {error}");
        }
    }
    let facts = ServiceFacts {
        version: crate::VERSION.into(),
        log_dir: None,
        // The system's package manager updates DSA itself; `dsa update` says so.
        program_updates_available: false,
        // The release channel chooses which of DSA's package repositories the entries point at.
        update_channel_available: true,
        image_updates_available: updates.is_some() && config.update.is_some(),
        guest_version: config.first_image.as_ref().map(|i| i.version.clone()),
    };
    let android_version: Option<dsa_host_core::host_api::AndroidVersionSource> =
        updates.as_ref().map(|updates| {
            let store = Arc::clone(&updates.store);
            Arc::new(move || store.installed_version())
                as dsa_host_core::host_api::AndroidVersionSource
        });
    // Every user's Android follows the computer's power and sleep.
    let power = Arc::new(PowerHub::new(dsa_host_core::IDENTITY.guest));
    // The memory log writes a line for each report of a guest's memory, and none while
    // nothing is reported.
    let memory_reports = dsa_host_core::queue::Bell::new();
    power.ring_on_memory_moments(dsa_host_core::memory::LOG_MOMENTS, memory_reports.clone());
    {
        let (power, stop) = (Arc::clone(&power), Arc::clone(&stop));
        if let Err(error) = thread::Builder::new()
            .name("dsa-power".into())
            .spawn(move || crate::devices::power::follow(power, stop))
        {
            eprintln!("{build}: following the computer's power failed: {error}");
        }
    }
    // Kept for as long as the service runs.
    let _sleep_watch = match crate::devices::power::watch_sleep(Arc::clone(&power)) {
        Ok(watch) => Some(watch),
        Err(why) => {
            eprintln!("{build}: Android will not hear when the computer sleeps: {why}");
            None
        }
    };
    // And each setting of its clock while it is awake, which the kernel tells.
    let _clock_watch = {
        let power = Arc::clone(&power);
        crate::devices::power::watch_clock(move |before, after| {
            power.host_clock_changed(before, after);
        })
        .inspect_err(|why| eprintln!("{build}: Android will not hear when the clock is set: {why}"))
        .ok()
    };
    let networks: Networks = Arc::default();
    let identity_updates = updates.clone();
    let translator_updates = updates.clone();
    let reset_updates = updates.clone();
    let factory_config = config.clone();
    let factory_build = build.to_string();
    let factory_store = Arc::clone(&store);
    let factory_networks = Arc::clone(&networks);
    let factory_updates = updates.clone();
    let androids = Arc::new(PerUser::new(move |user: &str| {
        let android = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            create_user_android(
                &factory_config,
                &factory_build,
                user,
                factory_updates.as_ref(),
                Some(power.as_ref()),
                network_of(&factory_networks, user),
                direct_mapped.as_ref(),
            )
        })) {
            Ok(result) => result,
            Err(_) => Err(format!("setting up Android for {user} failed unexpectedly")),
        };
        match &android {
            Ok(android) => {
                let settings = factory_store.get(user).ok();
                android.freeze_when_idle(settings.as_ref().is_some_and(|s| s.freeze));
                android.share_clipboard(settings.as_ref().is_none_or(|s| s.clipboard));
                dsa_host_core::android_api::session_part(android.as_ref()).links_in_android(
                    settings
                        .as_ref()
                        .is_some_and(|s| s.android().links_in_android),
                );
                android.image_auto_restart(settings.as_ref().is_none_or(|s| s.image_auto_restart));
                android
                    .trust_host_certificates(settings.as_ref().is_none_or(|s| s.host_certificates));
                android.share_folders(
                    settings.as_ref().is_none_or(|s| s.file_sharing),
                    settings
                        .as_ref()
                        .map_or_else(dsa_host_core::file_share::all_folders, |s| {
                            s.shared_folders.clone()
                        }),
                );
                dsa_host_core::android_api::session_part(android.as_ref()).adb_auto_connect(
                    settings
                        .as_ref()
                        .is_none_or(|s| s.android().adb_auto_connect),
                );
                if let Some(settings) = settings.as_ref().filter(|s| s.android().developer_mode) {
                    if let Err(why) = dsa_host_core::android_api::session_part(android.as_ref())
                        .developer_mode(true, settings.android().adb_port)
                    {
                        eprintln!("{user}: developer mode: {why}");
                    }
                }
                // Root elevation: the computer's switch, and the level of each of their apps.
                dsa_host_core::root_elevation::apply(
                    dsa_host_core::android_api::session_part(android.as_ref()),
                    factory_store.as_ref(),
                    user,
                );
                // The ports of their apps they opened at this computer's localhost.
                dsa_host_core::localhost_ports::follow(
                    dsa_host_core::android_api::session_part(android.as_ref()),
                    &factory_store,
                    user,
                );
                // The install policy the guest's verifier is answered by.
                dsa_host_core::install_policy::apply(
                    dsa_host_core::android_api::session_part(android.as_ref()),
                    factory_store.as_ref(),
                );
            }
            Err(why) => eprintln!("{user}: no Android: {why}"),
        }
        android
    }));
    let host_memory: Arc<dyn HostMemory> = Arc::new(crate::memory::ProcHostMemory {
        kernel: config.kernel_process.is_some(),
    });
    let reset_config = config.clone();
    let disk_config = config.clone();
    let vm_reset = TemplateDataDisk::new(
        Box::new(move |user: &str| -> Result<PathBuf, String> {
            Ok(configured_files(&disk_config, user)?.data_disk)
        }),
        Box::new(move |disk: &Path| -> Result<(), String> {
            use std::os::unix::fs::MetadataExt;
            // The disk's folder is the user's own.
            let folder = disk.parent().ok_or("the disk has no folder")?;
            let owner = std::fs::metadata(folder)
                .map_err(|e| format!("reading {}: {e}", folder.display()))?
                .uid();
            let account = Account::of_uid(owner)?;
            dsa_host_vm::boot::make_fresh_disk(
                &UserDisks(account),
                &crate::image::image_rules(reset_config.kernel.as_deref(), ""),
                (
                    reset_updates.as_ref().map(|u| u.store.as_ref()),
                    reset_config.image_dir.as_deref(),
                ),
                None,
                disk,
                reset_config.data_disk_size_gb,
            )
        }),
    )
    .with_beside("image-version")
    .with_beside("version");
    let data_reset: Arc<dyn dsa_host_core::data_reset::UserDataReset> = match &config.kernel_process
    {
        Some(_) => Arc::new(crate::kernel_android::DataReset::new(&config)),
        None => Arc::new(vm_reset),
    };
    let identity_config = config.clone();
    let translator_config = config.clone();
    let mut service = dsa_host_core::android_api::service(androids.clone(), build)
        .with_data_reset(data_reset)
        .with_program_updates(Arc::new(crate::package_updates::PackageManagerUpdates))
        .with_settings(Arc::clone(&store), facts)
        .with_organization_policy(Arc::clone(&org_policy))
        .with_host_memory(Arc::clone(&host_memory))
        .with_network({
            let networks = Arc::clone(&networks);
            let vm = config.kernel_process.is_none();
            Arc::new(move |user: &str, _: &dsa_host_core::settings::Settings| {
                // An Android whose kernel is a program of this host has no network of its own:
                // its apps' connections are the host's.
                if !vm {
                    return None;
                }
                Some(
                    network_of(&networks, user)
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_else(NetworkStatus::off),
                )
            })
        })
        .with_widget_placements(Arc::new(dsa_host_core::widgets::FileWidgetPlacements::new(
            config.settings_dir(),
        )))
        .with_host_logs({
            let vm = config.kernel_process.is_none();
            Arc::new(move |user: &str| host_logs_of(user, vm))
        })
        .with_device_identities(
            Arc::new(FileDeviceIdentities::new(config.settings_dir())),
            Arc::new(move |_: &str| {
                let CurrentImage { dir, .. } = current_image(
                    identity_updates.as_ref().map(|u| u.store.as_ref()),
                    identity_config.image_dir.as_deref(),
                )
                .ok()?;
                ImageBuild::from_image_dir(&dir)
            }),
        )
        // The defaults the settings show are what this computer says it is now.
        .with_computer_identity(Arc::new(crate::computer_identity::read))
        // The default ARM translator of the image the next start boots: only an x86_64 image
        // has one.
        .with_default_arm_translation(Arc::new(move |_: &str| {
            let CurrentImage { dir, .. } = current_image(
                translator_updates.as_ref().map(|u| u.store.as_ref()),
                translator_config.image_dir.as_deref(),
            )
            .ok()?;
            dsa_host_core::arm_translation::default_package(&dir)
        }));
    if let Some(source) = android_version {
        service = service.with_guest_version(source);
    }
    // Whether this computer's polkit records the administrator who approved a root request:
    // read from polkit when the service starts and again when polkit is upgraded.
    service = service.with_approver_record(crate::polkit_record::follow());
    // Google Play, for a user who asks: downloaded from LiteGapps, or the mirror the
    // configuration names, and made ready in the service's own folder.
    let mut gapps = dsa_host_core::gapps::Source::new(
        Arc::new(web(crate::VERSION)),
        config.settings_dir().with_file_name("gapps"),
    );
    if let Some(project) = config.gapps_project.as_deref().filter(|p| !p.is_empty()) {
        gapps = gapps.with_project(project);
    }
    service = service.with_gapps(gapps);
    // Each user's add-ons, on their add-on disk, which their Android attaches read only.
    service = service.with_addon_disks({
        let config = config.clone();
        Arc::new(move |user: &str| addon_disk(&config, user))
    });
    if let Some(updates) = &updates {
        service = service.with_android_versions(Arc::new(StoreVersions {
            store: Arc::clone(&updates.store),
            notices: Arc::clone(&updates.notices),
            check_now: Arc::clone(&updates.check_now),
            shared_by_users: true,
        }));
    } else if let Some(disabled) = updates_disabled {
        service = service.with_android_versions(Arc::new(disabled));
    }
    {
        let androids = androids.clone();
        let (worker_build, stop) = (build.to_string(), stop_signal.clone());
        let reports = memory_reports;
        if let Err(error) = thread::Builder::new()
            .name("dsa-memory-log".into())
            .spawn(move || log_memory(&*androids, &*host_memory, &worker_build, &stop, &reports))
        {
            eprintln!("{build}: starting the memory log failed: {error}");
        }
    }
    // While a user's Android has no app window open, its VM's memory is paged out each time
    // the guest settles.
    if config.kernel_process.is_none() {
        let androids = androids.clone();
        let (worker_build, stop) = (build.to_string(), stop_signal.clone());
        if let Err(error) = thread::Builder::new()
            .name("dsa-idle-vm-trim".into())
            .spawn(move || {
                let vm = crate::vm_working_set::LinuxVmWorkingSet;
                dsa_host_vm::idle_vm_trim::run(&*androids, &vm, &worker_build, &stop)
            })
        {
            eprintln!("{build}: starting the idle VM trim failed: {error}");
        }
    }
    let service = Arc::new(service);
    let served = service.serve(Box::new(listener), stop_signal);
    eprintln!("{build}: stopping every user's Android");
    let not_stopped = androids.stop_all(grace);
    dsa_host_vm::disk::left_clean::wait_until_logged(dsa_host_vm::disk::left_clean::END_WAIT);
    served
        .map_err(|error| format!("the local API could not take connections any more: {error}"))?;
    if not_stopped.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "these users' Android VMs did not stop: {}",
            not_stopped
                .iter()
                .map(|(user, state)| format!("{user} ({state})"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

/// Where this installation's preset file would be. A preset package (such as a16) installs installer-preset.json in share/dsa beside the
/// program's bin folder.
fn installer_preset_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok().and_then(|exe| {
        exe.parent()?
            .parent()
            .map(|prefix| prefix.join("share").join("dsa"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr19_each_users_android_files_are_in_their_own_data_folder() {
        let paths = UnixHostPaths::new(
            Layout::Linux,
            "/var/lib/dsa",
            Box::new(|_: &str| Ok(PathBuf::from("/home/ana"))),
        );
        let files = UserFiles::of(&paths, "uid:1000").unwrap();
        assert_eq!(
            files.data_disk,
            PathBuf::from("/home/ana/.local/share/dsa/data.img")
        );
        // A disk an earlier DSA made as qcow2 stays the user's disk.
        let root = std::env::temp_dir().join(format!("dsa-user-disk-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(user_disk(&root), root.join("data.img"));
        std::fs::write(root.join("data.qcow2"), b"QFI").unwrap();
        assert_eq!(user_disk(&root), root.join("data.qcow2"));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            files.console_log,
            PathBuf::from("/home/ana/.local/share/dsa/logs/android-console.log")
        );
        assert_eq!(
            files.run_dir,
            PathBuf::from("/home/ana/.local/share/dsa/tmp")
        );
    }

    #[test]
    fn fr32_an_add_on_disk_in_the_users_folder_is_taken_over_without_following_it() {
        use dsa_host_core::file_share::PlainShareHost;
        let root = std::env::temp_dir().join(format!("dsa-addons-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        let theirs = PlainShareHost {
            folders: Vec::new(),
            location: String::new(),
        };
        let disk = AddonDisk::new(root.join("machine/addons/1000/addons.img"), Format::Raw);
        let from = root.join("home/addons.img");
        let take = || take_over(&theirs, &from, &disk, disk.path(), false);

        assert_eq!(take(), Ok(false), "there was none");
        // A link to a file the service may read is not followed, and other files are refused.
        let secret = root.join("secret");
        std::fs::write(&secret, b"of the service").unwrap();
        std::os::unix::fs::symlink(&secret, &from).unwrap();
        assert!(take().is_err());
        std::fs::remove_file(&from).unwrap();
        std::fs::write(&from, b"no add-on disk").unwrap();
        assert!(take().is_err());
        assert!(from.exists() && !disk.path().exists());
        // One that is in its place already wins, and the earlier one goes.
        std::fs::create_dir_all(disk.path().parent().unwrap()).unwrap();
        std::fs::write(disk.path(), b"the service's").unwrap();
        assert_eq!(take(), Ok(true));
        assert!(!from.exists());
        assert_eq!(std::fs::read(disk.path()).unwrap(), b"the service's");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn fr21_the_records_of_ended_boots_are_looked_for_with_the_users_rights() {
        let root = std::env::temp_dir().join(format!("dsa-boot-records-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let console = root.join("android-console.log");
        std::fs::create_dir_all(root.join("crash")).unwrap();
        std::fs::write(root.join("crash/last-end.txt"), "restarted\n").unwrap();
        let asked = Arc::new(Mutex::new(0));
        let counted = Arc::clone(&asked);
        let theirs: FileAccess = Arc::new(move |work: &mut dyn FnMut()| {
            *counted.lock().unwrap() += 1;
            work();
            Ok(())
        });
        let found = boot_records(&console, Ok(theirs));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "host/crash/last-end.txt");
        assert_eq!(*asked.lock().unwrap(), 1);
        // Without the user's rights nothing is looked for, with whatever rights the service has.
        assert!(boot_records(&console, Err("no such user".into())).is_empty());
        let refused: FileAccess = Arc::new(|_: &mut dyn FnMut()| Err("signed out".into()));
        assert!(boot_records(&console, Ok(refused)).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nfr5_a_users_logs_are_opened_with_the_users_rights_and_read_from_what_was_opened() {
        let root = std::env::temp_dir().join(format!("dsa-user-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let log = root.join("android-console.log");
        std::fs::write(&log, "the user's").unwrap();
        let logs = [("host/android-console.log", log.clone())];
        let theirs = Arc::new(Mutex::new(false));
        let now = Arc::clone(&theirs);
        let access: FileAccess = Arc::new(move |work: &mut dyn FnMut()| {
            *now.lock().unwrap() = true;
            work();
            Ok(())
        });
        let opened = open_logs(&logs, &Ok(access));
        assert!(*theirs.lock().unwrap());
        std::fs::remove_file(&log).unwrap();
        std::fs::write(&log, "another's").unwrap();
        let text = std::io::read_to_string(opened[0].file.as_ref().unwrap()).unwrap();
        assert_eq!(text, "the user's");
        let refused: FileAccess = Arc::new(|_: &mut dyn FnMut()| Err("signed out".into()));
        assert!(open_logs(&logs, &Ok(refused)).is_empty());
        assert!(open_logs(&logs, &Err("no such user".into())).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn fr35_the_test_approver_uses_real_settings_and_clears_grace_on_a_new_boot() {
        use dsa_host_core::android_settings::{AndroidMachineOptions, AndroidSettings};
        use dsa_host_core::root_approval::{
            ApprovalPrompt, FolderApprover, RootApproval, ANSWER_FILE, REQUESTS_FILE,
        };
        use dsa_host_core::settings::MemorySettings;
        use dsa_protocol::control::SuRequest;

        let dir = std::env::temp_dir().join(format!("dsa-test-approver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(ANSWER_FILE), "allow\n").unwrap();

        let store: Arc<dyn SettingsStore> = Arc::new(MemorySettings::default());
        let mut machine = store.machine();
        machine.set_root_elevation(true);
        store.set_machine(machine).unwrap();
        store.set_root_app("uid:0", "com.termux", "ask").unwrap();

        let prompt: Arc<dyn ApprovalPrompt> = Arc::new(FolderApprover::new(&dir));
        let approval =
            RootApproval::new("uid:0", Arc::clone(&store), prompt, Arc::new(|_: &str| {}));

        let call = |request_id: u64| {
            approval.decide(
                &SuRequest {
                    request_id,
                    package: "com.termux".into(),
                    uid: 10_142,
                    command: vec!["id".into()],
                    interactive: false,
                },
                None,
            )
        };
        assert!(call(1).approved);
        assert!(call(2).approved);
        assert_eq!(
            std::fs::read_to_string(dir.join(REQUESTS_FILE))
                .unwrap()
                .lines()
                .count(),
            1,
            "the second su call within grace does not prompt again"
        );

        approval.restart();
        assert!(call(3).approved);
        assert_eq!(
            std::fs::read_to_string(dir.join(REQUESTS_FILE))
                .unwrap()
                .lines()
                .count(),
            2,
            "restarting clears the grace and prompts again"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
