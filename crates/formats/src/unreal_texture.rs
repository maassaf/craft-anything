//! Unreal Engine 4 cooked textures: a package's `.uasset` (summary, names, imports, exports) and
//! a Texture2D export's data (in the `.uexp`), with its mips inline or in a `.ubulk`/`.uptnl`.
//!
//! Read as observed in games cooked with Unreal 4.26–4.27 (package file version -7, versioned or
//! not):
//! - the summary: tag, version numbers, custom versions, the header size (where the `.uexp`'s
//!   bytes start in the combined file), folder name, package flags, the name table, gatherable
//!   text, the export and import tables;
//! - a name: a string and two 16-bit hashes; an import: 28 bytes; an export: 104 bytes, with the
//!   serial size and offset of its data;
//! - a Texture2D export's data: tagged properties (name, type, size, index, a type-specific
//!   header, an optional guid, the value) until `None`; a guid flag; two strip-flag pairs; the
//!   cooked flag; then for each pixel format: its name, a 64-bit skip offset, the full size, the
//!   slice count, the format string, the first mip and the mips: each a cooked flag, bulk data (flags,
//!   count, size on disk, offset — 64-bit counts with flag 0x2000; the bytes follow unless the
//!   payload is elsewhere) and its own size; then a "virtual" flag and the next format name.
//!
//! Packages written without property names (unversioned properties, as Unreal 5 games are
//! usually cooked) can't be stepped through property by property without the game's own
//! type layouts. Their platform data is found instead by what it must look like: the full width
//! and height, the slice word, the pixel format's name as a string (`PF_…`), the first mip and
//! the mip count, then mips whose sizes halve one after another. Each mip is read as written by
//! Unreal 4 (a cooked flag, then the bulk data's own header) or Unreal 5 (no cooked flag, or an
//! index into the package's bulk-data map); the reading whose sizes halve is the one kept.
//! Legacy (`.uasset`) packages from Unreal 5 are refused.

use crate::common::FormatError;
use crate::pixels::Layout;
use crate::unreal_pak::Cur;
use crate::unreal_zen::Resource;
use serde::Serialize;

/// Package flag: properties are written without names.
const UNVERSIONED_PROPERTIES: u32 = 0x2000;
/// Package flag: editor-only data was left out (every cooked package).
const EDITOR_ONLY_FILTERED: u32 = 0x8000_0000;
/// Bulk data flags.
const PAYLOAD_AT_END: u32 = 0x1;
const ZLIB: u32 = 0x2;
const UNUSED: u32 = 0x20;
const SEPARATE_FILE: u32 = 0x100;
const OPTIONAL: u32 = 0x800;
const SIZE_64: u32 = 0x2000;
const MEMORY_MAPPED: u32 = 0x1000;

/// One export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Export {
    pub name: String,
    /// Its class's name (`Texture2D`, `Material`, …).
    pub class: String,
    /// Where its data is in the `.uasset` and `.uexp` taken as one file, and how long.
    pub serial_offset: u64,
    pub serial_size: u64,
}

/// What a package's `.uasset` says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Package {
    /// The `.uasset`'s length: the `.uexp`'s bytes count from here.
    pub header_size: u64,
    pub names: Vec<String>,
    pub exports: Vec<Export>,
    /// Its properties are written without names.
    pub unversioned: bool,
}

/// Where a mip's pixels are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum MipData {
    /// In the export's own bytes: (start, length).
    Inline(usize, usize),
    /// In the package's `.ubulk`, `.uptnl` or `.m.ubulk` (`extension`), at an offset.
    File { extension: &'static str, offset: u64, length: u64 },
    /// Not stored here (stripped, compressed or unused).
    Missing,
}

/// One mip level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mip {
    pub width: u32,
    pub height: u32,
    pub data: MipData,
}

/// A Texture2D export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Texture {
    /// The full size (the largest mip stored can be smaller when the game was cooked with a bias).
    pub width: u32,
    pub height: u32,
    /// Unreal's pixel format, e.g. `PF_DXT5`.
    pub pixel_format: String,
    pub mips: Vec<Mip>,
}

/// A name-table entry by index (the name's number is ignored).
pub(crate) fn name<'n>(names: &'n [String], c: &mut Cur, what: &str) -> Result<&'n str, FormatError> {
    let i = c.i32(what)?;
    c.i32(what)?;
    usize::try_from(i).ok().and_then(|i| names.get(i)).map(String::as_str).ok_or_else(|| FormatError::Malformed(format!("{what} names entry {i}")))
}

