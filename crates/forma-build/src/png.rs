//! Minimal PNG reader for reference images (hand-rolled, like the PNG writer in `forma-core`).
//!
//! Reads non-interlaced gray, RGB, palette, gray+alpha and RGBA images at any legal bit depth
//! into RGBA8. Checksums are not verified.

/// A decoded image: RGBA, 8 bits per channel, row-major from the top-left.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

/// Largest width or height accepted, so a hostile header cannot ask for gigabytes.
const MAX_SIDE: usize = 16384;

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    cnt: u32,
}

impl BitReader<'_> {
    fn bit(&mut self) -> Result<u32, String> {
        if self.cnt == 0 {
            self.buf = *self.data.get(self.pos).ok_or("PNG: compressed data ends early")? as u32;
            self.pos += 1;
            self.cnt = 8;
        }
        let v = self.buf & 1;
        self.buf >>= 1;
        self.cnt -= 1;
        Ok(v)
    }

    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0;
        for i in 0..n {
            v |= self.bit()? << i;
        }
        Ok(v)
    }
}

/// Canonical Huffman code, decoded one bit at a time.
struct Huffman {
    count: [u16; 16],
    symbol: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut count = [0u16; 16];
        for &l in lengths {
            count[l as usize] += 1;
        }
        count[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + count[i - 1];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        Huffman { count, symbol }
    }

    fn decode(&self, br: &mut BitReader) -> Result<usize, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= br.bit()? as i32;
            let count = self.count[len] as i32;
            if code - count < first {
                return self.symbol.get((index + code - first) as usize).map(|s| *s as usize).ok_or_else(|| "PNG: bad Huffman code".to_string());
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("PNG: bad Huffman code".into())
    }
}

/// Inflate a raw DEFLATE stream that must not grow past `limit` bytes.
fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    const LBASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    const LEXT: [u32; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    const DBASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289,
        16385, 24577,
    ];
    const DEXT: [u32; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
    const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

    let mut br = BitReader { data, pos: 0, buf: 0, cnt: 0 };
    let mut out: Vec<u8> = Vec::with_capacity(limit.min(1 << 26));
    loop {
        let last = br.bit()?;
        let kind = br.bits(2)?;
        let (lit, dist) = match kind {
            0 => {
                br.cnt = 0;
                let head = data.get(br.pos..br.pos + 4).ok_or("PNG: compressed data ends early")?;
                let len = u16::from_le_bytes([head[0], head[1]]) as usize;
                let body = data.get(br.pos + 4..br.pos + 4 + len).ok_or("PNG: compressed data ends early")?;
                if out.len() + len > limit {
                    return Err("PNG: more pixel data than the header declares".into());
                }
                out.extend_from_slice(body);
                br.pos += 4 + len;
                if last == 1 {
                    break;
                }
                continue;
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                (Huffman::new(&l), Huffman::new(&[5u8; 30]))
            }
            2 => {
                let hlit = br.bits(5)? as usize + 257;
                let hdist = br.bits(5)? as usize + 1;
                let hclen = br.bits(4)? as usize + 4;
                let mut cl = [0u8; 19];
                for &o in ORDER.iter().take(hclen) {
                    cl[o] = br.bits(3)? as u8;
                }
                let clh = Huffman::new(&cl);
                let mut lens: Vec<u8> = Vec::with_capacity(hlit + hdist);
                while lens.len() < hlit + hdist {
                    let (val, rep) = match clh.decode(&mut br)? {
                        s @ 0..=15 => (s as u8, 1),
                        16 => (*lens.last().ok_or("PNG: bad code lengths")?, 3 + br.bits(2)? as usize),
                        17 => (0, 3 + br.bits(3)? as usize),
                        _ => (0, 11 + br.bits(7)? as usize),
                    };
                    lens.extend(std::iter::repeat_n(val, rep));
                }
                if lens.len() != hlit + hdist {
                    return Err("PNG: bad code lengths".into());
                }
                (Huffman::new(&lens[..hlit]), Huffman::new(&lens[hlit..]))
            }
            _ => return Err("PNG: bad DEFLATE block".into()),
        };
        loop {
            let sym = lit.decode(&mut br)?;
            if sym < 256 {
                out.push(sym as u8);
            } else if sym == 256 {
                break;
            } else {
                let i = sym - 257;
                if i >= 29 {
                    return Err("PNG: bad length code".into());
                }
                let len = LBASE[i] as usize + br.bits(LEXT[i])? as usize;
                let d = dist.decode(&mut br)?;
                if d >= 30 {
                    return Err("PNG: bad distance code".into());
                }
                let back = DBASE[d] as usize + br.bits(DEXT[d])? as usize;
                if back > out.len() {
                    return Err("PNG: bad back-reference".into());
                }
                let start = out.len() - back;
                for k in 0..len {
                    out.push(out[start + k]);
                }
            }
            if out.len() > limit {
                return Err("PNG: more pixel data than the header declares".into());
            }
        }
        if last == 1 {
            break;
        }
    }
    Ok(out)
}

