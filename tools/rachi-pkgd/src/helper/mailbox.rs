//! Messages from a thread to the code that waits for them without blocking
//! its own: `zbus` runs the connection on the thread that waits.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};

struct Inner<Item> {
    items: VecDeque<Item>,
    waiting: Option<Waker>,
}

/// Many may put, one takes.
pub struct Mailbox<Item>(Mutex<Inner<Item>>);

impl<Item> Default for Mailbox<Item> {
    fn default() -> Self {
        Self(Mutex::new(Inner {
            items: VecDeque::new(),
            waiting: None,
        }))
    }
}

impl<Item> Mailbox<Item> {
    fn inner(&self) -> MutexGuard<'_, Inner<Item>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn put(&self, item: Item) {
        let waiting = {
            let mut inner = self.inner();
            inner.items.push_back(item);
            inner.waiting.take()
        };
        if let Some(waker) = waiting {
            waker.wake();
        }
    }

    pub async fn take(&self) -> Item {
        poll_fn(|context| {
            let mut inner = self.inner();
            match inner.items.pop_front() {
                Some(item) => Poll::Ready(item),
                None => {
                    inner.waiting = Some(context.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}
