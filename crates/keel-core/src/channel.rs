//! Talking between threads.

/// Hands an item to another thread; `false` if that thread has stopped.
pub type Deliver<T> = Box<dyn Fn(T) -> bool + Send>;
