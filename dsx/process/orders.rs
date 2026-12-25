//! What the service that started a guest's kernel has it do while it runs. Each order is one line on
//! the input of the kernel's program, which the service holds the other end of: nothing else is
//! kept for it, and the kernel's process wakes only when one comes.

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Order {
    /// The guest's programs rest, each where it is, until [`Order::GoOn`].
    Rest,
    GoOn,
    /// No process of the guest holds a page of a file that it only reads, until it touches it
    /// again, and the kernel's process gives back what it does not use.
    LetGo,
    /// The guest works this fast from now on.
    Work(Speed),
    /// The user opened the app whose processes go by this name, or without one a program that runs
    /// from every other's: its process is made while the guest hears of it, if none runs.
    Opens(Option<String>),
    /// The guest shuts itself down, as at the end of the input with `--power-button`, but with the
    /// input there for [`Order::End`].
    PowerOff,
    /// The kernel writes what it holds to its disks and powers off by itself, as the guest did not.
    End,
}

impl Order {
    /// The line, with its end.
    pub fn line(&self) -> String {
        match self {
            Order::Rest => "rest\n".to_owned(),
            Order::GoOn => "go on\n".to_owned(),
            Order::LetGo => "let go\n".to_owned(),
            Order::Work(speed) => format!("work {}\n", speed.name()),
            Order::Opens(None) => "opens\n".to_owned(),
            Order::Opens(Some(name)) => format!("opens {name}\n"),
            Order::PowerOff => "power off\n".to_owned(),
            Order::End => "end\n".to_owned(),
        }
    }

    /// The order a line says, with its end or without.
    pub fn parse(line: &str) -> Option<Order> {
        match line.trim_end_matches(['\r', '\n']) {
            "rest" => Some(Order::Rest),
            "go on" => Some(Order::GoOn),
            "let go" => Some(Order::LetGo),
            "power off" => Some(Order::PowerOff),
            "end" => Some(Order::End),
            "opens" => Some(Order::Opens(None)),
            line => match line.split_once(' ')? {
                ("work", speed) => Speed::parse(speed).map(Order::Work),
                ("opens", name) if !name.is_empty() => Some(Order::Opens(Some(name.to_owned()))),
                _ => None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr10_the_kernels_program_reads_the_orders_the_service_writes() {
        for order in [
            Order::Rest,
            Order::GoOn,
            Order::LetGo,
            Order::Work(Speed::Full),
            Order::Work(Speed::Usual),
            Order::Work(Speed::Frugal),
            Order::Opens(None),
            Order::Opens(Some("com.example.app".to_owned())),
            Order::PowerOff,
            Order::End,
        ] {
            assert!(order.line().ends_with('\n'));
            assert_eq!(Order::parse(&order.line()), Some(order));
        }
        assert_eq!(Order::parse("work hard"), None);
        assert_eq!(Order::parse("opens "), None);
        assert_eq!(Order::parse(""), None);
    }
}
