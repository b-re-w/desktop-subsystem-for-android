//! Printing from the apps in the user's Android as a Windows app prints.
//!
//! The window manager watches the print jobs of the user's Android over the local API
//! ([`serve`]). When an app starts printing, Windows' print dialog opens at once
//! (`WindowsPrinter`, in the shared device layer: [`dsx_hal::print::host`]), and what became of
//! the job goes back to Android. Nothing about a job ends the window manager.
//!
//! What stays here is what needs the local API and the VM: [`serve`] and the view of the memory
//! the VM shares for print documents.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsa_host_core::print_follower::{
    follow_print_jobs, PrintConnect, PrintFollowing, PrintLog, PrintRegions, PrintRun,
};
use dsa_transport::{Connector, Stop};

#[cfg(windows)]
pub use dsx_hal::print::host::*;
pub use dsx_hal::print_job::Printer;

use crate::compositor::log::{note, CompositorLogger};

/// How the follower talks to the service.
static FOLLOWING: PrintFollowing = PrintFollowing {
    build: "dsa-wm print",
    answer: Duration::from_secs(5),
    thread_name: "dsa-wm-print",
};

/// Shows the print dialog for the jobs of the user's Android until `stop`, reconnecting to the
/// service whenever the connection ends. Each dialog runs on a thread of its own. A document
/// that lies in the memory the VM shares for print documents is read in this process's view of
/// the service's section (`crate::print_section`), where the agent wrote it.
pub fn serve(
    connector: Box<dyn Connector>,
    printer: Arc<dyn Printer>,
    stop: Stop,
    logger: Option<Arc<CompositorLogger>>,
) {
    let run: PrintRun = Arc::new(move |link| printer.print(link));
    let log: PrintLog = Arc::new(move |line| note(logger.as_deref(), line));
    let connect: PrintConnect = Arc::new(Mutex::new(connector));
    follow_print_jobs(
        connect,
        &mut crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME),
        &FOLLOWING,
        &run,
        &stop,
        &log,
        print_regions(),
    );
}

/// This user's view of the section the service made for print documents, opened by its name.
/// Off Windows (where this crate is only checked) there is none, so every document comes in
/// pieces.
fn print_regions() -> PrintRegions {
    #[cfg(windows)]
    {
        PrintRegions::new(Arc::new(|| {
            let sid = crate::account::current_user_sid()
                .map_err(|e| format!("this user's SID is unknown ({e})"))?;
            let view =
                crate::picture_region::SectionView::open(&crate::print_section::section_name(&sid))
                    .map_err(|e| format!("the service made no memory for print documents ({e})"))?;
            Ok(view as Arc<dyn dsa_host_core::video_slots::SharedRegion>)
        }))
    }
    #[cfg(not(windows))]
    {
        PrintRegions::none()
    }
}
