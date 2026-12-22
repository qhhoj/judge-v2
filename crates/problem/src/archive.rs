//! Zip extraction under limits: no traversal, no symlinks, no lying sizes, and only the central directory that the
//! backend's reader reads.

use crate::data_version::DataError;
use crate::zip_names::entry_name;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use zip::read::ZipFileEntry;

#[derive(Debug, Clone)]
pub struct ZipLimits {
    pub max_entries: usize,
    pub max_total_bytes: u64,
}

impl Default for ZipLimits {
    fn default() -> Self {
        ZipLimits { max_entries: 100_000, max_total_bytes: 8 << 30 }
    }
}

/// The most an archive the backend accepts extracts to (its `ZIP_LIMITS.maxTotalBytes`; the contract test compares
/// the two).
pub const BACKEND_ARCHIVE_MAX_BYTES: u64 = 2 << 30;
/// The smallest `cache_max_bytes` the daemon runs with: half of it must hold the largest archive the backend accepts.
pub const MIN_CACHE_MAX_BYTES: u64 = 2 * BACKEND_ARCHIVE_MAX_BYTES;

impl ZipLimits {
    /// One archive may fill at most half the cache, so one upload cannot evict everything else.
    pub fn for_cache(cache_max_bytes: u64) -> Self {
        let default = ZipLimits::default();
        ZipLimits { max_total_bytes: default.max_total_bytes.min(cache_max_bytes / 2), ..default }
    }
}

fn archive_error(message: impl std::fmt::Display) -> DataError {
    DataError::Archive(message.to_string())
}

/// Zips made on Windows store `tests\1.in`; `\` is a separator, never part of a name. The segments are
/// checked after the conversion. A control character never reaches a name the backend shows (it refuses them,
/// and shows CP437 control bytes as symbols), so a case could not name the file.
fn safe_relative(name: &str) -> Result<PathBuf, DataError> {
    let name = name.replace('\\', "/");
    let path = Path::new(&name);
    let normal = path.components().all(|c| matches!(c, Component::Normal(_)));
    let control = name.chars().any(|c| c < ' ' || c == '\u{7f}');
    if name.is_empty() || !normal || control {
        return Err(archive_error(format!("unsafe entry name {name:?}")));
    }
    Ok(path.to_path_buf())
}

/// Where the entry goes, or why the judge refuses it.
fn entry_path(entry: &ZipFileEntry<'_>) -> Result<PathBuf, DataError> {
    let name = entry_name(entry);
    if entry.is_symlink() {
        return Err(archive_error(format!("symlink entry {name:?}")));
    }
    safe_relative(&name)
}

/// Opens the archive at the central directory its end records name, the one the backend read.
fn open_named_directory(file: &std::fs::File) -> Result<zip::ZipArchive<&std::fs::File>, DataError> {
    let named = crate::zip_directory::named_directory(file).map_err(archive_error)?;
    let archive = zip::ZipArchive::new(file).map_err(archive_error)?;
    let same = archive.central_directory_start() == named.start && archive.len() as u64 == named.entries;
    if archive.offset() != 0 || !same {
        return Err(archive_error("the central directory read is not the one the end records name"));
    }
    Ok(archive)
}

pub fn extract_zip(zip: &Path, into: &Path, limits: &ZipLimits) -> Result<(), DataError> {
    let file = crate::data_version::regular_file(zip)?;
    let mut archive = open_named_directory(&file)?;
    if archive.len() > limits.max_entries {
        return Err(archive_error(format!("more than {} entries", limits.max_entries)));
    }
    let mut budget = limits.max_total_bytes;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(archive_error)?;
        let relative = entry_path(&entry.entry())?;
        if entry.is_dir() {
            std::fs::create_dir_all(into.join(&relative))?;
            continue;
        }
        let declared = entry.size();
        let written = copy_entry(&mut entry, &into.join(&relative), budget)?;
        if written != declared {
            return Err(archive_error(format!("entry {relative:?} is not its declared size")));
        }
        budget -= written;
    }
    Ok(())
}

