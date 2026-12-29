//! Talking between threads.

use super::messages::Message;

/// Hands an item to another thread; `false` if that thread has stopped.
pub type Deliver<T> = Box<dyn Fn(T) -> bool + Send>;

/// Hands a message to another thread, if it wants it; `false` if that thread has stopped.
pub type Listener = Box<dyn Fn(&Message) -> bool + Send>;
