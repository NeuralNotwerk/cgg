//! Stopping a run at its time limit (`RunOptions::timeout_ms`).
//!
//! The limit is a thread-local of the run's own threads: one pool serves
//! one run, so it is never shared between two analyses in one process, and
//! any code the run reaches can ask without a parameter threaded to it.
//!
//! A run past its limit leaves by unwinding with [`TimedOut`], which rayon
//! carries out of the pool to the one place that turns it into an error
//! (`cgg::analyze`). As an `Err` it could be mistaken for the failure of one
//! optional step and swallowed. Everything the run owns is dropped on the
//! way, temporary directories included.
//!
//! Without a limit a [`check`] is one thread-local read.

use std::cell::Cell;
use std::time::Instant;

thread_local! {
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// The panic payload of a run that reached its limit.
#[derive(Clone, Copy, Debug)]
pub struct TimedOut;

/// Set the calling thread's limit; `None` for none.
pub fn set(deadline: Option<Instant>) {
    DEADLINE.set(deadline);
}

/// Unwind with [`TimedOut`] once this thread's limit has passed.
///
/// Called between units of work (files, phases, steps of a walk), and never
/// while holding a lock.
#[inline]
pub fn check() {
    if let Some(d) = DEADLINE.get()
        && Instant::now() >= d
    {
        // Not `panic!`: no panic hook, so nothing is printed.
        std::panic::resume_unwind(Box::new(TimedOut));
    }
}