/// Copies at most `budget` bytes and returns how many it wrote; the real byte count is checked, not the declared
/// size. The backend's reader refuses an entry whose bytes differ from its declared size, so the caller does too.
fn copy_entry(entry: &mut impl Read, target: &Path, budget: u64) -> Result<u64, DataError> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::File::create(target)?;
    let written = std::io::copy(&mut entry.take(budget + 1), &mut file)?;
    if written > budget {
        return Err(archive_error("archive is larger than the extraction limit"));
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn zip_with(entries: &[(&str, &[u8])]) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut writer = zip::ZipWriter::new(file.reopen().unwrap());
        for (name, bytes) in entries {
            writer.start_file(*name, SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
        file
    }

    fn limits() -> ZipLimits {
        ZipLimits { max_entries: 10, max_total_bytes: 1000 }
    }

    /// Where `name`'s central directory record starts.
    fn central_record(bytes: &[u8], name: &[u8]) -> usize {
        let named = |at: usize| {
            let len = usize::from(u16::from_le_bytes([bytes[at + 28], bytes[at + 29]]));
            bytes[at..at + 4] == *b"PK\x01\x02" && bytes.get(at + 46..at + 46 + len) == Some(name)
        };
        (0..bytes.len() - 46).find(|&at| named(at)).unwrap()
    }

    fn patched(zip: &tempfile::NamedTempFile, patch: impl FnOnce(&mut Vec<u8>)) {
        let mut bytes = std::fs::read(zip.path()).unwrap();
        patch(&mut bytes);
        std::fs::write(zip.path(), &bytes).unwrap();
    }

    #[test]
    fn an_entry_whose_bytes_differ_from_its_declared_size_is_refused() {
        for declared in [2u32, 5] {
            let zip = zip_with(&[("1.out", b"1\n2\n")]);
            patched(&zip, |bytes| {
                let at = central_record(bytes, b"1.out");
                bytes[at + 24..at + 28].copy_from_slice(&declared.to_le_bytes());
            });
            let out = tempfile::tempdir().unwrap();
            assert!(extract_zip(zip.path(), out.path(), &limits()).is_err(), "{declared}");
        }
    }

    /// The crate fails on `z/` (a truncated extra field) and, as the last end record's size is wrong, falls back
    /// to one hidden in `z/`'s central extra field, which names only the directory's first two records.
    #[test]
    fn a_fallback_end_record_naming_fewer_records_is_refused() {
        const PLACEHOLDER: u16 = 0x4242;
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut writer = zip::ZipWriter::new(file.reopen().unwrap());
        for name in ["1.in", "1.out"] {
            writer.start_file(name, SimpleFileOptions::default()).unwrap();
            writer.write_all(b"1\n").unwrap();
        }
        let mut options = zip::write::FullFileOptions::default();
        options.add_extra_field(PLACEHOLDER, vec![0; 22].into_boxed_slice(), true).unwrap();
        options.add_extra_field(PLACEHOLDER, Vec::new().into_boxed_slice(), true).unwrap();
        writer.add_directory("z/", options).unwrap();
        writer.finish().unwrap();
        patched(&file, |bytes| {
            let start = bytes.len() - 22 + 16;
            let directory = u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap());
            let at = central_record(bytes, b"z/");
            let second_len = at + 46 + 2 + 4 + 22 + 2;
            bytes[second_len..second_len + 2].fill(0xff);
            bytes[start - 4] -= 1;
            let field = at + 46 + 2 + 4;
            let fake = [
                &0x0605_4b50u32.to_le_bytes()[..],
                &[0, 0, 0, 0, 2, 0, 2, 0, 0, 0, 0, 0],
                &directory.to_le_bytes(),
                &[0, 0],
            ];
            bytes[field..field + 22].copy_from_slice(&fake.concat());
        });
        let out = tempfile::tempdir().unwrap();
        let refused = extract_zip(file.path(), out.path(), &limits()).unwrap_err().to_string();
        assert!(refused.contains("not the one the end records name"), "{refused}");
    }

    #[test]
    fn traversal_and_absolute_names_are_refused() {
        for name in ["../evil", "/etc/evil", "a/../../evil"] {
            let zip = zip_with(&[(name, b"x")]);
            let out = tempfile::tempdir().unwrap();
            assert!(
                matches!(extract_zip(zip.path(), out.path(), &limits()), Err(DataError::Archive(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn too_many_entries_or_bytes_are_refused() {
        let many: Vec<(String, Vec<u8>)> = (0..11).map(|i| (format!("{i}"), vec![b'x'])).collect();
        let refs: Vec<(&str, &[u8])> = many.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        let out = tempfile::tempdir().unwrap();
        assert!(extract_zip(zip_with(&refs).path(), out.path(), &limits()).is_err());
        let big = vec![b'x'; 1001];
        let out = tempfile::tempdir().unwrap();
        assert!(extract_zip(zip_with(&[("big", &big)]).path(), out.path(), &limits()).is_err());
    }

    #[test]
    fn windows_separators_become_directories() {
        let zip = zip_with(&[("tests\\1.in", b"7\n")]);
        let out = tempfile::tempdir().unwrap();
        extract_zip(zip.path(), out.path(), &limits()).unwrap();
        assert_eq!(std::fs::read(out.path().join("tests/1.in")).unwrap(), b"7\n");
        let evil = zip_with(&[("..\\evil", b"x")]);
        assert!(extract_zip(evil.path(), out.path(), &limits()).is_err());
    }

    #[test]
    fn symlink_entries_are_refused() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut writer = zip::ZipWriter::new(file.reopen().unwrap());
        writer.add_symlink("link", "/etc/passwd", SimpleFileOptions::default()).unwrap();
        writer.finish().unwrap();
        let out = tempfile::tempdir().unwrap();
        assert!(matches!(extract_zip(file.path(), out.path(), &limits()), Err(DataError::Archive(_))));
    }
}
