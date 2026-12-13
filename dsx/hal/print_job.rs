//! One print job's line between the host's print dialog and the guest: the dialog asks for
//! the app's document laid out for the user's choices ([`PrintJobLink::lay_out`]) and waits for
//! it; whoever follows the guest's print jobs hands the link each document, failed layout and
//! withdrawal that comes for its job ([`PrintJobLink::deliver`]), which wakes the dialog.
//!
//! Nothing here names a host operating system API.

use std::sync::{Arc, Condvar, Mutex};

use crate::print::{PrintDocument, PrintEvent, PrintLayout, PrintOutcome, PrintRequest};

/// Shows the print dialog for one job and prints it. Each host's is its own print dialog
/// (on Windows, `print::host::WindowsPrinter`); a test's is a fake.
pub trait Printer: Send + Sync {
    /// Shows the dialog for the job of `link`, asks for the app's document through it, prints,
    /// and says what became of the job. It closes when the job is withdrawn.
    fn print(&self, link: Arc<PrintJobLink>) -> PrintOutcome;
}

/// Asks the guest for a layout of the job: the layout's number and the layout.
type Ask = Box<dyn Fn(u32, &PrintLayout) -> Result<(), String> + Send + Sync>;

/// Why a layout's document did not come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// The job is gone from the guest: canceled there, or the guest or the service stopped.
    Withdrawn,
    /// The dialog asked for a newer layout before this one's document came.
    Superseded,
    /// The guest could not be asked, or the app could not make the document; the reason.
    Failed(String),
}

impl LinkError {
    /// What became of the job when its dialog stops for this error.
    pub fn outcome(self) -> PrintOutcome {
        match self {
            LinkError::Withdrawn | LinkError::Superseded => PrintOutcome::Canceled,
            LinkError::Failed(why) => PrintOutcome::Failed(why),
        }
    }
}

#[derive(Default)]
struct LinkState {
    /// The number of the newest layout asked for; 0 before the first.
    latest: u32,
    /// The newest document that came.
    document: Option<Arc<PrintDocument>>,
    /// The newest layout the app could not make, and why.
    failed: Option<(u32, String)>,
    withdrawn: bool,
}

