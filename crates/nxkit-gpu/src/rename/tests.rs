//! Tests of the renamer, with the guest and state helpers of the test files.

use super::*;
use std::cell::RefCell;

mod keys;
mod learn;
mod masks;
mod state;

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn frame(l: &mut Learn, v: Verdict) -> Option<Class> {
    l.tick();
    l.observe(v)
}

fn renamed() -> Learn {
    let mut l = Learn::new();
    for _ in 0..LEARN_FRAMES {
        frame(&mut l, Verdict::Clean);
    }
    assert_eq!(l.class(), Class::Rename);
    l
}

/// A guest memory for the state machine: bytes by address.
struct Guest(RefCell<Vec<u8>>);

impl Guest {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let m = self.0.borrow();
        let a = (addr - BASE) as usize;
        match m.get(a..a + buf.len()) {
            Some(s) => {
                buf.copy_from_slice(s);
                true
            }
            None => false,
        }
    }

    fn set(&self, addr: u64, w: &[u32]) {
        let mut m = self.0.borrow_mut();
        let a = (addr - BASE) as usize;
        m[a..a + 4 * w.len()].copy_from_slice(&words(w));
    }
}

const BASE: u64 = 0x1000;
const SUM: u64 = BASE + 0x100;

fn state_with_sum() -> State {
    let mut st = State::default();
    st.candidate(SUM, 0x40);
    st
}

/// One game frame as the host sees it: the CPU resets the word, the frame is flushed, the GPU adds `sum` into it and the
/// wait reads the bytes after the frame.
fn play(st: &mut State, g: &Guest, fence: u64, sum: u32, reset: bool) -> Flushed {
    if reset {
        g.set(SUM, &[0]);
    }
    let bound = [(SUM, 0x40)];
    let f = st.flush(
        fence,
        &bound,
        &|r| vec![false; r.len()],
        &|| Vec::new(),
        &|a, b| g.read(a, b),
    );
    // The GPU adds into the guest word when the frame is not renamed.
    if f.renamed.is_empty() {
        let mut w = [0u8; 4];
        g.read(SUM, &mut w);
        g.set(SUM, &[u32::from_le_bytes(w) + sum]);
    }
    st.waited(fence, fence, &|a, b| g.read(a, b));
    f
}

/// One judged frame of a read-only range: the flush, the CPU writing a word in flight, the wait.
fn judged_frame(st: &mut State, g: &Guest, fence: u64, write: bool) -> Flushed {
    let f = st.flush(
        fence,
        &[(SUM, 0x40)],
        &|r| vec![false; r.len()],
        &|| Vec::new(),
        &|a, b| g.read(a, b),
    );
    if write {
        g.set(SUM + 4, &[fence as u32]);
    }
    st.before_wait(fence, &|a, b| g.read(a, b));
    st.waited(fence, fence, &|a, b| g.read(a, b));
    f
}

fn run_to(st: &mut State, g: &Guest, last: u64) {
    for fence in st.frame + 1..=last {
        st.flush(
            fence,
            &[(SUM, 0x40)],
            &|r| vec![false; r.len()],
            &|| Vec::new(),
            &|a, b| g.read(a, b),
        );
    }
}

/// `cpu_word` of a judged frame in which the CPU writes nothing.
const NO_CPU: u32 = u32::MAX;

