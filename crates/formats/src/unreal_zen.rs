//! Unreal 5 packages as IoStore containers store them ("zen" packages): one chunk holding a
//! summary, the package's names, its bulk-data map, its import and export maps, the order its
//! exports are written in, and then the exports' data.
//!
//! Read as observed in cooked Unreal 5 games, from the summary on:
//! - the summary: a "has versioning info" flag, the header size (where the exports' data starts),
//!   the package's name, its flags, the cooked header size, then the offsets of the imported
//!   export hashes, the import map, the export map, the export bundle entries and what follows
//!   them (five offsets up to Unreal 5.2, seven from 5.3, which keeps the order);
//! - versioning info when flagged: a version, the package file versions, the licensee version
//!   and the custom versions;
//! - the names as a batch: a count, the strings' byte length, a hash version, a 64-bit hash per
//!   name, a two-byte big-endian header per name (top bit: UTF-16; the rest: its length) and the
//!   strings;
//! - from Unreal 5.1 a bulk-data map: its byte size (from 5.4 after a padding count and that much
//!   padding), then 32 bytes per entry (offset, duplicate offset, size, flags);
//! - an export: 72 bytes (serial offset and size, name, outer, class, super, template, a hash,
//!   object flags and filter flags);
//! - an export bundle entry: an export's index and a command (create or serialize). Up to 5.2 the
//!   exports' data follows the header in serialize order; from 5.3 each export's serial offset,
//!   counted from the header's end, says where its data is.
//!
//! Unreal 4's IoStore packages (4.25–4.27, before the versioning flag) are refused.

use crate::common::FormatError;
use crate::unreal_pak::Cur;
use serde::Serialize;

/// Package flag: properties are written without names.
pub const UNVERSIONED_PROPERTIES: u32 = 0x2000;
const EXPORT_SIZE: usize = 72;
const SERIALIZE: u32 = 1;

/// One export and where its data is in the package chunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ZenExport {
    pub name: String,
    pub start: usize,
    pub size: usize,
}

/// One entry of the bulk-data map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Resource {
    pub offset: u64,
    pub size: u64,
    pub flags: u32,
}

/// What a zen package's chunk says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ZenPackage {
    pub name: String,
    pub flags: u32,
    pub names: Vec<String>,
    pub resources: Vec<Resource>,
    pub exports: Vec<ZenExport>,
}

impl ZenPackage {
    /// Whether its properties are written without names.
    pub fn unversioned(&self) -> bool {
        self.flags & UNVERSIONED_PROPERTIES != 0
    }
}

/// A name batch: the names and where the batch ends.
fn names(data: &[u8], at: usize) -> Result<(Vec<String>, usize), FormatError> {
    let mut c = Cur::new(data.get(at..).ok_or_else(|| FormatError::Truncated("names".into()))?);
    let count = c.u32("name count")? as usize;
    if count == 0 {
        return Ok((Vec::new(), at + 4));
    }
    let bytes = c.u32("name bytes")? as usize;
    c.u64("name hash version")?;
    if count.saturating_mul(10).saturating_add(bytes) > data.len() {
        return Err(FormatError::Malformed(format!("{count} names don't fit")));
    }
    c.take(count * 8, "name hashes")?;
    let headers = c.take(count * 2, "name headers")?;
    let strings = c.take(bytes, "names")?;
    let heads: Vec<(bool, usize)> =
        headers.as_chunks::<2>().0.iter().map(|h| (h[0] & 0x80 != 0, (usize::from(h[0] & 0x7f) << 8) | usize::from(h[1]))).collect();
    // Wide names may or may not be aligned to two bytes; the strings' byte length says which.
    let packed: usize = heads.iter().map(|(wide, len)| if *wide { len * 2 } else { *len }).sum();
    let aligned = packed != bytes;
    let mut s = Cur::new(strings);
    let mut out = Vec::with_capacity(count);
    for (wide, len) in heads {
        if wide {
            if aligned && !s.position().is_multiple_of(2) {
                s.take(1, "name alignment")?;
            }
            let units: Vec<u16> = s.take(len * 2, "name")?.as_chunks::<2>().0.iter().map(|u| u16::from_le_bytes(*u)).collect();
            out.push(String::from_utf16_lossy(&units));
        } else {
            out.push(String::from_utf8_lossy(s.take(len, "name")?).into_owned());
        }
    }
    Ok((out, at + c.position()))
}

