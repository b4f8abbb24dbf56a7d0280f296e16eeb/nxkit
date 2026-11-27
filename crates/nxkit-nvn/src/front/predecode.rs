//! Speculative summary-cache warming for held submits.

use super::{FrontEnd, GpuSpace, GuestMem};
use crate::cmdbuf::CommandHandle;
use crate::decode::{Ctx, summary};
use crate::error::Result;

impl<S: GpuSpace, M: GuestMem> FrontEnd<S, M> {
    /// Speculatively decodes `handles` on `queue` into the summary cache without mutating the open frame,
    /// the queue state, or render conditions.
    pub fn predecode_on(&mut self, queue: usize, handles: &[CommandHandle]) -> Result<()> {
        let cx = Ctx {
            mem: &self.mem,
            table: &self.table,
            desc: &self.descriptors,
        };
        let mut sim = self.queues.entry(queue).or_default().clone();
        for handle in handles {
            let i = summary(&mut self.cache, &cx, handle.0, &sim, 0)?;
            if let Some(s) = self.cache.entry(handle.0, i) {
                sim.apply(&s.delta);
            }
        }
        Ok(())
    }
}
