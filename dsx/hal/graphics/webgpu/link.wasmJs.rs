//! A connection as a page carries it: one MessagePort. The guest's side posts Uint8Arrays, and
//! `null` when it closes; the answers come back as Uint8Arrays.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use js_sys::{Array, Uint8Array};
use wasm_bindgen::prelude::*;
use web_sys::{MessageEvent, MessagePort};

use super::Link;
use crate::done::Signal;

#[derive(Default)]
struct Came {
    bytes: RefCell<VecDeque<Option<Vec<u8>>>>,
    signal: Signal,
}

pub struct PortLink {
    port: MessagePort,
    came: Rc<Came>,
    _told: Closure<dyn FnMut(MessageEvent)>,
}

impl PortLink {
    pub fn new(port: MessagePort) -> PortLink {
        let came = Rc::new(Came::default());
        let place = came.clone();
        let told = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            let bytes = event.data().dyn_into::<Uint8Array>().ok();
            place
                .bytes
                .borrow_mut()
                .push_back(bytes.map(|one| one.to_vec()));
            place.signal.fire();
        });
        // Setting the handler starts the port, so nothing sent before is missed.
        port.set_onmessage(Some(told.as_ref().unchecked_ref()));
        PortLink {
            port,
            came,
            _told: told,
        }
    }
}

impl Link for PortLink {
    async fn read(&mut self) -> Option<Vec<u8>> {
        loop {
            let seen = self.came.signal.count();
            let next = self.came.bytes.borrow_mut().pop_front();
            if let Some(next) = next {
                return next;
            }
            self.came.signal.past(seen).await;
        }
    }

    fn write(&mut self, bytes: Vec<u8>) {
        let bytes = Uint8Array::from(&bytes[..]);
        // The bytes go over whole, without being copied again. A port that is closed takes
        // nothing, and whoever closed it waits for nothing.
        let moved = Array::of1(&bytes.buffer());
        let _ = self.port.post_message_with_transferable(&bytes, &moved);
    }
}

impl Drop for PortLink {
    fn drop(&mut self) {
        self.port.set_onmessage(None);
        self.port.close();
    }
}
