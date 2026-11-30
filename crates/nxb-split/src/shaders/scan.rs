//! The walk over a file's containers (SARC, BAHS, BNSH, Yaz0) that collects its shaders, `scan_blob` of the Python.

use super::{BahsVar, Found, NEST, bahs_shaders, bnsh_shaders, u32le};
use crate::SplitError;
use crate::prim::{find_all, memfind};

fn u16_end(d: &[u8], o: usize, be: bool) -> Option<u16> {
    let b = d.get(o..o.checked_add(2)?)?;
    let arr = [b[0], b[1]];
    Some(if be {
        u16::from_be_bytes(arr)
    } else {
        u16::from_le_bytes(arr)
    })
}

fn u32_end(d: &[u8], o: usize, be: bool) -> Option<u32> {
    let b = d.get(o..o.checked_add(4)?)?;
    let arr = [b[0], b[1], b[2], b[3]];
    Some(if be {
        u32::from_be_bytes(arr)
    } else {
        u32::from_le_bytes(arr)
    })
}

/// `sarc_members`: (name, bytes) of each member.
pub fn sarc_members<'a>(d: &'a [u8], label: &str) -> Result<Vec<(String, &'a [u8])>, SplitError> {
    let hdr = |m: &str| SplitError::Red(format!("{label} {m}"));
    let bom = d.get(6..8).ok_or_else(|| hdr("SARC header"))?;
    let be = bom == [0xfe, 0xff];
    let hl = u16_end(d, 4, be).ok_or_else(|| hdr("SARC header"))? as usize;
    let doff = u32_end(d, 12, be).ok_or_else(|| hdr("SARC header"))? as usize;
    let n = u16_end(d, hl + 6, be).ok_or_else(|| hdr("SFAT header"))? as usize;
    let names = hl + 12 + 16 * n + 8;
    if !(names <= doff && doff <= d.len()) {
        return Err(SplitError::Red(format!(
            "{label}: SARC data at {doff:#x}, its {n} entries and the names end at {names:#x}, the archive at {:#x}",
            d.len()
        )));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let e = hl + 12 + 16 * i;
        let (attr, s, en) = (
            u32_end(d, e + 4, be).unwrap_or(0),
            u32_end(d, e + 8, be).unwrap_or(0) as usize,
            u32_end(d, e + 12, be).unwrap_or(0) as usize,
        );
        if !(s <= en && en <= d.len() - doff) {
            return Err(SplitError::Red(format!(
                "{label}: SARC member {i} at {s:#x}..{en:#x} of the data lies outside its {:#x} bytes",
                d.len() - doff
            )));
        }
        let nm = if attr >> 24 != 0 {
            let o = names + (attr & 0xffffff) as usize * 4;
            let rest = d.get(o..).unwrap_or(&[]);
            let z = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
            String::from_utf8_lossy(&rest[..z]).into_owned()
        } else {
            format!("#{i}")
        };
        out.push((nm, &d[doff + s..doff + en]));
    }
    Ok(out)
}

/// `scan_blob` for the containers this port reads (SARC, BAHS, BNSH).`left` is the expansion budget.
pub fn scan_blob(
    d: &[u8],
    label: &str,
    out: &mut Vec<Found>,
    var: &mut BahsVar,
    depth: usize,
) -> Result<(), SplitError> {
    let mut left = None;
    scan_blob_in(d, label, out, var, depth, &mut left)
}