/// Read a cooked package's `.uasset`.
pub fn package(uasset: &[u8]) -> Result<Package, FormatError> {
    let mut c = Cur::new(uasset);
    if c.u32("tag")? != 0x9E2A_83C1 {
        return Err(FormatError::Malformed("not an Unreal package".into()));
    }
    let legacy = c.i32("legacy version")?;
    match legacy {
        -7 => {}
        -8 | -9 => return Err(FormatError::Unsupported("Unreal 5 packages".into())),
        v => return Err(FormatError::Unsupported(format!("Unreal packages of file version {v} (before Unreal 4.26)"))),
    }
    c.i32("UE3 version")?;
    c.i32("UE4 version")?;
    c.i32("licensee version")?;
    let customs = c.count("custom versions", 20)?;
    c.take(customs * 20, "custom versions")?;
    let header_size = u64::try_from(c.i32("header size")?).map_err(|_| FormatError::Malformed("negative header size".into()))?;
    c.string("folder name")?;
    let flags = c.u32("package flags")?;
    let (name_count, name_offset) = (c.count("names", 9)?, c.i32("name offset")?);
    if flags & EDITOR_ONLY_FILTERED == 0 {
        c.string("localization id")?;
    }
    c.i64("gatherable text")?;
    let (export_count, export_offset) = (c.count("exports", 104)?, c.i32("export offset")?);
    let (import_count, import_offset) = (c.count("imports", 28)?, c.i32("import offset")?);
    let at = |offset: i32, what: &str| {
        usize::try_from(offset).ok().filter(|o| *o <= uasset.len()).ok_or_else(|| FormatError::Malformed(format!("{what} offset {offset}")))
    };

    let mut c = Cur::new(&uasset[at(name_offset, "name")?..]);
    let mut names = Vec::with_capacity(name_count);
    for _ in 0..name_count {
        names.push(c.string("name")?);
        c.take(4, "name hashes")?;
    }
    let mut c = Cur::new(&uasset[at(import_offset, "import")?..]);
    let mut imports = Vec::with_capacity(import_count);
    for _ in 0..import_count {
        c.take(16, "import class")?;
        c.i32("import outer")?;
        imports.push(name(&names, &mut c, "import name")?.to_string());
    }
    let mut c = Cur::new(&uasset[at(export_offset, "export")?..]);
    let mut exports = Vec::with_capacity(export_count);
    for _ in 0..export_count {
        let class = c.i32("export class")?;
        c.take(12, "export super, template and outer")?;
        let export_name = name(&names, &mut c, "export name")?.to_string();
        c.u32("object flags")?;
        let serial_size = u64::try_from(c.i64("serial size")?).map_err(|_| FormatError::Malformed("negative serial size".into()))?;
        let serial_offset = u64::try_from(c.i64("serial offset")?).map_err(|_| FormatError::Malformed("negative serial offset".into()))?;
        c.take(104 - 44, "export flags and dependencies")?;
        // A negative class is an import: -1 is the first.
        let class = usize::try_from(-i64::from(class) - 1).ok().and_then(|i| imports.get(i)).cloned().unwrap_or_default();
        exports.push(Export { name: export_name, class, serial_offset, serial_size });
    }
    Ok(Package { header_size, names, exports, unversioned: flags & UNVERSIONED_PROPERTIES != 0 })
}

/// Skip the tagged properties up to `None`.
pub(crate) fn skip_properties(c: &mut Cur, names: &[String]) -> Result<(), FormatError> {
    for _ in 0..10_000 {
        let property = name(names, c, "property name")?;
        if property == "None" {
            return Ok(());
        }
        let kind = name(names, c, "property type")?;
        let size = c.count("property size", 1).map_err(|_| FormatError::Malformed(format!("{property}'s size")))?;
        c.i32("array index")?;
        let header = match kind {
            "StructProperty" => 8 + 16,
            "BoolProperty" => 1,
            "ByteProperty" | "EnumProperty" | "ArrayProperty" | "SetProperty" => 8,
            "MapProperty" => 16,
            _ => 0,
        };
        c.take(header, "property header")?;
        if c.u8("property guid flag")? != 0 {
            c.take(16, "property guid")?;
        }
        c.take(size, "property value")?;
    }
    Err(FormatError::Malformed("too many properties".into()))
}

