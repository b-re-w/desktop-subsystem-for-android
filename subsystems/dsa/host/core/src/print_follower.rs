//! The follower that shows the host's print dialog for the print jobs of the user's Android,
//! the same on every host.
//!
//! It watches the print jobs over the local API, with no time limit, and reconnects whenever
//! the connection ends; the stop ends the watch at once through the connection's closer. Each
//! job an app starts gets a [`PrintJobLink`] and a thread of its own, on which the host's
//! [`PrintRun`] shows its dialog, so the watch goes on while a dialog is open. The dialog asks
//! for the app's document through the link each time the user's choices change it, and waits
//! for it there; the follower hands each document, failed layout and withdrawal that comes on
//! the watch to the link of its job, which wakes the dialog. What became of the job goes back to
//! Android through a new connection.
//!
//! A document that lies in the memory of its own link comes as its place there. The follower
//! takes that memory from what the link's server filed ([`PrintLinks`]) and hands the dialog the
//! bytes where they lie: nothing copies them. When the last reference to the document goes (a newer
//! layout's document replaced it, or the job ended), the memory goes back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dsa_transport::{Connector, Stop};

use crate::follower::{Reconnect, ServiceStarts};
use crate::host_api::{ClientError, HostApiClient, UNTIL_CLOSED};
use crate::print::{PrintEvent, PrintOutcome, PrintPdf, PrintRequest};
use crate::print_link::PrintLinks;
use crate::print_region::RegionPdf;

pub use dsx_hal::print_job::{LinkError, PrintJobLink};

/// Shows the host's print dialog for one job and prints it, and says what became of it. It
/// asks for the document through the link, and may block until the user answers.
pub type PrintRun = Arc<dyn Fn(Arc<PrintJobLink>) -> PrintOutcome + Send + Sync>;

/// Where a message to the log goes.
pub type PrintLog = Arc<dyn Fn(&str) + Send + Sync>;

/// The connector to the service that the follower and its jobs share; each connection is made
/// while it is held, and used without it.
pub type PrintConnect = Arc<Mutex<Box<dyn Connector>>>;

/// A new connection to the service.
fn client(
    connect: &PrintConnect,
    following: &PrintFollowing,
) -> Result<HostApiClient, ClientError> {
    let mut connector = connect.lock().unwrap_or_else(|e| e.into_inner());
    HostApiClient::connect(&mut **connector, following.build, following.answer)
}

/// The event as the dialog reads it: a document that lies in the memory of its own link becomes
/// its bytes in the memory `documents` took, read where they lie. One that cannot be read here
/// becomes a failed layout. Any other event is passed on as it is.
fn read_in_place(documents: &PrintLinks, event: PrintEvent) -> PrintEvent {
    let PrintEvent::Document(mut document) = event else {
        return event;
    };
    let PrintPdf::InRegion {
        region_id,
        offset,
        size,
    } = document.pdf
    else {
        return PrintEvent::Document(document);
    };
    // The memory is this document's alone: the agent wrote the PDF there, which the service did
    // not look at.
    let read = documents
        .take(region_id)
        .ok_or_else(|| format!("its memory {region_id:x} did not reach this desktop session"))
        .and_then(|memory| RegionPdf::new(memory, region_id, offset, size))
        .and_then(|pdf| {
            if pdf.starts_with(b"%PDF-") {
                Ok(pdf)
            } else {
                Err("it is not a PDF".into())
            }
        });
    match read {
        Ok(pdf) => {
            document.pdf = PrintPdf::Mapped(Arc::new(pdf));
            PrintEvent::Document(document)
        }
        Err(why) => PrintEvent::LayoutFailed {
            job_id: document.job_id,
            layout_id: document.layout_id,
            why: format!("the app's document could not be read: {why}"),
        },
    }
}

/// How a host's follower talks to the service.
pub struct PrintFollowing {
    /// What the follower calls itself to the service.
    pub build: &'static str,
    /// How long a request to the service is waited for.
    pub answer: Duration,
    /// The name of each job's thread.
    pub thread_name: &'static str,
}

/// The open jobs' links, by the service's number for the job.
type Links = Arc<Mutex<HashMap<u32, Arc<PrintJobLink>>>>;

fn links_of(links: &Links) -> std::sync::MutexGuard<'_, HashMap<u32, Arc<PrintJobLink>>> {
    links.lock().unwrap_or_else(|e| e.into_inner())
}

/// Withdraws every open job: their dialogs close.
fn withdraw_all(links: &Links) {
    let open: Vec<(u32, Arc<PrintJobLink>)> = links_of(links).drain().collect();
    for (job_id, link) in open {
        link.deliver(PrintEvent::Withdrawn { job_id });
    }
}

