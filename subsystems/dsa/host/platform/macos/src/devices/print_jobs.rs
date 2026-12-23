//! The print jobs of the user's Android, printed on the Mac.
//!
//! The follower watches the print jobs over the local API ([`serve`]). When an app starts
//! printing, the [`Print`] function opens the print panel at once (on a Mac, `NSPrintOperation`
//! with PDFKit), and the app lays its document out for the paper and orientation the panel
//! shows, through the job's link. What became of the job goes back to Android: printed,
//! canceled in the panel, or failed with the reason. A job Android withdraws closes its panel.
//! Nothing about a job ends the follower.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsa_host_core::print::PrintOutcome;
use dsa_host_core::print_follower::{
    follow_print_jobs, PrintConnect, PrintFollowing, PrintJobLink, PrintRegions, PrintRun,
};
use dsa_host_core::print_link::PrintLinks;
use dsa_host_core::vsock_ports::device;
use dsa_transport::Connector;

use super::Log;

/// How the follower talks to the service.
static FOLLOWING: PrintFollowing = PrintFollowing {
    build: "dsa-devices print",
    answer: Duration::from_secs(5),
    thread_name: "dsa-print-job",
};

/// Shows the print panel for one job, asks for the app's document through its link, prints,
/// and says what became of the job. It may block until the user answers.
pub type Print = Arc<dyn Fn(Arc<PrintJobLink>) -> PrintOutcome + Send + Sync>;

/// Shows the print panel for the jobs of the user's Android until `stop`, reconnecting to the
/// service whenever the connection ends. Each panel's job waits on a thread of its own. The memory a
/// guest's kernel lends for a document comes on a socket in the folder `links`.
pub fn serve(
    connector: Box<dyn Connector>,
    mut starts: Box<dyn dsa_host_core::follower::ServiceStarts>,
    print: Print,
    stop: dsa_transport::Stop,
    log: Log,
    links: &Path,
) {
    // A guest whose kernel is a program of this Mac gives each document's memory on a connection.
    let documents = PrintLinks::new();
    let place = dsa_host_unix::kernel_link::place(links, device::PRINT);
    if let Err(why) =
        dsa_host_unix::print_documents_link::serve(&place, Arc::clone(&documents), Arc::clone(&log))
    {
        log(&format!("printed documents come in pieces: {why}"));
    }
    let run: PrintRun = Arc::new(move |link| print(link));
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

/// This user's view of the memory the service shares with the VM for print documents (macOS 27
/// and later): a document that lies there is read where the agent wrote it. Off macOS (where
/// this crate is only checked, never run) no memory is shared for print documents, so every
/// document comes in pieces.
fn print_regions() -> PrintRegions {
    #[cfg(target_os = "macos")]
    {
        use dsa_host_unix::shared_region::{RegionPlace, SharedFileRegion};
        PrintRegions::new(Arc::new(|| {
            // SAFETY: no arguments.
            let uid = unsafe { libc::geteuid() };
            let region = SharedFileRegion::open(&RegionPlace::print_documents(uid))
                .map_err(|e| format!("the service shares no memory for print documents ({e})"))?;
            Ok(Arc::new(region) as Arc<dyn dsa_host_core::video_slots::SharedRegion>)
        }))
    }
    #[cfg(not(target_os = "macos"))]
    {
        PrintRegions::none()
    }
}
