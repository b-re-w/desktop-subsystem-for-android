//! What the service that started a guest's kernel has it do while it runs. Each order is one line on
//! the input of the kernel's program, which the service holds the other end of: nothing else is
//! kept for it, and the kernel's process wakes only when one comes.

use crate::priority::Speed;

/// One order, and the line that says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// The guest works this fast from now on.
    Work(Speed),
}

impl Order {
    /// The line, with its end.
    pub fn line(self) -> String {
        match self {
            Order::Work(speed) => format!("work {}\n", speed.name()),
        }
    }

    /// The order a line says, with its end or without.
    pub fn parse(line: &str) -> Option<Order> {
        let line = line.trim_end_matches(['\r', '\n']);
        Speed::parse(line.strip_prefix("work ")?).map(Order::Work)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr44_the_kernels_program_reads_the_orders_the_service_writes() {
        for order in [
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
