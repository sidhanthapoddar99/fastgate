//! Bound the broker's management traffic before it opens TCP connections.
//!
//! Two places serve the management database. One permits a secondary connection for schema
//! preparation and scanning. One is held for a template builder's own PostgreSQL client.

use crate::lock::{self, Held, Mode};
use std::io;
use std::time::{Duration, Instant};

pub(super) const SLOTS: u32 = 4;

#[derive(Clone, Copy)]
pub(crate) enum Traffic {
    Management,
    Schema,
    Builder,
}

pub(crate) fn take(port: u16, traffic: Traffic, timeout: Duration) -> io::Result<Held> {
    let directory = lock::admission_dir()?;
    let slots = match traffic {
        Traffic::Management => 0..2,
        Traffic::Schema => 2..3,
        Traffic::Builder => 3..SLOTS,
    };
    let deadline = Instant::now() + timeout;
    loop {
        for index in slots.clone() {
            let path = directory.join(format!("postgres-{port}-{index}.lock"));
            if let Some(held) = lock::try_acquire(&path, Mode::Exclusive)? {
                return Ok(held);
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the broker's management connection budget is occupied",
            ));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_places_are_bounded_and_leave_one_for_the_build() {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let wait = Duration::from_millis(40);
        let first = take(port, Traffic::Management, wait).unwrap();
        let second = take(port, Traffic::Management, wait).unwrap();
        assert_eq!(
            take(port, Traffic::Management, wait).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        let schema = take(port, Traffic::Schema, wait).unwrap();
        let builder = take(port, Traffic::Builder, wait).unwrap();
        assert_eq!(
            take(port, Traffic::Builder, wait).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        drop(first);
        let again = take(port, Traffic::Management, wait).unwrap();
        drop((second, schema, builder, again));
    }
}