/// Read a Texture2D export's data (`data`: its `serial_size` bytes).
pub fn texture(data: &[u8], names: &[String]) -> Result<Texture, FormatError> {
    let mut c = Cur::new(data);
    skip_properties(&mut c, names)?;
    if c.i32("guid flag")? != 0 {
        c.take(16, "guid")?;
    }
    c.take(4, "strip flags")?;
    if c.i32("cooked")? == 0 {
        return Err(FormatError::Unsupported("an editor (uncooked) texture".into()));
    }
    let format_name = name(names, &mut c, "pixel format name")?;
    if format_name == "None" {
        return Err(FormatError::Malformed("no platform data".into()));
    }
    c.i64("skip offset")?;
    let (width, height) = (c.i32("width")?, c.i32("height")?);
    let packed = c.u32("slices")?;
    let pixel_format = c.string("pixel format")?;
    if packed & (1 << 30) != 0 {
        c.take(8, "optional data")?;
    }
    c.i32("first mip")?;
    let count = c.count("mips", 28)?;
    let mut mips = Vec::with_capacity(count);
    for _ in 0..count {
        c.i32("mip cooked")?;
        let flags = c.u32("bulk flags")?;
        let (_, on_disk) = if flags & SIZE_64 != 0 {
            (c.i64("element count")?, c.i64("size on disk")?)
        } else {
            (i64::from(c.i32("element count")?), i64::from(c.i32("size on disk")?))
        };
        let offset = c.i64("bulk offset")?;
        let on_disk = u64::try_from(on_disk).map_err(|_| FormatError::Malformed("negative mip size".into()))?;
        let elsewhere = flags & (PAYLOAD_AT_END | SEPARATE_FILE | UNUSED) != 0;
        let mut data = MipData::Missing;
        if !elsewhere {
            let start = c.position();
            c.take(on_disk as usize, "mip pixels")?;
            if flags & ZLIB == 0 {
                data = MipData::Inline(start, on_disk as usize);
            }
        } else if flags & SEPARATE_FILE != 0 && flags & (UNUSED | ZLIB) == 0 {
            let extension = if flags & OPTIONAL != 0 { "uptnl" } else { "ubulk" };
            data = MipData::File { extension, offset: u64::try_from(offset).unwrap_or(u64::MAX), length: on_disk };
        }
        let (w, h) = (c.i32("mip width")?, c.i32("mip height")?);
        c.i32("mip depth")?;
        mips.push(Mip { width: w.unsigned_abs(), height: h.unsigned_abs(), data });
    }
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) || mips.iter().any(|m| m.width == 0 || m.height == 0) {
        return Err(FormatError::Unsupported("this texture's layout isn't one that's read here".into()));
    }
    Ok(Texture { width: width.unsigned_abs(), height: height.unsigned_abs(), pixel_format, mips })
}

/// How a mip's bulk data is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bulk {
    /// A cooked flag, then the bulk data's header (Unreal 4).
    CookedHeader,
    /// The bulk data's header alone.
    Header,
    /// A cooked flag, then an index into the bulk-data map.
    CookedIndex,
    /// An index into the bulk-data map alone.
    Index,
}

/// Where a bulk payload with these flags is, the payload starting at `start` when it's inline.
fn placed(flags: u32, start: usize, offset: i64, size: u64) -> MipData {
    let elsewhere = flags & (PAYLOAD_AT_END | SEPARATE_FILE | UNUSED) != 0;
    if flags & (UNUSED | ZLIB) != 0 {
        MipData::Missing
    } else if !elsewhere {
        usize::try_from(size).map_or(MipData::Missing, |n| MipData::Inline(start, n))
    } else if flags & SEPARATE_FILE != 0 {
        let extension = if flags & OPTIONAL != 0 {
            "uptnl"
        } else if flags & MEMORY_MAPPED != 0 {
            "m.ubulk"
        } else {
            "ubulk"
        };
        MipData::File { extension, offset: u64::try_from(offset).unwrap_or(u64::MAX), length: size }
    } else {
        MipData::Missing
    }
}