/// A judged frame of a written range, as the host sees it: the flush gives the range a copy (a probe). The CPU writes
/// `cpu_word` after it. The wait begins (`landed` says whether the GPU's word has already gone back into guest memory).
/// Then the GPU is done with a copy that has `gpu_word` changed.
fn judged_rw(
    st: &mut State,
    g: &Guest,
    fence: u64,
    cpu_word: u32,
    gpu_word: u32,
    landed: bool,
) -> Flushed {
    let f = st.flush(
        fence,
        &[(SUM, 0x40)],
        &|r| vec![false; r.len()],
        &|| Vec::new(),
        &|a, b| g.read(a, b),
    );
    assert_eq!(
        f.renamed.len(),
        1,
        "the range gets a copy in the judged frame"
    );
    assert_eq!(f.renamed[0].kind, Kind::Probe);
    if st.cands[&SUM].learn.class() == Class::Merge {
        assert_eq!(f.renamed[0].cmask, st.cands[&SUM].cmask);
    } else {
        assert!(
            f.renamed[0].cmask.iter().all(|w| *w == 0),
            "no CPU word yet"
        );
    }
    assert!(f.watching && !f.sampling);
    let mut start = vec![0u8; f.renamed[0].len as usize];
    g.read(SUM, &mut start);
    let mut end = start.clone();
    let at = 4 * gpu_word as usize;
    end[at..at + 4].copy_from_slice(&(fence as u32 + 1000).to_le_bytes());
    if cpu_word != NO_CPU {
        g.set(SUM + 4 * u64::from(cpu_word), &[fence as u32]);
    }
    if landed {
        g.set(SUM + 4 * u64::from(gpu_word), &[fence as u32 + 1000]);
    }
    st.before_wait(fence, &|a, b| g.read(a, b));
    st.probed(fence, SUM, &end, &start);
    f
}

fn never_range() -> State {
    let mut st = State::default();
    st.candidate(SUM, 0x40);
    let c = st.cands.get_mut(&SUM).unwrap();
    c.learn.set(Class::Never);
    c.quiet = NEVER_FAST_PROBES;
    st
}

fn key(prog: u64, slot: u32, size: u32) -> Key {
    Key {
        prog,
        slot_stage: slot,
        size: size.next_multiple_of(256),
    }
}

fn binding(addr: u64, size: u32, k: Key) -> Binding {
    Binding {
        addr,
        size,
        key: k,
        at: (0, 0, 0),
    }
}

/// A state that has learned from the range at `SUM` that the binding `k` is a merge range.
fn taught(k: Key) -> State {
    let mut st = State::default();
    st.candidate(SUM, 0x40);
    {
        let c = st.cands.get_mut(&SUM).unwrap();
        c.learn.set(Class::Merge);
        c.hits = SNAPSHOT_HITS;
        c.cmask = vec![0b0010];
        c.gmask = vec![0b0100];
    }
    st.adopt(&[binding(SUM, 0x40, k)]);
    st.push_keys(SUM);
    st
}

