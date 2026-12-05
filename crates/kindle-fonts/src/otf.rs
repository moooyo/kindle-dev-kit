//! Build-time and offline OpenType (OTF/TTF) utilities shared across
//! `aidokuForKindle`, `weread`, and `bilicomics`:
//! - [`repack_otf_for_fast_startup`]: moves horizontal metadata/metrics tables
//!   contiguously to the front of an OpenType CFF font, places the large `CFF `
//!   glyph outline table last, and drops unused vertical-writing tables
//!   (`vhea`, `vmtx`, `VORG`), eliminating Linux 128 KiB mmap readahead
//!   collateral during cold startup.
//! - [`extract_otf_cmap_ranges`]: extracts sorted, merged inclusive Unicode
//!   codepoint ranges from `cmap` format 4 or format 12 subtables.

use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OtfError {
    Truncated(&'static str),
    UnsupportedFormat(&'static str),
    MissingTable(&'static str),
    InvalidTableBounds,
}

impl fmt::Display for OtfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated(what) => write!(f, "OpenType font is truncated: {what}"),
            Self::UnsupportedFormat(what) => write!(f, "unsupported OpenType format: {what}"),
            Self::MissingTable(tag) => write!(f, "missing required OpenType table: {tag}"),
            Self::InvalidTableBounds => f.write_str("OpenType table offset/length out of bounds"),
        }
    }
}

impl std::error::Error for OtfError {}

