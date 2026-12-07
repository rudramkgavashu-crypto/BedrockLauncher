//! A small, dependency-free ZIP reader.
//!
//! `.appx` packages are ZIP archives. Rather than shelling out to an archiver (which may not be
//! present, and is hard to test), the launcher reads the archive itself:
//!
//! * the end-of-central-directory record is located from the tail,
//! * the central directory is walked to find each entry,
//! * entries are decompressed with [`inflate`], a complete DEFLATE (RFC 1951) decoder.
//!
//! ZIP64 archives, encrypted entries and unusual compression methods are rejected with a clear
//! error instead of producing a broken extraction.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::util::fs;

/// One file (or folder) inside an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    pub name: String,
    pub compression: u16,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub crc32: u32,
    /// Byte offset of the entry's local header.
    local_header_offset: u64,
    is_directory: bool,
}

impl ZipEntry {
    pub fn is_directory(&self) -> bool {
        self.is_directory
    }
}

/// An opened archive.
#[derive(Debug)]
pub struct ZipArchive {
    bytes: Vec<u8>,
    entries: Vec<ZipEntry>,
}

const END_SIGNATURE: u32 = 0x0605_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_SIGNATURE: u32 = 0x0403_4b50;

/// Compression method: no compression.
pub const METHOD_STORED: u16 = 0;
/// Compression method: DEFLATE.
pub const METHOD_DEFLATE: u16 = 8;

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

impl ZipArchive {
    /// Opens an archive from memory.
    pub fn open(bytes: impl Into<Vec<u8>>) -> Result<ZipArchive> {
        let bytes = bytes.into();
        parse(bytes)
    }

    /// Opens an archive from disk.
    pub fn open_file(path: impl AsRef<Path>) -> Result<ZipArchive> {
        let path = path.as_ref();
        let bytes = std::fs::read(path)
            .map_err(|error| Error::io(format!("could not read {}", path.display()), error))?;
        parse(bytes)
    }