#[test]
fn overlapped_before_wait_defers_past_older_wait_and_promotes_watch_and_never() {
    let Ok(ctx) = nxkit_metal::Context::system_default() else {
        return;
    };
    let mem = Arc::new(nxkit_metal::GuestMemory::allocate(&ctx, 1 << 20).unwrap());
    let guest = nxkit_metal::GuestSpace::over(&mem).unwrap();
    let base = guest.address_map().gpu_base();
    let renamer = Renamer::new(&ctx, guest.clone());

    let rw_addr = base + 0x1_0000;
    let ro_addr = base + 0x2_0000;
    {
        let mut st = lock(&renamer.state);
        st.frame = LEARN_PERIOD - 1;
        st.candidate(rw_addr, 0x40);
        st.cands.get_mut(&rw_addr).unwrap().learn.set(Class::Never);
        st.watch_read_only(ro_addr, 0x40);
    }

    let bound = [(rw_addr, 0x40), (ro_addr, 0x40)];
    let flush_step = |fence: u64| {
        let mut st = lock(&renamer.state);
        let read = renamer.reader();
        let f = st.flush(fence, &bound, &|r| vec![false; r.len()], &Vec::new, &read);
        if f.watching || renamer.watching.load(Ordering::Relaxed) != 0 {
            renamer
                .watching
                .store(st.min_watching_fence(), Ordering::Release);
        }
        f
    };

    let f10 = flush_step(10);
    assert!(f10.watching);
    assert_eq!(renamer.watching.load(Ordering::Acquire), 10);

    // Overlapped wait for fence 10 waits on older=9 and calls before_wait(9): must not freeze samples.
    renamer.before_wait(9);
    {
        let st = lock(&renamer.state);
        assert!(st.cands[&ro_addr].sample.as_ref().unwrap().atwait.is_none());
        assert!(st.cands[&rw_addr].sample.as_ref().unwrap().atwait.is_none());
        assert_eq!(renamer.watching.load(Ordering::Acquire), 10);
    }

    // CPU writes to both buffers while preparing frame 11.
    guest.write(ro_addr - base, &words(&[0x1111_2222])).unwrap();
    guest
        .write(rw_addr - base + 4, &words(&[0x3333_4444]))
        .unwrap();

    // Flush 11 judges RO Watch directly (promoting to Snapshot) while keeping fence 10's Probe alive.
    let f11 = flush_step(11);
    {
        let st = lock(&renamer.state);
        assert_eq!(st.cands[&ro_addr].learn.class(), Class::Snapshot);
        assert!(
            f11.renamed
                .iter()
                .any(|r| r.addr == ro_addr && r.kind == Kind::Snapshot)
        );
        assert!(st.cands[&rw_addr].sample.as_ref().unwrap().atwait.is_none());
        assert_eq!(renamer.watching.load(Ordering::Acquire), 10);
    }

    // Overlapped wait for fence 11 waits on older=10 and calls before_wait(10): captures CPU writes.
    renamer.before_wait(10);
    assert_eq!(renamer.watching.load(Ordering::Acquire), 0);
    {
        let mut st = lock(&renamer.state);
        assert!(st.cands[&rw_addr].sample.as_ref().unwrap().atwait.is_some());
        let start = vec![0u8; 0x40];
        let mut end = start.clone();
        end[8..12].copy_from_slice(&0x5555_6666u32.to_le_bytes());
        st.probed(10, rw_addr, &end, &start);
        assert_eq!(st.cands[&rw_addr].learn.class(), Class::Merge);
    }
}

#[test]
fn reprobing_merge_range_preserves_cmask_and_cvals() {
    let g = Guest(RefCell::new(vec![0u8; 0x200]));
    g.set(SUM + 4, &[0xdead_beef]);
    let mut st = State {
        frame: LEARN_PERIOD - 1,
        ..State::default()
    };
    st.candidate(SUM, 0x40);
    {
        let c = st.cands.get_mut(&SUM).unwrap();
        c.learn.set(Class::Merge);
        c.hits = SNAPSHOT_HITS;
        c.cmask = vec![0b0010];
        c.gmask = vec![0b0100];
        c.rest_until = 0;
    }

    let bound = [(SUM, 0x40)];
    let f = st.flush(42, &bound, &|r| vec![false; r.len()], &Vec::new, &|a, b| {
        g.read(a, b)
    });
    assert!(f.watching && !f.sampling);
    assert_eq!(f.renamed.len(), 1);
    let r = &f.renamed[0];
    assert_eq!(r.kind, Kind::Probe);
    assert_eq!(r.cmask, vec![0b0010]);
    assert_eq!(r.gmask, vec![0b0100]);
    assert_eq!(r.start.len(), 0x40);
    assert_eq!(&r.start[4..8], &0xdead_beefu32.to_le_bytes());
    assert!(r.cvals.is_empty());
}

