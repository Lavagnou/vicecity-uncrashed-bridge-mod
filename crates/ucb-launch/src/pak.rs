// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading one file out of the player's Uncrashed paks (Unreal 4.27, version 11, unencrypted,
//! Zlib): footer, primary index, full directory index, encoded entries, compression blocks.
//! Read-only; used for the fonts the OSD draws with, which stay on the player's machine
//! (`%APPDATA%\ucb-gta6\fonts`), never in the repository.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// `FPakInfo::PakFile_Magic`.
pub const MAGIC: u32 = 0x5A6F_12E1;
/// Size of the footer (version 11): guid, encrypted flag, magic, version, index offset and
/// size, hash, five compression method names of 32 bytes.
const FOOTER: u64 = 16 + 1 + 4 + 4 + 8 + 8 + 20 + 5 * 32;
/// Largest file read (fonts are a few hundred KiB).
const MAX_FILE: u64 = 64 << 20;

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

/// A little-endian reader over a byte slice.
struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let s = self
            .b
            .get(self.at..self.at.checked_add(n).ok_or_else(|| bad("overflow"))?)
            .ok_or_else(|| bad("truncated index"))?;
        self.at += n;
        Ok(s)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().unwrap_or_default(),
        ))
    }
    fn i32(&mut self) -> io::Result<i32> {
        Ok(self.u32()? as i32)
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().unwrap_or_default(),
        ))
    }
    /// `FString`: length with the terminating zero, negative for UTF-16.
    fn fstring(&mut self) -> io::Result<String> {
        let n = self.i32()?;
        if n == 0 {
            return Ok(String::new());
        }
        if n > 0 {
            let s = self.take(n as usize)?;
            Ok(String::from_utf8_lossy(&s[..s.len() - 1]).into_owned())
        } else {
            let n = n.unsigned_abs() as usize;
            let s = self.take(2 * n)?;
            let wide: Vec<u16> = s
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            Ok(String::from_utf16_lossy(&wide[..n - 1]))
        }
    }
}

/// Where a file's data lies: offset of its `FPakEntry` header, sizes, method, blocks (relative
/// to the header).
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    offset: u64,
    size: u64,
    raw: u64,
    method: u32,
    blocks: Vec<(u64, u64)>,
}

impl Entry {
    /// Size of the header written before the data (version 11).
    fn header_size(&self) -> u64 {
        let blocks = if self.method != 0 {
            4 + 16 * self.blocks.len() as u64
        } else {
            0
        };
        8 * 3 + 4 + 20 + blocks + 1 + 4
    }

    /// `FPakFile::DecodePakEntry`.
    fn decode(c: &mut Cursor<'_>) -> io::Result<Entry> {
        let v = c.u32()?;
        if (v & 0x3f) == 0x3f {
            c.u32()?; // block size, not needed
        }
        let method = (v >> 23) & 0x3f;
        let offset = if v & (1 << 31) != 0 {
            u64::from(c.u32()?)
        } else {
            c.u64()?
        };
        let raw = if v & (1 << 30) != 0 {
            u64::from(c.u32()?)
        } else {
            c.u64()?
        };
        let size = if method != 0 {
            if v & (1 << 29) != 0 {
                u64::from(c.u32()?)
            } else {
                c.u64()?
            }
        } else {
            raw
        };
        if (v >> 22) & 1 != 0 {
            return Err(bad("encrypted entry"));
        }
        let count = ((v >> 6) & 0xffff) as usize;
        let mut e = Entry {
            offset,
            size,
            raw,
            method,
            blocks: Vec::new(),
        };
        // the header size depends on the number of blocks only
        e.blocks = vec![(0, 0); count];
        let mut start = e.header_size();
        if count == 1 {
            e.blocks[0] = (start, start + size);
        } else {
            for b in &mut e.blocks {
                let len = u64::from(c.u32()?);
                *b = (start, start + len);
                start += len;
            }
        }
        Ok(e)
    }

    /// A `FPakEntry` as serialised in the index (non-encodable entries).
    fn read(c: &mut Cursor<'_>) -> io::Result<Entry> {
        let offset = c.u64()?;
        let size = c.u64()?;
        let raw = c.u64()?;
        let method = c.u32()?;
        c.take(20)?;
        let mut blocks = Vec::new();
        if method != 0 {
            let n = c.u32()? as usize;
            for _ in 0..n.min(1 << 16) {
                blocks.push((c.u64()?, c.u64()?));
            }
        }
        let flags = c.take(1)?[0];
        c.u32()?;
        if flags & 1 != 0 {
            return Err(bad("encrypted entry"));
        }
        Ok(Entry {
            offset,
            size,
            raw,
            method,
            blocks,
        })
    }
}