    pub fn entries(&self) -> &[ZipEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Reads and decompresses one entry, verifying its CRC-32.
    pub fn read(&self, entry: &ZipEntry) -> Result<Vec<u8>> {
        let offset = entry.local_header_offset as usize;
        if u32_at(&self.bytes, offset) != Some(LOCAL_SIGNATURE) {
            return Err(Error::invalid(format!(
                "'{}' has no local header",
                entry.name
            )));
        }
        let name_len = u16_at(&self.bytes, offset + 26).unwrap_or(0) as usize;
        let extra_len = u16_at(&self.bytes, offset + 28).unwrap_or(0) as usize;
        let data_start = offset + 30 + name_len + extra_len;
        let data_end = data_start
            .checked_add(entry.compressed_size as usize)
            .ok_or_else(|| Error::invalid("the ZIP entry size overflows"))?;
        let data = self
            .bytes
            .get(data_start..data_end)
            .ok_or_else(|| Error::invalid(format!("'{}' is truncated", entry.name)))?;

        let content = match entry.compression {
            METHOD_STORED => data.to_vec(),
            METHOD_DEFLATE => inflate(data, entry.uncompressed_size as usize)?,
            other => {
                return Err(Error::invalid(format!(
                    "'{}' uses unsupported compression method {}",
                    entry.name, other
                )))
            }
        };

        if content.len() as u64 != entry.uncompressed_size {
            return Err(Error::invalid(format!(
                "'{}' decompressed to {} bytes but {} were expected",
                entry.name,
                content.len(),
                entry.uncompressed_size
            )));
        }
        if crc32(&content) != entry.crc32 {
            return Err(Error::invalid(format!(
                "'{}' failed its CRC-32 check",
                entry.name
            )));
        }
        Ok(content)
    }

    /// Extracts every file below `destination`.
    ///
    /// Entry names are sanitised segment by segment: absolute paths, `..` components and drive
    /// prefixes are rejected so a hostile archive cannot write outside the destination.
    pub fn extract_to(&self, destination: impl AsRef<Path>) -> Result<usize> {
        let destination = destination.as_ref();
        fs::create_dir_all(destination)?;
        let mut written = 0;

        for entry in &self.entries {
            let relative = safe_relative_path(&entry.name).ok_or_else(|| {
                Error::invalid(format!("'{}' escapes the destination folder", entry.name))
            })?;
            let target = destination.join(&relative);

            if entry.is_directory() {
                fs::create_dir_all(&target)?;
                continue;
            }

            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let content = self.read(entry)?;
            std::fs::write(&target, content).map_err(|error| {
                Error::io(format!("could not write {}", target.display()), error)
            })?;
            written += 1;
        }

        Ok(written)
    }
}

fn parse(bytes: Vec<u8>) -> Result<ZipArchive> {
    if bytes.len() < 22 {
        return Err(Error::invalid("the archive is too small to be a ZIP file"));
    }

    let end = find_end_record(&bytes)
        .ok_or_else(|| Error::invalid("no ZIP end-of-central-directory record was found"))?;

    let disk_number = u16_at(&bytes, end + 4).unwrap_or(0);
    let central_disk = u16_at(&bytes, end + 6).unwrap_or(0);
    if disk_number != 0 || central_disk != 0 {
        return Err(Error::invalid(
            "multi-volume ZIP archives are not supported",
        ));
    }

    let entry_count = u16_at(&bytes, end + 10).unwrap_or(0) as usize;
    let directory_size = u32_at(&bytes, end + 12).unwrap_or(0) as usize;
    let directory_offset = u32_at(&bytes, end + 16).unwrap_or(0) as usize;

    if entry_count == 0xFFFF || directory_size == 0xFFFF_FFFF || directory_offset == 0xFFFF_FFFF {
        return Err(Error::invalid("ZIP64 archives are not supported"));
    }

    let mut entries = Vec::with_capacity(entry_count);
    let mut cursor = directory_offset;
    for _ in 0..entry_count {
        if u32_at(&bytes, cursor) != Some(CENTRAL_SIGNATURE) {
            return Err(Error::invalid(
                "the ZIP central directory is corrupt or truncated",
            ));
        }
        let flags = u16_at(&bytes, cursor + 8).unwrap_or(0);
        if flags & 1 == 1 {
            return Err(Error::invalid("encrypted ZIP archives are not supported"));
        }
        let method = u16_at(&bytes, cursor + 10).unwrap_or(0);
        let crc = u32_at(&bytes, cursor + 16).unwrap_or(0);
        let compressed_size = u32_at(&bytes, cursor + 20).unwrap_or(0) as u64;
        let uncompressed_size = u32_at(&bytes, cursor + 24).unwrap_or(0) as u64;
        let name_len = u16_at(&bytes, cursor + 28).unwrap_or(0) as usize;
        let extra_len = u16_at(&bytes, cursor + 30).unwrap_or(0) as usize;
        let comment_len = u16_at(&bytes, cursor + 32).unwrap_or(0) as usize;
        let local_header_offset = u32_at(&bytes, cursor + 42).unwrap_or(0) as u64;

        let name_start = cursor + 46;
        let name_bytes = bytes
            .get(name_start..name_start + name_len)
            .ok_or_else(|| Error::invalid("the ZIP central directory is corrupt"))?;
        let name = String::from_utf8_lossy(name_bytes).replace('\\', "/");
        if name.is_empty() {
            return Err(Error::invalid("a ZIP entry has an empty name"));
        }

        entries.push(ZipEntry {
            is_directory: name.ends_with('/'),
            name,
            compression: method,
            compressed_size,
            uncompressed_size,
            crc32: crc,
            local_header_offset,
        });

        cursor = name_start + name_len + extra_len + comment_len;
        if cursor > bytes.len() {
            return Err(Error::invalid("the ZIP central directory is truncated"));
        }
    }

    Ok(ZipArchive { bytes, entries })
}

/// Turns an entry name into a relative path, rejecting anything that could escape the root.
fn safe_relative_path(name: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    // Windows separators are normalised away, and a name starting with one is absolute.
    let normalised = name.replace('\\', "/");
    if normalised.starts_with('/') {
        return None;
    }
    for segment in normalised.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        // Reject drive letters and alternate data streams.
        if segment.contains(':') {
            return None;
        }
        path.push(segment);
    }
    if path.as_os_str().is_empty() {
        None
    } else {
        Some(path)
    }
}

