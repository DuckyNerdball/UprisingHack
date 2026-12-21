//! Kid Icarus: Uprising's Scripted Menu archives, read and rebuilt.
//!
//! A menu is `us/menu/NNN.zrc`: LZ11 around a darc of darcs, each one
//! folder of files:
//! - `json.arc` `json/00.json`, a PSLB property list: one entry per body
//!   (its class, animations, name), body 0 the Screen's controller with
//!   `helpMes_` (hint label per body), `selectIconParams_` (cursor graph)
//!   and `UpperBgBodyParams_` (top picture per body)
//! - `mdl.arc` `mdl/NN.bcres`, one CGFX model per body, found by model name
//! - `bind.arc` `bind/00.bcres`, the Screen's textures, a textures-only CGFX
//! - `bin.arc` `bin/00.bin`, NODE_PATH_DATA: each model's nodes and hit quads
//!
//! `kiu/scripts/kiu_menu.py` is the same in Python, for tools.

use crate::FsError;

fn bad(what: &'static str) -> FsError {
    FsError::BadMenu(what)
}

fn u16_at(d: &[u8], at: usize) -> Result<u16, FsError> {
    d.get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or(bad("short"))
}

fn u32_at(d: &[u8], at: usize) -> Result<u32, FsError> {
    d.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or(bad("short"))
}

fn i32_at(d: &[u8], at: usize) -> Result<i32, FsError> {
    u32_at(d, at).map(|v| v as i32)
}

