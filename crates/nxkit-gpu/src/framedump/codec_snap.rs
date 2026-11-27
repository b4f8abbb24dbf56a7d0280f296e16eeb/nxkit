//! Binary encoder and decoder helpers for [`Snapshot`] and NVN texture/sampler descriptors.

use nxkit_nvn::descriptors::TextureSlot;
use nxkit_nvn::layout::{Target, TextureDesc, TextureLayout};
use nxkit_nvn::resource::{Residency, TexId, TextureRecord};
use nxkit_nvn::space::GpuAddr;
use nxkit_nvn::tic::{Tic, Tsc};

use super::codec::{Reader, Writer};
use crate::fastmap::FastMap;
use crate::snapshot::{EncodeView, Snapshot};

fn target_to_u8(t: Target) -> u8 {
    match t {
        Target::D1 => 0,
        Target::D2 => 1,
        Target::D3 => 2,
        Target::D1Array => 3,
        Target::D2Array => 4,
        Target::D2Multisample => 5,
        Target::D2MultisampleArray => 6,
        Target::Cubemap => 7,
        Target::CubemapArray => 8,
        Target::Rectangle => 9,
        Target::Buffer => 10,
    }
}

fn target_from_u8(v: u8) -> Result<Target, String> {
    Ok(match v {
        0 => Target::D1,
        1 => Target::D2,
        2 => Target::D3,
        3 => Target::D1Array,
        4 => Target::D2Array,
        5 => Target::D2Multisample,
        6 => Target::D2MultisampleArray,
        7 => Target::Cubemap,
        8 => Target::CubemapArray,
        9 => Target::Rectangle,
        10 => Target::Buffer,
        _ => return Err(format!("invalid Target code {v}")),
    })
}

fn write_tic(w: &mut Writer, tic: &Tic) {
    let words = tic.encode().unwrap_or([0u32; 8]);
    for word in words {
        w.u32(word);
    }
}

fn read_tic(r: &mut Reader<'_>) -> Result<Tic, String> {
    let mut words = [0u32; 8];
    for word in &mut words {
        *word = r.u32()?;
    }
    Tic::decode(&words).map_err(|e| format!("bad Tic in frame dump: {e:?}"))
}

fn write_tsc(w: &mut Writer, tsc: &Tsc) {
    let words = tsc.encode().unwrap_or([0u32; 8]);
    for word in words {
        w.u32(word);
    }
}

fn read_tsc(r: &mut Reader<'_>) -> Result<Tsc, String> {
    let mut words = [0u32; 8];
    for word in &mut words {
        *word = r.u32()?;
    }
    Ok(Tsc::decode(&words))
}

pub(super) fn write_snapshot(w: &mut Writer, s: &Snapshot) {
    let recs: Vec<_> = s.records().iter().map(|(&id, &r)| (id, r)).collect();
    w.vec(&recs, |w, &(id, rec)| {
        w.u32(id.0);
        w.u8(target_to_u8(rec.desc.target));
        w.i32(rec.desc.format);
        w.u32(rec.desc.flags);
        w.u8(rec.desc.samples);
        w.u32(rec.desc.width);
        w.u32(rec.desc.height);
        w.u32(rec.desc.depth);
        w.u32(rec.desc.levels);
        w.u32(rec.desc.stride);
        w.opt(rec.desc.packaged_block.as_ref(), |w, b| w.u8(*b));
        w.u64(rec.layout.size);
        w.u64(rec.layout.layer_size);
        w.u32(rec.layout.align);
        w.u32(rec.layout.layers);
        w.u8(rec.layout.tile_h);
        w.u8(rec.layout.tile_d);
        w.bool(rec.layout.linear);
        w.u64(rec.address.get());
        w.u8(match rec.residency {
            Residency::InSync => 0,
            Residency::GuestNewer => 1,
            Residency::GpuNewer => 2,
        });
        w.bool(rec.frame_local);
        w.u32(rec.write_epoch);
    });
    let handles: Vec<_> = s
        .handles()
        .iter()
        .map(|(&h, &(sl, sc))| (h, sl, sc))
        .collect();
    w.vec(&handles, |w, (h, sl, sc)| {
        w.u64(*h);
        w.u32(sl.texture.0);
        write_tic(w, &sl.header);
        w.opt(sc.as_ref(), write_tsc);
    });
    w.vec(s.pool_ids().unwrap_or(&[]), |w, &id| w.u32(id));
    let slots: Vec<_> = s.pool_slots().iter().map(|(&id, &sl)| (id, sl)).collect();
    w.vec(&slots, |w, (id, sl)| {
        w.u32(*id);
        w.u32(sl.texture.0);
        write_tic(w, &sl.header);
    });
    w.opt(s.texture_limit().as_ref(), |w, v| w.u32(*v));
    w.u64(s.sampler_epoch());
    w.vec(s.samplers_slice(), |w, (id, tsc)| {
        w.u32(*id);
        write_tsc(w, tsc);
    });
}

pub(super) fn read_snapshot(r: &mut Reader<'_>) -> Result<Snapshot, String> {
    let rec_vec = r.vec(|r| {
        let id = TexId(r.u32()?);
        let desc = TextureDesc {
            target: target_from_u8(r.u8()?)?,
            format: r.i32()?,
            flags: r.u32()?,
            samples: r.u8()?,
            width: r.u32()?,
            height: r.u32()?,
            depth: r.u32()?,
            levels: r.u32()?,
            stride: r.u32()?,
            packaged_block: r.opt(|r| r.u8())?,
        };
        let layout = TextureLayout {
            size: r.u64()?,
            layer_size: r.u64()?,
            align: r.u32()?,
            layers: r.u32()?,
            tile_h: r.u8()?,
            tile_d: r.u8()?,
            linear: r.bool()?,
        };
        let address = GpuAddr::new(r.u64()?).map_err(|e| format!("bad GpuAddr: {e:?}"))?;
        let residency = match r.u8()? {
            0 => Residency::InSync,
            1 => Residency::GuestNewer,
            2 => Residency::GpuNewer,
            x => return Err(format!("invalid Residency {x}")),
        };
        let frame_local = r.bool()?;
        let write_epoch = r.u32()?;
        Ok((
            id,
            TextureRecord::from_parts(
                id,
                desc,
                layout,
                address,
                residency,
                frame_local,
                write_epoch,
            ),
        ))
    })?;
    let mut records = FastMap::default();
    records.extend(rec_vec);
    let h_vec = r.vec(|r| {
        let h = r.u64()?;
        let sl = TextureSlot {
            texture: TexId(r.u32()?),
            header: read_tic(r)?,
        };
        let sc = r.opt(read_tsc)?;
        Ok((h, (sl, sc)))
    })?;
    let mut handles = FastMap::default();
    handles.extend(h_vec);
    let pool_ids = r.vec(|r| r.u32())?;
    let s_vec = r.vec(|r| {
        let id = r.u32()?;
        let sl = TextureSlot {
            texture: TexId(r.u32()?),
            header: read_tic(r)?,
        };
        Ok((id, sl))
    })?;
    let mut pool_slots = FastMap::default();
    pool_slots.extend(s_vec);
    let texture_limit = r.opt(|r| r.u32())?;
    let sampler_epoch = r.u64()?;
    let samplers = r.vec(|r| Ok((r.u32()?, read_tsc(r)?)))?;
    Ok(Snapshot::from_parts(
        records,
        handles,
        pool_ids,
        pool_slots,
        texture_limit,
        sampler_epoch,
        samplers,
    ))
}
