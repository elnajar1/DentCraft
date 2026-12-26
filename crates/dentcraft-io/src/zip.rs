//! Minimal PKZIP writer and reader (Stored and Deflate, UTF-8 names, CRC-32 verified).
//!
//! Uses only `flate2` and `crc32fast` (both MIT OR Apache-2.0, already in the workspace) with
//! no `unsafe` code.

use std::collections::HashSet;
use std::io::{Read, Write};

use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};

const LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;
const FLAG_DATA_DESCRIPTOR: u16 = 0x0008;
const FLAG_UTF8: u16 = 0x0800;
const VERSION_NEEDED: u16 = 20;
const VERSION_MADE_BY: u16 = (3 << 8) | 20;
const DOS_TIME_ZERO: u16 = 0;
/// 1980-01-01 in MS-DOS date format: `(year - 1980) << 9 | month << 5 | day`.
const DOS_DATE_EPOCH: u16 = 0x0021;
/// Regular file (`-rw-r--r--`) in Unix external attributes.
const EXTERNAL_ATTR_FILE: u32 = 0o100_644 << 16;

struct CentralEntry {
    name: String,
    method: u16,
    crc32: u32,
    compressed_size: u32,
    uncompressed_size: u32,
    local_header_offset: u32,
}

/// Builds a standard ZIP archive in memory.
#[derive(Default)]
pub struct ZipWriter {
    buf: Vec<u8>,
    entries: Vec<CentralEntry>,
    seen: HashSet<String>,
}

impl ZipWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file entry to the archive, choosing Deflate when it shrinks the data or Stored
    /// otherwise. Forward slashes separate directories inside the archive.
    pub fn add_file(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        let normalized = normalize_entry_name(name)?;
        if !self.seen.insert(normalized.clone()) {
            return Err(format!("duplicate ZIP entry '{normalized}'"));
        }
        let name_bytes = normalized.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| format!("ZIP entry name too long: '{normalized}'"))?;
        let uncompressed_size = u32::try_from(data.len())
            .map_err(|_| format!("ZIP entry '{normalized}' exceeds 4 GiB"))?;
        let local_header_offset = u32::try_from(self.buf.len())
            .map_err(|_| "ZIP archive exceeds 4 GiB offset limit".to_owned())?;

        let crc32 = crc32fast::hash(data);
        let deflated = if data.is_empty() {
            None
        } else {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(data)
                .map_err(|e| format!("deflate failed for '{normalized}': {e}"))?;
            let compressed = encoder
                .finish()
                .map_err(|e| format!("deflate finish failed for '{normalized}': {e}"))?;
            (compressed.len() < data.len()).then_some(compressed)
        };
        let (method, payload): (u16, &[u8]) = match deflated.as_deref() {
            Some(compressed) => (METHOD_DEFLATE, compressed),
            None => (METHOD_STORED, data),
        };
        let compressed_size = u32::try_from(payload.len())
            .map_err(|_| format!("compressed ZIP entry '{normalized}' exceeds 4 GiB"))?;

        // Local file header (30 bytes + name).
        put_u32(&mut self.buf, LOCAL_FILE_HEADER_SIG);
        put_u16(&mut self.buf, VERSION_NEEDED);
        put_u16(&mut self.buf, FLAG_UTF8);
        put_u16(&mut self.buf, method);
        put_u16(&mut self.buf, DOS_TIME_ZERO);
        put_u16(&mut self.buf, DOS_DATE_EPOCH);
        put_u32(&mut self.buf, crc32);
        put_u32(&mut self.buf, compressed_size);
        put_u32(&mut self.buf, uncompressed_size);
        put_u16(&mut self.buf, name_len);
        put_u16(&mut self.buf, 0); // extra field length
        self.buf.extend_from_slice(name_bytes);
        self.buf.extend_from_slice(payload);

        self.entries.push(CentralEntry {
            name: normalized,
            method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
        });
        Ok(())
    }

    /// Writes the central directory and end-of-central-directory record and returns the archive.
    pub fn finish(mut self) -> Result<Vec<u8>, String> {
        let entry_count = u16::try_from(self.entries.len())
            .map_err(|_| "ZIP archive has more than 65535 entries".to_owned())?;
        let cd_offset = u32::try_from(self.buf.len())
            .map_err(|_| "ZIP central directory offset exceeds 4 GiB".to_owned())?;

        for entry in &self.entries {
            let name_bytes = entry.name.as_bytes();
            let name_len = name_bytes.len() as u16;
            // Central directory file header (46 bytes + name).
            put_u32(&mut self.buf, CENTRAL_DIR_HEADER_SIG);
            put_u16(&mut self.buf, VERSION_MADE_BY);
            put_u16(&mut self.buf, VERSION_NEEDED);
            put_u16(&mut self.buf, FLAG_UTF8);
            put_u16(&mut self.buf, entry.method);
            put_u16(&mut self.buf, DOS_TIME_ZERO);
            put_u16(&mut self.buf, DOS_DATE_EPOCH);
            put_u32(&mut self.buf, entry.crc32);
            put_u32(&mut self.buf, entry.compressed_size);
            put_u32(&mut self.buf, entry.uncompressed_size);
            put_u16(&mut self.buf, name_len);
            put_u16(&mut self.buf, 0); // extra field length
            put_u16(&mut self.buf, 0); // file comment length
            put_u16(&mut self.buf, 0); // disk number start
            put_u16(&mut self.buf, 0); // internal file attributes
            put_u32(&mut self.buf, EXTERNAL_ATTR_FILE);
            put_u32(&mut self.buf, entry.local_header_offset);
            self.buf.extend_from_slice(name_bytes);
        }

        let cd_size = u32::try_from(self.buf.len() - cd_offset as usize)
            .map_err(|_| "ZIP central directory exceeds 4 GiB".to_owned())?;

        // End of central directory record (22 bytes).
        put_u32(&mut self.buf, EOCD_SIG);
        put_u16(&mut self.buf, 0); // disk number
        put_u16(&mut self.buf, 0); // central directory disk
        put_u16(&mut self.buf, entry_count);
        put_u16(&mut self.buf, entry_count);
        put_u32(&mut self.buf, cd_size);
        put_u32(&mut self.buf, cd_offset);
        put_u16(&mut self.buf, 0); // archive comment length

        Ok(self.buf)
    }
}