fn put_u32(d: &mut [u8], at: usize, v: u32) {
    d[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_i32(d: &mut [u8], at: usize, v: i64) {
    put_u32(d, at, v as i32 as u32);
}

fn c_str(d: &[u8], at: usize) -> Result<String, FsError> {
    let tail = d.get(at..).ok_or(bad("string outside the file"))?;
    let end = tail
        .iter()
        .position(|&b| b == 0)
        .ok_or(bad("unterminated string"))?;
    Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
}

// --- LZ11 ---

pub fn lz11_decompress(d: &[u8]) -> Result<Vec<u8>, FsError> {
    if d.first() != Some(&0x11) {
        return Err(bad("not LZ11"));
    }
    let mut size = u32_at(d, 0)? as usize >> 8;
    let mut p = 4;
    if size == 0 {
        size = u32_at(d, 4)? as usize;
        p = 8;
    }
    let mut out = Vec::with_capacity(size);
    let byte = |p: usize| d.get(p).copied().ok_or(bad("LZ11 stream ends early"));
    while out.len() < size {
        let flags = byte(p)?;
        p += 1;
        for bit in 0..8 {
            if out.len() >= size {
                break;
            }
            if flags & (0x80 >> bit) == 0 {
                out.push(byte(p)?);
                p += 1;
                continue;
            }
            let b = byte(p)? as usize;
            let (length, disp) = match b >> 4 {
                0 => {
                    let (b1, b2) = (byte(p + 1)? as usize, byte(p + 2)? as usize);
                    p += 3;
                    (
                        (((b & 0xF) << 4) | (b1 >> 4)) + 0x11,
                        (((b1 & 0xF) << 8) | b2) + 1,
                    )
                }
                1 => {
                    let (b1, b2, b3) = (
                        byte(p + 1)? as usize,
                        byte(p + 2)? as usize,
                        byte(p + 3)? as usize,
                    );
                    p += 4;
                    (
                        (((b & 0xF) << 12) | (b1 << 4) | (b2 >> 4)) + 0x111,
                        (((b2 & 0xF) << 8) | b3) + 1,
                    )
                }
                kind => {
                    let b1 = byte(p + 1)? as usize;
                    p += 2;
                    (kind + 1, (((b & 0xF) << 8) | b1) + 1)
                }
            };
            if disp > out.len() {
                return Err(bad("LZ11 reference before the start"));
            }
            for _ in 0..length {
                out.push(out[out.len() - disp]);
            }
        }
    }
    out.truncate(size);
    Ok(out)
}

/// LZ11 with back references, as the game's own archives are: the game
/// loads a menu archive whole before it decompresses it, so a stored one
/// costs its memory twice over (More Controls with Darkshade's Rows no
/// longer loads stored)
pub fn lz11_compress(d: &[u8]) -> Vec<u8> {
    const WINDOW: usize = 0x1000;
    const LONGEST: usize = 0x10110;
    const TRIES: usize = 128;
    let mut out = Vec::with_capacity(d.len() / 2 + 16);
    out.push(0x11);
    if (1..0x100_0000).contains(&d.len()) {
        out.extend_from_slice(&(d.len() as u32).to_le_bytes()[..3]);
    } else {
        out.extend_from_slice(&[0, 0, 0]);
        out.extend_from_slice(&(d.len() as u32).to_le_bytes());
    }
    // the last position each 3-byte prefix was seen, and each position's
    // earlier one with the same prefix
    let mut head = vec![usize::MAX; 1 << 16];
    let mut prev = vec![usize::MAX; d.len()];
    let key = |at: usize| ((d[at] as usize) << 8 ^ (d[at + 1] as usize) << 4 ^ d[at + 2] as usize) & 0xFFFF;
    let insert = |at: usize, head: &mut Vec<usize>, prev: &mut Vec<usize>| {
        if at + 3 <= d.len() {
            let k = key(at);
            prev[at] = head[k];
            head[k] = at;
        }
    };
    let mut at = 0;
    while at < d.len() {
        let flags_at = out.len();
        out.push(0);
        for bit in 0..8 {
            if at >= d.len() {
                break;
            }
            let (mut best, mut disp) = (0, 0);
            if at + 3 <= d.len() {
                let mut candidate = head[key(at)];
                let mut tries = 0;
                while candidate != usize::MAX && at - candidate <= WINDOW && tries < TRIES {
                    let most = (d.len() - at).min(LONGEST);
                    let length = (0..most).take_while(|&i| d[candidate + i] == d[at + i]).count();
                    if length > best {
                        (best, disp) = (length, at - candidate);
                        if length == most {
                            break;
                        }
                    }
                    candidate = prev[candidate];
                    tries += 1;
                }
            }
            if best < 3 {
                out.push(d[at]);
                insert(at, &mut head, &mut prev);
                at += 1;
                continue;
            }
            out[flags_at] |= 0x80 >> bit;
            let d1 = disp - 1;
            if best <= 0x10 {
                out.extend_from_slice(&[(((best - 1) << 4) | (d1 >> 8)) as u8, d1 as u8]);
            } else if best <= 0x110 {
                let l = best - 0x11;
                out.extend_from_slice(&[(l >> 4) as u8, (((l & 0xF) << 4) | (d1 >> 8)) as u8, d1 as u8]);
            } else {
                let l = best - 0x111;
                out.extend_from_slice(&[(0x10 | (l >> 12)) as u8, (l >> 4) as u8, (((l & 0xF) << 4) | (d1 >> 8)) as u8, d1 as u8]);
            }
            for i in 0..best {
                insert(at + i, &mut head, &mut prev);
            }
            at += best;
        }
    }
    out
}

/// LZ11 with no back references: valid and what the game reads, only larger
pub fn lz11_store(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len() + d.len() / 8 + 8);
    out.push(0x11);
    // a size of 0 in the header means a 32 bit size follows
    if (1..0x100_0000).contains(&d.len()) {
        out.extend_from_slice(&(d.len() as u32).to_le_bytes()[..3]);
    } else {
        out.extend_from_slice(&[0, 0, 0]);
        out.extend_from_slice(&(d.len() as u32).to_le_bytes());
    }
    for chunk in d.chunks(8) {
        out.push(0);
        out.extend_from_slice(chunk);
    }
    out
}

// --- darc ---

/// (path, data) in archive order, paths `/` separated without the root
pub fn darc_read(d: &[u8]) -> Result<Vec<(String, Vec<u8>)>, FsError> {
    if d.get(..4) != Some(b"darc") {
        return Err(bad("not a darc"));
    }
    let table = d
        .get(u32_at(d, 0x10)? as usize..)
        .ok_or(bad("darc table outside the file"))?;
    let count = u32_at(table, 8)? as usize;
    let names = count * 12;
    let name = |o: usize| -> Result<String, FsError> {
        let mut units = vec![];
        let mut at = names + o;
        loop {
            let unit = u16_at(table, at)?;
            if unit == 0 {
                break;
            }
            units.push(unit);
            at += 2;
        }
        Ok(String::from_utf16_lossy(&units))
    };
    let mut out = vec![];
    let mut path: Vec<String> = vec![];
    let mut ends: Vec<usize> = vec![];
    for i in 0..count {
        let (no, off, size) = (
            u32_at(table, i * 12)?,
            u32_at(table, i * 12 + 4)? as usize,
            u32_at(table, i * 12 + 8)? as usize,
        );
        while ends.last().is_some_and(|&end| i >= end) {
            ends.pop();
            path.pop();
        }
        if no >> 24 != 0 {
            path.push(name((no & 0xFF_FFFF) as usize)?);
            ends.push(size);
        } else {
            let data = d
                .get(off..off + size)
                .ok_or(bad("darc file outside the archive"))?;
            let mut full: Vec<&str> = path
                .iter()
                .map(String::as_str)
                .filter(|p| !p.is_empty())
                .collect();
            let file = name(no as usize)?;
            full.push(&file);
            out.push((full.join("/"), data.to_vec()));
        }
    }
    Ok(out)
}

/// one folder of files, as every menu archive is laid out, files 0x80 aligned
pub fn darc_write(folder: &str, files: &[(String, Vec<u8>)]) -> Vec<u8> {
    const ALIGN: usize = 0x80;
    let mut names = vec![0u8, 0];
    let mut offsets = vec![];
    for n in std::iter::once(folder).chain(files.iter().map(|(n, _)| n.as_str())) {
        offsets.push(names.len());
        for unit in n.encode_utf16() {
            names.extend_from_slice(&unit.to_le_bytes());
        }
        names.extend_from_slice(&[0, 0]);
    }
    let count = 2 + files.len();
    let table_len = count * 12 + names.len();
    let data = (0x1C + table_len).next_multiple_of(ALIGN);
    let mut table = vec![];
    let entry = |table: &mut Vec<u8>, a: u32, b: u32, c: u32| {
        for v in [a, b, c] {
            table.extend_from_slice(&v.to_le_bytes());
        }
    };
    entry(&mut table, 0x0100_0000, 0, count as u32);
    entry(&mut table, 0x0100_0000 | offsets[0] as u32, 0, count as u32);
    let mut body = vec![];
    let mut pos = data;
    for ((_, blob), &o) in files.iter().zip(&offsets[1..]) {
        let pad = pos.next_multiple_of(ALIGN) - pos;
        body.resize(body.len() + pad, 0);
        pos += pad;
        entry(&mut table, o as u32, pos as u32, blob.len() as u32);
        body.extend_from_slice(blob);
        pos += blob.len();
    }
    let mut out = b"darc".to_vec();
    out.extend_from_slice(&0xFEFFu16.to_le_bytes());
    out.extend_from_slice(&0x1Cu16.to_le_bytes());
    for v in [
        0x0100_0000,
        (data + body.len()) as u32,
        0x1C,
        table_len as u32,
        data as u32,
    ] {
        out.extend_from_slice(&u32::to_le_bytes(v));
    }
    out.extend_from_slice(&table);
    out.extend_from_slice(&names);
    out.resize(data, 0);
    out.extend_from_slice(&body);
    out
}

/// `d` with the file at `path` (as `darc_read` names it) replaced by
/// `data` in its place, the files after it moved by the difference (kept
/// 0x80 aligned), so the archive grows by no more than the file does
pub fn darc_replace(d: &[u8], path: &str, data: &[u8]) -> Result<Vec<u8>, FsError> {
    if d.get(..4) != Some(b"darc") {
        return Err(bad("not a darc"));
    }
    let table_at = u32_at(d, 0x10)? as usize;
    let table = d.get(table_at..).ok_or(bad("darc table outside the file"))?;
    let count = u32_at(table, 8)? as usize;
    let names = count * 12;
    let name = |o: usize| -> Result<String, FsError> {
        let mut units = vec![];
        let mut at = names + o;
        loop {
            let unit = u16_at(table, at)?;
            if unit == 0 {
                break;
            }
            units.push(unit);
            at += 2;
        }
        Ok(String::from_utf16_lossy(&units))
    };
    let mut folders: Vec<String> = vec![];
    let mut ends: Vec<usize> = vec![];
    let mut found = None;
    for i in 0..count {
        let no = u32_at(table, i * 12)?;
        let size = u32_at(table, i * 12 + 8)? as usize;
        while ends.last().is_some_and(|&end| i >= end) {
            ends.pop();
            folders.pop();
        }
        if no >> 24 != 0 {
            folders.push(name((no & 0xFF_FFFF) as usize)?);
            ends.push(size);
        } else {
            let file = name(no as usize)?;
            let mut full: Vec<&str> = folders.iter().map(String::as_str).filter(|p| !p.is_empty()).collect();
            full.push(&file);
            if full.join("/") == path {
                found = Some(i);
                break;
            }
        }
    }
    let found = found.ok_or(bad("no such file in the darc"))?;
    let entry = table_at + found * 12;
    let at = u32_at(d, entry + 4)? as usize;
    let old_end = at + u32_at(d, entry + 8)? as usize;
    // the files after it: every file entry whose data starts at or past its end
    let files: Vec<usize> = (0..count)
        .filter(|&i| i != found && u32_at(table, i * 12).is_ok_and(|no| no >> 24 == 0))
        .filter(|&i| u32_at(table, i * 12 + 4).is_ok_and(|off| off as usize >= old_end))
        .collect();
    let offsets = files.iter().map(|&i| u32_at(table, i * 12 + 4).map(|o| o as usize)).collect::<Result<Vec<_>, _>>()?;
    let next = offsets.into_iter().min().unwrap_or(d.len());
    if next > d.len() || next % 0x80 != 0 && next != d.len() {
        return Err(bad("a darc file outside the archive"));
    }
    let new_next = if next == d.len() { at + data.len() } else { (at + data.len()).next_multiple_of(0x80) };
    let mut out = d[..at].to_vec();
    out.extend_from_slice(data);
    out.resize(new_next, 0);
    out.extend_from_slice(&d[next..]);
    let shift = |offset: u32| (offset as i64 + new_next as i64 - next as i64) as u32;
    for i in files {
        let offset = u32_at(table, i * 12 + 4)?;
        put_u32(&mut out, table_at + i * 12 + 4, shift(offset));
    }
    put_u32(&mut out, entry + 8, data.len() as u32);
    let size = out.len() as u32;
    put_u32(&mut out, 0x0C, size);
    Ok(out)
}

// --- PSLB ---

/// a PSLB value; objects keep their keys in file order
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Object(Vec<(String, Value)>),
    Array(Vec<Value>),
    Str(String),
    Int(i32),
    /// the float's bits, so it rebuilds exactly
    Float(u32),
    Bool(bool),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match self {
            Value::Object(fields) => fields.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// sets key, adding it at the end when it is new
    pub fn set(&mut self, key: &str, value: Value) {
        if let Value::Object(fields) = self {
            match fields.iter_mut().find(|(k, _)| k == key) {
                Some((_, v)) => *v = value,
                None => fields.push((key.to_owned(), value)),
            }
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Value>> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Value>> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn object(fields: &[(&str, Value)]) -> Value {
        Value::Object(
            fields
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        )
    }

    /// every string in self with `from` replaced by `to`
    pub fn renamed(&self, from: &str, to: &str) -> Value {
        match self {
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), v.renamed(from, to)))
                    .collect(),
            ),
            Value::Array(items) => {
                Value::Array(items.iter().map(|v| v.renamed(from, to)).collect())
            }
            Value::Str(s) => Value::Str(s.replace(from, to)),
            other => other.clone(),
        }
    }
}

