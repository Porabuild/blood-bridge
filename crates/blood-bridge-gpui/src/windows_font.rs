//! Pure-safe-Rust in-memory OpenType patcher for Windows 11 `Segoe UI Variable`.
//!
//! Upstream `gpui_platform_windows-0.3.0` resolves fonts via
//! `IDWriteFontSet::GetMatchingFonts` and does not instantiate variable `wght`
//! coordinates via `IDWriteFontFace5`. On Windows 11, `SegUIVar.ttf` exposes
//! named static instances at weights `[300, 350, 400, 600, 700]` with no `500`
//! (Medium) instance, so DirectWrite snaps every Medium (`500`) request up to
//! Semibold (`600`).
//!
//! On Windows, we clone the host machine's `SegUIVar.ttf` in memory, retarget
//! the three `Semilight` (`350`) instances (Small `8.0`, Text `10.5`, Display
//! `36.0`) and the `STAT` axis value entry to `Medium` (`500`), rename the
//! family to `BloodBridge UI`, strip the invalidated `DSIG` table, and register
//! the bytes through `App::text_system().add_fonts`.

/// Renamed DirectWrite WSS sub-family for `< 12 pt` (`opsz = 8.0`).
pub(crate) const WINDOWS_MEDIUM_FAMILY_SMALL: &str = "BloodBridge UI Small";
/// Renamed DirectWrite WSS sub-family for `12 ..< 20 pt` (`opsz = 10.5`).
pub(crate) const WINDOWS_MEDIUM_FAMILY_TEXT: &str = "BloodBridge UI Text";
/// Renamed DirectWrite WSS sub-family for `>= 20 pt` (`opsz = 36.0`).
pub(crate) const WINDOWS_MEDIUM_FAMILY_DISPLAY: &str = "BloodBridge UI Display";

#[cfg(target_os = "windows")]
pub(crate) use patcher::medium_sans_font_bytes;

#[cfg(any(target_os = "windows", test))]
mod patcher {
    use std::collections::BTreeMap;

    const WINDOWS_MEDIUM_FAMILY_BASE: &str = "BloodBridge UI";
    const SFNT_VERSION_TRUETYPE: u32 = 0x0001_0000;
    const SFNT_VERSION_TRUE: u32 = 0x7472_7565;
    const SFNT_CHECKSUM_MAGIC: u32 = 0xB1B0_AFBA;

    const WEIGHT_SEMILIGHT_FIXED: u32 = 350 << 16;
    const WEIGHT_MEDIUM_FIXED: u32 = 500 << 16;

    const SOURCE_FAMILY: &str = "Segoe UI Variable";
    const SOURCE_POSTSCRIPT: &str = "SegoeUIVariable";
    const TARGET_POSTSCRIPT: &str = "BloodBridgeUI";
    const SOURCE_SEMILIGHT: &str = "Semilight";
    const TARGET_MEDIUM: &str = "Medium";

    fn read_u16_be(bytes: &[u8], off: usize) -> Option<u16> {
        let slice = bytes.get(off..off.checked_add(2)?)?;
        Some(u16::from_be_bytes([slice[0], slice[1]]))
    }

    fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
        let slice = bytes.get(off..off.checked_add(4)?)?;
        Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn write_u32_be(bytes: &mut [u8], off: usize, val: u32) -> Option<()> {
        bytes
            .get_mut(off..off.checked_add(4)?)?
            .copy_from_slice(&val.to_be_bytes());
        Some(())
    }

    fn sfnt_checksum(data: &[u8]) -> u32 {
        let mut sum = 0u32;
        let (chunks, rem) = data.as_chunks::<4>();
        for chunk in chunks {
            sum = sum.wrapping_add(u32::from_be_bytes(*chunk));
        }
        if !rem.is_empty() {
            let mut last = [0u8; 4];
            last[..rem.len()].copy_from_slice(rem);
            sum = sum.wrapping_add(u32::from_be_bytes(last));
        }
        sum
    }