/// Reads every file entry from a ZIP archive in central-directory order, checking CRC-32 and
/// sizes. Supports Stored (0) and Deflate (8) entries.
pub fn read_zip(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    if bytes.len() < 22 {
        return Err("file is too short to be a ZIP archive".into());
    }
    let min_eocd = bytes.len().saturating_sub(22 + u16::MAX as usize);
    let eocd_pos = (min_eocd..=bytes.len() - 22)
        .rev()
        .find(|&pos| {
            read_u32(bytes, pos) == Some(EOCD_SIG)
                && read_u16(bytes, pos + 20)
                    .is_some_and(|comment_len| pos + 22 + comment_len as usize == bytes.len())
        })
        .ok_or_else(|| "missing ZIP end-of-central-directory record".to_owned())?;

    let entry_count = read_u16(bytes, eocd_pos + 10).unwrap() as usize;
    let cd_size = read_u32(bytes, eocd_pos + 12).unwrap() as usize;
    let cd_offset = read_u32(bytes, eocd_pos + 16).unwrap() as usize;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| "ZIP central directory bounds overflow".to_owned())?;
    if cd_end > eocd_pos {
        return Err("ZIP central directory extends past end of archive".into());
    }

    let mut out = Vec::with_capacity(entry_count);
    let mut cursor = cd_offset;
    for _ in 0..entry_count {
        if cursor + 46 > cd_end || read_u32(bytes, cursor) != Some(CENTRAL_DIR_HEADER_SIG) {
            return Err("malformed ZIP central directory header".into());
        }
        let method = read_u16(bytes, cursor + 10).unwrap();
        let expected_crc = read_u32(bytes, cursor + 16).unwrap();
        let comp_size = read_u32(bytes, cursor + 20).unwrap() as usize;
        let uncomp_size = read_u32(bytes, cursor + 24).unwrap() as usize;
        let name_len = read_u16(bytes, cursor + 28).unwrap() as usize;
        let extra_len = read_u16(bytes, cursor + 30).unwrap() as usize;
        let comment_len = read_u16(bytes, cursor + 32).unwrap() as usize;
        let local_offset = read_u32(bytes, cursor + 42).unwrap() as usize;

        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        let next_cursor = name_end + extra_len + comment_len;
        if next_cursor > cd_end {
            return Err("truncated ZIP central directory entry".into());
        }
        let name = std::str::from_utf8(&bytes[name_start..name_end])
            .map_err(|_| "ZIP entry name is not valid UTF-8".to_owned())?
            .to_owned();
        cursor = next_cursor;

        if local_offset + 30 > cd_offset
            || read_u32(bytes, local_offset) != Some(LOCAL_FILE_HEADER_SIG)
        {
            return Err(format!("malformed ZIP local header for '{name}'"));
        }
        let local_flags = read_u16(bytes, local_offset + 6).unwrap();
        let local_method = read_u16(bytes, local_offset + 8).unwrap();
        let local_crc = read_u32(bytes, local_offset + 14).unwrap();
        let local_comp_size = read_u32(bytes, local_offset + 18).unwrap() as usize;
        let local_uncomp_size = read_u32(bytes, local_offset + 22).unwrap() as usize;
        let local_name_len = read_u16(bytes, local_offset + 26).unwrap() as usize;
        let local_extra_len = read_u16(bytes, local_offset + 28).unwrap() as usize;
        let local_name_end = local_offset + 30 + local_name_len;
        if local_name_end > cd_offset {
            return Err(format!("truncated ZIP local header for '{name}'"));
        }
        if &bytes[local_offset + 30..local_name_end] != name.as_bytes() {
            return Err(format!("ZIP local header name mismatch for '{name}'"));
        }
        if local_method != method {
            return Err(format!("ZIP local header method mismatch for '{name}'"));
        }
        if local_flags & FLAG_DATA_DESCRIPTOR == 0
            && (local_crc != expected_crc
                || local_comp_size != comp_size
                || local_uncomp_size != uncomp_size)
        {
            return Err(format!("ZIP local header CRC/size mismatch for '{name}'"));
        }
        let data_start = local_name_end + local_extra_len;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| format!("ZIP data bounds overflow for '{name}'"))?;
        if data_end > cd_offset {
            return Err(format!("truncated ZIP payload for '{name}'"));
        }
        let raw = &bytes[data_start..data_end];
        let payload = match method {
            METHOD_STORED => raw.to_vec(),
            METHOD_DEFLATE => {
                let mut decoder = DeflateDecoder::new(raw);
                let mut decoded = Vec::with_capacity(uncomp_size);
                decoder
                    .read_to_end(&mut decoded)
                    .map_err(|e| format!("failed to inflate '{name}': {e}"))?;
                decoded
            }
            other => {
                return Err(format!(
                    "unsupported ZIP compression method {other} for '{name}'"
                ));
            }
        };
        if payload.len() != uncomp_size {
            return Err(format!(
                "ZIP entry '{name}' size mismatch: expected {uncomp_size}, got {}",
                payload.len()
            ));
        }
        let actual_crc = crc32fast::hash(&payload);
        if actual_crc != expected_crc {
            return Err(format!(
                "ZIP entry '{name}' CRC-32 mismatch: expected {expected_crc:#010x}, got {actual_crc:#010x}"
            ));
        }
        out.push((name, payload));
    }
    Ok(out)
}

