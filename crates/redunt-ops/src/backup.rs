//! Backup and restore over a data directory (WS10/M10).
//!
//! A backup is a single **container** file: a magic + version header followed by
//! one entry per regular file. An entry stores the path **relative** to the data
//! directory (`/`-separated), the content length, the content, and a CRC32 over
//! the content:
//!
//! ```text
//! archive := magic[8] || version:u8 || entry*
//! entry   := path_len:u32_le || path[path_len] || content_len:u64_le || content[content_len] || crc32:u32_le
//! ```
//!
//! Both directions stream in fixed-size chunks, so a large shard file is never
//! held in memory. Restore verifies every CRC and refuses a traversal path, so a
//! truncated or corrupted archive is a hard error — never a silent partial
//! restore. It is dependency-light (only `crc32fast`) and needs no running
//! server: a single-node backup is a local operation.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};

use redunt_core::fault::{self, FaultPoint};

use crate::error::{OpsError, Result};

/// Archive magic (8 bytes): identifies a ReduntDB backup and rejects other files.
const MAGIC: &[u8; 8] = b"REDUNTBK";
/// Container format version.
const FORMAT_VERSION: u8 = 1;
/// Largest accepted stored path (guards against a hostile/garbage length field).
const MAX_PATH_LEN: usize = 4096;
/// Streaming chunk size for both directions.
const CHUNK: usize = 64 * 1024;

/// What a backup captured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackupStats {
    /// Number of files written into the archive.
    pub files: u64,
    /// Total content bytes written (excluding framing).
    pub bytes: u64,
}

/// What a restore recovered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RestoreStats {
    /// Number of files restored.
    pub files: u64,
    /// Total content bytes restored.
    pub bytes: u64,
}

/// Back up every regular file under `src` into a single archive at `out`.
///
/// Files are visited in `(directory, name)` order so an archive is
/// byte-deterministic for a given directory. Symlinks and other non-regular
/// entries are skipped (a single-node data directory is plain files).
pub fn backup_dir(src: &Path, out: &Path) -> Result<BackupStats> {
    if !src.is_dir() {
        return Err(OpsError::NotADirectory(src.display().to_string()));
    }
    let mut files = Vec::new();
    collect_files(src, src, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut writer = BufWriter::new(File::create(out)?);
    writer.write_all(MAGIC)?;
    writer.write_all(&[FORMAT_VERSION])?;

    let mut stats = BackupStats::default();
    let mut buf = vec![0u8; CHUNK];
    for (rel, path) in &files {
        let rel_bytes = rel.as_bytes();
        writer.write_all(&(rel_bytes.len() as u32).to_le_bytes())?;
        writer.write_all(rel_bytes)?;

        let len = fs::metadata(path)?.len();
        writer.write_all(&len.to_le_bytes())?;

        // A crash here models an interrupted backup: the archive is left mid-entry
        // (framing written, content absent), which restore must reject.
        fault::fire(FaultPoint::DuringBackup);

        let mut reader = BufReader::new(File::open(path)?);
        let mut hasher = crc32fast::Hasher::new();
        let mut written = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            writer.write_all(&buf[..n])?;
            written += n as u64;
        }
        // The length we framed must equal the bytes we actually streamed.
        debug_assert_eq!(written, len);
        writer.write_all(&hasher.finalize().to_le_bytes())?;

        stats.files += 1;
        stats.bytes += written;
    }
    writer.flush()?;
    Ok(stats)
}

/// Restore an archive created by [`backup_dir`] into `dst`, recreating the
/// directory tree and verifying every file's CRC.
pub fn restore_dir(archive: &Path, dst: &Path) -> Result<RestoreStats> {
    let mut reader = BufReader::new(File::open(archive)?);

    let mut magic = [0u8; 8];
    read_exact_strict(&mut reader, &mut magic).map_err(|_| OpsError::NotAnArchive)?;
    if &magic != MAGIC {
        return Err(OpsError::NotAnArchive);
    }
    let mut version = [0u8; 1];
    read_exact_strict(&mut reader, &mut version).map_err(|_| OpsError::NotAnArchive)?;
    if version[0] != FORMAT_VERSION {
        return Err(OpsError::UnsupportedVersion(version[0]));
    }

    fs::create_dir_all(dst)?;
    let mut stats = RestoreStats::default();
    let mut buf = vec![0u8; CHUNK];

    loop {
        let mut len_buf = [0u8; 4];
        if !read_or_eof(&mut reader, &mut len_buf)? {
            break; // clean end of archive at an entry boundary
        }
        let path_len = u32::from_le_bytes(len_buf) as usize;
        if path_len == 0 || path_len > MAX_PATH_LEN {
            return Err(OpsError::MalformedPath);
        }
        let mut path_bytes = vec![0u8; path_len];
        read_exact_strict(&mut reader, &mut path_bytes)?;
        let rel = String::from_utf8(path_bytes).map_err(|_| OpsError::MalformedPath)?;
        if !is_safe_relative(&rel) {
            return Err(OpsError::UnsafePath(rel));
        }

        let mut content_len_buf = [0u8; 8];
        read_exact_strict(&mut reader, &mut content_len_buf)?;
        let content_len = u64::from_le_bytes(content_len_buf);

        let out_path = dst.join(&rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out_file = BufWriter::new(File::create(&out_path)?);

        let mut hasher = crc32fast::Hasher::new();
        let mut remaining = content_len;
        while remaining > 0 {
            let want = remaining.min(CHUNK as u64) as usize;
            read_exact_strict(&mut reader, &mut buf[..want]).map_err(|_| {
                OpsError::CorruptArchive {
                    what: "file content",
                }
            })?;
            hasher.update(&buf[..want]);
            out_file.write_all(&buf[..want])?;
            remaining -= want as u64;
        }
        out_file.flush()?;

        let mut crc_buf = [0u8; 4];
        read_exact_strict(&mut reader, &mut crc_buf)?;
        let expected = u32::from_le_bytes(crc_buf);
        if hasher.finalize() != expected {
            return Err(OpsError::ChecksumMismatch { path: rel });
        }

        stats.files += 1;
        stats.bytes += content_len;
    }
    Ok(stats)
}

/// Recursively collect `(relative-path, absolute-path)` for every regular file.
fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)?.collect::<io::Result<_>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_files(root, &path, out)?;
        } else if file_type.is_file() {
            let rel = path.strip_prefix(root).expect("child of root");
            out.push((rel.to_string_lossy().replace('\\', "/"), path));
        }
    }
    Ok(())
}