/// A mapped name: its entry, and its number (n > 0 is the entry with `_<n-1>` after it).
fn mapped(names: &[String], index: u32, number: u32) -> Option<String> {
    let base = names.get((index & 0x3FFF_FFFF) as usize)?;
    Some(if number == 0 { base.clone() } else { format!("{base}_{}", number - 1) })
}

/// Read a zen package from its chunk.
pub fn package(data: &[u8]) -> Result<ZenPackage, FormatError> {
    let mut c = Cur::new(data);
    let versioned = c.u32("versioning flag")?;
    if versioned > 1 {
        return Err(FormatError::Unsupported("Unreal 4 IoStore packages (before Unreal 5)".into()));
    }
    let header_size = c.u32("header size")? as usize;
    let name_index = (c.u32("package name")?, c.u32("package name number")?);
    let flags = c.u32("package flags")?;
    c.u32("cooked header size")?;
    if header_size > data.len() {
        return Err(FormatError::Truncated(format!("a {header_size}-byte package header")));
    }
    let fixed = c.position();
    let mut last = None;
    for k in [7usize, 5] {
        match layout(data, fixed, k, versioned == 1, header_size) {
            Ok((offsets, names, resources)) => {
                return finish(data, &offsets, names, resources, Summary { flags, name_index, header_size, recorded: k == 7 });
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| FormatError::Malformed("not a zen package".into())))
}

type Layout = (Vec<usize>, Vec<String>, Vec<Resource>);

/// The offsets, names and bulk-data map, when the summary has `k` offsets.
fn layout(data: &[u8], fixed: usize, k: usize, versioned: bool, header_size: usize) -> Result<Layout, FormatError> {
    let mut c = Cur::new(data);
    c.take(fixed, "summary")?;
    let offsets = (0..k)
        .map(|_| c.i32("offset").and_then(|o| usize::try_from(o).map_err(|_| FormatError::Malformed("a negative offset".into()))))
        .collect::<Result<Vec<_>, _>>()?;
    if offsets.windows(2).any(|w| w[0] > w[1]) || offsets.last().is_some_and(|o| *o > header_size) {
        return Err(FormatError::Malformed("the package's offsets are out of order".into()));
    }
    if versioned {
        c.u32("zen version")?;
        c.take(12, "package versions")?;
        let customs = c.count("custom versions", 20)?;
        c.take(customs * 20, "custom versions")?;
    }
    let (names, end) = names(data, c.position())?;
    let first = offsets[0];
    if end > first {
        return Err(FormatError::Malformed("the names run past the import hashes".into()));
    }
    let mut resources = Vec::new();
    if let Some((at, size)) = bulk_map(data, end, first) {
        let mut r = Cur::new(&data[at..first]);
        {
            for _ in 0..size / 32 {
                let offset = r.i64("bulk offset")?;
                r.i64("duplicate offset")?;
                let size = r.i64("bulk size")?;
                let flags = r.u32("bulk flags")?;
                r.u32("padding")?;
                resources.push(Resource { offset: u64::try_from(offset).unwrap_or(u64::MAX), size: u64::try_from(size).unwrap_or(0), flags });
            }
        }
    }
    Ok((offsets, names, resources))
}

/// Where the bulk-data map's entries start between the names' end and the import hashes, and
/// their byte size: right after a size (Unreal 5.1–5.3), or after a padding count, that much
/// padding and a size (from 5.4). None when neither fills the space exactly.
fn bulk_map(data: &[u8], end: usize, first: usize) -> Option<(usize, usize)> {
    let i64_at = |at: usize| data.get(at..at.checked_add(8)?).and_then(|b| usize::try_from(i64::from_le_bytes(b.try_into().ok()?)).ok());
    let fits = |at: usize, size: usize| size.is_multiple_of(32) && at.checked_add(size) == Some(first);
    let size = i64_at(end)?;
    if fits(end + 8, size) {
        return Some((end + 8, size));
    }
    let after = end.checked_add(8)?.checked_add(size)?;
    let padded = i64_at(after)?;
    fits(after + 8, padded).then_some((after + 8, padded))
}

/// What the summary's fixed start says about the package.
struct Summary {
    flags: u32,
    name_index: (u32, u32),
    header_size: usize,
    /// Each export's place in the package is recorded (Unreal 5.3 and later).
    recorded: bool,
}

fn finish(data: &[u8], offsets: &[usize], names: Vec<String>, resources: Vec<Resource>, summary: Summary) -> Result<ZenPackage, FormatError> {
    let Summary { flags, name_index, header_size, recorded } = summary;
    let (export_map, entries, entries_end) = (offsets[2], offsets[3], offsets[4]);
    let span = entries.checked_sub(export_map).ok_or_else(|| FormatError::Malformed("export map".into()))?;
    if !span.is_multiple_of(EXPORT_SIZE) || !(entries_end - entries).is_multiple_of(8) {
        return Err(FormatError::Malformed("the export map doesn't fit its space".into()));
    }
    let mut c = Cur::new(&data[export_map..entries]);
    let mut raw = Vec::with_capacity(span / EXPORT_SIZE);
    for _ in 0..span / EXPORT_SIZE {
        let offset = c.u64("serial offset")?;
        let size = c.u64("serial size")?;
        let (name, number) = (c.u32("export name")?, c.u32("export name number")?);
        c.take(EXPORT_SIZE - 24, "export fields")?;
        let name = mapped(&names, name, number).ok_or_else(|| FormatError::Malformed(format!("export name {name}")))?;
        raw.push((name, usize::try_from(size).map_err(|_| FormatError::Malformed("export size".into()))?, offset));
    }
    let package_name = mapped(&names, name_index.0, name_index.1).unwrap_or_default();
    // From Unreal 5.3 each export's data is where its serial offset says, counted from the header's
    // end; before, the exports follow the header in serialize order.
    if recorded {
        let exports = raw
            .into_iter()
            .map(|(name, size, offset)| {
                let start = usize::try_from(offset).ok().and_then(|o| header_size.checked_add(o));
                match start.filter(|s| s.checked_add(size).is_some_and(|e| e <= data.len())) {
                    Some(start) => Ok(ZenExport { name, start, size }),
                    None => Err(FormatError::Truncated(format!("export {name}'s data"))),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(ZenPackage { name: package_name, flags, names, resources, exports });
    }
    let mut placed: Vec<Option<ZenExport>> = vec![None; raw.len()];
    let mut at = header_size;
    let mut c = Cur::new(&data[entries..entries_end]);
    for _ in 0..(entries_end - entries) / 8 {
        let index = c.u32("export index")? as usize;
        let command = c.u32("export command")?;
        if command != SERIALIZE {
            continue;
        }
        let (name, size, _) = raw.get(index).ok_or_else(|| FormatError::Malformed(format!("export bundle names export {index}")))?;
        let end = at.checked_add(*size).filter(|e| *e <= data.len()).ok_or_else(|| FormatError::Truncated(format!("export {name}'s data")))?;
        if let Some(slot) = placed.get_mut(index).filter(|s| s.is_none()) {
            *slot = Some(ZenExport { name: name.clone(), start: at, size: *size });
        }
        at = end;
    }
    let exports = placed.into_iter().flatten().collect();
    Ok(ZenPackage { name: package_name, flags, names, resources, exports })
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_testkit::games::unreal_zen_package;

    #[test]
    fn exports_are_found_in_serialize_order_after_the_header() {
        for modern in [true, false] {
            let pkg = unreal_zen_package("T_Rock", &[("Second", vec![2; 5]), ("T_Rock", vec![1; 9])], modern, &[]);
            let p = package(&pkg).unwrap();
            assert_eq!(p.name, "/Game/T_Rock");
            assert!(p.unversioned());
            let rock = p.exports.iter().find(|e| e.name == "T_Rock").unwrap();
            let second = p.exports.iter().find(|e| e.name == "Second").unwrap();
            assert_eq!(&pkg[rock.start..rock.start + rock.size], &[1; 9]);
            assert_eq!(&pkg[second.start..second.start + second.size], &[2; 5]);
        }
    }

    #[test]
    fn the_bulk_data_map_is_read_when_present() {
        let pkg = unreal_zen_package("T", &[("T", vec![0; 4])], true, &[(0, 64, 0x100)]);
        assert_eq!(package(&pkg).unwrap().resources, [Resource { offset: 0, size: 64, flags: 0x100 }]);
    }

    #[test]
    fn damaged_packages_are_errors_not_panics() {
        let pkg = unreal_zen_package("T", &[("T", vec![7; 16])], true, &[(0, 8, 0)]);
        for cut in 0..pkg.len() {
            assert!(package(&pkg[..cut]).is_err(), "a package cut at {cut} of {} bytes is incomplete", pkg.len());
        }
        let mut old = pkg.clone();
        old[..4].copy_from_slice(&0x1234u32.to_le_bytes());
        assert!(matches!(package(&old), Err(FormatError::Unsupported(_))));
    }

    #[test]
    fn the_padded_bulk_data_map_of_unreal_5_4_is_read() {
        let pkg = unreal_zen_package("T", &[("T", vec![0; 4])], true, &[(0, 64, 0x100)]);
        let p = package(&pkg).unwrap();
        // Insert a padding count of 0 before the map's size and move every offset after it.
        let names_end = pkg.windows(2).position(|w| w == b"/G").unwrap() + "/Game/T".len() + 1;
        let mut padded = pkg[..names_end].to_vec();
        padded.extend_from_slice(&0i64.to_le_bytes());
        padded.extend_from_slice(&pkg[names_end..]);
        for at in std::iter::once(4).chain((24..52).step_by(4)) {
            let v = u32::from_le_bytes(padded[at..at + 4].try_into().unwrap()) + 8;
            padded[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        assert_eq!(package(&padded).unwrap().resources, p.resources);
    }

    #[test]
    fn numbered_names_keep_their_number() {
        assert_eq!(mapped(&["T_Icon".into()], 0, 2).as_deref(), Some("T_Icon_1"));
        assert_eq!(mapped(&["T_Icon".into()], 0, 0).as_deref(), Some("T_Icon"));
    }

    #[test]
    fn wide_names_are_read() {
        let mut batch = 2u32.to_le_bytes().to_vec();
        let wide: Vec<u8> = "Ä".encode_utf16().flat_map(u16::to_le_bytes).collect();
        batch.extend_from_slice(&((1 + 1 + wide.len()) as u32).to_le_bytes());
        batch.extend_from_slice(&0u64.to_le_bytes());
        batch.extend_from_slice(&[0; 16]);
        batch.extend_from_slice(&[0, 1, 0x80, 1]);
        batch.push(b'a');
        batch.push(0);
        batch.extend_from_slice(&wide);
        assert_eq!(names(&batch, 0).unwrap().0, ["a", "Ä"]);
        let mut packed = batch.clone();
        packed[4..8].copy_from_slice(&((1 + wide.len()) as u32).to_le_bytes());
        let pad = 4 + 4 + 8 + 16 + 4 + 1;
        packed.remove(pad);
        assert_eq!(names(&packed, 0).unwrap().0, ["a", "Ä"], "without padding too");
    }
}