/// `count` mips read one way, or None when that way doesn't fit.
fn mips_as(c: &mut Cur, count: usize, bulk: Bulk, resources: &[Resource]) -> Option<Vec<Mip>> {
    let mut mips = Vec::with_capacity(count);
    for _ in 0..count {
        if matches!(bulk, Bulk::CookedHeader | Bulk::CookedIndex) && !matches!(c.i32("mip cooked").ok()?, 0 | 1) {
            return None;
        }
        let data = match bulk {
            Bulk::CookedHeader | Bulk::Header => {
                let flags = c.u32("bulk flags").ok()?;
                let on_disk = if flags & SIZE_64 != 0 {
                    c.i64("element count").ok()?;
                    c.i64("size on disk").ok()?
                } else {
                    c.i32("element count").ok()?;
                    i64::from(c.i32("size on disk").ok()?)
                };
                let offset = c.i64("bulk offset").ok()?;
                let on_disk = u64::try_from(on_disk).ok()?;
                let start = c.position();
                if flags & (PAYLOAD_AT_END | SEPARATE_FILE | UNUSED) == 0 {
                    c.take(usize::try_from(on_disk).ok()?, "mip pixels").ok()?;
                }
                placed(flags, start, offset, on_disk)
            }
            Bulk::CookedIndex | Bulk::Index => {
                let r = resources.get(usize::try_from(c.i32("bulk index").ok()?).ok()?)?;
                let start = c.position();
                if r.flags & (PAYLOAD_AT_END | SEPARATE_FILE | UNUSED) == 0 {
                    // An inline payload follows its index.
                    c.take(usize::try_from(r.size).ok()?, "mip pixels").ok()?;
                }
                placed(r.flags, start, i64::try_from(r.offset).ok()?, r.size)
            }
        };
        let (w, h, d) = (c.i32("mip width").ok()?, c.i32("mip height").ok()?, c.i32("mip depth").ok()?);
        if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) || d < 0 {
            return None;
        }
        mips.push(Mip { width: w.unsigned_abs(), height: h.unsigned_abs(), data });
    }
    let halves = mips.windows(2).all(|m| m[1].width == (m[0].width / 2).max(1) && m[1].height == (m[0].height / 2).max(1));
    halves.then_some(mips)
}

/// The platform data whose pixel format string starts at `at` (its length's first byte), when
/// what's around it fits.
fn platform_at(data: &[u8], at: usize, resources: &[Resource]) -> Option<Texture> {
    let mut before = Cur::new(data.get(at.checked_sub(12)?..at)?);
    let (width, height, packed) = (before.i32("width").ok()?, before.i32("height").ok()?, before.u32("slices").ok()?);
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) || packed & 0x3FFF_FFFF == 0 {
        return None;
    }
    let mut c = Cur::new(data.get(at..)?);
    let pixel_format = c.string("pixel format").ok()?;
    if packed & (1 << 30) != 0 {
        c.take(8, "optional data").ok()?;
    }
    c.i32("first mip").ok()?;
    let count = usize::try_from(c.i32("mip count").ok()?).ok().filter(|n| (1..=16).contains(n))?;
    let after = c.position();
    let (full_w, full_h) = (width.unsigned_abs(), height.unsigned_abs());
    // Every way of writing the mips that fits is read; the first mip must also be the full size
    // halved the same number of times each way (each side at least 1). When ways that fit
    // disagree, the texture isn't read rather than guessed.
    let halved = |w: u32, h: u32| (0..32).any(|k| (full_w >> k).max(1) == w && (full_h >> k).max(1) == h);
    let mut fits: Vec<Vec<Mip>> = Vec::new();
    for bulk in [Bulk::CookedHeader, Bulk::Header, Bulk::CookedIndex, Bulk::Index] {
        let mut m = Cur::new(data.get(at..)?);
        m.take(after, "platform data").ok()?;
        let Some(mut mips) = mips_as(&mut m, count, bulk, resources) else { continue };
        let first = &mips[0];
        if !halved(first.width, first.height) {
            continue;
        }
        for mip in &mut mips {
            if let MipData::Inline(s, _) = &mut mip.data {
                *s += at;
            }
        }
        if !fits.contains(&mips) {
            fits.push(mips);
        }
    }
    let mips = (fits.len() == 1).then(|| fits.pop()).flatten()?;
    Some(Texture { width: full_w, height: full_h, pixel_format, mips })
}

/// Read a Texture2D export's data when its properties are written without names: the platform
/// data is found by its shape (see the module's notes). `resources` is the package's bulk-data
/// map (empty for Unreal 4).
pub fn texture_unversioned(data: &[u8], resources: &[Resource]) -> Result<Texture, FormatError> {
    let found = data
        .windows(7)
        .enumerate()
        .filter(|(_, w)| (5..=48).contains(&w[0]) && w[1..4] == [0, 0, 0] && &w[4..7] == b"PF_")
        .find_map(|(at, _)| platform_at(data, at, resources));
    found.ok_or_else(|| FormatError::Unsupported("no texture platform data was found in this export".into()))
}

