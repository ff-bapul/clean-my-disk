//! Progress shared between a worker thread and whoever is watching it.

use anyhow::{Result, ensure};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub struct Progress {
    step: Mutex<&'static str>,
    done: AtomicU64,
    /// 0 while the total is not known yet.
    total: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    pub fn start(&self, step: &'static str, total: u64) {
        *self.step.lock().unwrap() = step;
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
    }

    pub fn add(&self, n: u64) {
        self.done.fetch_add(n, Relaxed);
    }

    pub fn set(&self, n: u64) {
        self.done.store(n, Relaxed);
    }

    pub fn step(&self) -> &'static str {
        *self.step.lock().unwrap()
    }

    pub fn done(&self) -> u64 {
        self.done.load(Relaxed)
    }

    pub fn total(&self) -> u64 {
        self.total.load(Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        ensure!(!self.is_cancelled(), "cancelled");
        Ok(())
    }
}
