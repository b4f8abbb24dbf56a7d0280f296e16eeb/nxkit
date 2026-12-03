//! The UIKit scene starts and stops the mixer’s RemoteIO output.

use super::{Mixer, Ordering, OutState};

impl Mixer {
    pub(crate) fn set_foreground(&self, active: bool) -> Result<(), String> {
        let out = self
            .out
            .lock()
            .map_err(|_| "the output lock was poisoned")?;
        if self.foreground.load(Ordering::Relaxed) != active {
            if let OutState::Device(device) = &*out {
                device.set_foreground(active)?;
            }
            self.foreground.store(active, Ordering::Relaxed);
        }
        Ok(())
    }
}
