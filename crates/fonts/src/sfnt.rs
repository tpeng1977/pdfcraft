//! A small OpenType/TrueType container reader: the table directory of a single face, the faces of
//! a collection (`.ttc`/`.otc`), and the one flag that says whether a face may be embedded.
//!
//! It reads headers only; glyph data is left to `skrifa`. `extract_face` repacks one face of a
//! collection as a standalone font, so the rest of the pipeline keeps seeing single-face bytes.

/// A face's table directory inside the file.
struct Directory<'a> {
    bytes: &'a [u8],
    base: usize,
    num_tables: usize,
}

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let slice = bytes.get(at..at + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn is_collection(bytes: &[u8]) -> bool {
    bytes.get(0..4) == Some(b"ttcf")
}

impl<'a> Directory<'a> {
    fn at(bytes: &'a [u8], base: usize) -> Option<Self> {
        let num_tables = usize::from(be_u16(bytes, base.checked_add(4)?)?);
        // 12 header bytes, then 16 per record.
        base.checked_add(12)?.checked_add(num_tables.checked_mul(16)?)?;
        (num_tables > 0 && num_tables <= 512).then_some(Self { bytes, base, num_tables })
    }

    /// The record of one table: `(tag, offset, length)`, offsets resolved to the file.
    fn record(&self, i: usize) -> Option<([u8; 4], usize, usize)> {
        if i >= self.num_tables {
            return None;
        }
        let at = self.base.checked_add(12)?.checked_add(i.checked_mul(16)?)?;
        let tag: [u8; 4] = self.bytes.get(at..at + 4)?.try_into().ok()?;
        let offset = be_u32(self.bytes, at + 8)? as usize;
        let length = be_u32(self.bytes, at + 12)? as usize;
        self.bytes.get(offset..offset.checked_add(length)?)?;
        Some((tag, offset, length))
    }

    fn table(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        (0..self.num_tables).find_map(|i| {
            let (found, offset, length) = self.record(i)?;
            (found == *tag).then(|| self.bytes.get(offset..offset + length))?
        })
    }
}

/// The face directories of `bytes`: one for a plain font, one per face for a collection.
fn directories(bytes: &[u8]) -> Vec<Directory<'_>> {
    if is_collection(bytes) {
        let Some(count) = be_u32(bytes, 8).map(|n| n as usize) else { return Vec::new() };
        (0..count.min(256)).filter_map(|i| be_u32(bytes, 12 + i * 4).and_then(|at| Directory::at(bytes, at as usize))).collect()
    } else {
        Directory::at(bytes, 0).into_iter().collect()
    }
}

/// How many faces `bytes` holds: at least one for a readable face, none for anything else.
pub fn face_count(bytes: &[u8]) -> usize {
    directories(bytes).len()
}

/// Whether `bytes` is a collection rather than a single face.
pub fn is_face_collection(bytes: &[u8]) -> bool {
    is_collection(bytes)
}

/// The `/OS/2` embedding permission of the face at `index` (`fsType`), or `None` when the face has
/// no `/OS/2` table, which the specification treats as installable.
pub fn fs_type(bytes: &[u8], index: usize) -> Option<u16> {
    let dir = directories(bytes).into_iter().nth(index)?;
    // version (u16), xAvgCharWidth (i16), usWeightClass (u16), usWidthClass (u16), then fsType.
    be_u16(dir.table(b"OS/2")?, 8)
}

/// Whether the face at `index` may be put into a document: `fsType` must allow embedding and allow
/// subsetting, and must not be bitmap-only.
pub fn embeddable(bytes: &[u8], index: usize) -> bool {
    match fs_type(bytes, index) {
        // Bits: 0x0002 restricted, 0x0100 no subsetting, 0x0200 bitmap embedding only.
        Some(flags) => flags & 0x0302 == 0,
        // A face without /OS/2 states no restriction; nothing is claimed by its absence either, and
        // the licence check below still has to pass.
        None => true,
    }
}

fn checksum(data: &[u8]) -> u32 {
    let mut sum: u32 = 0;
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

/// The face at `index` repacked as a standalone font: its tables copied, offsets rewritten. `None`
/// for an unreadable directory, a missing table or a face too large to hold.
pub fn extract_face(bytes: &[u8], index: usize) -> Option<Vec<u8>> {
    let dir = directories(bytes).into_iter().nth(index)?;
    let mut tables: Vec<([u8; 4], &[u8])> = Vec::with_capacity(dir.num_tables);
    for i in 0..dir.num_tables {
        let (tag, offset, length) = dir.record(i)?;
        let data = bytes.get(offset..offset + length)?;
        // `head`'s checksum adjustment is a build detail; a reader does not recompute it.
        tables.push((tag, data));
    }
    tables.sort_by(|a, b| a.0.cmp(&b.0));
    let num = tables.len();
    let mut search_range: u16 = 1;
    let mut entry_selector: u16 = 0;
    while u32::from(search_range) * 2 <= num as u32 {
        search_range *= 2;
        entry_selector += 1;
    }
    let search_range = search_range * 16;
    let range_shift = (num as u16) * 16 - search_range;
    let mut out = Vec::with_capacity(4096usize.saturating_add(tables.iter().map(|(_, d)| d.len()).sum::<usize>()));
    out.extend_from_slice(&be_u32(bytes, dir.base)?.to_be_bytes());
    out.extend_from_slice(&(num as u16).to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());
    // Records first, with offsets filled once the tables have been laid out.
    let records_at = out.len();
    out.resize(records_at + num * 16, 0);
    let mut data_at = out.len();
    for (i, (tag, data)) in tables.iter().enumerate() {
        let at = records_at + i * 16;
        out[at..at + 4].copy_from_slice(tag);
        out[at + 4..at + 8].copy_from_slice(&checksum(data).to_be_bytes());
        out[at + 8..at + 12].copy_from_slice(&(data_at as u32).to_be_bytes());
        out[at + 12..at + 16].copy_from_slice(&(data.len() as u32).to_be_bytes());
        out.resize(data_at, 0);
        out.extend_from_slice(data);
        data_at += data.len();
        // Tables start on a four-byte boundary.
        while data_at % 4 != 0 {
            out.push(0);
            data_at += 1;
        }
    }
    Some(out)
}