/// (the 16 byte header, the value)
pub fn pslb_read(d: &[u8]) -> Result<([u8; 16], Value), FsError> {
    if d.get(..4) != Some(b"PSLB") || d.len() < 16 {
        return Err(bad("not PSLB"));
    }
    fn value(d: &[u8], p: &mut usize, depth: u32) -> Result<Value, FsError> {
        if depth > 64 {
            return Err(bad("PSLB nests too deep"));
        }
        let kind = *d.get(*p).ok_or(bad("PSLB ends early"))?;
        *p += 1;
        let u32_next = |p: &mut usize| -> Result<u32, FsError> {
            let v = u32_at(d, *p)?;
            *p += 4;
            Ok(v)
        };
        let text = |p: &mut usize| -> Result<String, FsError> {
            let n = u32_at(d, *p)? as usize;
            let s = d
                .get(*p + 4..*p + 4 + n)
                .ok_or(bad("PSLB string outside the file"))?;
            *p += 4 + n;
            Ok(String::from_utf8_lossy(s).into_owned())
        };
        Ok(match kind {
            5 => {
                let n = u32_next(p)?;
                let mut fields = Vec::with_capacity(n.min(4096) as usize);
                for _ in 0..n {
                    let k = text(p)?;
                    fields.push((k, value(d, p, depth + 1)?));
                }
                Value::Object(fields)
            }
            6 => {
                let n = u32_next(p)?;
                let mut items = Vec::with_capacity(n.min(4096) as usize);
                for _ in 0..n {
                    items.push(value(d, p, depth + 1)?);
                }
                Value::Array(items)
            }
            1 => Value::Str(text(p)?),
            2 => Value::Int(u32_next(p)? as i32),
            3 => Value::Float(u32_next(p)?),
            4 => {
                let b = *d.get(*p).ok_or(bad("PSLB ends early"))?;
                *p += 1;
                Value::Bool(b != 0)
            }
            _ => return Err(bad("unknown PSLB type")),
        })
    }
    let mut p = 0x10;
    let v = value(d, &mut p, 0)?;
    if p != d.len() {
        return Err(bad("PSLB trailing bytes"));
    }
    Ok((d[..16].try_into().unwrap(), v))
}

