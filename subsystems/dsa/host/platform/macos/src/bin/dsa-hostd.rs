//! `dsa-hostd` on macOS: the per-user agent that runs the user's Android.
//!
//! ```text
//! dsa-hostd serve [config.json]          serve the local API until stopped (launchd runs this)
//! dsa-hostd install-agent [config.json]  register and start this user's launchd agents
//! dsa-hostd uninstall-agent              stop and remove them
//! dsa-hostd check [config.json]          check the image and the kernel's programs, without
//!                                        starting Android
//! dsa-hostd version
//! ```
//!
//! Without a configuration file named, the agent reads the user's, then the machine's
//! (`dsa-hostd.json` in the DSA folder of each).
//!
//! `install-agent` run from DSA.app registers the agents whose property lists DSA.app carries
//! (`Contents/Library/LaunchAgents`) through `SMAppService`, so macOS names them DSA. Run from
//! elsewhere, given a configuration, or where that registration fails, it writes legacy agents
//! to `~/Library/LaunchAgents` instead. It says which it did.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    // The service runs this program again to read the user's languages at each start.
    if std::env::args().nth(1).as_deref() == Some(dsa_host_unix::user_languages::HELPER_ARG) {
        return dsa_host_unix::user_languages::answer(
            Ok(dsa_host_macos::devices::settings::read()),
        );
    }
    dsa_host_macos::app_service::log_to_agent_file();
    std::process::exit(match macos::run(std::env::args().skip(1).collect()) {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("dsa-hostd: {why}");
            1
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("dsa-hostd: this build is the macOS host and runs on macOS only");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
mod macos {
    use dsa_host_macos::host_config::MacHostConfig;
    use dsa_transport::Stop;
    use std::path::{Path, PathBuf};

    fn home() -> Result<PathBuf, String> {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "HOME is not set".to_string())
    }

    fn config_path(arg: Option<&String>, home: &Path) -> Result<PathBuf, String> {
        match arg {
            Some(path) => Ok(PathBuf::from(path)),
            None => MacHostConfig::find(home).ok_or_else(|| {
                format!(
                    "no configuration: neither {} nor {} exists",
                    dsa_host_macos::host_config::user_root_in(home)
                        .join(dsa_host_macos::host_config::FILE_NAME)
                        .display(),
                    Path::new(dsa_host_macos::host_config::MACHINE_ROOT)
                        .join(dsa_host_macos::host_config::FILE_NAME)
                        .display()
                )
            }),
        }
    }

    pub fn run(args: Vec<String>) -> Result<(), String> {
        let build = format!("dsa-hostd {}", dsa_host_macos::VERSION);
        let home = home()?;
        match args.first().map(String::as_str) {
            Some("serve") => {
                let path = config_path(args.get(1), &home)?;
                let config = MacHostConfig::read(&path)?;
                // SIGTERM and SIGINT, which launchd and a terminal send, end it at once.
                let stop = Stop::new();
                dsa_host_unix::signals::stop_on_signals(stop.clone())
                    .map_err(|e| format!("the stop signals cannot be handled: {e}"))?;
                dsa_host_macos::service::serve(config, &home, &build, stop)
            }
            Some("install-agent") => {
                let program =
                    std::env::current_exe().map_err(|e| format!("finding this program: {e}"))?;
                let config = args.get(1).map(PathBuf::from);
                let uid = dsa_host_unix::socket::current_uid();
                dsa_host_macos::app_service::install(&home, uid, &program, config.as_deref())?;
                Ok(())
            }
            Some("uninstall-agent") => {
                let uid = dsa_host_unix::socket::current_uid();
                dsa_host_macos::app_service::uninstall(&home, uid)?;
                dsa_host_core::terminal::host::remove_in(
                    &dsa_host_macos::service::terminal_profiles_folder(&home),
                )?;
                println!("removed the agents");
                Ok(())
            }
            Some("check") => {
                let path = config_path(args.get(1), &home)?;
                let config = MacHostConfig::read(&path)?;
                check(&config)
            }
            Some("version") => {
                println!("{build}");
                Ok(())
            }
            _ => Err(
                "usage: dsa-hostd serve|install-agent [config.json] | uninstall-agent | \
                 check [config.json] | version"
                    .into(),
            ),
        }
    }

    /// Reads the image as a start does, and looks for the programs it starts.
    fn check(config: &MacHostConfig) -> Result<(), String> {
        let process = config.kernel_process()?;
        let guest = process
            .program
            .with_file_name(dsa_host_macos::host_memory::GUEST_PROGRAM);
        for file in [&process.program, &guest, &process.kernel] {
            if !file.is_file() {
                return Err(format!(
                    "{} is not there: install DSA again",
                    file.display()
                ));
            }
        }
        let dir = config
            .image_dir
            .clone()
            .or_else(|| {
                let (root, first) = (config.images_dir.as_ref()?, config.first_image.as_ref()?);
                Some(root.join("images").join(&first.version))
            })
            .ok_or("the configuration names no image")?;
        let files = config.image_rules(process).read(&dir)?;
        println!("image: {}", dir.display());
        println!("kernel: {}", files.kernel.display());
        println!("kernel command line: {}", files.kernel_cmdline);
        if !files.initrd.as_ref().is_some_and(|initrd| initrd.is_file()) {
            return Err(dsa_host_core::start_failure::no_initrd());
        }
        match &files.system_disk {
            Some(disk) if disk.is_file() => Ok(()),
            Some(disk) => Err(format!("{} is not there", disk.display())),
            None => Err(format!("the image in {} has no system disk", dir.display())),
        }?;
        Ok(())
    }
}