/// `scan_blob` with its `left` budget: what the members of the file's archives may add up to, and what their Yaz0
/// may expand to (16 times the file each).
fn scan_blob_in(
    d: &[u8],
    label: &str,
    out: &mut Vec<Found>,
    var: &mut BahsVar,
    depth: usize,
    left: &mut Option<[i64; 2]>,
) -> Result<(), SplitError> {
    if depth > NEST {
        return Err(SplitError::Red(format!(
            "{label}: archives nested more than {NEST} deep"
        )));
    }
    let head = d.get(..4).unwrap_or(&[]);
    if crate::sumo::is_mux(d) {
        let members = crate::sumo::sumo_members(d, label)?;
        let total: usize = members.iter().map(|m| m.1.len()).sum();
        // as with Yaz0, decoded bytes are what the budget counts
        if left.is_none() {
            *left = Some([(NEST * total) as i64; 2]);
        }
        for (nm, m) in members {
            scan_blob_in(&m, &format!("{label}{nm}"), out, var, depth + 1, left)?;
        }
        return Ok(());
    }
    if head == b"HCPS" || head == b"xbc1" || head == b"DRSM" || d.get(..8) == Some(b"cmp\0zlib") {
        return crate::monolith::monolith_shaders(d, label, out);
    }
    for at in find_all(d, b"SLCT\x03\x10\0\0").collect::<Vec<_>>() {
        out.extend(crate::monolith::slct_shaders(d, at, label)?);
    }
    let stored = d.len() as i64;
    let decoded;
    let d = if head == b"Yaz0" {
        if let Some(l) = left.as_mut() {
            l[1] -= d
                .get(4..8)
                .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as i64);
            if l[1] < 0 {
                return Err(SplitError::Red(format!(
                    "{label}: the Yaz0 archive members expand to more than {NEST} times the file"
                )));
            }
        }
        decoded = crate::yaz0::decode(d, label)?;
        &decoded[..]
    } else {
        d
    };
    let head = d.get(..4).unwrap_or(&[]);
    match left.as_mut() {
        None => *left = Some([NEST as i64 * d.len() as i64; 2]),
        Some(l) => {
            l[0] -= stored;
            if l[0] < 0 {
                return Err(SplitError::Red(format!(
                    "{label}: the archive members add up to more than {NEST} times the file (members that overlap)"
                )));
            }
        }
    }
    if head == b"SARC" {
        for (nm, m) in sarc_members(d, label)? {
            scan_blob_in(m, &format!("{label}/{nm}"), out, var, depth + 1, left)?;
        }
        return Ok(());
    }
    if head == b"NARC" {
        // Camelot's containers: each member is packed by its first byte, so its size says nothing about the budget
        for (i, m) in crate::narc::narc_members(d, label)?.into_iter().enumerate() {
            let m = crate::narc::undo(m)?;
            scan_blob_in(&m, &format!("{label}/{i}"), out, var, depth + 1, &mut None)?;
        }
        return Ok(());
    }
    if head == b"BAHS" {
        out.extend(bahs_shaders(d, label, var)?);
        return Ok(());
    }
    if head == b"NDSR" {
        out.extend(crate::engines::ndsr_shaders(d, label, var)?);
        return Ok(());
    }
    if head == b"NDVE" {
        out.extend(crate::engines::ndve_shaders(d, label, var)?);
        return Ok(());
    }
    let prim = crate::engines::sead_prim_shaders(d, label);
    if !prim.is_empty() {
        out.extend(prim);
        return Ok(());
    }
    if crate::misc::is_tfxo(d) {
        out.extend(crate::misc::tfxo_shaders(d, label)?);
        return Ok(());
    }
    if head == b"MSHD" {
        out.extend(crate::engines::mshd_shaders(d, label)?);
        return Ok(());
    }
    if head == b"DAT\0"
        && d.len() >= 0x1c
        && let Some(members) = crate::engines::pgdat_members(d)?
    {
        for (nm, m) in members {
            scan_blob_in(m, &format!("{label}/{nm}"), out, var, depth + 1, left)?;
        }
        return Ok(());
    }
    if let Some(st) = crate::engines::pg_object_stage(d) {
        out.extend(crate::engines::pg_shader(d, label, st)?);
        return Ok(());
    }
    let sized = crate::engines::pg_sized_shader(d, label)?;
    if !sized.is_empty() {
        out.extend(sized);
        return Ok(());
    }
    for at in find_all(d, b"BNSH\0\0\0\0").collect::<Vec<_>>() {
        if at + 0x20 > d.len() {
            continue;
        }
        let size = u32le(d, at + 0x1c).unwrap_or(0) as usize;
        if at + size <= d.len() && d.get(at + 0x60..at + 0x64) == Some(b"grsc") {
            out.extend(bnsh_shaders(d, at, label)?);
        }
    }
    if memfind(d, b"MGFX").is_some() {
        out.extend(crate::mgfx::mgfx_shaders(d, label)?);
    }
    out.extend(crate::misc::needle_shaders(d, label)?);
    if memfind(d, b"Ninty_NX\0\0\0\0\0\0\0\0").is_some() || memfind(d, b"NVNsh\0").is_some() {
        out.extend(crate::sumo::sumo_shaders(d, label)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_u16(out: &mut Vec<u8>, v: u16, be: bool) {
        out.extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() });
    }

    fn push_u32(out: &mut Vec<u8>, v: u32, be: bool) {
        out.extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() });
    }

    fn build_sarc(name: &str, payload: &[u8], be: bool) -> Vec<u8> {
        let mut names = name.as_bytes().to_vec();
        names.push(0);
        while !names.len().is_multiple_of(4) {
            names.push(0);
        }
        let doff = 20 + 12 + 16 + 8 + names.len();
        let total = doff + payload.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"SARC");
        push_u16(&mut out, 20, be);
        out.extend_from_slice(if be { &[0xfe, 0xff] } else { &[0xff, 0xfe] });
        push_u32(&mut out, total as u32, be);
        push_u32(&mut out, doff as u32, be);
        push_u32(&mut out, 0x0100, be);
        out.extend_from_slice(b"SFAT");
        push_u16(&mut out, 12, be);
        push_u16(&mut out, 1, be);
        push_u32(&mut out, 0x65, be);
        push_u32(&mut out, 0, be);
        push_u32(&mut out, 1 << 24, be);
        push_u32(&mut out, 0, be);
        push_u32(&mut out, payload.len() as u32, be);
        out.extend_from_slice(b"SFNT");
        push_u16(&mut out, 8, be);
        push_u16(&mut out, 0, be);
        out.extend_from_slice(&names);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn sarc_members_supports_big_and_little_endian() {
        for be in [false, true] {
            let blob = build_sarc("a.bnsh", b"payload", be);
            let members = sarc_members(&blob, "test.szs").unwrap();
            assert_eq!(members, vec![("a.bnsh".to_string(), b"payload".as_slice())]);
        }
    }
}
