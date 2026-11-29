//! The waits and signals between queues of a recording, without its summary.
//!
//! The queue gate needs only the marks that order queues ([`MarkOp::orders_queues`]) to decide whether a submit is held.
//! A summary decodes every record with its state, and a recording that the game makes new in each frame misses the
//! cache, so the summary of the gate was a full decode on the submitting thread (Ocarina of Time, 2026-11-23: a fifth of
//! the render thread). The scan reads the header of each record, follows jumps and calls, and reads the body only of
//! the four records that order queues. The marks come in the order of the summary's stream. The summary itself is made
//! later by the submit, beside the walk.

use super::{MAX_CALL_DEPTH, MAX_RECORDS};
use crate::cache::RecCache;
use crate::error::{NvnError, Result};
use crate::ext::ExtCode;
use crate::marks::MarkOp;
use crate::mem::GuestMem;
use crate::record::{Record, RecordChunk};

/// The operation codes of the header that the scan follows. They are the ones of `record`.
const OP_END: u16 = 0;
const OP_JUMP: u16 = 1;
const OP_CALL: u16 = 2;

/// Appends the marks that order queues of the recording at `handle` and of the recordings it calls, in record order.
pub fn queue_marks<M: GuestMem>(mem: &M, handle: u64, out: &mut Vec<MarkOp>) -> Result<()> {
    scan_marks(mem, handle, out, 0)
}

/// Appends the marks that order queues of `handle`, reusing `RecCache` summaries and cached chunk readers.
pub fn queue_marks_cached<M: GuestMem>(
    cache: &mut RecCache,
    mem: &M,
    handle: u64,
    out: &mut Vec<MarkOp>,
) -> Result<()> {
    scan_marks_cached(cache, mem, handle, out, 0)
}

/// The marks of [`queue_marks`] with the place of each: the guest addresses of the call records that lead to it, from
/// the recording at `handle` inwards, and last the address of its own record. A walk that starts at such a place runs
/// the rest of the recording from that mark: the host splits a submit there (`crate::front::FrontEnd::decode_pieces`).
pub fn queue_marks_at<M: GuestMem>(
    mem: &M,
    handle: u64,
    out: &mut Vec<(MarkOp, Vec<u64>)>,
) -> Result<()> {
    scan(mem, handle, out, &mut Vec::new())
}