/// Whether `rel` is a safe archive-relative path: non-empty, not absolute, and
/// composed only of normal components (no `..`, root, or prefix).
fn is_safe_relative(rel: &str) -> bool {
    if rel.is_empty() {
        return false;
    }
    let path = Path::new(rel);
    !path.is_absolute() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Fill `buf` from `reader`, erroring on a short read (corruption).
fn read_exact_strict<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(OpsError::CorruptArchive {
                    what: "entry field",
                })
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Fill `buf` from `reader`, returning `false` on a clean EOF at the start.
fn read_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                return if filled == 0 {
                    Ok(false)
                } else {
                    Err(OpsError::CorruptArchive {
                        what: "entry header",
                    })
                }
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn round_trips_a_nested_directory_byte_for_byte() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        write(&src.path().join("a.txt"), b"hello");
        write(&src.path().join("sub/b.bin"), &[0u8, 1, 2, 255, 254]);
        write(&src.path().join("sub/deeper/c.dat"), &vec![7u8; 100_000]);

        let archive = src.path().join("backup.redunt");
        let backup = backup_dir(src.path(), &archive).unwrap();
        assert_eq!(backup.files, 3);

        let out = dst.path().join("restored");
        let restore = restore_dir(&archive, &out).unwrap();
        assert_eq!(restore.files, 3);

        assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"hello");
        assert_eq!(
            fs::read(out.join("sub/b.bin")).unwrap(),
            vec![0, 1, 2, 255, 254]
        );
        assert_eq!(
            fs::read(out.join("sub/deeper/c.dat")).unwrap(),
            vec![7u8; 100_000]
        );
    }

    #[test]
    fn corrupt_content_is_detected() {
        let src = TempDir::new().unwrap();
        write(&src.path().join("f"), b"payload");
        let archive = src.path().join("b");
        backup_dir(src.path(), &archive).unwrap();

        // Flip a byte in the archived content (after magic+version+entry header).
        let mut bytes = fs::read(&archive).unwrap();
        let last = bytes.len() - 1;
        bytes[last - 5] ^= 0xff; // inside content, before the trailing CRC
        fs::write(&archive, &bytes).unwrap();

        let dst = TempDir::new().unwrap();
        assert!(matches!(
            restore_dir(&archive, &dst.path().join("out")),
            Err(OpsError::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn truncated_archive_is_rejected() {
        let src = TempDir::new().unwrap();
        write(&src.path().join("f"), &vec![1u8; 10_000]);
        let archive = src.path().join("b");
        backup_dir(src.path(), &archive).unwrap();

        let mut bytes = fs::read(&archive).unwrap();
        bytes.truncate(bytes.len() - 100); // cut into the content
        fs::write(&archive, &bytes).unwrap();

        let dst = TempDir::new().unwrap();
        assert!(matches!(
            restore_dir(&archive, &dst.path().join("out")),
            Err(OpsError::CorruptArchive { .. })
        ));
    }

    #[test]
    fn foreign_file_is_not_an_archive() {
        let dir = TempDir::new().unwrap();
        let foreign = dir.path().join("x");
        fs::write(&foreign, b"not a backup").unwrap();
        assert!(matches!(
            restore_dir(&foreign, &dir.path().join("out")),
            Err(OpsError::NotAnArchive)
        ));
    }

    #[test]
    fn unsafe_paths_are_malformed() {
        assert!(is_safe_relative("a/b/c"));
        assert!(!is_safe_relative("../escape"));
        assert!(!is_safe_relative("/abs"));
        assert!(!is_safe_relative("a/../../b"));
        assert!(!is_safe_relative(""));
    }
}
