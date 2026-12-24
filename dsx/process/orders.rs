//! What the service that started a guest's kernel has it do while it runs. Each order is one line on
//! the input of the kernel's program, which the service holds the other end of: nothing else is
//! kept for it, and the kernel's process wakes only when one comes.

use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::priority::Speed;

/// What the kernel's program ends with, for the service to tell whose failure an end is.
pub mod code {
    /// The kernel powered off.
    pub const HALTED: u8 = 0;
    /// The kernel panicked (`HOSTED_HALT_PANIC`).
    pub const PANICKED: u8 = 2;
    /// The kernel's own code faulted.
    pub const FAULTED: u8 = 3;
    /// This computer could not run the kernel: nothing of it ran.
    pub const NOT_RUN: u8 = 4;
    /// The file given is no kernel this program can run, on any computer.
    pub const UNUSABLE: u8 = 5;
    /// The host refused the running kernel memory it cannot go on without.
    pub const HOST_REFUSED: u8 = 6;
    /// The guest asked to start again (`HOSTED_HALT_RESTART`): the kernel ended by itself, as in
    /// [`HALTED`].
    pub const RESTARTED: u8 = 7;

    /// The codes that mean the kernel ran and ended by itself. Every other end is the host's
    /// doing: a program the host ends has 1, a signal's or an exception's code. The kernel halts
    /// with 1 only where the program and the kernel do not belong together.
    pub const KERNELS_OWN: [u8; 4] = [HALTED, RESTARTED, PANICKED, FAULTED];
}

/// One order, and the line that says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// The guest's programs rest, each where it is, until [`Order::GoOn`].
    Rest,
    GoOn,
    /// No process of the guest holds a page of a file that it only reads, until it touches it
    /// again, and the kernel's process gives back what it does not use.
    LetGo,
    /// The guest works this fast from now on.
    Work(Speed),
}

impl Order {
    /// The line, with its end.
    pub fn line(self) -> String {
        match self {
            Order::Rest => "rest\n".to_owned(),
            Order::GoOn => "go on\n".to_owned(),
            Order::LetGo => "let go\n".to_owned(),
            Order::Work(speed) => format!("work {}\n", speed.name()),
        }
    }

    /// The order a line says, with its end or without.
    pub fn parse(line: &str) -> Option<Order> {
        match line.trim_end_matches(['\r', '\n']) {
            "rest" => Some(Order::Rest),
            "go on" => Some(Order::GoOn),
            "let go" => Some(Order::LetGo),
            line => Speed::parse(line.strip_prefix("work ")?).map(Order::Work),
        }
    }
}

/// The input of the kernel's program while it runs, which every clone writes to: each line is an
/// order, and its end is the machine's power button (`--orders`, `--power-button`).
#[derive(Clone, Default)]
pub struct KernelOrders(Arc<Mutex<Option<Box<dyn Write + Send>>>>);

impl KernelOrders {
    fn lock(&self) -> MutexGuard<'_, Option<Box<dyn Write + Send>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A kernel starts that reads `input`.
    pub fn begin(&self, input: impl Write + Send + 'static) {
        *self.lock() = Some(Box::new(input));
    }

    /// Ends the input: a kernel that still runs has the guest shut down, as a VM's shutdown driver
    /// does. Says whether there was one.
    pub fn end(&self) -> bool {
        self.lock().take().is_some()
    }

    fn give(&self, order: Order) -> Result<(), String> {
        let mut input = self.lock();
        let input = input.as_mut().ok_or("the guest's kernel does not run")?;
        (input.write_all(order.line().as_bytes()))
            .and_then(|()| input.flush())
            .map_err(|why| format!("the guest's kernel does not take orders: {why}"))
    }

    /// Has every program of the guest rest where it is.
    pub fn freeze(&self) -> Result<(), String> {
        self.give(Order::Rest)
    }

    /// Lets them go on.
    pub fn thaw(&self) -> Result<(), String> {
        self.give(Order::GoOn)
    }

    /// Has no process of the guest hold a page of a file it only reads, until it touches it again,
    /// and the kernel's process give back what it does not use.
    pub fn let_go(&self) -> Result<(), String> {
        self.give(Order::LetGo)
    }

    /// Has the guest work at `speed`, by the priority the host gives its processes.
    pub fn work(&self, speed: Speed) -> Result<(), String> {
        self.give(Order::Work(speed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was written to a kernel's input.
    #[derive(Clone, Default)]
    struct Input(Arc<Mutex<Vec<u8>>>);

    impl Write for Input {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn fr10_nfr1_freezing_thawing_and_letting_go_are_orders_the_kernel_reads() {
        let (orders, input) = (KernelOrders::default(), Input::default());
        assert!(orders.freeze().is_err(), "no kernel runs");
        orders.begin(input.clone());
        orders.freeze().unwrap();
        orders.clone().thaw().unwrap();
        orders.let_go().unwrap();
        orders.work(Speed::Frugal).unwrap();
        let written = String::from_utf8(input.0.lock().unwrap().clone()).unwrap();
        let read: Vec<_> = written.lines().map(Order::parse).collect();
        assert_eq!(
            read,
            [
                Some(Order::Rest),
                Some(Order::GoOn),
                Some(Order::LetGo),
                Some(Order::Work(Speed::Frugal))
            ]
        );
        assert!(orders.end());
        assert!(!orders.end());
        assert!(orders.thaw().is_err());
        // The kernel saw the end of its input: nothing holds it any longer.
        assert_eq!(Arc::strong_count(&input.0), 1);
    }

    #[test]
    fn fr10_the_kernels_program_reads_the_orders_the_service_writes() {
        for order in [
            Order::Rest,
            Order::GoOn,
            Order::LetGo,
            Order::Work(Speed::Full),
            Order::Work(Speed::Usual),
            Order::Work(Speed::Frugal),
        ] {
            assert_eq!(Order::parse(&order.line()), Some(order));
            assert!(order.line().ends_with('\n'));
        }
        assert_eq!(Order::parse("work hard"), None);
        assert_eq!(Order::parse(""), None);
    }
}