#[test]
fn snapshot_ignores_others_and_ro_partial_overlap_but_not_rw_partial() {
    let g = Guest(RefCell::new(vec![0u8; 0x400]));
    let snap = SUM;
    let ro_overlap = SUM + 0x20;
    let rw_overlap = SUM + 0x20;

    // 1) Snapshot accepts others=true and a read-only partial overlap, while Rename still rejects both.
    let mut st = State::default();
    st.watch_read_only(snap, 0x40);
    st.cands.get_mut(&snap).unwrap().learn.set(Class::Snapshot);
    st.watch_read_only(ro_overlap, 0x40);

    let ren = SUM + 0x200;
    let ren_ro_overlap = ren + 0x20;
    st.candidate(ren, 0x40);
    st.cands.get_mut(&ren).unwrap().learn.set(Class::Rename);
    st.watch_read_only(ren_ro_overlap, 0x40);

    let bound = [
        (snap, 0x40),
        (ro_overlap, 0x40),
        (ren, 0x40),
        (ren_ro_overlap, 0x40),
    ];
    let f = st.flush(1, &bound, &|r| vec![true; r.len()], &Vec::new, &|a, b| {
        g.read(a, b)
    });
    assert!(
        f.renamed
            .iter()
            .any(|r| r.addr == snap && r.kind == Kind::Snapshot)
    );
    assert!(!f.renamed.iter().any(|r| r.addr == ren));

    // Rename still rejects even when partial overlap is absent, if others=true.
    let f_no_partial = st.flush(
        2,
        &[(ren, 0x40)],
        &|r| vec![true; r.len()],
        &Vec::new,
        &|a, b| g.read(a, b),
    );
    assert!(f_no_partial.renamed.is_empty());

    // 2) Snapshot rejects a writable (!ro) partial overlap.
    let mut st2 = State::default();
    st2.watch_read_only(snap, 0x40);
    st2.cands.get_mut(&snap).unwrap().learn.set(Class::Snapshot);
    st2.candidate(rw_overlap, 0x40);
    let f2 = st2.flush(
        1,
        &[(snap, 0x40), (rw_overlap, 0x40)],
        &|r| vec![true; r.len()],
        &Vec::new,
        &|a, b| g.read(a, b),
    );
    assert!(f2.renamed.is_empty());
}

#[test]
fn rename_map_with_gpu_writes_merges_and_matches_overlaps() {
    let m = RenameMap::with_gpu_writes(
        Vec::new(),
        &[(0x2000, 0x2100), (0x1000, 0x1080), (0x1080, 0x1100)],
        &[(0x10f0, 0x1200)],
    );
    assert!(!m.is_gpu_written(0x0ff0, 0x10));
    assert!(m.is_gpu_written(0x0ff0, 0x14));
    assert!(m.is_gpu_written(0x1180, 0x10));
    assert!(!m.is_gpu_written(0x1200, 0x10));
    assert!(m.is_gpu_written(0x2050, 0x80));
    assert!(!m.is_gpu_written(0x2050, 0));
}

#[test]
fn big_candidate_learns_prefix_and_promotes_to_merge_on_constant_reset() {
    let big_size = 2 << 20;
    let head = BIG_HEAD_BYTES as usize;
    let expected_blocks = (head / 4).div_ceil(32);
    let mut mem = vec![0u8; head];
    let read_mem = |mem: &[u8], a: u64, b: &mut [u8]| {
        let off = (a - SUM) as usize;
        if off + b.len() <= mem.len() {
            b.copy_from_slice(&mem[off..off + b.len()]);
            true
        } else {
            false
        }
    };
    let mut st = State {
        fast_only: true,
        frame: LEARN_PERIOD - 1,
        ..State::default()
    };
    st.big_candidate(SUM, big_size);
    assert_eq!(st.cands[&SUM].learn.class(), Class::Learning);

    let bound = [(SUM, big_size)];
    let f = st.flush(10, &bound, &|r| vec![false; r.len()], &Vec::new, &|a, b| {
        read_mem(&mem, a, b)
    });
    assert!(f.sampling && !f.watching);
    assert_eq!(st.cands[&SUM].sample.as_ref().unwrap().pre.len(), head);

    // GPU writes word 0 (0 -> 42) and word 1 (0 -> 99); honest waited captures post.
    mem[0..4].copy_from_slice(&42u32.to_le_bytes());
    mem[4..8].copy_from_slice(&99u32.to_le_bytes());
    st.waited(10, 10, &|a, b| read_mem(&mem, a, b));

    // CPU resets ONLY word 0 back to constant 0 before the next flush; word 1 stays 99.
    mem[0..4].copy_from_slice(&0u32.to_le_bytes());
    let f2 = st.flush(11, &bound, &|r| vec![false; r.len()], &Vec::new, &|a, b| {
        read_mem(&mem, a, b)
    });
    assert_eq!(st.cands[&SUM].learn.class(), Class::Merge);
    let r = f2.renamed.iter().find(|r| r.addr == SUM).unwrap();
    assert_eq!(r.kind, Kind::Merge);
    assert_eq!(r.cmask.len(), expected_blocks);
    assert_eq!(r.gmask.len(), expected_blocks);
    assert_eq!(r.cmask[0], 0b0001);
    assert_eq!(r.gmask[0], 0b0010);
    assert_eq!(r.rmask[0], 0b0001);
    assert_eq!(r.cvals, vec![0]);
}