/// One print job's line between its dialog and the guest: the dialog asks for layouts and waits
/// for their documents; the follower delivers what comes. Waiting sleeps until something is
/// delivered: nothing wakes it on a timer.
pub struct PrintJobLink {
    request: PrintRequest,
    ask: Ask,
    state: Mutex<LinkState>,
    changed: Condvar,
    /// Runs once when the job is withdrawn, so a dialog that waits on its own window closes.
    withdrawn: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl PrintJobLink {
    /// A link for `request` whose layouts are asked for with `ask`.
    pub fn new(
        request: PrintRequest,
        ask: impl Fn(u32, &PrintLayout) -> Result<(), String> + Send + Sync + 'static,
    ) -> Arc<PrintJobLink> {
        Arc::new(PrintJobLink {
            request,
            ask: Box::new(ask),
            state: Mutex::new(LinkState::default()),
            changed: Condvar::new(),
            withdrawn: Mutex::new(None),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, LinkState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The job the dialog is for.
    pub fn request(&self) -> &PrintRequest {
        &self.request
    }

    /// Asks the guest for the document laid out as `layout`, and returns the layout's number,
    /// which its document will carry. A newer layout replaces this one.
    pub fn lay_out(&self, layout: &PrintLayout) -> Result<u32, LinkError> {
        let layout_id = {
            let mut state = self.state();
            if state.withdrawn {
                return Err(LinkError::Withdrawn);
            }
            state.latest = state.latest.wrapping_add(1).max(1);
            state.latest
        };
        self.changed.notify_all();
        (self.ask)(layout_id, layout).map_err(LinkError::Failed)?;
        Ok(layout_id)
    }

    /// Waits for the document of the layout `layout_id`.
    pub fn document(&self, layout_id: u32) -> Result<Arc<PrintDocument>, LinkError> {
        let mut state = self.state();
        loop {
            if state.withdrawn {
                return Err(LinkError::Withdrawn);
            }
            if let Some(document) = &state.document {
                if document.layout_id == layout_id {
                    return Ok(Arc::clone(document));
                }
            }
            if let Some((failed, why)) = &state.failed {
                if *failed == layout_id {
                    return Err(LinkError::Failed(why.clone()));
                }
            }
            if state.latest != layout_id {
                return Err(LinkError::Superseded);
            }
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Asks for the document laid out as `layout`, and waits for it.
    pub fn lay_out_and_wait(&self, layout: &PrintLayout) -> Result<Arc<PrintDocument>, LinkError> {
        let layout_id = self.lay_out(layout)?;
        self.document(layout_id)
    }

    /// The newest document that came, if any.
    pub fn latest_document(&self) -> Option<Arc<PrintDocument>> {
        self.state().document.clone()
    }

    /// Whether the job is gone from the guest.
    pub fn is_withdrawn(&self) -> bool {
        self.state().withdrawn
    }

    /// Runs `close` when the job is withdrawn, or at once when it already is. Only the last
    /// one set runs.
    pub fn on_withdrawn(&self, close: impl FnOnce() + Send + 'static) {
        let already = {
            let state = self.state();
            if !state.withdrawn {
                *self.withdrawn.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(close));
                return;
            }
            close
        };
        already();
    }

    /// Hands the link what came on the watch for its job, and wakes the dialog. The document it
    /// replaces goes once the lock is let go: dropping one in shared memory tells the service.
    pub fn deliver(&self, event: PrintEvent) {
        let mut close = None;
        let mut replaced = None;
        {
            let mut state = self.state();
            match event {
                PrintEvent::Document(document) => {
                    replaced = state.document.replace(Arc::new(document));
                }
                PrintEvent::LayoutFailed { layout_id, why, .. } => {
                    state.failed = Some((layout_id, why))
                }
                PrintEvent::Withdrawn { .. } => {
                    state.withdrawn = true;
                    close = self
                        .withdrawn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                }
                PrintEvent::Job(_) => {}
            }
        }
        self.changed.notify_all();
        drop(replaced);
        if let Some(close) = close {
            close();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::print::PageRange;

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

    #[test]
    fn fr26_a_dialog_waits_for_the_document_of_the_layout_it_asked_for() {
        let (asked_tx, asked) = std::sync::mpsc::channel();
        let asked_tx = Mutex::new(asked_tx);
        let link = PrintJobLink::new(request(), move |id, layout: &PrintLayout| {
            let _ = asked_tx.lock().unwrap().send((id, layout.media_width_mils));
            Ok(())
        });
        let layout = PrintLayout {
            media_width_mils: 8500,
            media_height_mils: 11000,
            preview: true,
            ..PrintLayout::default()
        };
        let waiting = Arc::clone(&link);
        let waiter = thread::spawn(move || waiting.lay_out_and_wait(&layout));
        // The document comes once the layout was asked for, as the app answers.
        let (id, width) = asked.recv().unwrap();
        assert_eq!(width, 8500);
        link.deliver(document(id));
        let got = waiter.join().unwrap().expect("the document");
        assert_eq!(got.layout_id, id);
    }

    #[test]
    fn fr26_a_newer_layout_supersedes_the_one_waited_for() {
        let (link, _) = recording();
        let first = link.lay_out(&PrintLayout::default()).unwrap();
        let second = link.lay_out(&PrintLayout::default()).unwrap();
        assert_eq!(link.document(first), Err(LinkError::Superseded));
        link.deliver(document(second));
        assert_eq!(link.document(second).unwrap().layout_id, second);
    }

    #[test]
    fn fr26_a_layout_the_app_cannot_make_ends_the_wait_with_its_reason() {
        let (link, _) = recording();
        let id = link.lay_out(&PrintLayout::default()).unwrap();
        link.deliver(PrintEvent::LayoutFailed {
            job_id: 4,
            layout_id: id,
            why: "no pages".into(),
        });
        assert_eq!(link.document(id), Err(LinkError::Failed("no pages".into())));
    }

    #[test]
    fn fr26_a_job_withdrawn_in_android_wakes_and_closes_its_dialog() {
        let (link, _) = recording();
        let id = link.lay_out(&PrintLayout::default()).unwrap();
        let closed = Arc::new(Mutex::new(false));
        let flag = Arc::clone(&closed);
        link.on_withdrawn(move || *flag.lock().unwrap() = true);
        let waiting = Arc::clone(&link);
        let waiter = thread::spawn(move || waiting.document(id));
        link.deliver(PrintEvent::Withdrawn { job_id: 4 });
        assert_eq!(waiter.join().unwrap(), Err(LinkError::Withdrawn));
        assert!(*closed.lock().unwrap(), "the dialog was told to close");
        assert_eq!(
            link.lay_out(&PrintLayout::default()),
            Err(LinkError::Withdrawn)
        );
        // A dialog that asks to hear of it afterwards hears at once.
        let late = Arc::new(Mutex::new(false));
        let flag = Arc::clone(&late);
        link.on_withdrawn(move || *flag.lock().unwrap() = true);
        assert!(*late.lock().unwrap());
    }

    #[test]
    fn fr26_a_layout_android_cannot_be_asked_for_fails_with_the_reason() {
        let link = PrintJobLink::new(request(), |_, _| Err("the service is gone".into()));
        assert_eq!(
            link.lay_out(&PrintLayout::default()),
            Err(LinkError::Failed("the service is gone".into()))
        );
        assert_eq!(
            LinkError::Failed("x".into()).outcome(),
            PrintOutcome::Failed("x".into())
        );
        assert_eq!(LinkError::Withdrawn.outcome(), PrintOutcome::Canceled);
    }
}