/// How an Unreal pixel format is laid out, for the formats that are decoded.
pub fn layout(pixel_format: &str) -> Option<Layout> {
    Some(match pixel_format {
        "PF_B8G8R8A8" => Layout::Bgra32,
        "PF_R8G8B8A8" => Layout::Rgba32,
        "PF_G8" | "PF_L8" => Layout::R8,
        "PF_A8" => Layout::Alpha8,
        "PF_R16F" | "PF_R16F_FILTER" => Layout::RHalf,
        "PF_G16R16F" | "PF_G16R16F_FILTER" => Layout::RgHalf,
        "PF_FloatRGBA" => Layout::RgbaHalf,
        "PF_A2B10G10R10" => Layout::Rgba1010102,
        "PF_FloatR11G11B10" => Layout::Rgb111110Float,
        "PF_R32_FLOAT" => Layout::RFloat,
        "PF_G32R32F" => Layout::RgFloat,
        "PF_A32B32G32R32F" => Layout::RgbaFloat,
        "PF_DXT1" => Layout::Dxt1,
        "PF_DXT3" => Layout::Dxt3,
        "PF_DXT5" => Layout::Dxt5,
        "PF_BC4" => Layout::Bc4,
        "PF_BC5" => Layout::Bc5,
        "PF_BC6H" => Layout::Bc6h,
        "PF_BC7" => Layout::Bc7,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_testkit::games::unreal_texture_package;

    #[test]
    fn a_memory_mapped_payload_is_read_from_its_own_file() {
        let file = |flags| match placed(SEPARATE_FILE | flags, 0, 0, 1) {
            MipData::File { extension, .. } => extension,
            _ => "",
        };
        assert_eq!(file(MEMORY_MAPPED), "m.ubulk");
        assert_eq!(file(0x4000), "ubulk", "a payload kept twice isn't a memory-mapped one");
        assert_eq!(file(0), "ubulk", "an ordinary separate payload is in the .ubulk");
        assert_eq!(file(OPTIONAL), "uptnl");
    }

    #[test]
    fn reads_a_cooked_texture_package() {
        let (uasset, uexp) = unreal_texture_package("T_Icon", "PF_B8G8R8A8", 2, 2, &[1; 16], Some((4, 4, 64)));
        let p = package(&uasset).unwrap();
        assert_eq!(p.header_size, uasset.len() as u64);
        assert_eq!(p.exports.len(), 1);
        let e = &p.exports[0];
        assert_eq!((e.name.as_str(), e.class.as_str()), ("T_Icon", "Texture2D"));
        let start = (e.serial_offset - p.header_size) as usize;
        let t = texture(&uexp[start..start + e.serial_size as usize], &p.names).unwrap();
        assert_eq!((t.width, t.height, t.pixel_format.as_str()), (4, 4, "PF_B8G8R8A8"));
        assert_eq!(t.mips[0], Mip { width: 4, height: 4, data: MipData::File { extension: "ubulk", offset: 0, length: 64 } });
        let MipData::Inline(s, n) = t.mips[1].data else { panic!("{:?}", t.mips[1]) };
        assert_eq!((t.mips[1].width, &uexp[start + s..start + s + n]), (2, &[1u8; 16][..]));
        assert_eq!(layout(&t.pixel_format), Some(Layout::Bgra32));
        assert_eq!((layout("PF_BC7"), layout("PF_BC6H"), layout("PF_ASTC_4x4")), (Some(Layout::Bc7), Some(Layout::Bc6h), None));
    }

    #[test]
    fn rejects_unterminated_strings_in_cooked_textures() {
        let (mut uasset, mut uexp) = unreal_texture_package("T_Icon", "PF_DXT1", 4, 4, &[0; 8], None);
        let p = package(&uasset).unwrap();
        let end = |bytes: &[u8], marker: &[u8]| bytes.windows(marker.len()).position(|w| w == marker).unwrap() + marker.len() - 1;

        let name_end = end(&uasset, b"T_Icon\0");
        uasset[name_end] = b'x';
        assert!(matches!(package(&uasset), Err(FormatError::Malformed(m)) if m == "name has no terminating NUL"));

        let format_end = end(&uexp, b"PF_DXT1\0");
        uexp[format_end] = b'x';
        assert!(matches!(texture(&uexp, &p.names), Err(FormatError::Malformed(m)) if m == "pixel format has no terminating NUL"));
    }

    #[test]
    fn a_texture_is_found_by_its_shape_without_property_names() {
        let (uasset, uexp) = unreal_texture_package("T_Icon", "PF_B8G8R8A8", 2, 2, &[1; 16], Some((4, 4, 64)));
        let p = package(&uasset).unwrap();
        let e = &p.exports[0];
        let start = (e.serial_offset - p.header_size) as usize;
        let data = &uexp[start..start + e.serial_size as usize];
        assert_eq!(texture_unversioned(data, &[]).unwrap(), texture(data, &p.names).unwrap(), "both ways read the same mips");
        assert!(texture_unversioned(&data[..data.len() / 2], &[]).is_err(), "half the mips don't make a texture");
    }

    #[test]
    fn unreal_5_mips_point_into_the_bulk_data_map() {
        let mut d = vec![0xAB; 23];
        d.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
        for v in [8i32, 8, 1] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&8i32.to_le_bytes());
        d.extend_from_slice(b"PF_DXT1\0");
        for v in [0i32, 2, 0, 8, 8, 1, 1, 4, 4, 1] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        let map = [Resource { offset: 0, size: 32, flags: SEPARATE_FILE }, Resource { offset: 32, size: 8, flags: SEPARATE_FILE }];
        let t = texture_unversioned(&d, &map).unwrap();
        assert_eq!((t.width, t.pixel_format.as_str(), t.mips.len()), (8, "PF_DXT1", 2));
        assert_eq!(t.mips[1].data, MipData::File { extension: "ubulk", offset: 32, length: 8 });
        assert!(texture_unversioned(&d, &map[..1]).is_err(), "a mip naming a missing map entry doesn't fit");
    }

    #[test]
    fn an_index_is_not_misread_as_a_cooked_flag() {
        // One 4×4 mip as an index into a five-entry map: read as a cooked flag, the same words
        // would name entry 4 and a 4×1 mip.
        let mut d = Vec::new();
        for v in [4i32, 4, 1, 8] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(b"PF_DXT1\0");
        for v in [0i32, 1, 0, 4, 4, 1, 0] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        let map: Vec<Resource> = (0..5).map(|i| Resource { offset: i * 8, size: 8, flags: SEPARATE_FILE }).collect();
        let t = texture_unversioned(&d, &map).unwrap();
        assert_eq!((t.mips[0].width, t.mips[0].height), (4, 4));
        assert_eq!(t.mips[0].data, MipData::File { extension: "ubulk", offset: 0, length: 8 });
    }

    #[test]
    fn an_inline_map_entry_is_read_after_its_index() {
        let mut d = Vec::new();
        for v in [2i32, 2, 1, 12] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(b"PF_B8G8R8A8\0");
        for v in [0i32, 1, 0] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&[9; 16]);
        for v in [2i32, 2, 1] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        let t = texture_unversioned(&d, &[Resource { offset: 0, size: 16, flags: 0 }]).unwrap();
        let MipData::Inline(s, n) = t.mips[0].data else { panic!("{:?}", t.mips[0]) };
        assert_eq!(&d[s..s + n], &[9; 16]);
    }

    #[test]
    fn a_first_mip_halved_down_to_one_pixel_is_read() {
        // An 8×4 texture whose one stored mip is 1×1: halved three times, the short side stops at 1.
        let mut d = Vec::new();
        for v in [8i32, 4, 1, 12] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(b"PF_B8G8R8A8\0");
        for v in [0i32, 1, 0] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&[7; 4]);
        for v in [1i32, 1, 1] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        let t = texture_unversioned(&d, &[Resource { offset: 0, size: 4, flags: 0 }]).unwrap();
        assert_eq!((t.width, t.height, t.mips[0].width, t.mips[0].height), (8, 4, 1, 1));
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let (uasset, uexp) = unreal_texture_package("T", "PF_DXT1", 4, 4, &[0; 8], None);
        let mut ue5 = uasset.clone();
        ue5[4..8].copy_from_slice(&(-8i32).to_le_bytes());
        assert!(matches!(package(&ue5), Err(FormatError::Unsupported(m)) if m.contains("Unreal 5")));
        let mut old = uasset.clone();
        old[4..8].copy_from_slice(&(-6i32).to_le_bytes());
        assert!(matches!(package(&old), Err(FormatError::Unsupported(_))));
        assert!(package(b"not a package").is_err());
        for cut in 0..uasset.len() {
            let _ = package(&uasset[..cut]);
        }
        let p = package(&uasset).unwrap();
        let start = (p.exports[0].serial_offset - p.header_size) as usize;
        let data = &uexp[start..];
        for cut in 0..data.len() {
            let _ = texture(&data[..cut], &p.names);
        }
    }
}