fn find_end_record(bytes: &[u8]) -> Option<usize> {
    // The record is at most 65_557 bytes from the end (the comment length is 16 bits).
    if bytes.len() < 22 {
        return None;
    }
    let lowest = bytes.len().saturating_sub(65_557);
    let mut position = bytes.len() - 22;
    loop {
        if u32_at(bytes, position) == Some(END_SIGNATURE) {
            return Some(position);
        }
        if position == lowest {
            return None;
        }
        position -= 1;
    }
}

// ---------------------------------------------------------------------------------------------
// CRC-32 (IEEE 802.3)
// ---------------------------------------------------------------------------------------------

fn crc_table() -> &'static [u32; 256] {
    use std::sync::OnceLock;
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [0u32; 256];
        for (index, slot) in table.iter_mut().enumerate() {
            let mut value = index as u32;
            for _ in 0..8 {
                value = if value & 1 == 1 {
                    0xEDB8_8320 ^ (value >> 1)
                } else {
                    value >> 1
                };
            }
            *slot = value;
        }
        table
    })
}

/// CRC-32 as stored in ZIP entries.
pub fn crc32(bytes: &[u8]) -> u32 {
    let table = crc_table();
    let mut value = 0xFFFF_FFFFu32;
    for byte in bytes {
        value = table[((value ^ *byte as u32) & 0xFF) as usize] ^ (value >> 8);
    }
    value ^ 0xFFFF_FFFF
}

// ---------------------------------------------------------------------------------------------
// DEFLATE (RFC 1951)
// ---------------------------------------------------------------------------------------------

struct BitReader<'a> {
    data: &'a [u8],
    byte: usize,
    bit: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader {
            data,
            byte: 0,
            bit: 0,
        }
    }

    fn bit(&mut self) -> Result<u32> {
        if self.byte >= self.data.len() {
            return Err(Error::invalid("the compressed stream ended unexpectedly"));
        }
        let value = (self.data[self.byte] >> self.bit) & 1;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
        }
        Ok(value as u32)
    }

    fn bits(&mut self, count: u32) -> Result<u32> {
        let mut value = 0;
        for index in 0..count {
            value |= self.bit()? << index;
        }
        Ok(value)
    }

    /// Discards the remaining bits of the current byte.
    fn align(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.byte += 1;
        }
    }
}

