use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io;
use std::path::Path;

const SAMPLE: u64 = 64 * 1024;
const HEADER_BUDGET: u64 = 1024 * 1024;
const MAX_IFDS: usize = 64;
const MAX_IFD_ENTRIES: u64 = 4096;
const MAX_ELEMENTS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub fp: String,
    pub weak: bool,
    pub payload_len: u64,
    pub width: u32,
    pub height: u32,
}

struct Payload {
    format: &'static str,
    width: u32,
    height: u32,
    segments: Vec<(u64, u64)>,
}

struct Source {
    file: File,
    size: u64,
    cache: Vec<(u64, Vec<u8>)>,
    header_read: u64,
}

#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl Source {
    fn open(path: &Path) -> Option<Source> {
        let file = File::open(path).ok()?;
        let size = file.metadata().ok()?.len();
        let mut source = Source {
            file,
            size,
            cache: Vec::new(),
            header_read: 0,
        };
        let head = source.header(0, size.min(SAMPLE))?;
        source.cache.push((0, head));
        Some(source)
    }

    fn head(&self) -> &[u8] {
        &self.cache[0].1
    }

    fn cached(&self, offset: u64, len: u64) -> Option<Vec<u8>> {
        self.cache.iter().find_map(|(start, bytes)| {
            let from = offset.checked_sub(*start)?;
            let to = from.checked_add(len)?;
            (to <= bytes.len() as u64).then(|| bytes[from as usize..to as usize].to_vec())
        })
    }

    fn fetch(&mut self, offset: u64, len: u64) -> Option<Vec<u8>> {
        if offset.checked_add(len)? > self.size {
            return None;
        }
        if let Some(bytes) = self.cached(offset, len) {
            return Some(bytes);
        }
        let mut buf = vec![0u8; usize::try_from(len).ok()?];
        read_exact_at(&self.file, &mut buf, offset).ok()?;
        Some(buf)
    }

    fn header(&mut self, offset: u64, len: u64) -> Option<Vec<u8>> {
        if self.cached(offset, len).is_none() {
            self.header_read = self
                .header_read
                .checked_add(len)
                .filter(|read| *read <= HEADER_BUDGET)?;
        }
        self.fetch(offset, len)
    }

    fn sample(&mut self, segments: &[(u64, u64)], from_end: bool) -> Option<Vec<u8>> {
        let mut pieces = Vec::new();
        let mut wanted = SAMPLE;
        for index in 0..segments.len() {
            if wanted == 0 {
                break;
            }
            let (offset, len) = segments[if from_end {
                segments.len() - 1 - index
            } else {
                index
            }];
            let take = len.min(wanted);
            let start = if from_end {
                offset + len - take
            } else {
                offset
            };
            pieces.push(self.fetch(start, take)?);
            wanted -= take;
        }
        if from_end {
            pieces.reverse();
        }
        Some(pieces.concat())
    }

    fn fingerprint(&mut self) -> Option<Fingerprint> {
        let parser: fn(&mut Source) -> Option<Payload> = {
            let head = self.head();
            if head.starts_with(&[0xFF, 0xD8]) {
                jpeg
            } else if head.starts_with(b"FUJIFILMCCD-RAW ") {
                raf
            } else if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
                matroska
            } else if head.len() >= 8
                && matches!(&head[4..8], b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free")
            {
                bmff
            } else {
                tiff
            }
        };
        let size = self.size;
        let located = parser(self).and_then(|payload| {
            let segments = coalesce(&payload.segments);
            let len: u64 = segments.iter().map(|&(_, len)| len).sum();
            let inside = segments
                .iter()
                .all(|&(offset, len)| offset.checked_add(len).is_some_and(|end| end <= size));
            (len > 0 && inside).then_some((payload, segments, len))
        });
        let Some((payload, segments, len)) = located else {
            let mut hasher = blake3::Hasher::new();
            hasher.update(b"weak\0");
            hasher.update(&size.to_le_bytes());
            hasher.update(self.head());
            return Some(Fingerprint {
                fp: format!("b3:{}", hasher.finalize().to_hex()),
                weak: true,
                payload_len: size,
                width: 0,
                height: 0,
            });
        };
        let first = self.sample(&segments, false)?;
        let last = self.sample(&segments, true)?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(payload.format.as_bytes());
        hasher.update(&[0]);
        hasher.update(&payload.width.to_le_bytes());
        hasher.update(&payload.height.to_le_bytes());
        hasher.update(&len.to_le_bytes());
        hasher.update(&first);
        hasher.update(&last);
        Some(Fingerprint {
            fp: format!("b3:{}", hasher.finalize().to_hex()),
            weak: false,
            payload_len: len,
            width: payload.width,
            height: payload.height,
        })
    }
}