/// Decode a PNG file into RGBA8.
pub fn decode(bytes: &[u8]) -> Result<Image, String> {
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("not a PNG file".into());
    }
    let mut ihdr: Option<&[u8]> = None;
    let (mut plte, mut trns): (&[u8], &[u8]) = (&[], &[]);
    let mut idat: Vec<u8> = Vec::new();
    let mut pos = 8;
    while pos + 8 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
        let body = bytes.get(pos + 8..pos + 8 + len).ok_or("PNG: truncated chunk")?;
        match &bytes[pos + 4..pos + 8] {
            b"IHDR" => ihdr = Some(body),
            b"PLTE" => plte = body,
            b"tRNS" => trns = body,
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    let ihdr = ihdr.filter(|h| h.len() >= 13).ok_or("PNG: missing header")?;
    let w = u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]) as usize;
    let h = u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]]) as usize;
    let (depth, ctype, interlace) = (ihdr[8] as usize, ihdr[9], ihdr[12]);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return Err(format!("PNG: unsupported size {w}x{h}"));
    }
    if interlace != 0 {
        return Err("PNG: interlaced images are not supported; save it without interlacing".into());
    }
    let channels = match ctype {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return Err(format!("PNG: unknown colour type {ctype}")),
    };
    let depth_ok = match ctype {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        _ => matches!(depth, 8 | 16),
    };
    if !depth_ok {
        return Err(format!("PNG: bit depth {depth} is not valid for colour type {ctype}"));
    }
    let stride = (w * channels * depth).div_ceil(8);
    let bpp = (channels * depth / 8).max(1);
    if idat.len() < 2 {
        return Err("PNG: no image data".into());
    }
    let mut raw = inflate(&idat[2..], h * (stride + 1))?;
    if raw.len() != h * (stride + 1) {
        return Err("PNG: image data is shorter than the header declares".into());
    }

    // Undo the per-row filters in place.
    for y in 0..h {
        let row = y * (stride + 1);
        let filter = raw[row];
        for i in 0..stride {
            let a = if i >= bpp { raw[row + 1 + i - bpp] as i32 } else { 0 };
            let b = if y > 0 { raw[row - stride + i] as i32 } else { 0 };
            let c = if y > 0 && i >= bpp { raw[row - stride + i - bpp] as i32 } else { 0 };
            let pred = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                f => return Err(format!("PNG: unknown row filter {f}")),
            };
            raw[row + 1 + i] = raw[row + 1 + i].wrapping_add(pred as u8);
        }
    }

    let mut rgba = vec![255u8; w * h * 4];
    for y in 0..h {
        let row = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        // Sample `i` of the row as stored (palette index) and scaled to 8 bits.
        let sample = |i: usize| -> (usize, u8) {
            match depth {
                8 => (row[i] as usize, row[i]),
                16 => (row[2 * i] as usize, row[2 * i]),
                d => {
                    let v = ((row[i * d / 8] >> (8 - d - (i * d) % 8)) as usize) & ((1 << d) - 1);
                    (v, (v * 255 / ((1 << d) - 1)) as u8)
                }
            }
        };
        for x in 0..w {
            let o = (y * w + x) * 4;
            match ctype {
                0 => rgba[o..o + 3].fill(sample(x).1),
                2 => (0..3).for_each(|k| rgba[o + k] = sample(3 * x + k).1),
                3 => {
                    let idx = sample(x).0;
                    let rgb = plte.get(idx * 3..idx * 3 + 3).ok_or("PNG: palette index out of range")?;
                    rgba[o..o + 3].copy_from_slice(rgb);
                    rgba[o + 3] = trns.get(idx).copied().unwrap_or(255);
                }
                4 => {
                    rgba[o..o + 3].fill(sample(2 * x).1);
                    rgba[o + 3] = sample(2 * x + 1).1;
                }
                _ => (0..4).for_each(|k| rgba[o + k] = sample(4 * x + k).1),
            }
        }
    }
    Ok(Image { w, h, rgba })
}
