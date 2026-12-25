//! Reads zip files, for the jars of mods (`mods.rs`) and the packs of `include-pack` (`build_command.rs`):
//! the list of files, and the contents of one. Stored and deflated files, and the zip64 records that
//! an archive of more than 65,535 files has.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Where the bytes of an archive are.
enum Source {
    File(File),
    Memory(Vec<u8>),
}

pub struct Archive {
    source: Source,
    pub entries: Vec<Entry>,
}

pub struct Entry {
    pub name: String,
    method: u16,
    packed: u64,
    size: u64,
    at: u64,
}

/// More than any language file has; a broken archive should not eat the memory.
const MOST: u64 = 256 << 20;

impl Archive {
    pub fn open(path: &Path) -> Result<Archive, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        Archive::read_list(Source::File(file))
    }

    /// An archive inside another one.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Archive, String> {
        Archive::read_list(Source::Memory(bytes))
    }

    fn read_list(source: Source) -> Result<Archive, String> {
        let mut a = Archive { source, entries: Vec::new() };
        let len = match &a.source {
            Source::File(f) => f.metadata().map_err(|e| e.to_string())?.len(),
            Source::Memory(b) => b.len() as u64,
        };
        // the last record says where the list is; a comment of up to 64 KB can follow it
        let tail_at = len.saturating_sub(22 + 0xFFFF);
        let tail = a.bytes(tail_at, len - tail_at)?;
        let end = (0..tail.len().saturating_sub(21)).rev().find(|&i| tail[i..].starts_with(b"PK\x05\x06")).ok_or("not a zip file")?;
        let mut count = u64::from(u16_at(&tail, end + 10)?);
        let (mut size, mut start) = (u64::from(u32_at(&tail, end + 12)?), u64::from(u32_at(&tail, end + 16)?));
        // with more than 65,535 files (or over 4 GB) the real numbers are in a zip64 record, which
        // a locator just before this record points to
        if count == 0xFFFF || size == 0xFFFF_FFFF || start == 0xFFFF_FFFF {
            if let Some(locator) = end.checked_sub(20).filter(|&l| u32_at(&tail, l).ok() == Some(0x0706_4B50)) {
                let record = a.bytes(u64_at(&tail, locator + 8)?, 56)?;
                if u32_at(&record, 0)? != 0x0606_4B50 {
                    return Err("the zip64 record is broken".to_owned());
                }
                (count, size, start) = (u64_at(&record, 32)?, u64_at(&record, 40)?, u64_at(&record, 48)?);
            } else if size == 0xFFFF_FFFF || start == 0xFFFF_FFFF {
                return Err("the zip64 record is missing".to_owned());
            }
        }
        let list = a.bytes(start, size)?;
        let mut at = 0;
        for _ in 0..count {
            if u32_at(&list, at)? != 0x0201_4B50 {
                return Err("the list of files is broken".to_owned());
            }
            let (name, extra, comment) = (u16_at(&list, at + 28)? as usize, u16_at(&list, at + 30)? as usize, u16_at(&list, at + 32)? as usize);
            let bytes = list.get(at + 46..at + 46 + name).ok_or("the list of files is broken")?;
            let mut entry = Entry {
                name: String::from_utf8_lossy(bytes).into_owned(),
                method: u16_at(&list, at + 10)?,
                packed: u32_at(&list, at + 20)?.into(),
                size: u32_at(&list, at + 24)?.into(),
                at: u32_at(&list, at + 42)?.into(),
            };
            let extras = list.get(at + 46 + name..at + 46 + name + extra).ok_or("the list of files is broken")?;
            entry.read_zip64(extras)?;
            a.entries.push(entry);
            at += 46 + name + extra + comment;
        }
        Ok(a)
    }

    /// The contents of a file.
    pub fn contents(&mut self, entry: usize) -> Result<Vec<u8>, String> {
        let e = self.entries.get(entry).ok_or("no such file")?;
        let (method, packed, size, at) = (e.method, e.packed, e.size, e.at);
        if packed > MOST || size > MOST {
            return Err("the file is too large".to_owned());
        }
        let head = self.bytes(at, 30)?;
        let skip = u64::from(u16_at(&head, 26)?) + u64::from(u16_at(&head, 28)?);
        let data = self.bytes(at + 30 + skip, packed)?;
        match method {
            0 => Ok(data),
            8 => inflate(&data, size as usize),
            other => Err(format!("compression method {other} is not supported")),
        }
    }

    fn bytes(&mut self, at: u64, len: u64) -> Result<Vec<u8>, String> {
        match &mut self.source {
            Source::File(f) => {
                f.seek(SeekFrom::Start(at)).map_err(|e| e.to_string())?;
                let mut out = Vec::new();
                f.take(len).read_to_end(&mut out).map_err(|e| e.to_string())?;
                if out.len() as u64 == len { Ok(out) } else { Err("the file ends too early".to_owned()) }
            }
            Source::Memory(b) => at.checked_add(len).and_then(|end| b.get(usize::try_from(at).ok()?..usize::try_from(end).ok()?)).map(<[u8]>::to_vec).ok_or_else(|| "the file ends too early".to_owned()),
        }
    }
}

