//! Optional gate capacity, applied on top of the runner's weighted test groups.

use std::sync::Arc;
use std::time::Duration;
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    task::JoinHandle,
};

#[derive(Clone)]
pub(super) struct Capacity {
    initial: u32,
    maximum: u32,
    read: Arc<dyn Fn() -> Option<u32> + Send + Sync>,
}

impl Capacity {
    pub(super) fn new(
        initial: u32,
        maximum: u32,
        read: impl Fn() -> Option<u32> + Send + Sync + 'static,
    ) -> Self {
        Self {
            initial,
            maximum,
            read: Arc::new(read),
        }
    }

    pub(super) fn start(&self) -> Running {
        let permits = Arc::new(Semaphore::new(self.initial as usize));
        let clock = self.clone();
        let growth = Arc::clone(&permits);
        let monitor = tokio::spawn(async move {
            let mut width = clock.initial;
            let mut tick = tokio::time::interval(Duration::from_millis(50));
            while width < clock.maximum {
                tick.tick().await;
                if let Some(next) = (clock.read)().filter(|&n| n > width && n <= clock.maximum) {
                    growth.add_permits((next - width) as usize);
                    width = next;
                }
            }
        });
        Running {
            slots: Slots { permits },
            monitor,
        }
    }
}

pub(crate) struct Running {
    pub(crate) slots: Slots,
    monitor: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.monitor.abort();
    }
}

#[derive(Clone)]
pub(crate) struct Slots {
    permits: Arc<Semaphore>,
}

impl Slots {
    pub(crate) async fn reserve(&self, weight: usize) -> OwnedSemaphorePermit {
        Arc::clone(&self.permits)
            .acquire_many_owned(weight as u32)
            .await
            .expect("the runner's case semaphore is never closed")
    }
}
