//! Printing from the apps in the user's Android as a Linux desktop app prints.
//!
//! The follower watches the print jobs of the user's Android over the local API ([`serve`]),
//! and hands each to the shared device layer's [`DesktopPrinter`]: the desktop's print dialog
//! through the print portal, else CUPS' default printer. What became of the job goes back to
//! Android. Nothing about a job ends the follower.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsa_host_core::print::{PrintDocument, PrintLayout, PrintOutcome, PrintRequest};
use dsa_host_core::print_follower::{
    follow_print_jobs, PrintConnect, PrintFollowing, PrintJobLink, PrintRegions, PrintRun,
};
use dsa_host_core::print_link::PrintLinks;
use dsa_host_core::vsock_ports::device;
use dsa_transport::{Connector, Stop};

pub use dsx_hal::print::host::*;

use super::Log;

/// How the follower talks to the service.
static FOLLOWING: PrintFollowing = PrintFollowing {
    build: "dsa-devices print",
    answer: Duration::from_secs(5),
    thread_name: "dsa-print-job",
};

/// Shows the print dialog for one job and prints it.
pub trait Printer: Send + Sync {
    /// Shows the dialog for the job of `link`, asks for the app's document through it, prints,
    /// and says what became of the job. It closes when the job is withdrawn.
    fn print(&self, link: Arc<PrintJobLink>) -> PrintOutcome;
}

/// A job of the user's Android, as the shared printer sees it.
struct Job(Arc<PrintJobLink>);

impl PrintJob for Job {
    fn request(&self) -> &PrintRequest {
        self.0.request()
    }

    fn lay_out_and_wait(&self, layout: &PrintLayout) -> Result<Arc<PrintDocument>, PrintOutcome> {
        self.0
            .lay_out_and_wait(layout)
            .map_err(|error| error.outcome())
    }

    fn is_withdrawn(&self) -> bool {
        self.0.is_withdrawn()
    }

    fn on_withdrawn(&self, close: Box<dyn FnOnce() + Send>) {
        self.0.on_withdrawn(close);
    }
}

impl Printer for DesktopPrinter {
    fn print(&self, link: Arc<PrintJobLink>) -> PrintOutcome {
        DesktopPrinter::print(self, &Job(link))
    }
}

/// The desktop's print dialog for DSA's jobs.
pub fn desktop_printer() -> DesktopPrinter {
    DesktopPrinter::new(dsa_host_core::IDENTITY)
}

/// Shows the print dialog for the jobs of the user's Android until `stop`, reconnecting to the
/// service whenever the connection ends. Each dialog runs on a thread of its own. The memory a
/// guest's kernel lends for a document comes on a socket in the user's own folder.
pub fn serve(
    connector: Box<dyn Connector>,
    mut starts: Box<dyn dsa_host_core::follower::ServiceStarts>,
    printer: Arc<dyn Printer>,
    stop: Stop,
    log: Log,
) {
    let documents = PrintLinks::new();
    let listens = crate::kernel_android::own_links().and_then(|links| {
        let place = dsa_host_unix::kernel_link::place(&links, device::PRINT);
        let (documents, log) = (Arc::clone(&documents), Arc::clone(&log));
        dsa_host_unix::print_documents_link::serve(&place, documents, log)
    });
    if let Err(why) = listens {
        log(&format!("printed documents come in pieces: {why}"));
    }
    let run: PrintRun = Arc::new(move |link| printer.print(link));
    let connect: PrintConnect = Arc::new(Mutex::new(connector));
    follow_print_jobs(
        connect,
        &mut *starts,
        &FOLLOWING,
        &run,
        &stop,
        &log,
        print_regions().with_links(documents),
    );
}

/// This user's view of the memory the service made for print documents.
fn print_regions() -> PrintRegions {
    use dsa_host_unix::shared_region::{RegionPlace, SharedFileRegion};
    PrintRegions::new(Arc::new(|| {
        // SAFETY: no arguments.
        let uid = unsafe { libc::geteuid() };
        let region = SharedFileRegion::open(&RegionPlace::print_documents(uid))
            .map_err(|e| format!("the service made no memory for print documents ({e})"))?;
        Ok(Arc::new(region) as Arc<dyn dsa_host_core::video_slots::SharedRegion>)
    }))
}