    fn decode_utf16be(raw: &[u8]) -> Option<String> {
        if !raw.len().is_multiple_of(2) {
            return None;
        }
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_be_bytes(*b))
            .collect();
        String::from_utf16(&units).ok()
    }

    fn encode_utf16be(text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_be_bytes());
        }
        out
    }

    fn rewrite_name_string(s: &str) -> String {
        s.replace(SOURCE_FAMILY, WINDOWS_MEDIUM_FAMILY_BASE)
            .replace(SOURCE_POSTSCRIPT, TARGET_POSTSCRIPT)
            .replace(SOURCE_SEMILIGHT, TARGET_MEDIUM)
    }

    fn parse_sfnt_tables(raw: &[u8]) -> Option<BTreeMap<[u8; 4], Vec<u8>>> {
        let sfnt_version = read_u32_be(raw, 0)?;
        if sfnt_version != SFNT_VERSION_TRUETYPE && sfnt_version != SFNT_VERSION_TRUE {
            return None;
        }
        let num_tables = usize::from(read_u16_be(raw, 4)?);
        let dir_end = 12usize.checked_add(num_tables.checked_mul(16)?)?;
        if raw.len() < dir_end {
            return None;
        }

        let mut tables = BTreeMap::new();
        for i in 0..num_tables {
            let off = 12usize.checked_add(i.checked_mul(16)?)?;
            let tag_slice = raw.get(off..off.checked_add(4)?)?;
            let tag = [tag_slice[0], tag_slice[1], tag_slice[2], tag_slice[3]];
            let table_off = usize::try_from(read_u32_be(raw, off.checked_add(8)?)?).ok()?;
            let table_len = usize::try_from(read_u32_be(raw, off.checked_add(12)?)?).ok()?;
            let table_bytes = raw.get(table_off..table_off.checked_add(table_len)?)?;
            tables.insert(tag, table_bytes.to_vec());
        }
        Some(tables)
    }

    struct FvarLayout {
        inst_base: usize,
        instance_count: usize,
        instance_size: usize,
        wght_idx: usize,
        #[cfg(all(test, target_os = "windows"))]
        opsz_idx: Option<usize>,
    }

    impl FvarLayout {
        fn parse(fvar: &[u8]) -> Option<Self> {
            let axes_offset = usize::from(read_u16_be(fvar, 4)?);
            let axis_count = usize::from(read_u16_be(fvar, 8)?);
            let axis_size = usize::from(read_u16_be(fvar, 10)?);
            let instance_count = usize::from(read_u16_be(fvar, 12)?);
            let instance_size = usize::from(read_u16_be(fvar, 14)?);
            if axis_size < 20 || instance_size < 4usize.checked_add(axis_count.checked_mul(4)?)? {
                return None;
            }
            let mut wght_idx = None;
            #[cfg(all(test, target_os = "windows"))]
            let mut opsz_idx = None;
            for i in 0..axis_count {
                let off = axes_offset.checked_add(i.checked_mul(axis_size)?)?;
                match fvar.get(off..off.checked_add(4)?)? {
                    b"wght" => wght_idx = Some(i),
                    #[cfg(all(test, target_os = "windows"))]
                    b"opsz" => opsz_idx = Some(i),
                    _ => {}
                }
            }
            Some(Self {
                inst_base: axes_offset.checked_add(axis_count.checked_mul(axis_size)?)?,
                instance_count,
                instance_size,
                wght_idx: wght_idx?,
                #[cfg(all(test, target_os = "windows"))]
                opsz_idx,
            })
        }

        fn coord_offset(&self, instance: usize, axis: usize) -> Option<usize> {
            self.inst_base
                .checked_add(instance.checked_mul(self.instance_size)?)?
                .checked_add(4)?
                .checked_add(axis.checked_mul(4)?)
        }
    }

    fn patch_fvar(fvar: &mut [u8]) -> Option<()> {
        let layout = FvarLayout::parse(fvar)?;

        // Leave the OS font alone if it already exposes a native 500 (Medium) instance.
        for i in 0..layout.instance_count {
            if read_u32_be(fvar, layout.coord_offset(i, layout.wght_idx)?)? == WEIGHT_MEDIUM_FIXED {
                return None;
            }
        }

        let mut patched_instances = 0usize;
        for i in 0..layout.instance_count {
            let co = layout.coord_offset(i, layout.wght_idx)?;
            if read_u32_be(fvar, co)? == WEIGHT_SEMILIGHT_FIXED {
                write_u32_be(fvar, co, WEIGHT_MEDIUM_FIXED)?;
                patched_instances += 1;
            }
        }
        (patched_instances > 0).then_some(())
    }

    struct StatLayout {
        wght_axis: u16,
        axis_value_count: usize,
        axis_value_offsets_base: usize,
    }

    impl StatLayout {
        fn parse(stat: &[u8]) -> Option<Self> {
            let design_axis_size = usize::from(read_u16_be(stat, 4)?);
            let design_axis_count = usize::from(read_u16_be(stat, 6)?);
            let design_axes_offset = usize::try_from(read_u32_be(stat, 8)?).ok()?;
            let axis_value_count = usize::from(read_u16_be(stat, 12)?);
            let axis_value_offsets_base = usize::try_from(read_u32_be(stat, 14)?).ok()?;
            if design_axis_size < 8 {
                return None;
            }
            let mut wght_axis = None;
            for i in 0..design_axis_count {
                let off = design_axes_offset.checked_add(i.checked_mul(design_axis_size)?)?;
                if stat.get(off..off.checked_add(4)?)? == b"wght" {
                    wght_axis = Some(u16::try_from(i).ok()?);
                    break;
                }
            }
            Some(Self {
                wght_axis: wght_axis?,
                axis_value_count,
                axis_value_offsets_base,
            })
        }

        fn axis_value_offset(&self, stat: &[u8], index: usize) -> Option<usize> {
            let rel = usize::from(read_u16_be(
                stat,
                self.axis_value_offsets_base
                    .checked_add(index.checked_mul(2)?)?,
            )?);
            self.axis_value_offsets_base.checked_add(rel)
        }
    }

    fn patch_stat(stat: &mut [u8]) -> Option<()> {
        let layout = StatLayout::parse(stat)?;
        let mut patched_stat = 0usize;
        for i in 0..layout.axis_value_count {
            let vo = layout.axis_value_offset(stat, i)?;
            if read_u16_be(stat, vo)? == 1
                && read_u16_be(stat, vo.checked_add(2)?)? == layout.wght_axis
            {
                let val_off = vo.checked_add(8)?;
                if read_u32_be(stat, val_off)? == WEIGHT_SEMILIGHT_FIXED {
                    write_u32_be(stat, val_off, WEIGHT_MEDIUM_FIXED)?;
                    patched_stat += 1;
                }
            }
        }
        (patched_stat > 0).then_some(())
    }

    fn serialize_name_table(mut records: Vec<(u16, u16, u16, u16, Vec<u8>)>) -> Option<Vec<u8>> {
        records.sort_by_key(|(pid, eid, lid, nid, _)| (*pid, *eid, *lid, *nid));
        let count = u16::try_from(records.len()).ok()?;
        let rec_bytes = records.len().checked_mul(12)?;
        let string_offset = u16::try_from(6usize.checked_add(rec_bytes)?).ok()?;
        let mut rec_buf = Vec::with_capacity(rec_bytes);
        let mut str_buf = Vec::new();
        for (pid, eid, lid, nid, data) in records {
            let len = u16::try_from(data.len()).ok()?;
            let off = u16::try_from(str_buf.len()).ok()?;
            rec_buf.extend_from_slice(&pid.to_be_bytes());
            rec_buf.extend_from_slice(&eid.to_be_bytes());
            rec_buf.extend_from_slice(&lid.to_be_bytes());
            rec_buf.extend_from_slice(&nid.to_be_bytes());
            rec_buf.extend_from_slice(&len.to_be_bytes());
            rec_buf.extend_from_slice(&off.to_be_bytes());
            str_buf.extend_from_slice(&data);
        }
        let mut out = Vec::with_capacity(6 + rec_buf.len() + str_buf.len());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&string_offset.to_be_bytes());
        out.extend_from_slice(&rec_buf);
        out.extend_from_slice(&str_buf);
        Some(out)
    }

    fn rebuild_name_table(name: &[u8]) -> Option<Vec<u8>> {
        if read_u16_be(name, 0)? != 0 {
            return None;
        }
        let count = usize::from(read_u16_be(name, 2)?);
        let string_offset = usize::from(read_u16_be(name, 4)?);
        let records_end = 6usize.checked_add(count.checked_mul(12)?)?;
        if string_offset < records_end || string_offset > name.len() {
            return None;
        }

        let mut records = Vec::with_capacity(count);
        for i in 0..count {
            let o = 6usize.checked_add(i.checked_mul(12)?)?;
            let pid = read_u16_be(name, o)?;
            let eid = read_u16_be(name, o.checked_add(2)?)?;
            let lid = read_u16_be(name, o.checked_add(4)?)?;
            let nid = read_u16_be(name, o.checked_add(6)?)?;
            let len = usize::from(read_u16_be(name, o.checked_add(8)?)?);
            let off = usize::from(read_u16_be(name, o.checked_add(10)?)?);
            let start = string_offset.checked_add(off)?;
            let raw_str = name.get(start..start.checked_add(len)?)?;

            let rewritten = if (pid, eid) == (3, 1) {
                match decode_utf16be(raw_str) {
                    Some(decoded) => encode_utf16be(&rewrite_name_string(&decoded)),
                    None => raw_str.to_vec(),
                }
            } else if (pid, eid) == (1, 0) {
                let decoded: String = raw_str.iter().map(|&b| char::from(b)).collect();
                rewrite_name_string(&decoded)
                    .chars()
                    .map(|c| c as u8)
                    .collect()
            } else {
                raw_str.to_vec()
            };
            records.push((pid, eid, lid, nid, rewritten));
        }

        serialize_name_table(records)
    }

    fn serialize_sfnt(tables: &BTreeMap<[u8; 4], Vec<u8>>) -> Option<Vec<u8>> {
        let num_tables = u16::try_from(tables.len()).ok()?;
        if num_tables == 0 {
            return None;
        }

        let max_pow2 = 1u16 << (15 - num_tables.leading_zeros());
        let search_range = max_pow2.checked_mul(16)?;
        let entry_selector = u16::try_from(max_pow2.trailing_zeros()).ok()?;
        let range_shift = num_tables.checked_mul(16)?.checked_sub(search_range)?;

        let body_off = 12usize.checked_add(usize::from(num_tables).checked_mul(16)?)?;
        let mut dir_buf = Vec::with_capacity(usize::from(num_tables).checked_mul(16)?);
        let mut body_buf = Vec::new();
        let mut head_file_off = None;

        for (&tag, table_bytes) in tables {
            let off = body_off.checked_add(body_buf.len())?;
            if tag == *b"head" {
                head_file_off = Some(off);
            }
            dir_buf.extend_from_slice(&tag);
            dir_buf.extend_from_slice(&sfnt_checksum(table_bytes).to_be_bytes());
            dir_buf.extend_from_slice(&u32::try_from(off).ok()?.to_be_bytes());
            dir_buf.extend_from_slice(&u32::try_from(table_bytes.len()).ok()?.to_be_bytes());

            body_buf.extend_from_slice(table_bytes);
            let pad = (4 - (table_bytes.len() % 4)) % 4;
            body_buf.extend(std::iter::repeat_n(0u8, pad));
        }

        let head_file_off = head_file_off?;
        let mut out = Vec::with_capacity(12 + dir_buf.len() + body_buf.len());
        out.extend_from_slice(&SFNT_VERSION_TRUETYPE.to_be_bytes());
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&search_range.to_be_bytes());
        out.extend_from_slice(&entry_selector.to_be_bytes());
        out.extend_from_slice(&range_shift.to_be_bytes());
        out.extend_from_slice(&dir_buf);
        out.extend_from_slice(&body_buf);

        let adjustment = SFNT_CHECKSUM_MAGIC.wrapping_sub(sfnt_checksum(&out));
        write_u32_be(&mut out, head_file_off.checked_add(8)?, adjustment)?;
        Some(out)
    }

    /// Clone a `Segoe UI Variable` SFNT in memory with `Semilight` (`350`)
    /// retargeted to `Medium` (`500`) under `BloodBridge UI`.
    ///
    /// Returns `None` if the input is malformed, missing required tables, uses
    /// an unsupported `name` format, already exposes a native `500` instance,
    /// or contains no `350` instance/`STAT` entries to retarget.
    pub(super) fn patch_segoe_ui_variable_for_medium(raw: &[u8]) -> Option<Vec<u8>> {
        let mut tables = parse_sfnt_tables(raw)?;
        tables.remove(b"DSIG");

        patch_fvar(tables.get_mut(b"fvar")?)?;
        patch_stat(tables.get_mut(b"STAT")?)?;
        let new_name = rebuild_name_table(tables.get(b"name")?)?;
        tables.insert(*b"name", new_name);
        write_u32_be(tables.get_mut(b"head")?, 8, 0)?;

        serialize_sfnt(&tables)
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn medium_sans_font_bytes() -> Option<&'static [u8]> {
        use std::path::PathBuf;
        use std::sync::OnceLock;

        static PATCHED_FONT: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        PATCHED_FONT
            .get_or_init(|| {
                let path = ["SystemRoot", "WINDIR"]
                    .into_iter()
                    .filter_map(std::env::var_os)
                    .chain(std::iter::once(std::ffi::OsString::from(r"C:\Windows")))
                    .map(|root| PathBuf::from(root).join("Fonts").join("SegUIVar.ttf"))
                    .find(|p| p.is_file())?;
                let raw = std::fs::read(path).ok()?;
                patch_segoe_ui_variable_for_medium(&raw)
            })
            .as_deref()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn build_synthetic_sfnt(
            second_weight: u32,
            include_dsig: bool,
            include_stat: bool,
        ) -> Vec<u8> {
            let mut tables = BTreeMap::new();
            let mut head = vec![0u8; 54];
            head[8..12].copy_from_slice(&0x1234_5678u32.to_be_bytes());
            tables.insert(*b"head", head);

            let mut fvar = Vec::new();
            fvar.extend_from_slice(&1u16.to_be_bytes());
            fvar.extend_from_slice(&0u16.to_be_bytes());
            fvar.extend_from_slice(&16u16.to_be_bytes());
            fvar.extend_from_slice(&2u16.to_be_bytes());
            fvar.extend_from_slice(&2u16.to_be_bytes());
            fvar.extend_from_slice(&20u16.to_be_bytes());
            fvar.extend_from_slice(&3u16.to_be_bytes());
            fvar.extend_from_slice(&12u16.to_be_bytes());
            fvar.extend_from_slice(b"wght");
            fvar.extend_from_slice(&(300u32 << 16).to_be_bytes());
            fvar.extend_from_slice(&(400u32 << 16).to_be_bytes());
            fvar.extend_from_slice(&(700u32 << 16).to_be_bytes());
            fvar.extend_from_slice(&0u16.to_be_bytes());
            fvar.extend_from_slice(&256u16.to_be_bytes());
            fvar.extend_from_slice(b"opsz");
            fvar.extend_from_slice(&(5u32 << 16).to_be_bytes());
            fvar.extend_from_slice(&((10u32 << 16) + 32768).to_be_bytes());
            fvar.extend_from_slice(&(36u32 << 16).to_be_bytes());
            fvar.extend_from_slice(&0u16.to_be_bytes());
            fvar.extend_from_slice(&257u16.to_be_bytes());
            for opsz_fixed in [8u32 << 16, (10u32 << 16) + 32768, 36u32 << 16] {
                fvar.extend_from_slice(&259u16.to_be_bytes());
                fvar.extend_from_slice(&0u16.to_be_bytes());
                fvar.extend_from_slice(&second_weight.to_be_bytes());
                fvar.extend_from_slice(&opsz_fixed.to_be_bytes());
            }
            tables.insert(*b"fvar", fvar);

            if include_stat {
                let mut stat = Vec::new();
                stat.extend_from_slice(&1u16.to_be_bytes());
                stat.extend_from_slice(&1u16.to_be_bytes());
                stat.extend_from_slice(&8u16.to_be_bytes());
                stat.extend_from_slice(&1u16.to_be_bytes());
                stat.extend_from_slice(&18u32.to_be_bytes());
                stat.extend_from_slice(&1u16.to_be_bytes());
                stat.extend_from_slice(&26u32.to_be_bytes());
                stat.extend_from_slice(b"wght");
                stat.extend_from_slice(&256u16.to_be_bytes());
                stat.extend_from_slice(&0u16.to_be_bytes());
                stat.extend_from_slice(&2u16.to_be_bytes());
                stat.extend_from_slice(&1u16.to_be_bytes());
                stat.extend_from_slice(&0u16.to_be_bytes());
                stat.extend_from_slice(&0u16.to_be_bytes());
                stat.extend_from_slice(&276u16.to_be_bytes());
                stat.extend_from_slice(&second_weight.to_be_bytes());
                tables.insert(*b"STAT", stat);
            }

            let name = serialize_name_table(vec![
                (3, 1, 0x0409, 259, encode_utf16be("Semilight Small")),
                (1, 0, 0, 6, b"SegoeUIVariable".to_vec()),
                (3, 1, 0x0409, 1, encode_utf16be("Segoe UI Variable")),
            ])
            .expect("serialize name table");
            tables.insert(*b"name", name);

            if include_dsig {
                tables.insert(*b"DSIG", vec![0xDE, 0xAD, 0xBE, 0xEF]);
            }

            serialize_sfnt(&tables).expect("serialize synthetic sfnt")
        }

        fn read_name_records(name: &[u8]) -> Vec<(u16, u16, u16, u16, String)> {
            let count = usize::from(read_u16_be(name, 2).expect("count"));
            let stroff = usize::from(read_u16_be(name, 4).expect("stroff"));
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let o = 6 + i * 12;
                let pid = read_u16_be(name, o).unwrap();
                let eid = read_u16_be(name, o + 2).unwrap();
                let lid = read_u16_be(name, o + 4).unwrap();
                let nid = read_u16_be(name, o + 6).unwrap();
                let len = usize::from(read_u16_be(name, o + 8).unwrap());
                let off = usize::from(read_u16_be(name, o + 10).unwrap());
                let slice = &name[stroff + off..stroff + off + len];
                let s = if (pid, eid) == (3, 1) {
                    decode_utf16be(slice).unwrap()
                } else {
                    slice.iter().map(|&b| char::from(b)).collect()
                };
                out.push((pid, eid, lid, nid, s));
            }
            out
        }

        #[test]
        fn patch_synthetic_sfnt_retargets_medium_sorts_names_strips_dsig_and_fixes_checksum() {
            let raw = build_synthetic_sfnt(WEIGHT_SEMILIGHT_FIXED, true, true);
            let patched = patch_segoe_ui_variable_for_medium(&raw).expect("patch synthetic sfnt");
            assert_eq!(sfnt_checksum(&patched), SFNT_CHECKSUM_MAGIC);

            let tables = parse_sfnt_tables(&patched).expect("parse patched sfnt");
            assert!(!tables.contains_key(b"DSIG"));

            let fvar = &tables[b"fvar"];
            let fl = FvarLayout::parse(fvar).expect("parse patched fvar");
            for i in 0..fl.instance_count {
                assert_eq!(
                    read_u32_be(fvar, fl.coord_offset(i, fl.wght_idx).unwrap()).unwrap(),
                    WEIGHT_MEDIUM_FIXED
                );
            }

            let stat = &tables[b"STAT"];
            let sl = StatLayout::parse(stat).expect("parse patched STAT");
            let vo = sl.axis_value_offset(stat, 0).unwrap();
            assert_eq!(read_u32_be(stat, vo + 8).unwrap(), WEIGHT_MEDIUM_FIXED);

            let names = read_name_records(&tables[b"name"]);
            let keys: Vec<_> = names
                .iter()
                .map(|(p, e, l, n, _)| (*p, *e, *l, *n))
                .collect();
            let mut sorted = keys.clone();
            sorted.sort();
            assert_eq!(keys, sorted);
            assert_eq!(names[0].4, TARGET_POSTSCRIPT);
            assert_eq!(names[1].4, WINDOWS_MEDIUM_FAMILY_BASE);
            assert_eq!(names[2].4, "Medium Small");
        }

        #[test]
        fn patch_returns_none_when_medium_exists_missing_table_or_huge_directory() {
            let already_medium = build_synthetic_sfnt(WEIGHT_MEDIUM_FIXED, false, true);
            assert!(patch_segoe_ui_variable_for_medium(&already_medium).is_none());

            let missing_stat = build_synthetic_sfnt(WEIGHT_SEMILIGHT_FIXED, false, false);
            assert!(patch_segoe_ui_variable_for_medium(&missing_stat).is_none());

            assert!(patch_segoe_ui_variable_for_medium(&[0u8; 8]).is_none());

            // Regression guard: `num_tables = u16::MAX` must return `None` immediately (no hang).
            let mut huge = BTreeMap::new();
            for i in 0u32..4096 {
                huge.insert(i.to_be_bytes(), vec![0u8; 4]);
            }
            assert!(serialize_sfnt(&huge).is_none());
        }

        #[cfg(target_os = "windows")]
        #[test]
        fn windows_seguivar_patch_produces_valid_medium_instances_across_optical_buckets() {
            let patched = medium_sans_font_bytes().expect("Windows 11 SegUIVar.ttf patched");
            assert_eq!(sfnt_checksum(patched), SFNT_CHECKSUM_MAGIC);

            let tables = parse_sfnt_tables(patched).expect("parse patched SegUIVar");
            assert!(!tables.contains_key(b"DSIG"));

            let fvar = &tables[b"fvar"];
            let fl = FvarLayout::parse(fvar).expect("parse SegUIVar fvar");
            let opsz_idx = fl.opsz_idx.expect("opsz axis");
            let mut medium_opsz = Vec::new();
            for i in 0..fl.instance_count {
                let wght = read_u32_be(fvar, fl.coord_offset(i, fl.wght_idx).unwrap()).unwrap();
                let opsz = read_u32_be(fvar, fl.coord_offset(i, opsz_idx).unwrap()).unwrap();
                if wght == WEIGHT_MEDIUM_FIXED {
                    medium_opsz.push(opsz);
                }
            }
            assert_eq!(
                medium_opsz,
                vec![8u32 << 16, (10u32 << 16) + 32768, 36u32 << 16]
            );

            let stat = &tables[b"STAT"];
            let sl = StatLayout::parse(stat).expect("parse SegUIVar STAT");
            let mut found_stat_500 = false;
            for i in 0..sl.axis_value_count {
                let vo = sl.axis_value_offset(stat, i).unwrap();
                if read_u16_be(stat, vo).unwrap() == 1
                    && read_u16_be(stat, vo + 2).unwrap() == sl.wght_axis
                    && read_u32_be(stat, vo + 8).unwrap() == WEIGHT_MEDIUM_FIXED
                {
                    found_stat_500 = true;
                }
            }
            assert!(found_stat_500, "expected STAT wght=500 entry");

            let names = read_name_records(&tables[b"name"]);
            let eng: Vec<_> = names
                .iter()
                .filter(|(p, e, l, _, _)| *p == 3 && *e == 1 && *l == 0x0409)
                .collect();
            assert!(
                eng.iter()
                    .any(|(_, _, _, _, s)| s == WINDOWS_MEDIUM_FAMILY_BASE)
            );
            assert!(eng.iter().any(|(_, _, _, _, s)| s.contains("Medium")));
            assert!(
                eng.iter()
                    .all(|(_, _, _, _, s)| !s.contains("Segoe UI Variable"))
            );
            assert!(eng.iter().all(|(_, _, _, _, s)| !s.contains("Semilight")));
        }
    }
}