#[inline]
fn raw_u32(body: &[u8], i: usize) -> u32 {
    body.get(4 * i..4 * i + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[inline]
fn raw_u64(body: &[u8], i: usize) -> u64 {
    u64::from(raw_u32(body, i)) | (u64::from(raw_u32(body, i + 1)) << 32)
}

#[inline]
fn jump_target(body: &[u8]) -> Result<u64> {
    body.get(..8)
        .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
        .ok_or(NvnError::BadRecord("jump or call"))
}

fn read_mark_raw(op: u16, body: &[u8]) -> MarkOp {
    if op == ExtCode::FenceSync as u16 {
        MarkOp::FenceSync {
            sync: raw_u64(body, 0),
        }
    } else if op == ExtCode::SignalEvent as u16 {
        MarkOp::SignalEvent {
            event: raw_u64(body, 0),
            mode: raw_u32(body, 2),
            value: raw_u32(body, 5),
        }
    } else if op == ExtCode::WaitSync as u16 {
        MarkOp::WaitSync {
            sync: raw_u64(body, 0),
        }
    } else {
        MarkOp::WaitEvent {
            event: raw_u64(body, 0),
            mode: raw_u32(body, 2),
            value: raw_u32(body, 3),
        }
    }
}

fn scan_marks<M: GuestMem>(mem: &M, handle: u64, out: &mut Vec<MarkOp>, depth: u32) -> Result<()> {
    if depth > MAX_CALL_DEPTH {
        return Err(NvnError::BadRecord("calls are nested too deep"));
    }
    let mut reader = RecordChunk::new();
    let mut pos = handle;
    for _ in 0..MAX_RECORDS {
        let (op, _arg, size) = reader.header(mem, pos)?;
        match op {
            OP_END => return Ok(()),
            OP_JUMP => {
                pos = jump_target(reader.payload(mem, pos, size)?)?;
                continue;
            }
            OP_CALL => {
                let h = jump_target(reader.payload(mem, pos, size)?)?;
                scan_marks(mem, h, out, depth + 1)?;
            }
            op if orders_queues(op) => {
                let body = reader.payload(mem, pos, size)?;
                out.push(read_mark_raw(op, body));
            }
            _ => {}
        }
        pos += u64::from(size);
    }
    Err(NvnError::BadRecord("recording does not end"))
}

fn scan_marks_cached<M: GuestMem>(
    cache: &mut RecCache,
    mem: &M,
    handle: u64,
    out: &mut Vec<MarkOp>,
    depth: u32,
) -> Result<()> {
    if cache.cached_queue_marks(handle, out) {
        return Ok(());
    }
    if depth > MAX_CALL_DEPTH {
        return Err(NvnError::BadRecord("calls are nested too deep"));
    }
    cache.scratch.readers[depth as usize].invalidate();
    let mut pos = handle;
    for _ in 0..MAX_RECORDS {
        let (op, _arg, size) = cache.scratch.readers[depth as usize].header(mem, pos)?;
        match op {
            OP_END => return Ok(()),
            OP_JUMP => {
                let body = cache.scratch.readers[depth as usize].payload(mem, pos, size)?;
                pos = jump_target(body)?;
                continue;
            }
            OP_CALL => {
                let body = cache.scratch.readers[depth as usize].payload(mem, pos, size)?;
                let h = jump_target(body)?;
                scan_marks_cached(cache, mem, h, out, depth + 1)?;
            }
            op if orders_queues(op) => {
                let body = cache.scratch.readers[depth as usize].payload(mem, pos, size)?;
                out.push(read_mark_raw(op, body));
            }
            _ => {}
        }
        pos += u64::from(size);
    }
    Err(NvnError::BadRecord("recording does not end"))
}

fn scan<M: GuestMem>(
    mem: &M,
    handle: u64,
    out: &mut Vec<(MarkOp, Vec<u64>)>,
    path: &mut Vec<u64>,
) -> Result<()> {
    let depth = path.len() as u32;
    if depth > MAX_CALL_DEPTH {
        return Err(NvnError::BadRecord("calls are nested too deep"));
    }
    let mut reader = RecordChunk::new();
    let mut pos = handle;
    for _ in 0..MAX_RECORDS {
        let (op, arg, size) = reader.header(mem, pos)?;
        match op {
            OP_END => return Ok(()),
            OP_JUMP | OP_CALL => match reader.read_with_header(mem, pos, op, arg, size)? {
                Record::Jump(to) => {
                    pos = to;
                    continue;
                }
                Record::Call(h) => {
                    path.push(pos);
                    let r = scan(mem, h, out, path);
                    path.pop();
                    r?;
                }
                _ => return Err(NvnError::BadRecord("jump or call")),
            },
            op if orders_queues(op) => {
                if let Record::Ext(x) = reader.read_with_header(mem, pos, op, arg, size)? {
                    let m = match x.code {
                        ExtCode::FenceSync => MarkOp::FenceSync { sync: x.word64(0) },
                        ExtCode::SignalEvent => MarkOp::SignalEvent {
                            event: x.word64(0),
                            mode: x.word(2),
                            value: x.word(5),
                        },
                        ExtCode::WaitSync => MarkOp::WaitSync { sync: x.word64(0) },
                        _ => MarkOp::WaitEvent {
                            event: x.word64(0),
                            mode: x.word(2),
                            value: x.word(3),
                        },
                    };
                    let mut at = path.clone();
                    at.push(pos);
                    out.push((m, at));
                }
            }
            _ => {}
        }
        pos += u64::from(size);
    }
    Err(NvnError::BadRecord("recording does not end"))
}

/// Whether the operation of a header is one of the four extended records that order queues.
#[inline]
fn orders_queues(op: u16) -> bool {
    op == ExtCode::FenceSync as u16
        || op == ExtCode::SignalEvent as u16
        || op == ExtCode::WaitSync as u16
        || op == ExtCode::WaitEvent as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::RecCache;
    use crate::decode::{Ctx, State, summary};
    use crate::descriptors::Descriptors;
    use crate::ext::Ext;
    use crate::mem::VecMem;
    use crate::resource::ResourceTable;

    const BASE: u64 = 0x7000_0000;

    fn put(m: &mut VecMem, at: u64, records: &[Record]) {
        let mut pos = at;
        for r in records {
            let e = r.encode().unwrap();
            m.write(pos, e.as_bytes()).unwrap();
            pos += u64::from(e.len());
        }
    }

    fn wait(value: u32) -> Record {
        Record::Ext(
            Ext::new(ExtCode::WaitEvent, 0)
                .u64(0x15_0000_0100)
                .u32(0)
                .u32(value),
        )
    }

    fn signal(value: u32) -> Record {
        Record::Ext(
            Ext::new(ExtCode::SignalEvent, 0)
                .u64(0x15_0000_0100)
                .u32(1)
                .u32(0)
                .u32(0)
                .u32(value),
        )
    }

    /// A recording that waits, draws, calls one that fences, jumps to a block that signals and ends. A second level of
    /// calls has a wait sync. The scan gives the marks of the summary that order queues, in the same order.
    #[test]
    fn the_scan_gives_the_queue_marks_of_the_summary_in_order() {
        let mut m = VecMem::new(BASE, 8192);
        let (a, b, c, d) = (BASE, BASE + 0x400, BASE + 0x800, BASE + 0xc00);
        put(
            &mut m,
            a,
            &[
                wait(3),
                Record::Draw,
                Record::Ext(Ext::new(ExtCode::Draw, 1).u32(4).u32(0).u32(36).u32(0)),
                Record::Call(b),
                Record::Jump(c),
            ],
        );
        put(
            &mut m,
            b,
            &[
                Record::Ext(Ext::new(ExtCode::FenceSync, 0).u64(0x15_0000_0200)),
                Record::Call(d),
                Record::End,
            ],
        );
        put(&mut m, c, &[Record::Draw, signal(4), Record::End]);
        put(
            &mut m,
            d,
            &[
                Record::Ext(Ext::new(ExtCode::WaitSync, 0).u64(0x15_0000_0300)),
                Record::End,
            ],
        );
        let mut scanned = Vec::new();
        queue_marks(&m, a, &mut scanned).unwrap();

        let (table, desc) = (ResourceTable::new(), Descriptors::default());
        let cx = Ctx {
            mem: &m,
            table: &table,
            desc: &desc,
        };
        let mut cache = RecCache::default();
        let i = summary(&mut cache, &cx, a, &State::default(), 0).unwrap();
        let from_summary: Vec<MarkOp> = cache
            .entry(a, i)
            .unwrap()
            .stream
            .marks
            .iter()
            .map(|m| m.op)
            .filter(MarkOp::orders_queues)
            .collect();

        assert_eq!(scanned.len(), 4, "{scanned:?}");
        assert_eq!(scanned, from_summary);

        let mut cached_empty = Vec::new();
        queue_marks_cached(&mut cache, &VecMem::new(0, 0), a, &mut cached_empty).unwrap();
        assert_eq!(cached_empty, from_summary);

        // Uncached parent calling a cached child hits the child's cached summary marks.
        let e = BASE + 0x1000;
        put(&mut m, e, &[wait(7), Record::Call(a), Record::End]);
        let mut mixed = Vec::new();
        queue_marks_cached(&mut cache, &m, e, &mut mixed).unwrap();
        let mut uncached = Vec::new();
        queue_marks(&m, e, &mut uncached).unwrap();
        assert_eq!(mixed, uncached);

        // The places: the wait and the signal are records of the top level (the jump stays at the top level), the
        // fence is in the call at the top level, the wait sync in the call in that call.
        let mut at = Vec::new();
        queue_marks_at(&m, a, &mut at).unwrap();
        let places: Vec<Vec<u64>> = at.into_iter().map(|(_, p)| p).collect();
        let len = |r: Record| u64::from(r.encode().unwrap().len());
        let draws = len(Record::Draw)
            + len(Record::Ext(
                Ext::new(ExtCode::Draw, 1).u32(4).u32(0).u32(36).u32(0),
            ));
        let call_b = a + len(wait(3)) + draws;
        let call_d = b + len(Record::Ext(
            Ext::new(ExtCode::FenceSync, 0).u64(0x15_0000_0200),
        ));
        assert_eq!(
            places,
            [
                vec![a],
                vec![call_b, b],
                vec![call_b, call_d, d],
                vec![c + len(Record::Draw)],
            ]
        );
    }

    #[test]
    fn a_recording_that_does_not_end_is_an_error() {
        let mut m = VecMem::new(BASE, 256);
        put(&mut m, BASE, &[Record::Jump(BASE)]);
        assert!(queue_marks(&m, BASE, &mut Vec::new()).is_err());
    }
}