pub fn pslb_write(head: &[u8; 16], v: &Value) -> Vec<u8> {
    fn text(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
    fn value(out: &mut Vec<u8>, v: &Value) {
        match v {
            Value::Object(fields) => {
                out.push(5);
                out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
                for (k, v) in fields {
                    text(out, k);
                    value(out, v);
                }
            }
            Value::Array(items) => {
                out.push(6);
                out.extend_from_slice(&(items.len() as u32).to_le_bytes());
                for v in items {
                    value(out, v);
                }
            }
            Value::Str(s) => {
                out.push(1);
                text(out, s);
            }
            Value::Int(i) => {
                out.push(2);
                out.extend_from_slice(&i.to_le_bytes());
            }
            Value::Float(bits) => {
                out.push(3);
                out.extend_from_slice(&bits.to_le_bytes());
            }
            Value::Bool(b) => out.extend_from_slice(&[4, *b as u8]),
        }
    }
    let mut out = head.to_vec();
    value(&mut out, v);
    out
}

// --- NODE_PATH_DATA ---

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub a: u32,
    pub flags: u32,
    /// into NodePaths::quads
    pub quad: u32,
    /// into NodePaths::extra
    pub extra: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NodePaths {
    pub head: [u8; 0x20],
    pub models: Vec<(String, Vec<Node>)>,
    pub quad_count: u32,
    pub quads: Vec<u8>,
    pub extra: Vec<u8>,
}

impl NodePaths {
    pub fn read(b: &[u8]) -> Result<NodePaths, FsError> {
        if b.get(..15) != Some(b"NODE_PATH_DATA_") || b.len() < 0x48 {
            return Err(bad("not NODE_PATH_DATA"));
        }
        let w = |i: usize| u32_at(b, 0x20 + i * 4).map(|v| v as usize);
        let (models_n, quad_count, models_at, quads_at, extra_at, strings_at) =
            (w(0)?, w(2)? as u32, w(5)?, w(7)?, w(8)?, w(9)?);
        if !(quads_at <= extra_at && extra_at <= strings_at && strings_at <= b.len()) {
            return Err(bad("NODE_PATH_DATA sections out of order"));
        }
        let mut models = vec![];
        for i in 0..models_n {
            let at = models_at + i * 12;
            let (name, count, nodes) = (
                u32_at(b, at)? as usize,
                u32_at(b, at + 4)? as usize,
                u32_at(b, at + 8)? as usize,
            );
            let mut rows = vec![];
            for k in 0..count {
                let n = nodes + k * 0x14;
                rows.push(Node {
                    name: c_str(b, u32_at(b, n)? as usize)?,
                    a: u32_at(b, n + 4)?,
                    flags: u32_at(b, n + 8)?,
                    quad: u32_at(b, n + 12)?.wrapping_sub(quads_at as u32),
                    extra: u32_at(b, n + 16)?.wrapping_sub(extra_at as u32),
                });
            }
            models.push((c_str(b, name)?, rows));
        }
        Ok(NodePaths {
            head: b[..0x20].try_into().unwrap(),
            models,
            quad_count,
            quads: b[quads_at..extra_at].to_vec(),
            extra: b[extra_at..strings_at].to_vec(),
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let nodes_n: usize = self.models.iter().map(|(_, rows)| rows.len()).sum();
        let models_at = 0x48;
        let nodes_at = models_at + self.models.len() * 12;
        let quads_at = nodes_at + nodes_n * 0x14;
        let extra_at = quads_at + self.quads.len();
        let strings_at = extra_at + self.extra.len();
        let mut strings = vec![];
        let mut text = |s: &str| {
            let o = strings_at + strings.len();
            strings.extend_from_slice(s.as_bytes());
            strings.push(0);
            strings.resize(strings.len().next_multiple_of(4), 0);
            o as u32
        };
        let mut model_table = vec![];
        let mut node_table = vec![];
        let mut at = nodes_at as u32;
        for (name, rows) in &self.models {
            for v in [text(name), rows.len() as u32, at] {
                model_table.extend_from_slice(&v.to_le_bytes());
            }
            for row in rows {
                for v in [
                    text(&row.name),
                    row.a,
                    row.flags,
                    row.quad.wrapping_add(quads_at as u32),
                    row.extra.wrapping_add(extra_at as u32),
                ] {
                    node_table.extend_from_slice(&v.to_le_bytes());
                }
                at += 0x14;
            }
        }
        let mut out = self.head.to_vec();
        for v in [
            self.models.len() as u32,
            nodes_n as u32,
            self.quad_count,
            strings.len() as u32,
            self.quads.len() as u32,
            models_at as u32,
            nodes_at as u32,
            quads_at as u32,
            extra_at as u32,
            strings_at as u32,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&model_table);
        out.extend_from_slice(&node_table);
        out.extend_from_slice(&self.quads);
        out.extend_from_slice(&self.extra);
        out.extend_from_slice(&strings);
        out
    }
}

// --- CGFX textures ---

/// the CGFX DICT nodes (reference bit, left, right) for names, root first
pub fn patricia(names: &[&str]) -> Vec<(u32, u16, u16)> {
    let longest = names.iter().map(|n| n.len()).max().unwrap_or(0);
    let bit = |name: Option<&[u8]>, b: u32| -> bool {
        match name {
            Some(n) if ((b >> 3) as usize) < n.len() => (n[(b >> 3) as usize] >> (b & 7)) & 1 != 0,
            _ => false,
        }
    };
    let mut nodes: Vec<(u32, usize, usize, Option<&[u8]>)> = vec![(u32::MAX, 0, 0, None)];
    for name in names.iter().map(|n| n.as_bytes()) {
        let mut b = (longest * 8) as u32 - 1;
        let (mut root, mut cur) = (0, nodes[0].1);
        while nodes[root].0 > nodes[cur].0 {
            root = cur;
            cur = if bit(Some(name), nodes[cur].0) {
                nodes[cur].2
            } else {
                nodes[cur].1
            };
        }
        while bit(nodes[cur].3, b) == bit(Some(name), b) {
            b -= 1;
        }
        let (mut root, mut cur) = (0, nodes[0].1);
        while nodes[root].0 > nodes[cur].0 && nodes[cur].0 > b {
            root = cur;
            cur = if bit(Some(name), nodes[cur].0) {
                nodes[cur].2
            } else {
                nodes[cur].1
            };
        }
        let n = nodes.len();
        let side = bit(Some(name), b);
        nodes.push((
            b,
            if side { cur } else { n },
            if side { n } else { cur },
            Some(name),
        ));
        if bit(Some(name), nodes[root].0) {
            nodes[root].2 = n;
        } else {
            nodes[root].1 = n;
        }
    }
    nodes
        .into_iter()
        .map(|(r, l, rr, _)| (r, l as u16, rr as u16))
        .collect()
}

/// a 2D image texture of a textures-only CGFX
#[derive(Debug, Clone, PartialEq)]
pub struct Texture {
    pub name: String,
    /// its TXOB, as the file has it
    pub txob: Vec<u8>,
    pub pixels: Vec<u8>,
}

const TXOB: usize = 0x5C;
const IMAGE_TEXTURE: u32 = 0x2000_0011;

impl Texture {
    pub fn width(&self) -> u32 {
        u32_at(&self.txob, 0x40).unwrap_or(0)
    }

    pub fn height(&self) -> u32 {
        u32_at(&self.txob, 0x3C).unwrap_or(0)
    }

    /// the PICA texture format (10 is L4)
    pub fn format(&self) -> u32 {
        u32_at(&self.txob, 0x34).unwrap_or(0)
    }
}

/// (revision, textures); a file holding anything but 2D image textures (a cube map) is refused
pub fn textures_read(c: &[u8]) -> Result<(u32, Vec<Texture>), FsError> {
    if c.get(..4) != Some(b"CGFX") {
        return Err(bad("not CGFX"));
    }
    let slot = u16_at(c, 6)? as usize + 16;
    let count = u32_at(c, slot)? as usize;
    let dict = (slot as i64 + 4 + i32_at(c, slot + 4)? as i64) as usize;
    if c.get(dict..dict + 4) != Some(b"DICT") {
        return Err(bad("no texture DICT"));
    }
    let mut out = vec![];
    for i in 1..=count {
        let e = dict + 0xC + i * 0x10;
        let name_at = (e as i64 + 8 + i32_at(c, e + 8)? as i64) as usize;
        let p = (e as i64 + 12 + i32_at(c, e + 12)? as i64) as usize;
        let txob = c.get(p..p + TXOB).ok_or(bad("TXOB outside the file"))?;
        if u32_at(txob, 0)? != IMAGE_TEXTURE {
            return Err(bad("only 2D image textures are rebuilt"));
        }
        let size = u32_at(txob, 0x44)? as usize;
        let pixels_at = (p as i64 + 0x48 + i32_at(txob, 0x48)? as i64) as usize;
        let pixels = c
            .get(pixels_at..pixels_at + size)
            .ok_or(bad("texture pixels outside the file"))?;
        out.push(Texture {
            name: c_str(c, name_at)?,
            txob: txob.to_vec(),
            pixels: pixels.to_vec(),
        });
    }
    Ok((u32_at(c, 8)?, out))
}

pub fn textures_write(revision: u32, texs: &[Texture]) -> Vec<u8> {
    let n = texs.len();
    let data = 0x14;
    let dict = data + 8 + 16 * 8;
    let tx = dict + 0xC + (n + 1) * 0x10;
    let strs = tx + n * TXOB;
    let mut names = vec![];
    let mut name_at = vec![];
    for t in texs {
        name_at.push(strs + names.len());
        names.extend_from_slice(t.name.as_bytes());
        names.push(0);
    }
    let imag = (strs + names.len() + 8).next_multiple_of(0x80) - 8;
    let mut pixels = vec![];
    let mut pixels_at = vec![];
    for t in texs {
        let pad = (imag + 8 + pixels.len()).next_multiple_of(0x80) - (imag + 8 + pixels.len());
        pixels.resize(pixels.len() + pad, 0);
        pixels_at.push(imag + 8 + pixels.len());
        pixels.extend_from_slice(&t.pixels);
    }
    let mut out = vec![0u8; imag];
    out[data..data + 4].copy_from_slice(b"DATA");
    put_u32(&mut out, data + 4, (imag - data) as u32);
    put_u32(&mut out, data + 16, n as u32);
    put_i32(&mut out, data + 20, dict as i64 - (data as i64 + 20));
    out[dict..dict + 4].copy_from_slice(b"DICT");
    put_u32(&mut out, dict + 4, (0xC + (n + 1) * 0x10) as u32);
    put_u32(&mut out, dict + 8, n as u32);
    let order: Vec<&str> = texs.iter().map(|t| t.name.as_str()).collect();
    for (i, (r, l, rr)) in patricia(&order).into_iter().enumerate() {
        let e = dict + 0xC + i * 0x10;
        put_u32(&mut out, e, r);
        out[e + 4..e + 6].copy_from_slice(&l.to_le_bytes());
        out[e + 6..e + 8].copy_from_slice(&rr.to_le_bytes());
        if i > 0 {
            put_i32(&mut out, e + 8, name_at[i - 1] as i64 - (e as i64 + 8));
            put_i32(
                &mut out,
                e + 12,
                (tx + (i - 1) * TXOB) as i64 - (e as i64 + 12),
            );
        }
    }
    for (i, t) in texs.iter().enumerate() {
        let p = tx + i * TXOB;
        let mut txob = t.txob.clone();
        put_i32(&mut txob, 0xC, name_at[i] as i64 - (p as i64 + 0xC));
        put_u32(&mut txob, 0x44, t.pixels.len() as u32);
        put_i32(&mut txob, 0x48, pixels_at[i] as i64 - (p as i64 + 0x48));
        out[p..p + TXOB].copy_from_slice(&txob);
    }
    out[strs..strs + names.len()].copy_from_slice(&names);
    out.extend_from_slice(b"IMAG");
    out.extend_from_slice(&((8 + pixels.len()) as u32).to_le_bytes());
    out.extend_from_slice(&pixels);
    let len = out.len() as u32;
    out[0..4].copy_from_slice(b"CGFX");
    out[4..6].copy_from_slice(&0xFEFFu16.to_le_bytes());
    out[6..8].copy_from_slice(&0x14u16.to_le_bytes());
    put_u32(&mut out, 8, revision);
    put_u32(&mut out, 12, len);
    put_u32(&mut out, 16, 2);
    out
}

// --- menus ---

/// one folder's files, (name, data) in archive order
pub type Files = Vec<(String, Vec<u8>)>;

/// model files (`mdl.arc`) numbered from this on are the top screen's
pub const TOP_FILES: u32 = 25;

/// a menu archive: parts (bin, bind, json, mdl...) in archive order, each its files
#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    pub parts: Vec<(String, Files)>,
}

impl Menu {
    /// from an LZ11 `.zrc`
    pub fn read(zrc: &[u8]) -> Result<Menu, FsError> {
        let mut parts = vec![];
        for (path, blob) in darc_read(&lz11_decompress(zrc)?)? {
            let file = path.rsplit('/').next().unwrap_or(&path);
            let part = file
                .strip_suffix(".arc")
                .ok_or(bad("menu part isn't an .arc"))?
                .to_owned();
            let files = darc_read(&blob)?
                .into_iter()
                .map(|(p, d)| (p.rsplit('/').next().unwrap_or(&p).to_owned(), d))
                .collect();
            parts.push((part, files));
        }
        Ok(Menu { parts })
    }

    /// the uncompressed outer darc
    pub fn darc(&self) -> Vec<u8> {
        let inner: Vec<(String, Vec<u8>)> = self
            .parts
            .iter()
            .map(|(part, files)| (format!("{part}.arc"), darc_write(part, files)))
            .collect();
        darc_write("menu", &inner)
    }

    /// an LZ11 `.zrc` the game reads
    pub fn zrc(&self) -> Vec<u8> {
        lz11_compress(&self.darc())
    }

    pub fn files(&self, part: &str) -> Option<&Files> {
        self.parts.iter().find(|(p, _)| p == part).map(|(_, f)| f)
    }

    pub fn files_mut(&mut self, part: &str) -> Option<&mut Files> {
        self.parts
            .iter_mut()
            .find(|(p, _)| p == part)
            .map(|(_, f)| f)
    }

    pub fn file(&self, part: &str, name: &str) -> Option<&Vec<u8>> {
        self.files(part)?
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d)
    }

    pub fn file_mut(&mut self, part: &str, name: &str) -> Option<&mut Vec<u8>> {
        self.files_mut(part)?
            .iter_mut()
            .find(|(n, _)| n == name)
            .map(|(_, d)| d)
    }
}

/// a body's name (`bodyName_`)
pub fn body_name(entry: &Value) -> Option<&str> {
    entry
        .get("params_")?
        .as_array()?
        .iter()
        .find_map(|p| p.get("bodyName_")?.as_str())
}

/// the model a body animates, from its first animation call's name
pub fn body_model(entry: &Value) -> Option<String> {
    for p in entry.get("params_")?.as_array()? {
        if let Some(Value::Object(funcs)) = p.get("funcs_") {
            for (_, calls) in funcs {
                for call in calls.as_array()? {
                    if let Some(name) = call.get("name0").and_then(Value::as_str) {
                        return Some(name.split("__").next().unwrap_or(name).to_owned());
                    }
                }
            }
        }
    }
    None
}

/// a Row copied from another of the same Screen
#[derive(Debug, Clone)]
pub struct RowCopy<'a> {
    /// the body to copy, such as `guide`
    pub source: &'a str,
    /// the new body's name
    pub name: &'a str,
    /// the copy's model name, as long as the source's
    pub model: &'a str,
    /// the copy's label atlas name, as long as the source's
    pub texture: &'a str,
    /// the hint's message label; None keeps the source's
    pub hint: Option<&'a str>,
    /// place the copy relative to this Row: 0 on the source, 1 on it
    pub toward: Option<(&'a str, f32)>,
    /// the copy's label atlas; None shares the one an earlier copy added by
    /// this name, else it is a copy of the source's
    pub atlas: Option<Vec<u8>>,
}

fn replace_all(hay: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut out = hay.to_vec();
    let mut i = 0;
    while i + from.len() <= out.len() {
        if &out[i..i + from.len()] == from {
            out[i..i + from.len()].copy_from_slice(to);
            i += from.len();
        } else {
            i += 1;
        }
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// blob with each float that differs from other's moved `by` times the
/// difference: two Rows of one Screen are the same model but for where they
/// stand (bone translations and animation keys). Where they also differ by
/// how their label sits in the frame (Control Configuration's and
/// Reticle/Camera's), that much smaller difference is not where they stand
/// and is left as blob has it, out of the places it is part of too.
pub fn moved(blob: &[u8], other: &[u8], by: f32) -> Vec<u8> {
    let mut out = blob.to_vec();
    if blob.len() != other.len() {
        return out;
    }
    let sane = |f: f32| f.is_finite() && f.abs() < 1000.0 && (f == 0.0 || f.abs() > 1e-6);
    let differing: Vec<(usize, f32, f32)> = (0..blob.len().saturating_sub(3))
        .step_by(4)
        .filter_map(|o| {
            let a = f32::from_le_bytes(blob[o..o + 4].try_into().unwrap());
            let b = f32::from_le_bytes(other[o..o + 4].try_into().unwrap());
            (a.to_bits() != b.to_bits() && sane(a) && sane(b)).then_some((o, a, b - a))
        })
        .collect();
    let step = differing.iter().fold(0.0f32, |most, d| most.max(d.2.abs()));
    let small: Vec<f32> = differing
        .iter()
        .map(|d| d.2.abs())
        .filter(|&d| d < step / 2.0)
        .collect();
    for (o, a, d) in differing {
        if d.abs() < step / 2.0 {
            continue;
        }
        let within = small.iter().any(|s| (d.abs() + s - step).abs() < 1e-3);
        let d = if within { step.copysign(d) } else { d };
        out[o..o + 4].copy_from_slice(&(a + by * d).to_le_bytes());
    }
    out
}

impl Menu {
    /// adds a hint for a name no body has, which the game finds by its hash
    pub fn add_hint(&mut self, name: &str, label: &str) -> Result<(), FsError> {
        let (head, mut root) = pslb_read(
            self.file("json", "00.json")
                .ok_or(bad("menu has no json"))?,
        )?;
        let help = root
            .get_mut("menuParams_")
            .and_then(Value::as_array_mut)
            .and_then(|entries| entries.first_mut())
            .and_then(|control| control.get_mut("params_"))
            .and_then(Value::as_array_mut)
            .and_then(|params| params.first_mut())
            .and_then(|params| params.get_mut("helpMes_"))
            .ok_or(bad("menu has no hints"))?;
        help.set(name, Value::object(&[("text_", Value::Str(label.to_owned()))]));
        *self.file_mut("json", "00.json").unwrap() = pslb_write(&head, &root);
        Ok(())
    }

    /// adds a copy of a Row: the body after the source in the cursor graph,
    /// its model drawing its own label atlas, and its node paths
    pub fn add_row(&mut self, row: &RowCopy) -> Result<(), FsError> {
        let (head, mut root) = pslb_read(
            self.file("json", "00.json")
                .ok_or(bad("menu has no json"))?,
        )?;
        let entries = root
            .get_mut("menuParams_")
            .and_then(Value::as_array_mut)
            .ok_or(bad("no menuParams_"))?;
        let src = entries
            .iter()
            .find(|e| body_name(e) == Some(row.source))
            .ok_or(bad("no such source body"))?
            .clone();
        let old_model = body_model(&src).ok_or(bad("the source body has no model"))?;
        if old_model.len() != row.model.len() {
            return Err(bad("the copy's model name must be as long as the source's"));
        }
        let toward_model = match row.toward {
            Some((body, by)) => {
                let entry = entries
                    .iter()
                    .find(|e| body_name(e) == Some(body))
                    .ok_or(bad("no such toward body"))?;
                Some((
                    body_model(entry).ok_or(bad("the toward body has no model"))?,
                    by,
                ))
            }
            None => None,
        };
        let mut entry = src.renamed(&old_model, row.model);
        if let Some(Value::Array(params)) = entry.get_mut("params_") {
            for p in params.iter_mut() {
                if p.get("bodyName_").is_some() {
                    p.set("bodyName_", Value::Str(row.name.to_owned()));
                }
            }
        }
        // Bodies, NODE_PATH models and model files go in one order, and a
        // file numbered TOP_FILES or more is a top-screen model: the copy
        // goes after the last model of its source's screen, at the same
        // place in all three.
        let nodes = NodePaths::read(
            self.file("bin", "00.bin")
                .ok_or(bad("menu has no node paths"))?,
        )?;
        let mdl = self.files("mdl").ok_or(bad("menu has no models"))?;
        let number = |model: &str| {
            let key = [model.as_bytes(), b"\0"].concat();
            mdl.iter()
                .find(|(_, d)| contains(d, &key))
                .and_then(|(n, _)| n.split('.').next()?.parse::<u32>().ok())
        };
        let numbers: Vec<Option<u32>> = nodes.models.iter().map(|(n, _)| number(n)).collect();
        let top = number(&old_model).ok_or(bad("no model for the source"))? >= TOP_FILES;
        let file_number = numbers
            .iter()
            .flatten()
            .filter(|&&n| (n >= TOP_FILES) == top)
            .max()
            .map_or(0, |n| n + 1);
        if mdl.iter().any(|(n, _)| {
            n.split('.').next().and_then(|n| n.parse::<u32>().ok()) == Some(file_number)
        }) || (!top && file_number >= TOP_FILES)
        {
            return Err(bad("no free model file on the source's screen"));
        }
        let at = numbers
            .iter()
            .rposition(|n| n.is_some_and(|n| n < file_number))
            .map_or(0, |i| i + 1);
        let entries = root
            .get_mut("menuParams_")
            .and_then(Value::as_array_mut)
            .ok_or(bad("no menuParams_"))?;
        entries.insert(1 + at, entry);

        let control = entries[0]
            .get_mut("params_")
            .and_then(Value::as_array_mut)
            .and_then(|p| p.first_mut())
            .ok_or(bad("no controller"))?;
        if let Some(help) = control.get_mut("helpMes_") {
            let hint = match row.hint {
                Some(label) => Some(Value::object(&[("text_", Value::Str(label.to_owned()))])),
                None => help.get(row.source).cloned(),
            };
            if let Some(hint) = hint {
                help.set(row.name, hint);
            }
        }
        if let Some(links) = control
            .get_mut("selectIconParams_")
            .and_then(Value::as_array_mut)
        {
            let mut below = None;
            for link in links.iter_mut() {
                if link.get("bodyName_").and_then(Value::as_str) == Some(row.source) {
                    below = link
                        .get("downBodyName_")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    link.set("downBodyName_", Value::Str(row.name.to_owned()));
                }
            }
            let mut new = Value::object(&[
                ("bodyName_", Value::Str(row.name.to_owned())),
                ("upBodyName_", Value::Str(row.source.to_owned())),
            ]);
            if let Some(below) = below {
                new.set("downBodyName_", Value::Str(below.clone()));
                for link in links.iter_mut() {
                    if link.get("bodyName_").and_then(Value::as_str) == Some(&below)
                        && link.get("upBodyName_").and_then(Value::as_str) == Some(row.source)
                    {
                        link.set("upBodyName_", Value::Str(row.name.to_owned()));
                    }
                }
            }
            links.push(new);
        }
        if let Some(pictures) = control
            .get_mut("UpperBgBodyParams_")
            .and_then(Value::as_array_mut)
        {
            if let Some(picture) = pictures
                .iter()
                .find(|p| p.get("bodyName_").and_then(Value::as_str) == Some(row.source))
                .cloned()
            {
                let mut copy = picture;
                copy.set("bodyName_", Value::Str(row.name.to_owned()));
                pictures.push(copy);
            }
        }
        let json = pslb_write(&head, &root);
        *self.file_mut("json", "00.json").unwrap() = json;

        let old_key = [old_model.as_bytes(), b"\0"].concat();
        let mdl = self.files("mdl").ok_or(bad("menu has no models"))?;
        let mut blob = mdl
            .iter()
            .find(|(_, d)| contains(d, &old_key))
            .ok_or(bad("no model for the source"))?
            .1
            .clone();
        let (revision, mut texs) = textures_read(
            self.file("bind", "00.bcres")
                .ok_or(bad("menu has no textures"))?,
        )?;
        let atlas = texs
            .iter()
            .find(|t| {
                t.name.ends_with("_Lang00000")
                    && contains(&blob, &[t.name.as_bytes(), b"\0"].concat())
            })
            .ok_or(bad("the source draws no label atlas"))?
            .clone();
        if atlas.name.len() != row.texture.len() {
            return Err(bad(
                "the copy's texture name must be as long as the source's atlas",
            ));
        }
        if let Some((toward, by)) = &toward_model {
            let key = [toward.as_bytes(), b"\0"].concat();
            let other = mdl
                .iter()
                .find(|(_, d)| contains(d, &key))
                .ok_or(bad("no model for the toward body"))?;
            blob = moved(
                &blob,
                &replace_all(&other.1, toward.as_bytes(), old_model.as_bytes()),
                *by,
            );
        }
        let clone = replace_all(
            &replace_all(&blob, old_model.as_bytes(), row.model.as_bytes()),
            atlas.name.as_bytes(),
            row.texture.as_bytes(),
        );
        let mdl = self.files_mut("mdl").unwrap();
        mdl.push((format!("{file_number:02}.bcres"), clone));
        mdl.sort_by(|a, b| a.0.cmp(&b.0));
        if row.atlas.is_some() || !texs.iter().any(|t| t.name == row.texture) {
            let mut copy = atlas;
            copy.name = row.texture.to_owned();
            if let Some(pixels) = &row.atlas {
                if pixels.len() != copy.pixels.len() {
                    return Err(bad("the label atlas is the wrong size"));
                }
                copy.pixels = pixels.clone();
            }
            // before the atlas copied, so that it and what follows it are
            // what lies past the copy's pixels
            let at = texs
                .iter()
                .position(|t| t.name.ends_with("_Lang00000"))
                .unwrap_or(texs.len());
            texs.insert(at, copy);
        }
        *self.file_mut("bind", "00.bcres").unwrap() = textures_write(revision, &texs);

        let mut nodes = nodes;
        let (_, rows) = nodes
            .models
            .iter()
            .find(|(n, _)| *n == old_model)
            .ok_or(bad("no node paths for the source"))?
            .clone();
        let rows = rows.into_iter().map(|mut r| {
            if r.name == old_model {
                r.name = row.model.to_owned();
            }
            r
        });
        nodes
            .models
            .insert(at, (row.model.to_owned(), rows.collect()));
        *self.file_mut("bin", "00.bin").unwrap() = nodes.write();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz11_store_reads_back() {
        for data in [
            vec![],
            vec![7],
            (0..5000u32)
                .map(|i| (i * 7 % 251) as u8)
                .collect::<Vec<_>>(),
        ] {
            assert_eq!(lz11_decompress(&lz11_store(&data)).unwrap(), data);
            assert_eq!(lz11_decompress(&lz11_compress(&data)).unwrap(), data);
        }
        // runs of every length class, and references at the window's edge
        let mut data: Vec<u8> = (0..70_000u32).map(|i| (i / 3 % 7) as u8).collect();
        data.extend((0..9000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8));
        data.extend(std::iter::repeat(9).take(0x10200));
        data.extend_from_within(70_000..74_200);
        let packed = lz11_compress(&data);
        assert!(packed.len() < data.len() / 4, "{}", packed.len());
        assert_eq!(lz11_decompress(&packed).unwrap(), data);
        // a back reference: "ab" then 4 more from 2 back
        assert_eq!(
            lz11_decompress(&[0x11, 6, 0, 0, 0x20, b'a', b'b', 0x30, 0x01]).unwrap(),
            b"ababab"
        );
    }

    #[test]
    fn darc_reads_back() {
        let files = vec![
            ("00.bcres".to_owned(), vec![1; 100]),
            ("01.bcres".to_owned(), vec![2]),
            ("40.bcres".to_owned(), vec![]),
        ];
        let blob = darc_write("mdl", &files);
        let back = darc_read(&blob).unwrap();
        assert_eq!(
            back,
            files
                .iter()
                .map(|(n, d)| (format!("mdl/{n}"), d.clone()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_copy_moves_whole_whatever_else_differs() {
        let floats = |f: &[f32]| f.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
        // a frame, its key, the label's place in it, the label's place in
        // all and a corner of the label
        let a = floats(&[1.6, -1.6, 0.0, -1.6, 1.69, 9.0]);
        let b = floats(&[7.6, -7.6, -0.4, -7.2, 2.0, 9.0]);
        let out = moved(&a, &b, -3.0);
        let out: Vec<f32> = out.chunks_exact(4).map(|f| f32::from_le_bytes(f.try_into().unwrap())).collect();
        for (got, want) in out.iter().zip([-16.4, 16.4, 0.0, 16.4, 1.69, 9.0]) {
            assert!((got - want).abs() < 1e-3, "{got} for {want}");
        }
        // Rows, whose differences are of one size, as ever
        let out = moved(&floats(&[0.0, 1.0]), &floats(&[-4.8, 6.333]), -2.0);
        assert_eq!(out, floats(&[0.0 + -2.0 * -4.8, 1.0 + -2.0 * (6.333 - 1.0)]));
    }

    #[test]
    fn a_replaced_darc_file_reads_back_with_the_others_unmoved() {
        let files = vec![
            ("00.bin".to_owned(), vec![1; 100]),
            ("03.bin".to_owned(), vec![2; 5]),
            ("04.bin".to_owned(), vec![3; 7]),
        ];
        let blob = darc_write("resident", &files);
        for size in [300, 3, 0x80] {
            let replaced = darc_replace(&blob, "resident/03.bin", &vec![9; size]).unwrap();
            let back = darc_read(&replaced).unwrap();
            assert_eq!(back[0], files.iter().map(|(n, d)| (format!("resident/{n}"), d.clone())).next().unwrap());
            assert_eq!(back[1], ("resident/03.bin".to_owned(), vec![9; size]));
            assert_eq!(back[2], ("resident/04.bin".to_owned(), vec![3; 7]));
            assert_eq!(u32_at(&replaced, 0x0C).unwrap() as usize, replaced.len());
            // the archive grows by whole 0x80s, none while the file fits
            // its old room (5 bytes, padded to 0x80)
            let grown = replaced.len() as i64 - blob.len() as i64;
            assert_eq!(grown, size.next_multiple_of(0x80) as i64 - 0x80, "{size}");
        }
        assert!(darc_replace(&blob, "resident/99.bin", &[]).is_err());
    }

    #[test]
    fn pslb_reads_back() {
        let v = Value::object(&[
            ("menuID_", Value::Str("MENUID_X".into())),
            (
                "list",
                Value::Array(vec![
                    Value::Int(-2),
                    Value::Float(0x3F80_0000),
                    Value::Bool(true),
                    Value::object(&[("a", Value::Str("b".into()))]),
                ]),
            ),
        ]);
        let head = *b"PSLB\x01\0\0\0\x01\0\0\0xr\x02\0";
        let blob = pslb_write(&head, &v);
        assert_eq!(pslb_read(&blob).unwrap(), (head, v));
    }

    /// walks a DICT the way the game does
    fn lookup(nodes: &[(u32, u16, u16)], names: &[&str], name: &str) -> Option<usize> {
        let bit = |b: u32| {
            name.as_bytes()
                .get((b >> 3) as usize)
                .is_some_and(|c| (c >> (b & 7)) & 1 != 0)
        };
        let (mut prev, mut cur) = (0usize, nodes[0].1 as usize);
        while nodes[cur].0 < nodes[prev].0 {
            prev = cur;
            cur = if bit(nodes[cur].0) {
                nodes[cur].2 as usize
            } else {
                nodes[cur].1 as usize
            };
        }
        (cur != 0 && names[cur - 1] == name).then_some(cur)
    }

    #[test]
    fn patricia_finds_every_name() {
        let names = [
            "MenCmnBack0002",
            "MenCmnBg03",
            "MenOptionSousaBt_Lang00000",
            "MenOptionPcRow000000000000",
            "stone",
            "stoneR",
        ];
        let nodes = patricia(&names);
        for (i, name) in names.iter().enumerate() {
            assert_eq!(lookup(&nodes, &names, name), Some(i + 1));
        }
        assert_eq!(lookup(&nodes, &names, "missing"), None);
    }

    #[test]
    fn textures_read_back() {
        let mut txob = vec![0u8; TXOB];
        put_u32(&mut txob, 0, IMAGE_TEXTURE);
        let texs = vec![
            Texture {
                name: "one".into(),
                txob: txob.clone(),
                pixels: vec![1; 0x100],
            },
            Texture {
                name: "two".into(),
                txob,
                pixels: vec![2; 0x80],
            },
        ];
        let blob = textures_write(0x0500_0000, &texs);
        let (revision, back) = textures_read(&blob).unwrap();
        assert_eq!(revision, 0x0500_0000);
        assert_eq!(
            back.iter()
                .map(|t| (&t.name, &t.pixels))
                .collect::<Vec<_>>(),
            texs.iter()
                .map(|t| (&t.name, &t.pixels))
                .collect::<Vec<_>>()
        );
        assert_eq!(textures_write(revision, &back), blob);
    }

    #[test]
    fn node_paths_read_back() {
        let paths = NodePaths {
            head: *b"NODE_PATH_DATA_\x000.0.1-BETA\0\xfe\xfe\xfe\xfe\xfe",
            models: vec![
                (
                    "ModelA".into(),
                    vec![
                        Node {
                            name: "ModelA".into(),
                            a: 0,
                            flags: 0,
                            quad: 0,
                            extra: 0,
                        },
                        Node {
                            name: "NN_B0001".into(),
                            a: 0,
                            flags: 4,
                            quad: 0x30,
                            extra: 0,
                        },
                    ],
                ),
                (
                    "ModelB".into(),
                    vec![Node {
                        name: "ModelB".into(),
                        a: 2,
                        flags: 0,
                        quad: 0,
                        extra: 0x34,
                    }],
                ),
            ],
            quad_count: 4,
            quads: vec![0; 0x60],
            extra: vec![0; 0x68],
        };
        let blob = paths.write();
        assert_eq!(NodePaths::read(&blob).unwrap(), paths);
    }

    /// KIU_MENU_DIR: a folder of the dump's `us/menu/*.zrc`; every archive
    /// rebuilds byte for byte, and a Row copies into Controls
    #[test]
    fn the_dumps_menus_rebuild() {
        let Some(dir) = std::env::var_os("KIU_MENU_DIR") else {
            return;
        };
        let mut seen = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "zrc") {
                continue;
            }
            let zrc = std::fs::read(&path).unwrap();
            let Ok(menu) = Menu::read(&zrc) else { continue };
            seen += 1;
            assert_eq!(menu.darc(), lz11_decompress(&zrc).unwrap(), "{path:?} darc");
            if let Some(json) = menu.file("json", "00.json") {
                let (head, v) = pslb_read(json).unwrap();
                assert_eq!(&pslb_write(&head, &v), json, "{path:?} json");
            }
            if let Some(bin) = menu
                .file("bin", "00.bin")
                .filter(|b| b.starts_with(b"NODE_PATH"))
            {
                assert_eq!(&NodePaths::read(bin).unwrap().write(), bin, "{path:?} bin");
            }
            if let Some(bind) = menu.file("bind", "00.bcres") {
                if let Ok((revision, texs)) = textures_read(bind) {
                    assert_eq!(&textures_write(revision, &texs), bind, "{path:?} bind");
                }
            }
        }
        assert!(seen > 60);
        let mut controls =
            Menu::read(&std::fs::read(std::path::Path::new(&dir).join("190.zrc")).unwrap())
                .unwrap();
        controls
            .add_row(&RowCopy {
                source: "guide",
                name: "pcrow",
                model: "MenOptionControlBt0010",
                texture: "MenOptionPcRow000000000000",
                hint: Some("Opt_ctl__015"),
                toward: Some(("auto", 4.0 / 3.0)),
                atlas: None,
            })
            .unwrap();
        let again = Menu::read(&controls.zrc()).unwrap();
        let (_, root) = pslb_read(again.file("json", "00.json").unwrap()).unwrap();
        // bodies, node paths and model files keep one order: the copy is
        // the bottom screen's last, before the top screen's first
        let bodies: Vec<_> = root
            .get("menuParams_")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .map(|e| body_name(e).unwrap().to_owned())
            .collect();
        assert_eq!(bodies[9..12], ["lead", "pcrow", "UpBg"]);
        let models: Vec<_> = NodePaths::read(again.file("bin", "00.bin").unwrap())
            .unwrap()
            .models
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(
            models[9..12],
            [
                "MenOptionControlBt0008",
                "MenOptionControlBt0010",
                "MenOptionControlUp0000"
            ]
        );
        let files: Vec<_> = again
            .files("mdl")
            .unwrap()
            .iter()
            .map(|(n, _)| n.clone())
            .collect();
        assert_eq!(files[11..14], ["11.bcres", "12.bcres", "25.bcres"]);
        assert!(textures_read(again.file("bind", "00.bcres").unwrap())
            .unwrap()
            .1
            .iter()
            .any(|t| t.name == "MenOptionPcRow000000000000"));
    }
}