impl Entry {
    /// A size or place of 0xFFFFFFFF means that the real one is in the zip64 field of the extras.
    fn read_zip64(&mut self, mut extras: &[u8]) -> Result<(), String> {
        let wanted = [self.size, self.packed, self.at].iter().filter(|&&v| v == 0xFFFF_FFFF).count();
        if wanted == 0 {
            return Ok(());
        }
        while extras.len() >= 4 {
            let (id, len) = (u16_at(extras, 0)?, u16_at(extras, 2)? as usize);
            let field = extras.get(4..4 + len).ok_or("the list of files is broken")?;
            if id == 1 {
                let mut next = 0;
                for v in [&mut self.size, &mut self.packed, &mut self.at] {
                    if *v == 0xFFFF_FFFF {
                        *v = u64_at(field, next)?;
                        next += 8;
                    }
                }
                return Ok(());
            }
            extras = &extras[4 + len..];
        }
        Err(format!("`{}` has no zip64 field", self.name))
    }
}

fn u64_at(b: &[u8], at: usize) -> Result<u64, String> {
    b.get(at..at + 8).map(|x| u64::from_le_bytes(x.try_into().expect("8 bytes"))).ok_or_else(|| "the file ends too early".to_owned())
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, String> {
    b.get(at..at + 2).map(|x| u16::from_le_bytes([x[0], x[1]])).ok_or_else(|| "the file ends too early".to_owned())
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    b.get(at..at + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]])).ok_or_else(|| "the file ends too early".to_owned())
}

// ---------------------------------------------------------------- inflate (RFC 1951)

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    held: u32,
    count: u32,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Result<u32, String> {
        while self.count < n {
            let byte = *self.data.get(self.at).ok_or("the packed data ends too early")?;
            self.held |= u32::from(byte) << self.count;
            self.at += 1;
            self.count += 8;
        }
        let out = self.held & ((1 << n) - 1);
        self.held >>= n;
        self.count -= n;
        Ok(out)
    }
}