/// Canonical Huffman decoder.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut counts = [0u16; 16];
        for &length in lengths {
            if length < 16 {
                counts[length as usize] += 1;
            }
        }
        counts[0] = 0;

        let mut offsets = [0u16; 16];
        for index in 1..16 {
            offsets[index] = offsets[index - 1] + counts[index - 1];
        }

        let mut symbols = vec![0u16; lengths.iter().filter(|&&length| length > 0).count()];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length > 0 {
                let slot = &mut offsets[length as usize];
                symbols[*slot as usize] = symbol as u16;
                *slot += 1;
            }
        }

        Huffman { counts, symbols }
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for length in 1..16 {
            code |= reader.bit()? as i32;
            let count = self.counts[length] as i32;
            if code - first < count {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(Error::invalid(
            "invalid Huffman code in the compressed stream",
        ))
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// Decompresses a raw DEFLATE stream (as used inside ZIP entries).
pub fn inflate(data: &[u8], expected_size: usize) -> Result<Vec<u8>> {
    let mut reader = BitReader::new(data);
    let mut output = Vec::with_capacity(expected_size);
    // A generous ceiling: decompression bombs are refused instead of exhausting memory.
    let limit = expected_size.saturating_mul(4).max(1 << 20);

    loop {
        let last = reader.bits(1)?;
        let block_type = reader.bits(2)?;
        match block_type {
            0 => inflate_stored(&mut reader, &mut output)?,
            1 => {
                let (literals, distances) = fixed_tables();
                inflate_block(&mut reader, &mut output, &literals, &distances)?;
            }
            2 => {
                let (literals, distances) = dynamic_tables(&mut reader)?;
                inflate_block(&mut reader, &mut output, &literals, &distances)?;
            }
            _ => return Err(Error::invalid("invalid DEFLATE block type")),
        }
        if output.len() > limit {
            return Err(Error::invalid(
                "the compressed stream expands beyond its declared size",
            ));
        }
        if last == 1 {
            break;
        }
    }

    Ok(output)
}

fn inflate_stored(reader: &mut BitReader<'_>, output: &mut Vec<u8>) -> Result<()> {
    reader.align();
    let byte = reader.byte;
    let len = u16_at(reader.data, byte).ok_or_else(|| Error::invalid("truncated stored block"))?;
    let nlen =
        u16_at(reader.data, byte + 2).ok_or_else(|| Error::invalid("truncated stored block"))?;
    if len != !nlen {
        return Err(Error::invalid("stored block length check failed"));
    }
    let start = byte + 4;
    let end = start + len as usize;
    let block = reader
        .data
        .get(start..end)
        .ok_or_else(|| Error::invalid("truncated stored block"))?;
    output.extend_from_slice(block);
    reader.byte = end;
    reader.bit = 0;
    Ok(())
}

fn fixed_tables() -> (Huffman, Huffman) {
    let mut literal_lengths = [0u8; 288];
    for (symbol, slot) in literal_lengths.iter_mut().enumerate() {
        *slot = match symbol {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    let distance_lengths = [5u8; 30];
    (
        Huffman::new(&literal_lengths),
        Huffman::new(&distance_lengths),
    )
}

fn dynamic_tables(reader: &mut BitReader<'_>) -> Result<(Huffman, Huffman)> {
    let literal_count = reader.bits(5)? as usize + 257;
    let distance_count = reader.bits(5)? as usize + 1;
    let code_count = reader.bits(4)? as usize + 4;

    if literal_count > 286 || distance_count > 30 {
        return Err(Error::invalid("invalid dynamic Huffman table sizes"));
    }

    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut code_lengths = [0u8; 19];
    for index in 0..code_count {
        code_lengths[ORDER[index]] = reader.bits(3)? as u8;
    }
    let code_table = Huffman::new(&code_lengths);

    let total = literal_count + distance_count;
    let mut lengths: Vec<u8> = Vec::with_capacity(total);
    while lengths.len() < total {
        let symbol = code_table.decode(reader)?;
        match symbol {
            0..=15 => lengths.push(symbol as u8),
            16 => {
                let previous = *lengths
                    .last()
                    .ok_or_else(|| Error::invalid("repeat code without a previous length"))?;
                let repeat = 3 + reader.bits(2)? as usize;
                for _ in 0..repeat {
                    lengths.push(previous);
                }
            }
            17 => {
                let repeat = 3 + reader.bits(3)? as usize;
                lengths.extend(std::iter::repeat(0).take(repeat));
            }
            18 => {
                let repeat = 11 + reader.bits(7)? as usize;
                lengths.extend(std::iter::repeat(0).take(repeat));
            }
            _ => return Err(Error::invalid("invalid code length symbol")),
        }
        if lengths.len() > total {
            return Err(Error::invalid(
                "too many code lengths in the compressed stream",
            ));
        }
    }

    let literals = Huffman::new(&lengths[..literal_count]);
    let distances = Huffman::new(&lengths[literal_count..]);
    Ok((literals, distances))
}

fn inflate_block(
    reader: &mut BitReader<'_>,
    output: &mut Vec<u8>,
    literals: &Huffman,
    distances: &Huffman,
) -> Result<()> {
    loop {
        let symbol = literals.decode(reader)?;
        match symbol {
            0..=255 => output.push(symbol as u8),
            256 => return Ok(()),
            257..=285 => {
                let index = (symbol - 257) as usize;
                let length =
                    LENGTH_BASE[index] as usize + reader.bits(LENGTH_EXTRA[index] as u32)? as usize;
                let distance_symbol = distances.decode(reader)? as usize;
                if distance_symbol >= DIST_BASE.len() {
                    return Err(Error::invalid("invalid distance symbol"));
                }
                let distance = DIST_BASE[distance_symbol] as usize
                    + reader.bits(DIST_EXTRA[distance_symbol] as u32)? as usize;
                if distance > output.len() {
                    return Err(Error::invalid("back-reference points before the output"));
                }
                let start = output.len() - distance;
                for offset in 0..length {
                    let byte = output[start + offset];
                    output.push(byte);
                }
            }
            _ => return Err(Error::invalid("invalid literal/length symbol")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal ZIP writer used by the tests (stored and fixed-Huffman entries).
    fn build_zip(files: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
        let mut output = Vec::new();
        let mut directory = Vec::new();

        for (name, content) in files {
            let (data, method) = if deflate {
                (deflate_literals(content), METHOD_DEFLATE)
            } else {
                (content.to_vec(), METHOD_STORED)
            };
            let offset = output.len() as u32;
            let crc = crc32(content);

            output.extend_from_slice(&LOCAL_SIGNATURE.to_le_bytes());
            output.extend_from_slice(&20u16.to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(&method.to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(&crc.to_le_bytes());
            output.extend_from_slice(&(data.len() as u32).to_le_bytes());
            output.extend_from_slice(&(content.len() as u32).to_le_bytes());
            output.extend_from_slice(&(name.len() as u16).to_le_bytes());
            output.extend_from_slice(&0u16.to_le_bytes());
            output.extend_from_slice(name.as_bytes());
            output.extend_from_slice(&data);

            directory.extend_from_slice(&CENTRAL_SIGNATURE.to_le_bytes());
            directory.extend_from_slice(&20u16.to_le_bytes());
            directory.extend_from_slice(&20u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&method.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&crc.to_le_bytes());
            directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
            directory.extend_from_slice(&(content.len() as u32).to_le_bytes());
            directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u16.to_le_bytes());
            directory.extend_from_slice(&0u32.to_le_bytes());
            directory.extend_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(name.as_bytes());
        }

        let directory_offset = output.len() as u32;
        let directory_size = directory.len() as u32;
        output.extend_from_slice(&directory);

        output.extend_from_slice(&END_SIGNATURE.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&(files.len() as u16).to_le_bytes());
        output.extend_from_slice(&(files.len() as u16).to_le_bytes());
        output.extend_from_slice(&directory_size.to_le_bytes());
        output.extend_from_slice(&directory_offset.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output
    }

    /// Encodes bytes as DEFLATE fixed-Huffman literals (valid, uncompressed stream).
    fn deflate_literals(content: &[u8]) -> Vec<u8> {
        let mut bits: Vec<bool> = vec![true, true, false]; // BFINAL, BTYPE=01
        for &byte in content {
            let (code, length) = if byte <= 143 {
                (0x30 + byte as u32, 8)
            } else {
                (0x190 + (byte as u32 - 144), 9)
            };
            for index in (0..length).rev() {
                bits.push((code >> index) & 1 == 1);
            }
        }
        // End-of-block symbol 256 is the fixed Huffman code 0000000.
        bits.resize(bits.len() + 7, false);
        let mut output = Vec::new();
        for chunk in bits.chunks(8) {
            let mut byte = 0u8;
            for (index, bit) in chunk.iter().enumerate() {
                if *bit {
                    byte |= 1 << index;
                }
            }
            output.push(byte);
        }
        output
    }

    #[test]
    fn crc32_matches_known_values() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"hello"), 0x3610_A686);
    }

    #[test]
    fn reads_stored_archives() {
        let bytes = build_zip(
            &[
                ("AppxManifest.xml", b"<Package/>"),
                ("dir/file.txt", b"hello"),
            ],
            false,
        );
        let archive = ZipArchive::open(bytes).unwrap();
        assert_eq!(archive.len(), 2);
        let manifest = &archive.entries()[0];
        assert_eq!(manifest.name, "AppxManifest.xml");
        assert!(!manifest.is_directory());
        assert_eq!(archive.read(manifest).unwrap(), b"<Package/>");
        assert_eq!(archive.read(&archive.entries()[1]).unwrap(), b"hello");
    }

    #[test]
    fn reads_deflated_entries() {
        let content = b"The quick brown fox jumps over the lazy dog";
        let bytes = build_zip(&[("a.txt", content)], true);
        let archive = ZipArchive::open(bytes).unwrap();
        assert_eq!(archive.entries()[0].compression, METHOD_DEFLATE);
        assert_eq!(archive.read(&archive.entries()[0]).unwrap(), content);
    }

    #[test]
    fn round_trips_through_a_real_deflate_stream() {
        // inflate() must accept what the fixed-Huffman encoder above produces.
        let content: Vec<u8> = (0..=255u8).cycle().take(700).collect();
        let compressed = deflate_literals(&content);
        assert_eq!(inflate(&compressed, content.len()).unwrap(), content);
    }

    #[test]
    fn extracts_to_a_folder() {
        let mut root = std::env::temp_dir();
        root.push(format!("bedrocklauncher-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bytes = build_zip(
            &[
                ("AppxManifest.xml", b"<Package/>"),
                ("Assets/logo.png", b"png"),
            ],
            false,
        );
        let archive = ZipArchive::open(bytes).unwrap();
        assert_eq!(archive.extract_to(&root).unwrap(), 2);
        assert_eq!(
            std::fs::read_to_string(root.join("AppxManifest.xml")).unwrap(),
            "<Package/>"
        );
        assert!(root.join("Assets/logo.png").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_corrupt_and_unsafe_archives() {
        assert!(ZipArchive::open(b"too small".to_vec()).is_err());
        assert!(ZipArchive::open(b"\0".repeat(64)).is_err());

        // Path traversal entries are refused during extraction.
        let bytes = build_zip(&[("../escape.txt", b"x")], false);
        let archive = ZipArchive::open(bytes).unwrap();
        let mut root = std::env::temp_dir();
        root.push(format!("bedrocklauncher-zip-escape-{}", std::process::id()));
        assert!(archive.extract_to(&root).is_err());
        assert!(!root.join("../escape.txt").exists());

        // Absolute names are refused as well.
        let bytes = build_zip(&[("/etc/evil", b"x")], false);
        let archive = ZipArchive::open(bytes).unwrap();
        let mut root = std::env::temp_dir();
        root.push(format!("bedrocklauncher-zip-abs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(archive.extract_to(&root).is_err());
        assert!(!root.join("etc/evil").exists());
    }

    #[test]
    fn inflates_stored_blocks_and_detects_truncation() {
        let mut data = vec![0b0000_0001];
        data.extend_from_slice(&5u16.to_le_bytes());
        data.extend_from_slice(&(!5u16).to_le_bytes());
        data.extend_from_slice(b"hello");
        assert_eq!(inflate(&data, 5).unwrap(), b"hello");
        assert!(inflate(&data[..4], 5).is_err());
        assert!(inflate(&[0b0000_0111], 0).is_err());
    }

    #[test]
    fn crc_mismatch_is_reported() {
        let mut bytes = build_zip(&[("a.txt", b"payload")], false);
        let position = bytes
            .windows(7)
            .position(|window| window == b"payload")
            .unwrap();
        bytes[position] = b'P';
        let archive = ZipArchive::open(bytes).unwrap();
        assert!(archive.read(&archive.entries()[0]).is_err());
    }

    #[test]
    fn safe_paths() {
        assert_eq!(
            safe_relative_path("a/b.txt"),
            Some(PathBuf::from("a/b.txt"))
        );
        assert_eq!(safe_relative_path("./a"), Some(PathBuf::from("a")));
        assert_eq!(safe_relative_path("../a"), None);
        assert_eq!(safe_relative_path("C:/a"), None);
        assert_eq!(safe_relative_path(""), None);
    }
}