fn read_be_u16(data: &[u8], offset: usize) -> Result<u16, OtfError> {
    let bytes = data
        .get(offset..offset + 2)
        .ok_or(OtfError::Truncated("u16"))?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn read_be_u32(data: &[u8], offset: usize) -> Result<u32, OtfError> {
    let bytes = data
        .get(offset..offset + 4)
        .ok_or(OtfError::Truncated("u32"))?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Standard OpenType big-endian 32-bit word table checksum.
pub fn sfnt_table_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut chunks = data.chunks_exact(4);
    for chunk in &mut chunks {
        sum = sum.wrapping_add(u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

/// Repack a standalone OpenType CFF (`OTTO`) font so all horizontal metadata
/// and metrics tables sit contiguously at the front, `CFF ` sits last, and
/// unused vertical-writing tables (`vhea`, `vmtx`, `VORG`) are stripped.
/// Every retained table stays byte-for-byte identical (except `head`'s
/// recalculated `checkSumAdjustment`).
pub fn repack_otf_for_fast_startup(raw: &[u8]) -> Result<Vec<u8>, OtfError> {
    if raw.len() < 12 {
        return Err(OtfError::Truncated("SFNT offset table"));
    }
    let sfnt_version = &raw[0..4];
    if sfnt_version != b"OTTO" {
        return Err(OtfError::UnsupportedFormat("expected OTTO CFF OpenType"));
    }
    let num_tables = read_be_u16(raw, 4)? as usize;
    if num_tables == 0 || raw.len() < 12 + num_tables * 16 {
        return Err(OtfError::Truncated("SFNT table directory"));
    }

    struct Table<'a> {
        tag: [u8; 4],
        data: &'a [u8],
    }

    let mut tables = Vec::with_capacity(num_tables);
    for index in 0..num_tables {
        let rec = 12 + index * 16;
        let tag: [u8; 4] = raw[rec..rec + 4].try_into().unwrap();
        if matches!(&tag, b"vhea" | b"vmtx" | b"VORG") {
            continue;
        }
        let offset = read_be_u32(raw, rec + 8)? as usize;
        let length = read_be_u32(raw, rec + 12)? as usize;
        let end = offset.checked_add(length).ok_or(OtfError::InvalidTableBounds)?;
        if end > raw.len() {
            return Err(OtfError::InvalidTableBounds);
        }
        tables.push(Table {
            tag,
            data: &raw[offset..end],
        });
    }
    if tables.is_empty() {
        return Err(OtfError::MissingTable("head"));
    }

    fn physical_rank(tag: &[u8; 4]) -> u8 {
        match tag {
            b"head" => 0,
            b"hhea" => 1,
            b"maxp" => 2,
            b"OS/2" => 3,
            b"name" => 4,
            b"cmap" => 5,
            b"post" => 6,
            b"GDEF" => 7,
            b"GPOS" => 8,
            b"GSUB" => 9,
            b"hmtx" => 10,
            b"CFF " => 255,
            _ => 50,
        }
    }
    tables.sort_by_key(|t| (physical_rank(&t.tag), t.tag));

    let kept_count = tables.len() as u16;
    let header_len = 12 + tables.len() * 16;
    let total_len: usize = header_len
        + tables
            .iter()
            .map(|t| (t.data.len() + 3) & !3)
            .sum::<usize>();
    let mut out = vec![0u8; total_len];

    let highest_pow2_exp = (15 - kept_count.leading_zeros()) as u16;
    let search_range = (1u16 << highest_pow2_exp) * 16;
    let range_shift = kept_count * 16 - search_range;
    out[0..4].copy_from_slice(sfnt_version);
    out[4..6].copy_from_slice(&kept_count.to_be_bytes());
    out[6..8].copy_from_slice(&search_range.to_be_bytes());
    out[8..10].copy_from_slice(&highest_pow2_exp.to_be_bytes());
    out[10..12].copy_from_slice(&range_shift.to_be_bytes());

    let mut dir_entries: Vec<([u8; 4], u32, u32, u32)> = Vec::with_capacity(tables.len());
    let mut cursor = header_len;
    let mut head_offset = None;
    for table in &tables {
        let start = cursor;
        out[start..start + table.data.len()].copy_from_slice(table.data);
        if &table.tag == b"head" {
            if table.data.len() < 12 {
                return Err(OtfError::Truncated("head table"));
            }
            out[start + 8..start + 12].fill(0);
            head_offset = Some(start);
        }
        let checksum = sfnt_table_checksum(&out[start..start + table.data.len()]);
        dir_entries.push((table.tag, checksum, start as u32, table.data.len() as u32));
        cursor += (table.data.len() + 3) & !3;
    }

    dir_entries.sort_by_key(|entry| entry.0);
    for (index, (tag, checksum, offset, length)) in dir_entries.into_iter().enumerate() {
        let rec = 12 + index * 16;
        out[rec..rec + 4].copy_from_slice(&tag);
        out[rec + 4..rec + 8].copy_from_slice(&checksum.to_be_bytes());
        out[rec + 8..rec + 12].copy_from_slice(&offset.to_be_bytes());
        out[rec + 12..rec + 16].copy_from_slice(&length.to_be_bytes());
    }

    let head_start = head_offset.ok_or(OtfError::MissingTable("head"))?;
    let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(sfnt_table_checksum(&out));
    out[head_start + 8..head_start + 12].copy_from_slice(&adjustment.to_be_bytes());
    Ok(out)
}

/// Extract sorted, merged inclusive Unicode codepoint ranges from an OpenType /
/// TrueType font's Unicode `cmap` subtable (prefers format 12, falls back to
/// format 4).
pub fn extract_otf_cmap_ranges(data: &[u8]) -> Result<Vec<(u32, u32)>, OtfError> {
    if data.len() < 12 {
        return Err(OtfError::Truncated("SFNT header"));
    }
    let num_tables = read_be_u16(data, 4)? as usize;
    let mut cmap_off = None;
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag = data.get(rec..rec + 4).ok_or(OtfError::Truncated("directory"))?;
        if tag == b"cmap" {
            cmap_off = Some(read_be_u32(data, rec + 8)? as usize);
            break;
        }
    }
    let cmap = cmap_off.ok_or(OtfError::MissingTable("cmap"))?;
    let num_subtables = read_be_u16(data, cmap + 2)? as usize;
    let mut best_f12 = None;
    let mut best_f4 = None;
    for i in 0..num_subtables {
        let rec = cmap + 4 + i * 8;
        let platform = read_be_u16(data, rec)?;
        let encoding = read_be_u16(data, rec + 2)?;
        let sub_off = cmap
            .checked_add(read_be_u32(data, rec + 4)? as usize)
            .ok_or(OtfError::InvalidTableBounds)?;
        let fmt = read_be_u16(data, sub_off)?;
        if fmt == 12 && (platform == 0 || (platform == 3 && encoding == 10)) {
            best_f12 = Some(sub_off);
        } else if fmt == 4
            && ((platform == 0 && encoding == 3) || (platform == 3 && encoding == 1))
        {
            best_f4 = Some(sub_off);
        }
    }

    let mut raw: Vec<(u32, u32)> = Vec::new();
    if let Some(sub) = best_f12 {
        let num_groups = read_be_u32(data, sub + 12)? as usize;
        for i in 0..num_groups {
            let g = sub + 16 + i * 12;
            let start = read_be_u32(data, g)?;
            let end = read_be_u32(data, g + 4)?;
            if start <= end {
                raw.push((start, end));
            }
        }
    } else if let Some(sub) = best_f4 {
        let seg_count = (read_be_u16(data, sub + 6)? as usize) / 2;
        let end_base = sub + 14;
        let start_base = end_base + seg_count * 2 + 2;
        for i in 0..seg_count {
            let end = u32::from(read_be_u16(data, end_base + i * 2)?);
            let start = u32::from(read_be_u16(data, start_base + i * 2)?);
            if start == 0xFFFF && end == 0xFFFF {
                continue;
            }
            if start <= end {
                raw.push((start, end));
            }
        }
    } else {
        return Err(OtfError::UnsupportedFormat("no Unicode format 4 or 12 cmap"));
    }

    raw.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in raw {
        if let Some(last) = merged.last_mut()
            && start <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_otf(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
        let n = tables.len() as u16;
        let header_len = 12 + tables.len() * 16;
        let total_len: usize = header_len + tables.iter().map(|(_, d)| (d.len() + 3) & !3).sum::<usize>();
        let mut out = vec![0u8; total_len];
        out[0..4].copy_from_slice(b"OTTO");
        out[4..6].copy_from_slice(&n.to_be_bytes());
        let mut cursor = header_len;
        for (i, (tag, data)) in tables.iter().enumerate() {
            out[cursor..cursor + data.len()].copy_from_slice(data);
            let rec = 12 + i * 16;
            out[rec..rec + 4].copy_from_slice(tag);
            out[rec + 4..rec + 8].copy_from_slice(&sfnt_table_checksum(data).to_be_bytes());
            out[rec + 8..rec + 12].copy_from_slice(&(cursor as u32).to_be_bytes());
            out[rec + 12..rec + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
            cursor += (data.len() + 3) & !3;
        }
        out
    }

    fn build_cmap_format12(groups: &[(u32, u32)]) -> Vec<u8> {
        let mut cmap = Vec::new();
        cmap.extend_from_slice(&0u16.to_be_bytes()); // version
        cmap.extend_from_slice(&1u16.to_be_bytes()); // numTables
        cmap.extend_from_slice(&3u16.to_be_bytes()); // platform Windows
        cmap.extend_from_slice(&10u16.to_be_bytes()); // encoding UCS-4
        cmap.extend_from_slice(&12u32.to_be_bytes()); // offset
        let sub_len = (16 + groups.len() * 12) as u32;
        cmap.extend_from_slice(&12u16.to_be_bytes()); // format 12
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&sub_len.to_be_bytes());
        cmap.extend_from_slice(&0u32.to_be_bytes()); // language
        cmap.extend_from_slice(&(groups.len() as u32).to_be_bytes());
        for &(s, e) in groups {
            cmap.extend_from_slice(&s.to_be_bytes());
            cmap.extend_from_slice(&e.to_be_bytes());
            cmap.extend_from_slice(&1u32.to_be_bytes()); // startGlyphID
        }
        cmap
    }

    #[test]
    fn repack_places_cff_last_strips_vertical_tables_and_fixes_checksum() {
        let cmap = build_cmap_format12(&[(0x4E00, 0x4E05), (0x4E06, 0x4E10), (0x0020, 0x007E)]);
        let raw = build_synthetic_otf(&[
            (*b"CFF ", vec![0xAA; 64]),
            (*b"VORG", vec![0x11; 16]),
            (*b"cmap", cmap),
            (*b"head", vec![0x00; 54]),
            (*b"hhea", vec![0x02; 36]),
            (*b"vhea", vec![0x22; 36]),
            (*b"vmtx", vec![0x33; 16]),
        ]);

        let repacked = repack_otf_for_fast_startup(&raw).unwrap();
        // Whole-file SFNT checksum must equal 0xB1B0AFBA.
        assert_eq!(sfnt_table_checksum(&repacked), 0xB1B0_AFBA);

        // Verify directory has 4 tables (vhea/vmtx/VORG stripped) and CFF has the highest offset.
        let count = read_be_u16(&repacked, 4).unwrap() as usize;
        assert_eq!(count, 4);
        let mut offsets = Vec::new();
        for i in 0..count {
            let rec = 12 + i * 16;
            let tag: [u8; 4] = repacked[rec..rec + 4].try_into().unwrap();
            let off = read_be_u32(&repacked, rec + 8).unwrap();
            offsets.push((tag, off));
        }
        let cff_off = offsets.iter().find(|(t, _)| t == b"CFF ").unwrap().1;
        let head_off = offsets.iter().find(|(t, _)| t == b"head").unwrap().1;
        let cmap_off = offsets.iter().find(|(t, _)| t == b"cmap").unwrap().1;
        assert!(head_off < cmap_off);
        assert!(cmap_off < cff_off);

        // Extract merged cmap ranges from repacked font.
        let ranges = extract_otf_cmap_ranges(&repacked).unwrap();
        assert_eq!(ranges, vec![(0x0020, 0x007E), (0x4E00, 0x4E10)]);
    }
}