/// Shows the host's print dialog for the jobs of the user's Android until `stop`, reconnecting
/// to the service whenever the connection ends, as [`Reconnect`] says: a service that is away
/// wakes nothing until `starts` says it listens. Documents that lie in the memory of their own
/// links are read in what `documents` took.
pub fn follow_print_jobs(
    connect: PrintConnect,
    starts: &mut dyn ServiceStarts,
    following: &'static PrintFollowing,
    run: &PrintRun,
    stop: &Stop,
    log: &PrintLog,
    documents: &PrintLinks,
) {
    let links: Links = Arc::new(Mutex::new(HashMap::new()));
    let mut last_error = String::new();
    let mut reach = Reconnect::new(starts);
    while reach.next(stop) {
        let stream = client(&connect, following)
            .and_then(|client| client.watch_print_jobs())
            .and_then(|stream| stream.closer().map(|closer| (stream, closer)));
        let (mut stream, closer) = match stream {
            Ok(stream) => stream,
            Err(error) => {
                let error = error.to_string();
                if error != last_error {
                    log(&format!("printing cannot reach the service: {error}"));
                    last_error = error;
                }
                continue;
            }
        };
        last_error.clear();
        let _closing = stop.close_on_stop(closer);
        loop {
            match stream.next(UNTIL_CLOSED) {
                Ok(Some(PrintEvent::Job(request))) => {
                    let link = job_link(request, &connect, following);
                    links_of(&links).insert(link.request().job_id, Arc::clone(&link));
                    start_job(link, &connect, following, run, &links, log);
                }
                Ok(Some(PrintEvent::Withdrawn { job_id })) => {
                    let link = links_of(&links).remove(&job_id);
                    if let Some(link) = link {
                        link.deliver(PrintEvent::Withdrawn { job_id });
                    }
                }
                Ok(Some(event)) => {
                    let event = read_in_place(documents, event);
                    let link = links_of(&links).get(&event.job_id()).cloned();
                    if let Some(link) = link {
                        link.deliver(event);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    if !stop.is_stopped() {
                        log(&format!(
                            "the print jobs' connection to the service ended: {error}"
                        ));
                    }
                    break;
                }
            }
        }
        // The service that carried the open jobs is gone, and their documents with it.
        withdraw_all(&links);
        reach.ended();
    }
    withdraw_all(&links);
}

/// The link of a job that asks for its layouts through new connections made with `connect`.
fn job_link(
    request: PrintRequest,
    connect: &PrintConnect,
    following: &'static PrintFollowing,
) -> Arc<PrintJobLink> {
    let job_id = request.job_id;
    let connect = Arc::clone(connect);
    PrintJobLink::new(request, move |layout_id, layout| {
        client(&connect, following)
            .and_then(|mut client| client.lay_out_print_job(job_id, layout_id, layout))
            .map_err(|error| format!("Android could not be asked for the document: {error}"))
    })
}

/// Shows the dialog for one job on a thread of its own, and passes what became of it to the
/// service.
fn start_job(
    link: Arc<PrintJobLink>,
    connect: &PrintConnect,
    following: &'static PrintFollowing,
    run: &PrintRun,
    links: &Links,
    log: &PrintLog,
) {
    let job_id = link.request().job_id;
    let (connect, run, links, log) = (
        Arc::clone(connect),
        Arc::clone(run),
        Arc::clone(links),
        Arc::clone(log),
    );
    let report_log = Arc::clone(&log);
    let report = move |outcome: PrintOutcome| {
        let result = client(&connect, following)
            .and_then(|mut client| client.report_print_job(job_id, &outcome));
        if let Err(error) = result {
            report_log(&format!(
                "what became of print job {job_id} did not reach Android: {error}"
            ));
        }
    };
    let failed = report.clone();
    let spawned = thread::Builder::new()
        .name(following.thread_name.into())
        .spawn(move || {
            let title = link.request().title_for(crate::IDENTITY.guest);
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(Arc::clone(&link))))
                    .unwrap_or_else(|_| PrintOutcome::Failed("the printing code failed".into()));
            links_of(&links).remove(&job_id);
            match &outcome {
                PrintOutcome::Failed(why) => log(&format!("{title} was not printed: {why}")),
                PrintOutcome::Canceled => log(&format!("printing {title} was canceled")),
                PrintOutcome::Printed => {}
            }
            // A withdrawn job's outcome is not wanted.
            if !link.is_withdrawn() {
                report(outcome);
            }
        });
    if let Err(error) = spawned {
        failed(PrintOutcome::Failed(format!(
            "printing could not start: {error}"
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print::{PageRange, PrintDocument, PrintLayout};

    fn request() -> PrintRequest {
        PrintRequest {
            job_id: 4,
            package_name: "com.example.docs".into(),
            app_label: "Docs".into(),
            document_name: "Report".into(),
        }
    }

    fn document(layout_id: u32) -> PrintEvent {
        PrintEvent::Document(PrintDocument {
            job_id: 4,
            layout_id,
            page_count: 1,
            written: vec![PageRange::new(0, 0)],
            pdf: Arc::new(b"%PDF-1.7".to_vec()).into(),
        })
    }

    /// The layouts a dialog asked for, each with its id, in the order it asked.
    type Asked = Arc<Mutex<Vec<(u32, PrintLayout)>>>;

    fn recording() -> (Arc<PrintJobLink>, Asked) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        let link = PrintJobLink::new(request(), move |id, layout| {
            seen.lock().unwrap().push((id, layout.clone()));
            Ok(())
        });
        (link, asked)
    }

    fn in_region(region_id: u64, offset: u64, size: u64) -> PrintEvent {
        PrintEvent::Document(PrintDocument {
            job_id: 4,
            layout_id: 1,
            page_count: 1,
            written: Vec::new(),
            pdf: PrintPdf::InRegion {
                region_id,
                offset,
                size,
            },
        })
    }

    /// The agent's connection to the `print` link: it names the document, hears it filed, and
    /// stays open until the window manager ends it.
    struct Agent {
        said: Vec<u8>,
        filed: std::sync::mpsc::Sender<u8>,
        ended: std::sync::mpsc::Receiver<()>,
    }

    impl std::io::Read for Agent {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.said.is_empty() {
                let _ = self.ended.recv();
                return Ok(0);
            }
            let count = self.said.len().min(buf.len());
            buf[..count].copy_from_slice(&self.said[..count]);
            self.said.drain(..count);
            Ok(count)
        }
    }

    impl std::io::Write for Agent {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            buf.iter().for_each(|&byte| {
                let _ = self.filed.send(byte);
            });
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Has the agent write `bytes` as the document `id` in memory of its own link and the window
    /// manager file it. Where they lie, and the thread that serves the connection, which ends
    /// once the window manager let the memory go.
    fn written(links: &Arc<PrintLinks>, id: u64, bytes: &[u8]) -> (usize, thread::JoinHandle<()>) {
        use crate::print_link::FILED;
        use crate::print_region::{memory_region, MIN_REGION_BYTES, SLOTS_START};
        use crate::video_slots::SharedRegion;
        let memory = memory_region(MIN_REGION_BYTES as usize, id);
        // SAFETY: inside the memory, which nothing else touches in this test.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                memory.as_ptr().add(SLOTS_START),
                bytes.len(),
            )
        };
        let start = memory.as_ptr() as usize + SLOTS_START;
        let (filed, heard) = std::sync::mpsc::channel();
        let (end, ended) = std::sync::mpsc::channel();
        let links = Arc::clone(links);
        let serving = thread::spawn(move || {
            let mut agent = Agent {
                said: id.to_le_bytes().to_vec(),
                filed,
                ended,
            };
            let close = Box::new(move || {
                let _ = end.send(());
            });
            links.serve_taken(memory, &mut agent, close).unwrap();
        });
        assert_eq!(heard.recv().unwrap(), FILED);
        (start, serving)
    }

    #[test]
    fn fr26_pr7_a_document_of_its_own_link_is_read_in_the_memory_the_window_manager_took() {
        let links = PrintLinks::new();
        let pdf = b"%PDF-1.7 written once by the agent";
        let (start, serving) = written(&links, 0x77, pdf);
        let event = read_in_place(&links, in_region(0x77, 64 * 1024, pdf.len() as u64));
        let PrintEvent::Document(document) = event else {
            panic!("the document is read: {event:?}");
        };
        assert_eq!(
            document.pdf.as_ptr() as usize,
            start,
            "the same memory, not a copy"
        );
        assert_eq!(&document.pdf[..], &pdf[..]);
        // The dialog holds it until a newer layout's document replaces it and nothing reads it.
        let (link, _) = recording();
        assert_eq!(link.lay_out(&PrintLayout::default()).unwrap(), 1);
        link.deliver(PrintEvent::Document(document));
        let held = link.document(1).unwrap();
        link.deliver(document_bytes(2));
        assert_eq!(&held.pdf[..], &pdf[..]);
        assert!(!serving.is_finished(), "let go while it is read");
        drop(held);
        // The window manager let go, so the connection ends and the agent lets go too.
        serving.join().unwrap();
    }

    fn document_bytes(layout_id: u32) -> PrintEvent {
        document(layout_id)
    }

    #[test]
    fn fr26_a_document_that_cannot_be_read_in_its_links_memory_fails_its_layout() {
        let links = PrintLinks::new();
        let failed = |event: PrintEvent| match event {
            PrintEvent::LayoutFailed {
                job_id: 4,
                layout_id: 1,
                why,
            } => why,
            other => panic!("the layout fails, not {other:?}"),
        };
        // Memory this session never took.
        let why = failed(read_in_place(&links, in_region(0x5150, 64 * 1024, 10)));
        assert!(why.contains("5150"), "{why}");
        // Not a PDF, and longer than its memory. Both let the memory go.
        let (_, serving) = written(&links, 0x78, b"not a pdf at all");
        let why = failed(read_in_place(&links, in_region(0x78, 64 * 1024, 16)));
        assert!(why.contains("not a PDF"), "{why}");
        serving.join().unwrap();
        let (_, serving) = written(&links, 0x79, b"%PDF-1.7");
        let why = failed(read_in_place(&links, in_region(0x79, 64 * 1024, 1 << 30)));
        assert!(why.contains("outside"), "{why}");
        serving.join().unwrap();
    }
}
