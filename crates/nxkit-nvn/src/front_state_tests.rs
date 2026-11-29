//! The state that a queue keeps from one submit to the next.

use crate::cmdbuf::CommandHandle;
use crate::frame::Cmd;
use crate::front_tests::{CMD, bind, fe, record, targets, tex, with_pools};
use crate::record::Record;
use crate::tic::TextureView;

#[test]
fn the_state_that_a_submit_leaves_is_inherited_by_the_next() {
    let mut f = fe();
    let (c, d) = (tex(&mut f, 0x10_0000), tex(&mut f, 0x20_0000));
    let (t_c, t_d) = (targets(&f, &[c]), targets(&f, &[d]));
    let set_c = record(&mut f, CMD, &[t_c]);
    let set_d = record(&mut f, CMD + 0x1000, &[t_d]);
    let draw = record(&mut f, CMD + 0x2000, &[Record::Draw]);
    assert!(f.queue_state(0).is_none());
    f.submit(set_c).unwrap();
    assert_eq!(f.queue_state(0).unwrap().targets.color[0], Some(c));
    f.submit(draw).unwrap();
    f.submit(set_d).unwrap();
    assert_eq!(f.queue_state(0).unwrap().targets.color[0], Some(d));
    f.submit(draw).unwrap();
    // the draw was decoded under both attachments, the other submits hit the cache
    assert!(f.cache().entry(draw.0, 1).is_some() && f.cache().entry(draw.0, 2).is_none());
    f.submit(set_c).unwrap();
    f.submit(draw).unwrap();
    assert_eq!((f.cache_stats().misses, f.cache_stats().hits), (4, 2));
}

#[test]
fn a_texture_bound_by_one_submit_is_sampled_by_the_next() {
    let mut f = fe();
    with_pools(&mut f);
    let a = tex(&mut f, 0x10_0000);
    f.register_texture(1, a, TextureView::identity()).unwrap();
    let set = record(&mut f, CMD, &[bind(2, 1)]);
    let draw = record(&mut f, CMD + 0x1000, &[Record::Draw]);
    f.submit(draw).unwrap();
    f.submit(set).unwrap();
    f.submit(draw).unwrap();
    let reads: Vec<_> = f
        .frame()
        .cmds
        .iter()
        .map(|c| match c {
            Cmd::Draw { reads, .. } => f.frame().list(*reads).to_vec(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(reads, [vec![], vec![a]]);
}

#[test]
fn queues_do_not_share_state() {
    let mut f = fe();
    let c = tex(&mut f, 0x10_0000);
    let t_c = targets(&f, &[c]);
    let set = record(&mut f, CMD, &[t_c]);
    f.submit_on(1, set).unwrap();
    assert_eq!(f.queue_state(1).unwrap().targets.color[0], Some(c));
    assert!(f.queue_state(0).is_none());
    f.drop_queue(1);
    assert!(f.queue_state(1).is_none());
}

#[test]
fn a_finalised_texture_leaves_the_state_of_the_queue() {
    let mut f = fe();
    let c = tex(&mut f, 0x10_0000);
    let t_c = targets(&f, &[c]);
    let set = record(&mut f, CMD, &[t_c]);
    f.submit(set).unwrap();
    f.finalize_texture(c).unwrap();
    assert_eq!(f.queue_state(0).unwrap().targets.color[0], None);
}

#[test]
fn a_failed_submit_keeps_the_state() {
    let mut f = fe();
    let c = tex(&mut f, 0x10_0000);
    let t_c = targets(&f, &[c]);
    let set = record(&mut f, CMD, &[t_c]);
    f.submit(set).unwrap();
    assert!(f.submit(CommandHandle(CMD + 0x3000)).is_err());
    assert_eq!(f.queue_state(0).unwrap().targets.color[0], Some(c));
}

#[test]
fn a_present_goes_behind_the_submitted_commands() {
    let mut f = fe();
    let c = tex(&mut f, 0x10_0000);
    assert!(f.frame_is_empty());
    let draw = record(&mut f, CMD, &[Record::Draw]);
    f.submit(draw).unwrap();
    f.present(c);
    let cmds = &f.frame().cmds;
    assert!(matches!(cmds[0], Cmd::Draw { .. }));
    assert!(matches!(cmds[1], Cmd::Present(t) if t == c));
}

#[test]
fn a_hit_skips_the_check_of_its_references_until_a_texture_changes() {
    let mut f = fe();
    with_pools(&mut f);
    let (a, b) = (tex(&mut f, 0x10_0000), tex(&mut f, 0x20_0000));
    f.register_texture(1, a, TextureView::identity()).unwrap();
    let rec = record(&mut f, CMD, &[bind(2, 1), Record::Draw]);
    f.submit(rec).unwrap();
    f.submit(rec).unwrap();
    assert_eq!(f.cache().prof.epoch_skips, 1);
    // the same texture in the same slot changes nothing
    f.register_texture(1, a, TextureView::identity()).unwrap();
    f.submit(rec).unwrap();
    assert_eq!(f.cache().prof.epoch_skips, 2);
    // another texture in the slot: the summary is dropped and decoded again
    f.register_texture(1, b, TextureView::identity()).unwrap();
    f.submit(rec).unwrap();
    assert_eq!(f.cache_stats().revalidations, 1);
    let last = f.frame().cmds.last().copied();
    let Some(Cmd::Draw { reads, .. }) = last else {
        panic!("no draw")
    };
    assert_eq!(f.frame().list(reads), [b]);
}

#[test]
fn predecode_on_warms_cache_without_mutating_frame_and_matches_direct_submit() {
    let mut f = fe();
    let c = tex(&mut f, 0x10_0000);
    let t_c = targets(&f, &[c]);
    let h = record(&mut f, CMD, &[t_c, Record::Draw, Record::Draw]);
    f.begin_frame();
    f.predecode_on(0, &[h]).unwrap();
    assert!(f.frame().cmds.is_empty());
    let stats_after_predecode = f.cache().stats;
    assert_eq!(stats_after_predecode.misses, 1);

    f.submit_on(0, h).unwrap();
    assert_eq!(f.cache().stats.misses, stats_after_predecode.misses);
    let predecoded = f.frame().cmds.clone();

    let mut g = fe();
    let gc = tex(&mut g, 0x10_0000);
    let gt_c = targets(&g, &[gc]);
    let gh = record(&mut g, CMD, &[gt_c, Record::Draw, Record::Draw]);
    g.begin_frame();
    g.submit_on(0, gh).unwrap();
    assert_eq!(predecoded, g.frame().cmds);
}

#[test]
fn predecode_on_cancellable_aborts_cleanly_without_corrupting_submit() {
    use std::sync::atomic::AtomicU32;
    let mut f = fe();
    let c = tex(&mut f, 0x10_0000);
    let t_c = targets(&f, &[c]);
    let h = record(&mut f, CMD, &[t_c, Record::Draw, Record::Draw]);
    f.begin_frame();
    let cancel = AtomicU32::new(1);
    f.predecode_on_cancellable(0, &[h], &cancel).unwrap();
    assert_eq!(f.cache().stats.misses, 0);
    assert!(f.frame().cmds.is_empty());

    f.submit_on(0, h).unwrap();
    assert_eq!(f.cache().stats.misses, 1);
    assert_eq!(f.frame().cmds.len(), 3);
}