fn coalesce(segments: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(segments.len());
    for &(offset, len) in segments.iter().filter(|&&(_, len)| len > 0) {
        match merged.last_mut() {
            Some((start, total)) if start.checked_add(*total) == Some(offset) => *total += len,
            _ => merged.push((offset, len)),
        }
    }
    merged
}

fn u16_at(bytes: &[u8], at: usize, le: bool) -> Option<u16> {
    let raw: [u8; 2] = bytes.get(at..at + 2)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(raw)
    } else {
        u16::from_be_bytes(raw)
    })
}

fn u32_at(bytes: &[u8], at: usize, le: bool) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    })
}

fn u64_at(bytes: &[u8], at: usize, le: bool) -> Option<u64> {
    let raw: [u8; 8] = bytes.get(at..at + 8)?.try_into().ok()?;
    Some(if le {
        u64::from_le_bytes(raw)
    } else {
        u64::from_be_bytes(raw)
    })
}

fn tiff(source: &mut Source) -> Option<Payload> {
    let head = source.head();
    let le = match head.get(0..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let magic = u16_at(head, 2, le)?;
    let big = match magic {
        42 | 0x4F52 | 0x5352 | 0x55 => false,
        43 => true,
        _ => return None,
    };
    let rw2 = magic == 0x55;
    let pointer = |bytes: &[u8], at: usize| {
        if big {
            u64_at(bytes, at, le)
        } else {
            u32_at(bytes, at, le).map(u64::from)
        }
    };
    let first = pointer(head, if big { 8 } else { 4 })?;
    let (entry_size, count_size, inline): (u64, u64, u64) =
        if big { (20, 8, 8) } else { (12, 2, 4) };

    let mut queue = VecDeque::from([first]);
    let mut seen = HashSet::new();
    let mut best: Option<Payload> = None;
    let mut best_total = 0u64;
    while let Some(offset) = queue.pop_front() {
        if offset == 0 || seen.len() >= MAX_IFDS || !seen.insert(offset) {
            continue;
        }
        let Some(count_bytes) = source.header(offset, count_size) else {
            continue;
        };
        let count = if big {
            u64_at(&count_bytes, 0, le)?
        } else {
            u64::from(u16_at(&count_bytes, 0, le)?)
        };
        if count == 0 || count > MAX_IFD_ENTRIES {
            continue;
        }
        let Some(table) = offset
            .checked_add(count_size)
            .and_then(|at| source.header(at, count * entry_size + inline))
        else {
            continue;
        };
        let mut tags: HashMap<u16, Vec<u64>> = HashMap::new();
        for entry in table[..(count * entry_size) as usize].chunks_exact(entry_size as usize) {
            let tag = u16_at(entry, 0, le)?;
            let wanted = matches!(tag, 256 | 257 | 273 | 279 | 324 | 325 | 330)
                || (rw2 && matches!(tag, 2 | 3 | 280));
            let width = match u16_at(entry, 2, le)? {
                3 => 2,
                4 | 13 => 4,
                16 | 18 => 8,
                _ => continue,
            };
            let values = pointer(entry, 4)?;
            let Some(len) = values.checked_mul(width).filter(|_| wanted) else {
                continue;
            };
            let field = &entry[(entry_size - inline) as usize..];
            let data = if len <= inline {
                field[..len as usize].to_vec()
            } else {
                match source.header(pointer(field, 0)?, len) {
                    Some(data) => data,
                    None => continue,
                }
            };
            let parsed = data
                .chunks_exact(width as usize)
                .map(|value| match width {
                    2 => u16_at(value, 0, le).map(u64::from),
                    4 => u32_at(value, 0, le).map(u64::from),
                    _ => u64_at(value, 0, le),
                })
                .collect::<Option<Vec<u64>>>()?;
            tags.insert(tag, parsed);
        }
        queue.push_back(pointer(&table, (count * entry_size) as usize)?);
        queue.extend(tags.get(&330).into_iter().flatten().copied());

        let tiled = tags.contains_key(&324);
        let offsets = match (rw2, tiled) {
            (true, _) if tags.contains_key(&280) => &tags[&280],
            (_, true) => &tags[&324],
            _ => match tags.get(&273) {
                Some(offsets) => offsets,
                None => continue,
            },
        };
        if offsets.contains(&0) {
            continue;
        }
        let counts = match tags.get(if tiled { &325 } else { &279 }) {
            Some(counts) if counts.len() == offsets.len() && counts.iter().any(|&n| n > 0) => {
                counts.clone()
            }
            _ if offsets.len() == 1 => vec![source.size.saturating_sub(offsets[0])],
            _ => continue,
        };
        let segments: Vec<(u64, u64)> = offsets.iter().copied().zip(counts).collect();
        if segments
            .iter()
            .any(|&(at, len)| at.checked_add(len).is_none_or(|end| end > source.size))
        {
            continue;
        }
        let total: u64 = segments.iter().map(|&(_, len)| len).sum();
        if total > best_total {
            let dimension = |tag: u16, fallback: u16| {
                tags.get(&tag)
                    .or(if rw2 { tags.get(&fallback) } else { None })
                    .and_then(|values| values.first())
                    .map_or(0, |&value| value as u32)
            };
            best_total = total;
            best = Some(Payload {
                format: "tiff",
                width: dimension(256, 2),
                height: dimension(257, 3),
                segments,
            });
        }
    }
    best
}

fn jpeg(source: &mut Source) -> Option<Payload> {
    let mut offset = 2u64;
    let (mut width, mut height) = (0u32, 0u32);
    let start = loop {
        let marker = source.header(offset, 4)?;
        if marker[0] != 0xFF {
            return None;
        }
        match marker[1] {
            0xFF => offset += 1,
            0x01 | 0xD0..=0xD8 => offset += 2,
            0xD9 => return None,
            kind => {
                let len = u64::from(u16_at(&marker, 2, false)?);
                if len < 2 {
                    return None;
                }
                if matches!(kind, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                    let frame = source.header(offset + 4, 5)?;
                    height = u32::from(u16_at(&frame, 1, false)?);
                    width = u32::from(u16_at(&frame, 3, false)?);
                }
                offset += 2 + len;
                if kind == 0xDA {
                    break offset;
                }
            }
        }
    };
    let tail_start = source.size.saturating_sub(SAMPLE).max(start);
    let tail = source.header(tail_start, source.size.checked_sub(tail_start)?)?;
    let end = tail
        .windows(2)
        .rposition(|pair| pair == [0xFF, 0xD9])
        .map_or(source.size, |at| tail_start + at as u64 + 2);
    source.cache.push((tail_start, tail));
    Some(Payload {
        format: "jpeg",
        width,
        height,
        segments: vec![(start, end - start)],
    })
}

fn raf(source: &mut Source) -> Option<Payload> {
    let head = source.head();
    Some(Payload {
        format: "raf",
        width: 0,
        height: 0,
        segments: vec![(
            u64::from(u32_at(head, 0x64, false)?),
            u64::from(u32_at(head, 0x68, false)?),
        )],
    })
}

fn bmff(source: &mut Source) -> Option<Payload> {
    let mut offset = 0u64;
    let mut best: Option<(u64, u64)> = None;
    for _ in 0..MAX_ELEMENTS {
        if offset + 8 > source.size {
            break;
        }
        let header = source.header(offset, (source.size - offset).min(16))?;
        let (len, header_len) = match u32_at(&header, 0, false)? {
            0 => (source.size - offset, 8),
            1 => (u64_at(&header, 8, false)?, 16),
            len => (u64::from(len), 8),
        };
        if len < header_len || offset.checked_add(len)? > source.size {
            break;
        }
        if &header[4..8] == b"mdat" && best.is_none_or(|(_, size)| len - header_len > size) {
            best = Some((offset + header_len, len - header_len));
        }
        offset += len;
    }
    Some(Payload {
        format: "bmff",
        width: 0,
        height: 0,
        segments: vec![best?],
    })
}

fn ebml_vint(bytes: &[u8], at: usize, keep_marker: bool) -> Option<(u64, usize)> {
    let first = *bytes.get(at)?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 {
        return None;
    }
    let mut value = if keep_marker {
        u64::from(first)
    } else {
        u64::from(first) & ((1u64 << (8 - len)) - 1)
    };
    for index in 1..len {
        value = (value << 8) | u64::from(*bytes.get(at + index)?);
    }
    let unknown = !keep_marker && value == (1u64 << (7 * len)) - 1;
    Some((if unknown { u64::MAX } else { value }, len))
}

fn matroska(source: &mut Source) -> Option<Payload> {
    let mut offset = 0u64;
    let mut end = source.size;
    let mut in_segment = false;
    for _ in 0..MAX_ELEMENTS {
        if offset >= end {
            return None;
        }
        let header = source.header(offset, (end - offset).min(12))?;
        let (id, id_len) = ebml_vint(&header, 0, true)?;
        let (size, size_len) = ebml_vint(&header, id_len, false)?;
        let body = offset + (id_len + size_len) as u64;
        match id {
            0x1F43B675 if in_segment => {
                return Some(Payload {
                    format: "matroska",
                    width: 0,
                    height: 0,
                    segments: vec![(offset, end - offset)],
                });
            }
            0x18538067 if !in_segment => {
                in_segment = true;
                if size != u64::MAX {
                    end = end.min(body.checked_add(size)?);
                }
                offset = body;
            }
            _ if size == u64::MAX => return None,
            _ => offset = body.checked_add(size)?,
        }
    }
    None
}

pub fn fingerprint(path: &Path) -> Option<Fingerprint> {
    Source::open(path)?.fingerprint()
}

pub fn capture_key(exif: &HashMap<String, String>) -> Option<String> {
    let field = |keys: &[&str]| {
        keys.iter()
            .filter_map(|key| exif.get(*key))
            .map(|value| value.trim().trim_matches('"').trim())
            .find(|value| !value.is_empty())
            .unwrap_or("")
    };
    let digits = |value: &str| -> String { value.chars().filter(char::is_ascii_digit).collect() };
    let taken = digits(field(&["DateTimeOriginal"]));
    if taken.is_empty() {
        return None;
    }
    let sub_sec = digits(field(&["SubSecTimeOriginal", "SubSecTime"]));
    let moment = if sub_sec.is_empty() {
        taken
    } else {
        format!("{}.{}", taken, sub_sec)
    };
    Some(
        [
            field(&["Make"]),
            field(&["Model"]),
            field(&["BodySerialNumber", "SerialNumber"]),
            moment.as_str(),
            field(&["ImageUniqueID", "ImageNumber"]),
        ]
        .join("|"),
    )
}
