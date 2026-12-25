use std::io::{BufRead, Write};
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::Context;

use crate::console::Console;
use crate::worker::RunState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Pause,
    Run,
    Restart,
    Off,
}

fn order(line: &str) -> Option<Order> {
    Some(match line.trim() {
        "pause" => Order::Pause,
        "run" => Order::Run,
        "restart" => Order::Restart,
        "off" => Order::Off,
        _ => return None,
    })
}

pub struct Remote {
    orders: Receiver<Order>,
    told: &'static str,
}

impl Remote {
    pub fn new(ctx: &Context) -> Remote {
        let (tx, orders) = channel();
        let ctx = ctx.clone();
        // It ends when the launcher does; the console goes on.
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if order(&line).is_some_and(|o| tx.send(o).is_err()) {
                    return;
                }
                ctx.request_repaint();
            }
        });
        Remote { orders, told: "" }
    }

    pub fn next(&self) -> Option<Order> {
        self.orders.try_recv().ok()
    }

    pub fn tell(&mut self, c: &Console) {
        let now = match c.snap.state {
            _ if c.trouble().is_some() => "stopped",
            RunState::Paused => "paused",
            RunState::Running if c.has_picture() => "running",
            _ => "starting",
        };
        if std::mem::replace(&mut self.told, now) != now {
            // Nobody may be listening any more.
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{now}").and_then(|()| out.flush());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_are_words() {
        assert_eq!(["pause", "run\r", "restart", "off"].map(order), [Order::Pause, Order::Run, Order::Restart, Order::Off].map(Some));
        assert_eq!(order("eject everything"), None);
    }
}
