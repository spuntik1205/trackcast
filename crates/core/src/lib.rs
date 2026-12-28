//! Everything Trackcast knows that is not user interface.
//!
//! The pack format and the studio protocol are documented in `docs/` so other
//! clients, such as the planned Android app, can implement them without this crate.

pub mod dub;
pub mod hash;
pub mod i18n;
pub mod legacy;
pub mod matching;
pub mod media;
pub mod net;
pub mod pack;
pub mod project;
pub mod session;
pub mod sound;
pub mod source;
pub mod subtitles;

pub use project::{Character, Clip, Project};

use std::{
    process::Child,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

/// Shared between a long-running job and whoever displays or cancels it.
#[derive(Default)]
pub struct Progress {
    permille: AtomicU32,
    cancelled: AtomicBool,
    /// Programs working for this job.
    children: Mutex<Vec<Weak<Mutex<Child>>>>,
    /// Parts of this job, which are cancelled with it.
    parts: Mutex<Vec<Weak<Progress>>>,
}

impl Progress {
    pub fn set(&self, fraction: f64) {
        let value = (fraction.clamp(0.0, 1.0) * 1000.0) as u32;
        self.permille.store(value, Ordering::Relaxed);
    }

    pub fn fraction(&self) -> f32 {
        self.permille.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// Also stops the job's programs, so none is left behind if the app quits next.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        for child in self.children.lock().unwrap().drain(..) {
            if let Some(child) = child.upgrade() {
                let _ = child.lock().unwrap().kill();
            }
        }
        for part in self.parts.lock().unwrap().drain(..) {
            if let Some(part) = part.upgrade() {
                part.cancel();
            }
        }
    }

    /// A part of this job that can also be cancelled alone.
    pub(crate) fn part(&self) -> Arc<Self> {
        let part = Arc::new(Self::default());
        let mut parts = self.parts.lock().unwrap();
        parts.retain(|part| part.strong_count() > 0);
        parts.push(Arc::downgrade(&part));
        // Checked under the lock, as in `watch`.
        if self.cancelled.load(Ordering::Relaxed) {
            part.cancel();
        }
        part
    }

    /// Makes `cancel` stop `child`, at once if the job is already cancelled.
    pub(crate) fn watch(&self, child: &Arc<Mutex<Child>>) {
        let mut children = self.children.lock().unwrap();
        children.retain(|child| child.strong_count() > 0);
        children.push(Arc::downgrade(child));
        // Checked under the lock: `cancel` either finds the child or was seen here.
        if self.cancelled.load(Ordering::Relaxed) {
            let _ = child.lock().unwrap().kill();
        }
    }

    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.cancelled.load(Ordering::Relaxed),
            i18n::t("Cancelled")
        );
        Ok(())
    }
}
