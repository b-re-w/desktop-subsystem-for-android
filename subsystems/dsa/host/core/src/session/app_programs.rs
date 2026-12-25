//! What a session has to do with the programs of apps ([`crate::app_programs`]): it tells who
//! makes them what the guest says, and lets the kernel's process ask for them.

use std::sync::{Arc, PoisonError};
use std::thread;

use dsa_protocol::control;
use dsa_protocol::guest_programs::{serve, Said};
use dsa_protocol::host_api::types::GuestProgram;
use dsa_transport::Listener;

use super::{Session, Shared};
use crate::app_programs::{AppPrograms, Unlisted};

impl Shared {
    pub(super) fn app_programs(&self) -> Option<Arc<dyn AppPrograms>> {
        (self.app_programs.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The guest listed its installed apps, after it described each.
    pub(super) fn programs_are_of(&self, list: &control::InstalledApps) {
        let Some(programs) = self.app_programs() else {
            return;
        };
        let unlisted: Vec<Unlisted> = (list.unlisted_apps.iter())
            .map(|app| Unlisted {
                package: app.package_name.clone(),
                label: app.label.clone(),
            })
            .collect();
        programs.installed_are(&list.package_names, &unlisted, list.complete);
    }
}

impl Session {
    /// Who makes the programs of the apps, when somebody does.
    pub fn app_programs(&self) -> Option<Arc<dyn AppPrograms>> {
        self.shared.app_programs()
    }

    /// Has `programs` hear what the guest says of its apps from now on.
    pub fn set_app_programs(&self, programs: Arc<dyn AppPrograms>) {
        *(self.shared.app_programs.lock()).unwrap_or_else(PoisonError::into_inner) = Some(programs);
    }

    /// Takes the kernel's process's connection on `listener`, over which it asks which program the
    /// guest's processes of a name run from, and says when the last of them ended. `heard` answers;
    /// it is given `None` once the connection ended, and with it every process. The kernel
    /// connects again when it starts again.
    pub fn serve_guest_programs(
        &self,
        mut listener: Box<dyn Listener>,
        build: &str,
        heard: impl Fn(Option<Said>) -> GuestProgram + Send + Sync + 'static,
    ) {
        let shared = Arc::clone(&self.shared);
        let build = build.to_owned();
        let spawned = thread::Builder::new()
            .name("dsa-guest-programs".into())
            .spawn(move || {
                let stop = shared.log_port_stop.clone();
                let ended = crate::accept_wait::accept_until_stopped(
                    &mut *listener,
                    &stop,
                    |error| eprintln!("guest programs: the kernel cannot connect: {error}"),
                    // One kernel runs at a time, and the next connects once this one is gone.
                    |connection, _hold| {
                        let mut answer = |said| heard(Some(said));
                        serve(connection, &build, &mut answer, &|line| eprintln!("{line}"));
                        heard(None);
                    },
                );
                if let Err(error) = ended {
                    eprintln!("guest programs: the kernel can connect no more: {error}");
                }
            });
        if let Err(error) = spawned {
            eprintln!("guest programs: the kernel's channel cannot be served: {error}");
        }
    }
}