/// One pak file, its index read.
pub struct Pak {
    file: File,
    mount: String,
    encoded: Vec<u8>,
    others: Vec<Entry>,
    /// Directory (relative to the mount point) → file name → entry (≥ 0: offset in `encoded`;
    /// < 0: `others[-n - 1]`).
    dirs: HashMap<String, HashMap<String, i32>>,
    methods: Vec<String>,
}

impl Pak {
    pub fn open(path: &Path) -> io::Result<Pak> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        if len < FOOTER {
            return Err(bad("not a pak"));
        }
        file.seek(SeekFrom::Start(len - FOOTER))?;
        let mut footer = vec![0; FOOTER as usize];
        file.read_exact(&mut footer)?;
        let mut f = Cursor { b: &footer, at: 0 };
        f.take(16)?;
        let encrypted = f.take(1)?[0];
        if f.u32()? != MAGIC {
            return Err(bad("not a pak"));
        }
        if f.u32()? != 11 {
            return Err(bad("pak version other than 11"));
        }
        if encrypted != 0 {
            return Err(bad("encrypted index"));
        }
        let (index_off, index_len) = (f.u64()?, f.u64()?);
        f.take(20)?;
        let methods = (0..5)
            .map(|_| {
                let n = f.take(32).unwrap_or(&[]);
                let end = n.iter().position(|&b| b == 0).unwrap_or(n.len());
                String::from_utf8_lossy(&n[..end]).into_owned()
            })
            .collect();
        let index = read_at(&mut file, index_off, index_len, len)?;
        let mut c = Cursor { b: &index, at: 0 };
        let mount = c.fstring()?;
        c.i32()?;
        c.u64()?;
        if c.u32()? != 0 {
            c.take(8 + 8 + 20)?;
        }
        if c.u32()? == 0 {
            return Err(bad("no full directory index"));
        }
        let (dir_off, dir_len) = (c.u64()?, c.u64()?);
        c.take(20)?;
        let n = c.i32()?.max(0) as usize;
        let encoded = c.take(n)?.to_vec();
        let others_n = c.i32()?.max(0) as usize;
        let mut others = Vec::new();
        for _ in 0..others_n.min(1 << 20) {
            others.push(Entry::read(&mut c)?);
        }
        let dir = read_at(&mut file, dir_off, dir_len, len)?;
        let mut d = Cursor { b: &dir, at: 0 };
        let mut dirs = HashMap::new();
        for _ in 0..d.i32()?.max(0) {
            let name = d.fstring()?;
            let mut files = HashMap::new();
            for _ in 0..d.i32()?.max(0) {
                let f = d.fstring()?;
                files.insert(f, d.i32()?);
            }
            dirs.insert(name, files);
        }
        Ok(Pak {
            file,
            mount,
            encoded,
            others,
            dirs,
            methods,
        })
    }

    /// The paths of the files it holds (names only, nothing read), relative to its mount point.
    pub fn paths(&self) -> impl Iterator<Item = String> + '_ {
        self.dirs
            .iter()
            .flat_map(|(d, files)| files.keys().map(move |f| format!("{d}{f}")))
    }

    /// The file at `path` (as the engine names it, `Engine/Content/...`), `None` if absent.
    pub fn read(&mut self, path: &str) -> io::Result<Option<Vec<u8>>> {
        let rel = path.trim_start_matches('/');
        let base = self
            .mount
            .trim_start_matches("../../../")
            .trim_start_matches('/');
        let Some(rel) = rel.strip_prefix(base) else {
            return Ok(None);
        };
        let (dir, name) = match rel.rfind('/') {
            Some(i) => (&rel[..=i], &rel[i + 1..]),
            None => ("/", rel),
        };
        let Some(&at) = self.dirs.get(dir).and_then(|f| f.get(name)) else {
            return Ok(None);
        };
        let entry = if at >= 0 {
            let mut c = Cursor {
                b: &self.encoded,
                at: at as usize,
            };
            Entry::decode(&mut c)?
        } else {
            self.others
                .get((-(at + 1)) as usize)
                .cloned()
                .ok_or_else(|| bad("bad entry index"))?
        };
        if entry.raw > MAX_FILE {
            return Err(bad("file too large"));
        }
        let len = self.file.metadata()?.len();
        if entry.method == 0 {
            let data = read_at(
                &mut self.file,
                entry.offset + entry.header_size(),
                entry.raw,
                len,
            )?;
            return Ok(Some(data));
        }
        let method = self
            .methods
            .get(entry.method as usize - 1)
            .map_or("", String::as_str);
        if !method.eq_ignore_ascii_case("zlib") {
            return Err(bad("compression other than Zlib"));
        }
        let mut out = Vec::with_capacity(entry.raw as usize);
        for (start, end) in &entry.blocks {
            let block = read_at(
                &mut self.file,
                entry.offset + start,
                end.saturating_sub(*start),
                len,
            )?;
            let raw = zune_inflate::DeflateDecoder::new(&block)
                .decode_zlib()
                .map_err(|_| bad("bad Zlib block"))?;
            out.extend_from_slice(&raw);
        }
        out.truncate(entry.raw as usize);
        Ok(Some(out))
    }
}