/// The codes of one table: how many there are of each length, and the symbols in order.
struct Codes {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Codes {
    fn new(lengths: &[u8]) -> Codes {
        let mut counts = [0; 16];
        for &l in lengths {
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let mut symbols: Vec<u16> = (0..lengths.len() as u16).filter(|&s| lengths[s as usize] > 0).collect();
        symbols.sort_by_key(|&s| (lengths[s as usize], s));
        Codes { counts, symbols }
    }

    fn read(&self, bits: &mut Bits) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= bits.take(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                return self.symbols.get((index + code - first) as usize).copied().ok_or_else(|| "a broken code".to_owned());
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("a broken code".to_owned())
    }
}

fn inflate(data: &[u8], size: usize) -> Result<Vec<u8>, String> {
    const LENGTH: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    const LENGTH_BITS: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    const DISTANCE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
    const DISTANCE_BITS: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let mut bits = Bits { data, at: 0, held: 0, count: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(size);
    loop {
        let last = bits.take(1)? == 1;
        let (symbols, distances) = match bits.take(2)? {
            0 => {
                // stored as it is, from the next whole byte
                (bits.held, bits.count) = (0, 0);
                let len = u16_at(data, bits.at)? as usize;
                let from = bits.at + 4;
                out.extend(data.get(from..from + len).ok_or("the packed data ends too early")?);
                bits.at = from + len;
                if last {
                    break;
                }
                continue;
            }
            1 => {
                let mut lengths = [8u8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                (Codes::new(&lengths), Codes::new(&[5; 30]))
            }
            2 => {
                let (literals, distances, codes) = (bits.take(5)? as usize + 257, bits.take(5)? as usize + 1, bits.take(4)? as usize + 4);
                let mut lengths = [0u8; 19];
                for &i in &ORDER[..codes] {
                    lengths[i] = bits.take(3)? as u8;
                }
                let table = Codes::new(&lengths);
                let mut lengths: Vec<u8> = Vec::new();
                while lengths.len() < literals + distances {
                    match table.read(&mut bits)? {
                        n @ 0..=15 => lengths.push(n as u8),
                        16 => {
                            let before = *lengths.last().ok_or("a broken table")?;
                            let n = bits.take(2)? + 3;
                            lengths.extend((0..n).map(|_| before));
                        }
                        17 => {
                            let n = bits.take(3)? + 3;
                            lengths.extend((0..n).map(|_| 0));
                        }
                        _ => {
                            let n = bits.take(7)? + 11;
                            lengths.extend((0..n).map(|_| 0));
                        }
                    }
                }
                if lengths.len() != literals + distances {
                    return Err("a broken table".to_owned());
                }
                (Codes::new(&lengths[..literals]), Codes::new(&lengths[literals..]))
            }
            _ => return Err("a broken block".to_owned()),
        };
        loop {
            match symbols.read(&mut bits)? {
                byte @ 0..=255 => out.push(byte as u8),
                256 => break,
                code => {
                    let i = code as usize - 257;
                    let len = LENGTH.get(i).ok_or("a broken length")? + bits.take(LENGTH_BITS[i].into())? as u16;
                    let j = distances.read(&mut bits)? as usize;
                    let back = *DISTANCE.get(j).ok_or("a broken distance")? as usize + bits.take(DISTANCE_BITS[j].into())? as usize;
                    let from = out.len().checked_sub(back).ok_or("a broken distance")?;
                    for k in 0..len as usize {
                        out.push(out[from + k]);
                    }
                }
            }
            if out.len() as u64 > MOST {
                return Err("the file is too large".to_owned());
            }
        }
        if last {
            break;
        }
    }
    if out.len() == size { Ok(out) } else { Err("the file has the wrong size".to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks() {
        // made with Python's zlib: fixed codes
        assert_eq!(inflate(&[0x4B, 0x4C, 0x4A, 0x4E, 0x44, 0x42, 0x5C, 0x00], 16).unwrap(), b"abcabcabcabcabc\n");
        // and codes of its own
        let long: String = (0..120).map(|i| format!("block.create.thing_{}: Thing {i}\n", i * 7 % 97)).collect();
        let packed = [0x85, 0xD7, 0x41, 0x8A, 0x15, 0x41, 0x10, 0x45, 0xD1, 0xB9, 0xAB, 0xE8, 0x15, 0x34, 0x19, 0x19, 0x19, 0x91, 0x91, 0xAE, 0xC3, 0xB9, 0xD8, 0x4D, 0xA3, 0xA2, 0x28, 0x48, 0xEF, 0x1F, 0x71, 0x50, 0x2F, 0x0B, 0xBC, 0xE4, 0x9F, 0x7D, 0x78, 0xB3, 0x43, 0xD5, 0xAF, 0xB8, 0x2F, 0x3F, 0x7F, 0xBF, 0xFE, 0x78, 0x7E, 0xFD, 0xF3, 0xF6, 0xE5, 0xFD, 0xED, 0xF9, 0xFD, 0xDB, 0xF7, 0x5F, 0x5F, 0x3F, 0xB7, 0x8F, 0x4F, 0x9F, 0xFE, 0xFD, 0x78, 0x6A, 0x1F, 0x5E, 0xFE, 0x5F, 0xE7, 0xB5, 0x1A, 0xAD, 0x36, 0xAE, 0xB9, 0xD3, 0xDC, 0xED, 0x9A, 0x1D, 0xE7, 0xBA, 0xE6, 0x41, 0xB3, 0xC7, 0x35, 0x07, 0xCD, 0xA3, 0x5F, 0x73, 0xE2, 0xBC, 0xAE, 0x79, 0xD2, 0x1C, 0x79, 0xCD, 0x45, 0x73, 0xFA, 0x35, 0x2F, 0x54, 0x11, 0x9A, 0xB1, 0xDA, 0x66, 0x43, 0xB7, 0x92, 0x9B, 0x21, 0xDC, 0x12, 0x9C, 0xA1, 0xDC, 0x9E, 0x51, 0x4E, 0xAE, 0x86, 0x72, 0x26, 0x58, 0x43, 0xBA, 0x2E, 0x59, 0x43, 0xBB, 0x2E, 0x5A, 0x43, 0x3C, 0x97, 0xAD, 0xA1, 0xDE, 0x10, 0x6E, 0x47, 0xBD, 0x90, 0x6E, 0x47, 0xBD, 0x90, 0x6E, 0x47, 0xBD, 0xDC, 0x4F, 0x25, 0xEA, 0x4D, 0xF1, 0x75, 0xE4, 0x9B, 0xF2, 0xEB, 0xE8, 0x57, 0xF2, 0xEB, 0xE8, 0xB7, 0xE4, 0xD7, 0xD9, 0x4F, 0x33, 0xF2, 0x49, 0xB7, 0xA3, 0x9E, 0x49, 0xD7, 0x51, 0xAF, 0x4B, 0xD7, 0x51, 0xCF, 0xA5, 0xEB, 0xA8, 0xE7, 0xD2, 0x75, 0xD4, 0x1B, 0xD2, 0x75, 0xD4, 0x8B, 0xFD, 0xD2, 0xA3, 0x5E, 0x48, 0xD7, 0x51, 0x2F, 0xA5, 0xEB, 0xA8, 0x37, 0xC5, 0xE7, 0xC8, 0x37, 0xE5, 0xE7, 0xE8, 0x57, 0xF2, 0x1B, 0xE8, 0xB7, 0xE4, 0x37, 0xD8, 0x4F, 0x33, 0xF2, 0x99, 0x78, 0x07, 0xBF, 0xBA, 0xE2, 0x1D, 0xC8, 0xD7, 0xC5, 0x3B, 0x90, 0xCF, 0xC5, 0x3B, 0x90, 0xCF, 0xF7, 0x9F, 0x2A, 0xF2, 0x0D, 0xF1, 0x0E, 0xE4, 0x0B, 0xF1, 0x0E, 0xE4, 0x0B, 0xF1, 0x06, 0xF2, 0xA5, 0x78, 0x03, 0xF9, 0xA6, 0xFC, 0x02, 0xFD, 0x4A, 0x7E, 0x81, 0x7E, 0x25, 0xBF, 0x40, 0xBF, 0x25, 0xBF, 0xE0, 0xCF, 0x86, 0x66, 0xE4, 0x33, 0xF1, 0x06, 0xF2, 0x99, 0x78, 0x03, 0xF9, 0xFA, 0xFE, 0x68, 0x21, 0x9F, 0xEF, 0xAF, 0x16, 0xF2, 0xB9, 0x78, 0x13, 0xF9, 0x86, 0x78, 0x13, 0xF9, 0x42, 0xBC, 0x89, 0x7C, 0x29, 0xDE, 0x44, 0xBE, 0x14, 0x6F, 0x22, 0xDF, 0x94, 0x5F, 0xA2, 0x5F, 0xC9, 0x2F, 0xD1, 0xAF, 0xE4, 0x97, 0xFC, 0xE7, 0x27, 0xBF, 0xE4, 0xC7, 0x4F, 0x5F, 0x75, 0xE4, 0x33, 0xF1, 0x4E, 0x3E, 0x58, 0xF6, 0x55, 0xC0, 0x17, 0x8B, 0x78, 0x27, 0xF2, 0xB9, 0x78, 0x27, 0xF2, 0x0D, 0xF1, 0x4E, 0x7E, 0xFA, 0xC4, 0x3B, 0x91, 0x2F, 0xC4, 0x3B, 0x91, 0x2F, 0xC5, 0x3B, 0xF9, 0x6E, 0x11, 0xEF, 0xE4, 0xC3, 0x45, 0x7E, 0x85, 0x7E, 0x25, 0xBF, 0xE2, 0xC3, 0x45, 0x7E, 0xC5, 0x87, 0xCB, 0x3E, 0xAB, 0xF8, 0xF1, 0xD3, 0x8C, 0x7C, 0x26, 0xDE, 0x42, 0xBE, 0x2E, 0xDE, 0xE2, 0xCB, 0x45, 0xBC, 0x85, 0x7C, 0x2E, 0xDE, 0x42, 0xBE, 0x21, 0xDE, 0xE2, 0xCB, 0x45, 0xBC, 0x8B, 0x2F, 0x17, 0xF1, 0x2E, 0xE4, 0x4B, 0xF1, 0x2E, 0xBE, 0x5C, 0xC4, 0xBB, 0xF8, 0x72, 0x91, 0xDF, 0xE2, 0xC3, 0x6F, 0x9F, 0xAD, 0xE8, 0xB7, 0xE4, 0xB7, 0xD0, 0x6F, 0xCF, 0xF3, 0x18, 0x03, 0xAB, 0xCE, 0x35, 0xB0, 0xD6, 0x39, 0x07, 0xAC, 0xB5, 0x73, 0x10, 0x58, 0xB3, 0x73, 0x12, 0x58, 0xEB, 0xE7, 0x28, 0xB0, 0xE6, 0xE7, 0x2C, 0xB0, 0x36, 0xCE, 0x61, 0x60, 0x2D, 0xCE, 0x69, 0x60, 0x2D, 0x1F, 0xC5, 0xC1, 0x7C, 0x50, 0x07, 0xAD, 0x1E, 0xE4, 0x41, 0x5B, 0x0F, 0xFA, 0x80, 0x03, 0xE4, 0xB6, 0xDB, 0xB9, 0x10, 0x38, 0x40, 0x6E, 0x89, 0xC0, 0x05, 0x72, 0x6B, 0x04, 0x6E, 0x90, 0x5B, 0x24, 0x70, 0x85, 0xDC, 0x2A, 0x81, 0x33, 0x64, 0x67, 0x82, 0x71, 0x87, 0xEC, 0x4E, 0x30, 0x0E, 0x91, 0xB8, 0x65, 0xD8, 0xFA, 0xF0, 0x17];
        assert_eq!(inflate(&packed, long.len()).unwrap(), long.as_bytes());
        // stored
        assert_eq!(inflate(&[1, 3, 0, 0xFC, 0xFF, b'x', b'y', b'z'], 3).unwrap(), b"xyz");
        assert!(inflate(&packed[..40], long.len()).is_err() && inflate(&[7], 1).is_err());
    }

    #[test]
    fn reads_what_slab_writes() {
        let files = [("a.txt".to_owned(), b"hello".to_vec()), ("dir/b.json".to_owned(), b"{}".to_vec())].into();
        let zip = crate::datapack::zip_bytes(&files);
        let mut a = Archive::from_bytes(zip).unwrap();
        assert_eq!(a.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a.txt", "dir/b.json"]);
        assert_eq!(a.contents(0).unwrap(), b"hello");
        assert!(Archive::from_bytes(b"not a zip".to_vec()).is_err());
    }

    #[test]
    fn reads_archives_of_more_than_65535_files() {
        let files: std::collections::BTreeMap<String, Vec<u8>> = (0..70_000).map(|i| (format!("f/{i}"), i.to_string().into_bytes())).collect();
        let zip = crate::datapack::zip_bytes(&files);
        let mut a = Archive::from_bytes(zip).unwrap();
        assert_eq!(a.entries.len(), 70_000);
        let last = a.entries.iter().position(|e| e.name == "f/69999").unwrap();
        assert_eq!(a.contents(last).unwrap(), b"69999");
    }

    #[test]
    fn reads_zip64_fields_of_a_file() {
        // made by Info-ZIP's `zip -fz` (3.0): the size is in the zip64 field of the extras, and the
        // place of the list in a zip64 record
        let zip = [
            0x50, 0x4B, 0x03, 0x04, 0x2D, 0x00, 0x00, 0x00, 0x00, 0x00, 0xD7, 0xB0, 0x98, 0x5D, 0x86, 0xA6, 0x10, 0x36, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x05, 0x00, 0x30, 0x00, 0x61, 0x2E,
            0x74, 0x78, 0x74, 0x55, 0x54, 0x09, 0x00, 0x03, 0xE6, 0xF9, 0x2D, 0x6B, 0xE6, 0xF9, 0x2D, 0x6B, 0x75, 0x78, 0x0B, 0x00, 0x01, 0x04, 0xE8, 0x03, 0x00, 0x00, 0x04, 0xE8, 0x03, 0x00, 0x00, 0x01,
            0x00, 0x10, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x68, 0x65, 0x6C, 0x6C, 0x6F, 0x50, 0x4B, 0x01, 0x02, 0x1E, 0x03, 0x2D, 0x00,
            0x00, 0x00, 0x00, 0x00, 0xD7, 0xB0, 0x98, 0x5D, 0x86, 0xA6, 0x10, 0x36, 0x05, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x05, 0x00, 0x24, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
            0xB4, 0x81, 0x00, 0x00, 0x00, 0x00, 0x61, 0x2E, 0x74, 0x78, 0x74, 0x55, 0x54, 0x05, 0x00, 0x03, 0xE6, 0xF9, 0x2D, 0x6B, 0x75, 0x78, 0x0B, 0x00, 0x01, 0x04, 0xE8, 0x03, 0x00, 0x00, 0x04, 0xE8,
            0x03, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x50, 0x4B, 0x06, 0x06, 0x2C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1E, 0x03, 0x2D, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x57, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x58,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x50, 0x4B, 0x06, 0x07, 0x00, 0x00, 0x00, 0x00, 0xAF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x50, 0x4B, 0x05, 0x06, 0x00,
            0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x57, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00,
        ];
        let mut a = Archive::from_bytes(zip.to_vec()).unwrap();
        assert_eq!(a.entries[0].name, "a.txt");
        assert_eq!(a.contents(0).unwrap(), b"hello");
    }
}