fn normalize_entry_name(name: &str) -> Result<String, String> {
    let normalized = name.replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.ends_with('/')
        || normalized.contains('\0')
    {
        return Err(format!("invalid ZIP entry name '{name}'"));
    }
    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("invalid ZIP entry path '{name}'"));
        }
    }
    Ok(normalized)
}

fn put_u16(buf: &mut Vec<u8>, value: u16) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_empty_stored_and_deflated_entries() {
        let mut writer = ZipWriter::new();
        writer.add_file("empty.txt", b"").unwrap();
        writer.add_file("tiny.txt", b"hi").unwrap();
        let big = "DentCraft dental CAD crown export\n".repeat(200);
        writer
            .add_file("case_a/crown.json", big.as_bytes())
            .unwrap();
        let archive = writer.finish().unwrap();

        let entries = read_zip(&archive).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0], ("empty.txt".to_owned(), Vec::new()));
        assert_eq!(entries[1], ("tiny.txt".to_owned(), b"hi".to_vec()));
        assert_eq!(
            entries[2],
            ("case_a/crown.json".to_owned(), big.into_bytes())
        );
    }

    #[test]
    fn rejects_duplicates_bad_paths_and_corrupted_crc() {
        let mut writer = ZipWriter::new();
        writer.add_file("a.json", b"{}").unwrap();
        assert!(writer.add_file("a.json", b"{}").is_err());
        for bad in ["", "/abs.txt", "dir/", "../escape.txt", "a//b.txt", "a\0b"] {
            assert!(writer.add_file(bad, b"x").is_err(), "{bad}");
        }
        let mut archive = writer.finish().unwrap();
        // Flip a bit in the stored payload (2 bytes right after 30-byte header + 6-byte name).
        archive[36] ^= 0x01;
        let err = read_zip(&archive).unwrap_err();
        assert!(err.contains("CRC-32"), "{err}");
    }

    #[test]
    fn local_header_crc_and_sizes_match_central_directory() {
        let mut writer = ZipWriter::new();
        let big = "DentCraft dental CAD crown export\n".repeat(200);
        let fixtures: [(&str, &[u8]); 3] = [
            ("empty.txt", b""),
            ("tiny.txt", b"hi"),
            ("case_a/crown.json", big.as_bytes()),
        ];
        for (name, data) in fixtures {
            writer.add_file(name, data).unwrap();
        }
        let archive = writer.finish().unwrap();

        let eocd_pos = archive.len() - 22;
        assert_eq!(read_u32(&archive, eocd_pos), Some(EOCD_SIG));
        let entry_count = read_u16(&archive, eocd_pos + 10).unwrap() as usize;
        let cd_size = read_u32(&archive, eocd_pos + 12).unwrap() as usize;
        let cd_offset = read_u32(&archive, eocd_pos + 16).unwrap() as usize;
        assert_eq!(entry_count, fixtures.len());
        assert_eq!(cd_offset + cd_size, eocd_pos);

        let mut cursor = cd_offset;
        let mut deflated_local_offset = None;
        for (expected_name, expected_data) in fixtures {
            assert_eq!(read_u32(&archive, cursor), Some(CENTRAL_DIR_HEADER_SIG));
            let cd_flags = read_u16(&archive, cursor + 8).unwrap();
            let cd_method = read_u16(&archive, cursor + 10).unwrap();
            let cd_crc = read_u32(&archive, cursor + 16).unwrap();
            let cd_comp = read_u32(&archive, cursor + 20).unwrap();
            let cd_uncomp = read_u32(&archive, cursor + 24).unwrap();
            let cd_name_len = read_u16(&archive, cursor + 28).unwrap() as usize;
            let cd_extra_len = read_u16(&archive, cursor + 30).unwrap() as usize;
            let cd_comment_len = read_u16(&archive, cursor + 32).unwrap() as usize;
            let local_offset = read_u32(&archive, cursor + 42).unwrap() as usize;
            let cd_name = &archive[cursor + 46..cursor + 46 + cd_name_len];
            cursor += 46 + cd_name_len + cd_extra_len + cd_comment_len;

            assert_eq!(cd_name, expected_name.as_bytes());
            assert_eq!(cd_crc, crc32fast::hash(expected_data));
            assert_eq!(cd_uncomp as usize, expected_data.len());

            // Verify the corresponding local file header independently.
            assert_eq!(
                read_u32(&archive, local_offset),
                Some(LOCAL_FILE_HEADER_SIG)
            );
            let local_flags = read_u16(&archive, local_offset + 6).unwrap();
            let local_method = read_u16(&archive, local_offset + 8).unwrap();
            let local_crc = read_u32(&archive, local_offset + 14).unwrap();
            let local_comp = read_u32(&archive, local_offset + 18).unwrap();
            let local_uncomp = read_u32(&archive, local_offset + 22).unwrap();
            let local_name_len = read_u16(&archive, local_offset + 26).unwrap() as usize;
            let local_name = &archive[local_offset + 30..local_offset + 30 + local_name_len];

            assert_eq!(local_flags, cd_flags, "{expected_name}");
            assert_eq!(local_method, cd_method, "{expected_name}");
            assert_eq!(local_crc, cd_crc, "{expected_name}");
            assert_eq!(local_comp, cd_comp, "{expected_name}");
            assert_eq!(local_uncomp, cd_uncomp, "{expected_name}");
            assert_eq!(local_name, cd_name, "{expected_name}");

            if cd_method == METHOD_DEFLATE {
                assert!(
                    local_comp < local_uncomp,
                    "deflated entry must have distinct compressed and uncompressed sizes"
                );
                deflated_local_offset = Some(local_offset);
            }
        }
        assert_eq!(cursor, cd_offset + cd_size);

        // Tampering with local-header CRC or swapping local-header sizes must be rejected.
        let off = deflated_local_offset.expect("expected at least one deflated entry");
        let mut bad_crc = archive.clone();
        bad_crc[off + 14] ^= 0xff;
        assert!(read_zip(&bad_crc).is_err());

        let mut swapped_sizes = archive;
        let comp = swapped_sizes[off + 18..off + 22].to_vec();
        let uncomp = swapped_sizes[off + 22..off + 26].to_vec();
        swapped_sizes[off + 18..off + 22].copy_from_slice(&uncomp);
        swapped_sizes[off + 22..off + 26].copy_from_slice(&comp);
        assert!(read_zip(&swapped_sizes).is_err());
    }
}