fn read_at(file: &mut File, offset: u64, len: u64, file_len: u64) -> io::Result<Vec<u8>> {
    if offset.checked_add(len).is_none_or(|end| end > file_len) || len > MAX_FILE {
        return Err(bad("outside the pak"));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut v = vec![0; len as usize];
    file.read_exact(&mut v)?;
    Ok(v)
}

/// The file at `path` in the first `.pak` of `dir` (name order) that has it.
#[must_use]
pub fn find_in_paks(dir: &Path, path: &str) -> Option<Vec<u8>> {
    let mut paks: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pak")))
        .collect();
    paks.sort();
    paks.iter()
        .filter_map(|p| Pak::open(p).ok())
        .find_map(|mut pak| pak.read(path).ok().flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// File names of the player's paks matching `UCB_PAK_FIND` (names only, nothing read):
    /// `UCB_PAKS=<...\Content\Paks> UCB_PAK_FIND=analog cargo test -p ucb-launch pak_names -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the player's Uncrashed"]
    fn pak_names() {
        let dir = std::env::var("UCB_PAKS").expect("UCB_PAKS");
        let find: Vec<String> = std::env::var("UCB_PAK_FIND")
            .expect("UCB_PAK_FIND")
            .split(',')
            .map(str::to_lowercase)
            .collect();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let Ok(pak) = Pak::open(&e.path()) else {
                continue;
            };
            let mut names: Vec<String> = pak
                .paths()
                .filter(|p| find.iter().any(|f| p.to_lowercase().contains(f)))
                .collect();
            names.sort();
            for n in names {
                println!("{n}");
            }
        }
    }

    /// zlib of `b"font bytes " * 8` (Python `zlib.compress`).
    const ZLIB: [u8; 22] = [
        120, 156, 75, 203, 207, 43, 81, 72, 170, 44, 73, 45, 86, 72, 163, 38, 19, 0, 194, 219, 32,
        241,
    ];

    fn fstring(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as i32 + 1).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }

    /// The serialised `FPakEntry` before a file's data (version 11).
    fn header(out: &mut Vec<u8>, size: u64, raw: u64, method: u32, blocks: &[(u64, u64)]) {
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&raw.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0; 20]);
        if method != 0 {
            out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
            for (s, e) in blocks {
                out.extend_from_slice(&s.to_le_bytes());
                out.extend_from_slice(&e.to_le_bytes());
            }
        }
        out.push(0);
        out.extend_from_slice(&0x1_0000u32.to_le_bytes());
    }

    /// An encoded entry: offset, sizes, method, one block (or none), 64 KiB blocks.
    fn encoded(out: &mut Vec<u8>, offset: u32, size: u32, raw: u32, method: u32, blocks: u32) {
        let v: u32 = (1 << 31) | (1 << 30) | (1 << 29) | (method << 23) | (blocks << 6) | 32;
        out.extend_from_slice(&v.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&raw.to_le_bytes());
        if method != 0 {
            out.extend_from_slice(&size.to_le_bytes());
        }
    }

    /// A pak with `Engine/Content/Fonts/A.ufont` (stored) and `B.ufont` (Zlib, one block).
    fn sample() -> Vec<u8> {
        let mut pak = Vec::new();
        // A: stored
        let a_off = pak.len() as u32;
        header(&mut pak, 5, 5, 0, &[]);
        pak.extend_from_slice(b"hello");
        // B: zlib, one block right after its header
        let b_off = pak.len() as u32;
        let head = 8 * 3 + 4 + 20 + 4 + 16 + 1 + 4;
        header(
            &mut pak,
            ZLIB.len() as u64,
            88,
            1,
            &[(head, head + ZLIB.len() as u64)],
        );
        pak.extend_from_slice(&ZLIB);
        // encoded entries
        let mut enc = Vec::new();
        encoded(&mut enc, a_off, 5, 5, 0, 0);
        let b_at = enc.len() as i32;
        encoded(&mut enc, b_off, ZLIB.len() as u32, 88, 1, 1);
        // full directory index
        let mut dir = Vec::new();
        dir.extend_from_slice(&1i32.to_le_bytes());
        fstring(&mut dir, "Engine/Content/Fonts/");
        dir.extend_from_slice(&2i32.to_le_bytes());
        fstring(&mut dir, "A.ufont");
        dir.extend_from_slice(&0i32.to_le_bytes());
        fstring(&mut dir, "B.ufont");
        dir.extend_from_slice(&b_at.to_le_bytes());
        let dir_off = pak.len() as u64;
        pak.extend_from_slice(&dir);
        // primary index
        let mut index = Vec::new();
        fstring(&mut index, "../../../");
        index.extend_from_slice(&2i32.to_le_bytes());
        index.extend_from_slice(&0u64.to_le_bytes());
        index.extend_from_slice(&0u32.to_le_bytes()); // no path hash index
        index.extend_from_slice(&1u32.to_le_bytes());
        index.extend_from_slice(&dir_off.to_le_bytes());
        index.extend_from_slice(&(dir.len() as u64).to_le_bytes());
        index.extend_from_slice(&[0; 20]);
        index.extend_from_slice(&(enc.len() as i32).to_le_bytes());
        index.extend_from_slice(&enc);
        index.extend_from_slice(&0i32.to_le_bytes());
        let index_off = pak.len() as u64;
        pak.extend_from_slice(&index);
        // footer: guid, encrypted, magic, version, index offset and size, hash, methods
        pak.extend_from_slice(&[0; 16]);
        pak.push(0);
        pak.extend_from_slice(&MAGIC.to_le_bytes());
        pak.extend_from_slice(&11u32.to_le_bytes());
        pak.extend_from_slice(&index_off.to_le_bytes());
        pak.extend_from_slice(&(index.len() as u64).to_le_bytes());
        pak.extend_from_slice(&[0; 20]);
        let mut methods = [0u8; 5 * 32];
        methods[..4].copy_from_slice(b"Zlib");
        pak.extend_from_slice(&methods);
        pak
    }

    #[test]
    fn files_read_by_path() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("x.pak");
        std::fs::write(&path, sample()).unwrap();
        let mut pak = Pak::open(&path).unwrap();
        assert_eq!(
            pak.read("Engine/Content/Fonts/A.ufont").unwrap().as_deref(),
            Some(&b"hello"[..])
        );
        assert_eq!(
            pak.read("Engine/Content/Fonts/B.ufont").unwrap(),
            Some(b"font bytes ".repeat(8))
        );
        assert_eq!(pak.read("Engine/Content/Fonts/C.ufont").unwrap(), None);
        assert_eq!(pak.read("Other/A.ufont").unwrap(), None);
    }

    #[test]
    fn not_a_pak() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("x.pak");
        std::fs::write(&path, b"nothing here").unwrap();
        assert!(Pak::open(&path).is_err());
    }

    #[test]
    fn found_across_the_paks_of_a_folder() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a-other.pak"), b"not a pak").unwrap();
        std::fs::write(d.path().join("b.pak"), sample()).unwrap();
        assert_eq!(
            find_in_paks(d.path(), "Engine/Content/Fonts/A.ufont").as_deref(),
            Some(&b"hello"[..])
        );
        assert_eq!(find_in_paks(d.path(), "Engine/Content/Fonts/Z.ufont"), None);
    }

    /// Against the player's install: `UCB_PAKS=<...\Uncrashed\Content\Paks> cargo test -- --ignored`.
    #[test]
    #[ignore = "needs Uncrashed installed"]
    fn roboto_in_the_players_paks() {
        let dir = std::env::var("UCB_PAKS").expect("UCB_PAKS");
        for face in ["RobotoRegular", "RobotoBold"] {
            let path = format!("Engine/Content/EngineFonts/Faces/{face}.ufont");
            let data = find_in_paks(Path::new(&dir), &path).expect(&path);
            let sig = u32::from_be_bytes(data[..4].try_into().unwrap());
            println!("{face}: {} bytes, signature {sig:08x}", data.len());
            assert!([0x0001_0000, 0x4F54_544F, 0x7472_7565].contains(&sig));
        }
    }
}
