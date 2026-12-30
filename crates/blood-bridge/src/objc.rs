//! Lets several Blood libraries live in a macOS process without a clash of Objective-C classes.
//!
//! Objective-C keeps one list of class names per process. The window code of Blood's runtime
//! brings a few classes into every library, so a second module, or the next copy that hot reload
//! opens, would add them again: the system prints "Class … is implemented in both …" for every
//! one, and code of the second library runs with the classes of the first. In a copy, which is
//! ours to change, each class gets a name nothing else has.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// A copy of the library at `path` with class names of its own, if `taken` knows one of them. It
/// lies alone in a folder that only this user can open; remove that folder after loading it.
pub(crate) fn renamed_copy(path: &Path, taken: impl Fn(&[u8]) -> bool) -> Option<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let lib = renamed(path, taken)?;
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("blood-bridge-{}-{n}", std::process::id()));
    // Fails if something is there already, so nobody can put a library of theirs in the way.
    std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    let copy = dir.join(path.file_name()?);
    if write_signed(&copy, &lib) {
        return Some(copy);
    }
    let _ = std::fs::remove_dir_all(dir);
    None
}

/// Write the library at `path` to `copy` with class names of its own. Returns false if that did
/// not work or it has no classes; `copy` may then be missing or damaged.
pub(crate) fn copy_renamed(path: &Path, copy: &Path) -> bool {
    renamed(path, |_| true).is_some_and(|lib| write_signed(copy, &lib))
}

/// The library at `path` with other class names, if it has classes and `taken` knows one.
fn renamed(path: &Path, taken: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    let mut lib = std::fs::read(path).ok()?;
    let names = class_names(&lib)?;
    let clash = |&at: &usize| {
        let name = &lib[at..];
        taken(&name[..=name.iter().position(|&b| b == 0).unwrap_or(0)])
    };
    if !names.iter().any(clash) {
        return None;
    }
    for at in names {
        rename(&mut lib[at..]);
    }
    Some(lib)
}

/// Apple silicon only runs signed code, and a change breaks the signature. The new one names
/// nobody: it is the kind the linker gives every local build.
fn write_signed(copy: &Path, lib: &[u8]) -> bool {
    std::fs::write(copy, lib).is_ok()
        && Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(copy)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

/// Number the name at the start of `text`, keeping its length: `UiPanel` becomes `UiPa00f`.
fn rename(text: &mut [u8]) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let end = text.iter().position(|&b| b == 0).unwrap_or(0);
    let mut n = NEXT.fetch_add(1, Ordering::Relaxed) as usize;
    // One letter stays, so that it is still a name.
    for digit in text[..end].iter_mut().skip(1).rev().take(3) {
        *digit = DIGITS[n % 36];
        n /= 36;
    }
}

/// Where in the file the names of the classes that `lib` defines are. `None` if this is not a
/// 64-bit Mach-O library, or not one laid out as expected.
fn class_names(lib: &[u8]) -> Option<Vec<usize>> {
    // One library for each processor, behind a header in big-endian order.
    const MAGIC_UNIVERSAL: u32 = 0xcafe_babe;
    if u32_at(lib, 0)?.swap_bytes() != MAGIC_UNIVERSAL {
        return thin_class_names(lib);
    }
    let mut names = Vec::new();
    for n in 0..u32_at(lib, 4)?.swap_bytes() as usize {
        let start = u32_at(lib, 8 + n * 20 + 8)?.swap_bytes() as usize;
        let size = u32_at(lib, 8 + n * 20 + 12)?.swap_bytes() as usize;
        let slice = lib.get(start..start.checked_add(size)?)?;
        names.extend(thin_class_names(slice)?.iter().map(|at| start + at));
    }
    Some(names)
}

fn thin_class_names(lib: &[u8]) -> Option<Vec<usize>> {
    const MAGIC_64: u32 = 0xfeed_facf;
    const LC_SEGMENT_64: u32 = 0x19;
    if u32_at(lib, 0)? != MAGIC_64 {
        return None;
    }
    let mut segments = Vec::new();
    let mut classes = 0..0;
    let mut command = 32;
    for _ in 0..u32_at(lib, 16)? {
        if u32_at(lib, command)? == LC_SEGMENT_64 {
            let [address, _, offset, size] = [24, 32, 40, 48].map(|f| u64_at(lib, command + f));
            segments.push((address?, offset?, size?));
            for n in 0..u32_at(lib, command + 64)? as usize {
                let section = command + 72 + n * 80;
                if lib.get(section..section + 16)? == b"__objc_classlist" {
                    let start = u32_at(lib, section + 48)? as usize;
                    classes = start..start + usize::try_from(u64_at(lib, section + 40)?).ok()?;
                }
            }
        }
        command += u32_at(lib, command + 4)? as usize;
    }
    // Follow the pointer stored at `at`. The upper bits belong to the loader.
    let follow = |at: usize| {
        let address = u64_at(lib, at)? & 0xf_ffff_ffff;
        let mut found = segments.iter().filter(|(start, _, size)| {
            address
                .checked_sub(*start)
                .is_some_and(|within| within < *size)
        });
        let (start, offset, _) = found.next()?;
        usize::try_from(address - start + offset).ok()
    };
    let mut names = Vec::new();
    for entry in classes.step_by(8) {
        // `objc_class` keeps its `class_ro_t` in the fifth field, with flags in the low bits.
        let data = follow(follow(entry)? + 32)?;
        let name = follow((data & !7) + 24)?;
        lib.get(name)?;
        names.push(name);
    }
    Some(names)
}

fn u32_at(lib: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*lib.get(at..)?.first_chunk()?))
}

fn u64_at(lib: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*lib.get(at..)?.first_chunk()?))
}
