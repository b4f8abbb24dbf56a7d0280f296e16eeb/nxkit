//! The state's flush: judging the samples of a frame and choosing the ranges it renames.

use super::*;

impl State {
    /// The flush of a frame. `bound` are its storage bindings, `others` is asked for only when a range is to be renamed,
    /// `read(addr, buf)` reads guest bytes.
    pub(super) fn flush(
        &mut self,
        fence: u64,
        bound: &[(u64, u32)],
        others: &BlockedBy,
        written: &dyn Fn() -> Vec<(u64, u64)>,
        read: &dyn Fn(u64, &mut [u8]) -> bool,
    ) -> Flushed {
        self.frame += 1;
        let mut out = Flushed::default();
        let t_judge = self.watch.then(std::time::Instant::now);
        for addr in std::mem::take(&mut self.pending_news) {
            if let Some(c) = self.cands.get(&addr) {
                out.news
                    .push((addr, c.size, c.learn.class(), c.learn.frames()));
            }
        }
        let mut touched: Vec<u64> = bound
            .iter()
            .filter(|(a, s)| self.cands.get(a).is_some_and(|c| *s <= c.size))
            .map(|(a, _)| *a)
            .collect();
        touched.sort_unstable();
        touched.dedup();
        if !touched.is_empty() && self.probe_cursor != 0 {
            let split = touched.partition_point(|&a| a < self.probe_cursor);
            touched.rotate_left(split);
        }
        let mut next_cursor: Option<u64> = None;
        let now = self.frame;
        let watch_frame = now.is_multiple_of(LEARN_PERIOD);
        let honest_frame = now.is_multiple_of(self.honest_period());
        // A sample with `post` captured survives up to 8 flushes so double/triple-buffered ping-pong rings
        // (bound every 2nd or 3rd frame) are judged on their next bind. A sample without `post` is dropped
        // at the next flush, and a probe completes up to two flushes later (`after_wait`).
        for c in self.cands.values_mut() {
            if c.sample.as_ref().is_some_and(|s| {
                if s.probe {
                    s.frame + 2 < now
                } else if s.post.is_some() {
                    s.frame + 8 < now
                } else {
                    s.frame + 1 != now
                }
            }) {
                c.sample = None;
            }
        }
        if now.is_multiple_of(60) {
            // The game allocates some of its storage ranges from rings, so addresses come and go: a range that is not
            // bound any more is forgotten, the sooner the less is known about it.
            self.cands.retain(|_, c| {
                let age = now - c.last;
                c.sample.is_some()
                    || match c.learn.class() {
                        Class::Learning | Class::Idle | Class::Watch => age <= 120,
                        Class::Never => age <= 600,
                        Class::Rename | Class::Snapshot | Class::Merge => age <= 3000,
                        Class::Conflict => age <= 600,
                    }
            });
        }
        let mut renaming: Vec<(u64, u32, Kind)> = Vec::new();
        let mut budget = WATCH_BUDGET;
        let mut copy_dsts: Option<Vec<(u64, u64)>> = None;
        for addr in touched {
            let Some(c) = self.cands.get_mut(&addr) else {
                continue;
            };
            let class = c.learn.class();
            if self.force != 0 {
                let bit = match class {
                    Class::Rename => 4,
                    Class::Merge => 2,
                    Class::Snapshot => 3,
                    Class::Conflict => 7,
                    _ if c.ro => 1,
                    _ => 0,
                };
                if bit < 5 && self.force >> bit & 1 != 0 {
                    out.forced |= 1 << bit;
                }
            }
            let fast_watch = c.ro && class == Class::Watch && c.quiet < WATCH_FAST_PROBES;
            let fast_never = !c.ro
                && class == Class::Never
                && c.size <= MAX_BYTES
                && c.quiet < NEVER_FAST_PROBES
                && now.is_multiple_of(NEVER_FAST_PERIOD);
            // A range that only waits to be judged (or has nothing to do) is looked at once in 60 flushes, to keep it from
            // being forgotten. The others (and new `Watch`/`Never` ranges during fast probes) are looked at in every flush.
            if matches!(class, Class::Never | Class::Watch)
                && c.sample.is_none()
                && !watch_frame
                && !fast_watch
                && !fast_never
                && !now.is_multiple_of(60)
                && !(self.conflict_wait && !c.ro)
            {
                continue;
            }
            c.last = self.frame;
            c.learn.tick();
            if class == Class::Snapshot {
                // A copy or fill that writes the range makes it state.
                let dsts = copy_dsts.get_or_insert_with(written);
                let r = (addr, addr + u64::from(c.size));
                if dsts.iter().any(|&d| overlaps(r, d)) {
                    c.learn.set(Class::Never);
                    out.news
                        .push((addr, c.size, Class::Never, c.learn.frames()));
                } else {
                    renaming.push((addr, c.size, Kind::Snapshot));
                }
                continue;
            }
            if class == Class::Conflict
                || (self.conflict_wait
                    && !c.ro
                    && c.hits >= SNAPSHOT_HITS
                    && matches!(class, Class::Never | Class::Merge))
            {
                out.conflict = true;
            }
            // A range whose frames are judged for CPU writes in flight only: the Watch class and, to list the conflicts,
            // `Never` and `Idle` with `NXKIT_DIAG=rename`. The bytes that all of them read in a flush are limited.
            let in_flight_cand = (watch_frame || fast_watch || fast_never)
                && now >= c.rest_until
                && !c.sample.as_ref().is_some_and(|s| s.probe)
                && (matches!(class, Class::Watch | Class::Never | Class::Merge)
                    || (self.watch && class == Class::Idle))
                && (c.ro || probeable(addr, c.size) || class == Class::Idle);
            let slen = sample_len(c.size, c.ro);
            let in_flight = in_flight_cand && u64::from(slen) <= budget;
            if in_flight_cand && !in_flight {
                next_cursor.get_or_insert(addr);
            }
            let learn_judge = matches!(class, Class::Learning | Class::Rename);
            let ro_judge = c.ro && c.sample.is_some();
            let sample_ready = c
                .sample
                .as_ref()
                .is_some_and(|s| !s.probe && (learn_judge || ro_judge));
            // Only a range that is judged in this flush is read. Most bound ranges are not.
            let want = sample_ready || (honest_frame && c.learn.sampling()) || in_flight;
            let mut pre = if want {
                vec![0u8; slen as usize]
            } else {
                Vec::new()
            };
            let have = want && read(addr, &mut pre);
            if have && !learn_judge && in_flight {
                budget = budget.saturating_sub(u64::from(slen));
            }
            if c.sample.as_ref().is_some_and(|s| !s.probe)
                && let Some(prev) = c.sample.take()
            {
                if learn_judge
                    && let Some(post) = prev.post
                    && have
                {
                    if c.size > MAX_BYTES {
                        let cm = cpu_mask(&post, &pre);
                        let gm = gpu_words(&post, &prev.pre);
                        if !is_empty_mask(&cm) && probeable(addr, c.size) {
                            union_mask(&mut c.cmask, &cm);
                            union_mask(&mut c.gmask, &gm);
                            c.hits += 1;
                            c.learn.set(Class::Merge);
                            c.rest_until = now + WATCH_PAUSE;
                            out.news
                                .push((addr, c.size, Class::Merge, c.learn.frames()));
                        } else if !is_empty_mask(&gm) {
                            c.learn.set(Class::Never);
                            c.rest_until = 0;
                            out.news
                                .push((addr, c.size, Class::Never, c.learn.frames()));
                        } else if let Some(class) = c.learn.observe(Verdict::Quiet) {
                            out.news.push((addr, c.size, class, c.learn.frames()));
                        }
                    } else {
                        let v = judge(&prev.pre, &post, &pre);
                        if v == Verdict::Dirty
                            && c.learn.class() == Class::Learning
                            && probeable(addr, c.size)
                        {
                            let cm = cpu_mask(&post, &pre);
                            if !is_empty_mask(&cm) {
                                let gm = gpu_words(&post, &prev.pre);
                                union_mask(&mut c.cmask, &cm);
                                union_mask(&mut c.gmask, &gm);
                                c.hits += 1;
                                c.learn.set(Class::Merge);
                                c.rest_until = now + WATCH_PAUSE;
                                out.news
                                    .push((addr, c.size, Class::Merge, c.learn.frames()));
                            } else if let Some(class) = c.learn.observe(v) {
                                if class == Class::Never {
                                    c.rest_until = 0;
                                }
                                out.news.push((addr, c.size, class, c.learn.frames()));
                            }
                        } else if let Some(class) = c.learn.observe(v) {
                            if class == Class::Never {
                                c.rest_until = 0;
                            }
                            out.news.push((addr, c.size, class, c.learn.frames()));
                        }
                    }
                } else if !learn_judge && c.ro && have {
                    let n: usize = cpu_mask(&prev.pre, &pre)
                        .iter()
                        .map(|w| w.count_ones() as usize)
                        .sum();
                    let not_gpu = n == 0
                        || !copy_dsts
                            .get_or_insert_with(written)
                            .iter()
                            .any(|&d| overlaps((addr, addr + u64::from(c.size)), d));
                    if n > 0 && not_gpu {
                        c.hits += 1;
                        c.quiet = 0;
                        if matches!(c.learn.class(), Class::Watch | Class::Never)
                            && c.hits >= SNAPSHOT_HITS
                        {
                            c.learn.set(Class::Snapshot);
                            out.news
                                .push((addr, c.size, Class::Snapshot, c.learn.frames()));
                        }
                    } else if n == 0 {
                        c.quiet += 1;
                        c.rest_until = if c.quiet >= SETTLE_PROBES {
                            now + REPROBE
                        } else if c.quiet < WATCH_FAST_PROBES {
                            0
                        } else {
                            now + LEARN_PERIOD
                        };
                    }
                    let e = self.inflight.entry(addr).or_default();
                    e.size = c.size;
                    e.class = c.learn.class().name();
                    e.ro = true;
                    e.frames += 1;
                    if n > 0 && not_gpu {
                        e.hit += 1;
                        e.words = e.words.max(n);
                    }
                }
            }
            if c.learn.class() == Class::Snapshot {
                renaming.push((addr, c.size, Kind::Snapshot));
                continue;
            }
            let judged_now = honest_frame && c.learn.sampling();
            if c.learn.class() == Class::Rename && !judged_now {
                renaming.push((addr, c.size, Kind::Rename));
            } else if c.learn.class() == Class::Merge && !in_flight {
                if probeable(addr, c.size) {
                    renaming.push((addr, c.size, Kind::Merge));
                }
            } else if (judged_now || in_flight) && have {
                let probe = !c.ro && matches!(c.learn.class(), Class::Never | Class::Merge);
                c.sample = Some(Sample {
                    fence,
                    frame: now,
                    pre,
                    post: None,
                    atwait: None,
                    probe,
                });
                if probe {
                    // A written range is judged on a copy (`Kind::Probe`). The flush says below whether it got one.
                    renaming.push((addr, c.size, Kind::Probe));
                } else if c.ro {
                    // A read-only range is measured when the wait begins. The frame needs no full wait.
                    out.watching = true;
                } else {
                    out.sampling = true;
                    out.checking |= c.learn.class() == Class::Rename;
                }
            }
        }
        if watch_frame || next_cursor.is_some() {
            self.probe_cursor = next_cursor.unwrap_or(0);
        }
        if !out.news.is_empty() {
            self.last_event = now;
            let addrs: Vec<u64> = out.news.iter().map(|n| n.0).collect();
            for a in addrs {
                self.push_keys(a);
            }
        }
        if let Some(t) = t_judge {
            out.judge_ns = t.elapsed().as_nanos() as u64;
        }
        if renaming.is_empty() {
            return out;
        }
        let t_capture = self.watch.then(std::time::Instant::now);
        renaming.sort_unstable();
        let mut coalesced: Vec<(u64, u32, Kind)> = Vec::with_capacity(renaming.len());
        for (a, s, k) in renaming {
            if k == Kind::Snapshot
                && let Some((pa, ps, Kind::Snapshot)) = coalesced.last_mut()
                && a < *pa + u64::from(*ps)
            {
                let end = (*pa + u64::from(*ps)).max(a + u64::from(s));
                let new_len = end - *pa;
                let dsts = copy_dsts.get_or_insert_with(written);
                let no_copy = !dsts.iter().any(|&d| overlaps((*pa, end), d));
                let all_ro = bound.iter().all(|&(ba, bs)| {
                    let b = (ba, ba + u64::from(bs));
                    !overlaps((*pa, end), b) || self.cands.get(&ba).is_some_and(|c| c.ro)
                });
                if new_len <= u64::from(SNAPSHOT_MAX_BYTES) && no_copy && all_ro {
                    *ps = new_len as u32;
                    continue;
                }
            }
            coalesced.push((a, s, k));
        }
        let renaming = coalesced;
        let ranges: Vec<(u64, u32)> = renaming.iter().map(|&(a, s, _)| (a, s)).collect();
        // A range that passed the check against other uses in the last flushes is trusted for a while (the buffers that a
        // game binds do not move). The check is made for all others, and for all once in 60 flushes.
        let trusted: Vec<bool> = renaming
            .iter()
            .map(|&(a, _, k)| {
                k == Kind::Snapshot
                    || (k != Kind::Probe
                        && !now.is_multiple_of(60)
                        && self.cands.get(&a).is_some_and(|c| c.clear_run >= CLEAR_RUN))
            })
            .collect();
        let blocked = if trusted.iter().all(|t| *t) {
            vec![false; ranges.len()]
        } else {
            let mut b = others(&ranges);
            for (flag, t) in b.iter_mut().zip(&trusted) {
                *flag &= !t;
            }
            b
        };
        let allow_partial: Vec<bool> = renaming
            .iter()
            .map(|&(addr, size, kind)| {
                if kind != Kind::Snapshot {
                    return false;
                }
                let r = (addr, addr + u64::from(size));
                bound.iter().all(|&(ba, bs)| {
                    let b = (ba, ba + u64::from(bs));
                    !overlaps(r, b)
                        || (r.0 <= b.0 && b.1 <= r.1)
                        || self.cands.get(&ba).is_some_and(|c| c.ro)
                })
            })
            .collect();
        let (accepted, left) = plan_with_partial(&ranges, bound, &blocked, &allow_partial);
        out.excluded = left;
        for (i, &(addr, _, _)) in renaming.iter().enumerate() {
            if let Some(c) = self.cands.get_mut(&addr) {
                c.clear_run = if accepted.contains(&i) {
                    c.clear_run.saturating_add(1)
                } else {
                    0
                };
            }
        }
        let mut snapshot_budget = SNAPSHOT_BUDGET;
        let mut probed: Vec<u64> = Vec::new();
        for &i in &accepted {
            let (addr, size, kind) = renaming[i];
            if kind == Kind::Probe {
                probed.push(addr);
            }
            let snapshot = kind == Kind::Snapshot;
            if snapshot {
                if u64::from(size) > snapshot_budget {
                    out.over_budget += 1;
                    continue;
                }
                snapshot_budget -= u64::from(size);
                out.snapshot_bytes += u64::from(size);
            }
            let words = (sample_len(size, false) as usize / 4).div_ceil(32);
            let mut x = Renamed {
                addr,
                len: size,
                start: Vec::new(),
                kind,
                cmask: Vec::new(),
                gmask: Vec::new(),
                rmask: Vec::new(),
                cvals: Vec::new(),
                cprefix: Vec::new(),
            };
            let is_merge = kind == Kind::Merge
                || (kind == Kind::Probe
                    && self
                        .cands
                        .get(&addr)
                        .is_some_and(|c| c.learn.class() == Class::Merge));
            let ok = if is_merge {
                // A merge range (including while being re-probed) needs the CPU-written words kept intact.
                match self.cands.get(&addr) {
                    Some(c) => {
                        let (g, cm) = (&c.gmask, &c.cmask);
                        let at = |m: &Vec<u32>, i: usize| m.get(i).copied().unwrap_or(0);
                        x.cmask = (0..words).map(|i| at(cm, i)).collect();
                        x.gmask = (0..words).map(|i| at(g, i) & !at(cm, i)).collect();
                        x.rmask = if c.is_no_wb() {
                            Vec::new()
                        } else {
                            (0..words).map(|i| at(g, i) & at(cm, i)).collect()
                        };
                        if size <= MAX_BYTES {
                            x.start = vec![0u8; size as usize];
                            read(addr, &mut x.start)
                        } else {
                            match read_packed(read, addr, &x.cmask) {
                                Some((vals, prefix)) => {
                                    x.cvals = vals;
                                    x.cprefix = prefix;
                                    true
                                }
                                None => false,
                            }
                        }
                    }
                    None => false,
                }
            } else if kind == Kind::Probe {
                // A probe's copy is the guest range, filled on the GPU.
                x.cmask = vec![0; words];
                x.cprefix = vec![0; words];
                true
            } else {
                x.start = vec![0u8; size as usize];
                read(addr, &mut x.start)
            };
            if ok {
                out.renamed.push(x);
            } else {
                out.excluded += 1;
            }
        }
        // A probe that was not given a copy (another use of the range, the budget) judges nothing, and its frame needs
        // no full wait.
        for &(addr, _, kind) in &renaming {
            if kind == Kind::Probe
                && !probed.contains(&addr)
                && let Some(c) = self.cands.get_mut(&addr)
            {
                c.sample = None;
            }
        }
        out.watching |= !probed.is_empty();
        out.renamed
            .retain(|x| x.kind != Kind::Probe || probed.contains(&x.addr));
        if let Some(t) = t_capture {
            out.capture_ns = t.elapsed().as_nanos() as u64;
        }
        out
    }
}