#[test]
fn overlapping_snapshots_coalesce_into_single_union_range() {
    let g = Guest(RefCell::new(vec![0u8; 0x400]));
    let mut st = State::default();
    st.watch_read_only(SUM, 0x40);
    st.cands.get_mut(&SUM).unwrap().learn.set(Class::Snapshot);
    st.watch_read_only(SUM + 0x20, 0x40);
    st.cands
        .get_mut(&(SUM + 0x20))
        .unwrap()
        .learn
        .set(Class::Snapshot);

    let bound = [(SUM, 0x40), (SUM + 0x20, 0x40)];
    let f = st.flush(1, &bound, &|r| vec![false; r.len()], &Vec::new, &|a, b| {
        g.read(a, b)
    });
    assert_eq!(f.excluded, 0);
    assert_eq!(f.renamed.len(), 1);
    assert_eq!(f.renamed[0].addr, SUM);
    assert_eq!(f.renamed[0].len, 0x60);
    assert_eq!(f.renamed[0].kind, Kind::Snapshot);
}

#[test]
fn ping_pong_big_candidate_keeps_post_across_skipped_frame_and_promotes_to_merge() {
    let big_size = SNAPSHOT_MAX_BYTES + 64;
    let mut mem = vec![0u8; big_size as usize];
    let read_mem = |mem: &[u8], a: u64, b: &mut [u8]| -> bool {
        let off = (a - SUM) as usize;
        if off + b.len() <= mem.len() {
            b.copy_from_slice(&mem[off..off + b.len()]);
            true
        } else {
            false
        }
    };
    let mut st = State {
        fast_only: true,
        frame: LEARN_PERIOD - 1,
        ..State::default()
    };
    st.big_candidate(SUM, big_size);
    assert_eq!(st.cands[&SUM].learn.class(), Class::Learning);

    let bound = [(SUM, big_size)];
    let f = st.flush(
        LEARN_PERIOD,
        &bound,
        &|r| vec![false; r.len()],
        &Vec::new,
        &|a, b| read_mem(&mem, a, b),
    );
    assert!(f.sampling && !f.watching);

    // GPU writes word 0 (0 -> 0x1ad); honest wait captures `post`.
    mem[0..4].copy_from_slice(&0x1adu32.to_le_bytes());
    st.waited(LEARN_PERIOD, LEARN_PERIOD, &|a, b| read_mem(&mem, a, b));
    assert!(st.cands[&SUM].sample.as_ref().unwrap().post.is_some());

    // Skipped frame in ping-pong ring: buffer is not bound at `LEARN_PERIOD + 1`.
    let _ = st.flush(
        LEARN_PERIOD + 1,
        &[],
        &|r| vec![false; r.len()],
        &Vec::new,
        &|a, b| read_mem(&mem, a, b),
    );
    assert!(
        st.cands[&SUM]
            .sample
            .as_ref()
            .is_some_and(|s| s.post.is_some())
    );

    // CPU resets word 0 back to constant 0 before its next bind at `LEARN_PERIOD + 2`.
    mem[0..4].copy_from_slice(&0u32.to_le_bytes());
    let f2 = st.flush(
        LEARN_PERIOD + 2,
        &bound,
        &|r| vec![false; r.len()],
        &Vec::new,
        &|a, b| read_mem(&mem, a, b),
    );
    assert!(
        f2.news
            .iter()
            .any(|&(a, s, c, _)| { a == SUM && s == big_size && c == Class::Merge })
    );
    assert!(st.has_kind(SUM, Kind::Merge));
}
