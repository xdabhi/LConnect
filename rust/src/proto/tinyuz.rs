//! Encoder (and reference decoder) for the tinyuz stream format.
//!
//! Lian Li's wireless receivers and the HydroShift II firmware decompress RGB
//! animation uploads with tinyuz (https://github.com/sisong/tinyuz, MIT). This
//! writes a stream the upstream decoder accepts; the match finder is simpler
//! than upstream's, so output can differ byte-wise but decodes to the same data.
//!
//! Stream layout: dict_size (4 bytes LE), codes (type bits packed LSB-first into
//! bytes inserted where the decoder first needs them), ctrl(streamEnd).

use std::collections::HashMap;

const DICT_SIZE_SAVED_BYTES: usize = 4;
const MIN_LITERAL_LEN: usize = 15;
const MIN_DICT_MATCH_LEN: usize = 2;
const MAX_TYPE_BIT_COUNT: u32 = 8;
const BIG_POS_FOR_LEN: usize = (1 << 11) + (1 << 9) + (1 << 7) - 1;

const CODE_TYPE_DICT: u32 = 0;
const CODE_TYPE_DATA: u32 = 1;
const CTRL_LITERAL_LINE: usize = 1;
const CTRL_CLIP_END: usize = 2;
const CTRL_STREAM_END: usize = 3;

const DICT_LEN_PACK_BIT: u32 = 1;
const DICT_POS_LEN_PACK_BIT: u32 = 2;

const MAX_SAVE_LENGTH: usize = 1024 * 64 - 1;
pub const DEFAULT_DICT_SIZE: usize = 4096;

struct Coder {
    code: Vec<u8>,
    types_index: usize,
    type_count: u32,
    have_data_back: bool,
    dict_pos_back: usize,
    dict_size_max: usize,
}

impl Coder {
    fn new() -> Self {
        Coder { code: vec![], types_index: 0, type_count: 0, have_data_back: false, dict_pos_back: 1, dict_size_max: 1 }
    }

    fn out_type(&mut self, bit: u32) {
        if self.type_count == 0 {
            self.types_index = self.code.len();
            self.code.push(0);
        }
        self.code[self.types_index] |= ((bit & 1) << self.type_count) as u8;
        self.type_count += 1;
        if self.type_count == MAX_TYPE_BIT_COUNT {
            self.type_count = 0;
        }
    }

    fn out_len(&mut self, v: usize, pack_bit: u32) {
        let mut count: u32 = 1;
        let mut rest = v;
        loop {
            let m = 1usize << (count * pack_bit);
            if rest < m {
                break;
            }
            rest -= m;
            count += 1;
        }
        let v = rest;
        let mut c = count;
        while c > 0 {
            c -= 1;
            for i in 0..pack_bit {
                self.out_type(((v >> (c * pack_bit + i)) & 1) as u32);
            }
            self.out_type(if c > 0 { 1 } else { 0 });
        }
    }

    fn out_dict_pos(&mut self, mut pos: usize) {
        let is_out_len = pos >= (1 << 7);
        if is_out_len {
            pos -= 1 << 7;
        }
        self.code.push(((pos & 0x7F) as u8) | if is_out_len { 0x80 } else { 0 });
        if is_out_len {
            self.out_len(pos >> 7, DICT_POS_LEN_PACK_BIT);
        }
    }

    fn out_dict_size(&mut self, mut size: usize) {
        for _ in 0..DICT_SIZE_SAVED_BYTES {
            self.code.push((size & 0xFF) as u8);
            size >>= 8;
        }
    }

    fn out_ctrl(&mut self, ctrl: usize) {
        self.out_type(CODE_TYPE_DICT);
        self.out_len(ctrl, DICT_LEN_PACK_BIT);
        if self.have_data_back {
            self.out_type(0);
        }
        self.out_dict_pos(0);
    }

    fn out_data(&mut self, data: &[u8]) {
        let n = data.len();
        if n >= MIN_LITERAL_LEN {
            self.out_ctrl(CTRL_LITERAL_LINE);
            self.out_len(n - MIN_LITERAL_LEN, DICT_POS_LEN_PACK_BIT);
            self.code.extend_from_slice(data);
        } else {
            for &b in data {
                self.out_type(CODE_TYPE_DATA);
                self.code.push(b);
            }
        }
        self.have_data_back = true;
    }

    /// Emit a back reference; `distance` >= 1 bytes back.
    fn out_dict(&mut self, match_len: usize, distance: usize) {
        self.out_type(CODE_TYPE_DICT);
        let saved_pos = distance;
        if saved_pos > self.dict_size_max {
            self.dict_size_max = saved_pos;
        }
        let same = saved_pos == self.dict_pos_back && self.have_data_back;
        let mut length = match_len - MIN_DICT_MATCH_LEN;
        if !same && saved_pos > BIG_POS_FOR_LEN {
            debug_assert!(match_len > MIN_DICT_MATCH_LEN);
            length -= 1;
        }
        self.out_len(length, DICT_LEN_PACK_BIT);
        if self.have_data_back {
            self.out_type(same as u32);
        }
        if !same {
            self.out_dict_pos(saved_pos);
        }
        self.have_data_back = false;
        self.dict_pos_back = saved_pos;
    }

    fn out_stream_end(&mut self) {
        self.out_ctrl(CTRL_STREAM_END);
        self.type_count = 0;
        self.dict_pos_back = 1;
        self.have_data_back = false;
    }
}

fn emit_literals(coder: &mut Coder, data: &[u8], mut start: usize, end: usize) {
    while start < end {
        let chunk = (end - start).min(MAX_SAVE_LENGTH);
        coder.out_data(&data[start..start + chunk]);
        start += chunk;
    }
}

/// Compress `data` into a tinyuz stream.
pub fn compress(data: &[u8]) -> Vec<u8> {
    compress_with(data, DEFAULT_DICT_SIZE)
}

pub fn compress_with(data: &[u8], dict_size: usize) -> Vec<u8> {
    assert!(!data.is_empty(), "tinyuz: cannot compress empty input");
    let n = data.len();
    let mut coder = Coder::new();
    coder.out_dict_size(dict_size);
    let max_dist = dict_size - 1;
    let mut chains: HashMap<[u8; 3], Vec<usize>> = HashMap::new();
    const MAX_CHAIN: usize = 48;

    let insert = |chains: &mut HashMap<[u8; 3], Vec<usize>>, pos: usize| {
        if pos + 3 <= n {
            let key = [data[pos], data[pos + 1], data[pos + 2]];
            let lst = chains.entry(key).or_default();
            lst.push(pos);
            if lst.len() > 256 {
                lst.drain(..128);
            }
        }
    };

    let mut literal_start = 0;
    let mut i = 0;
    while i < n {
        let mut best_len = 0;
        let mut best_dist = 0;
        if i + 3 <= n {
            let key = [data[i], data[i + 1], data[i + 2]];
            if let Some(cands) = chains.get(&key) {
                let limit = (n - i).min(MAX_SAVE_LENGTH);
                let mut checked = 0;
                for &p in cands.iter().rev() {
                    let dist = i - p;
                    if dist > max_dist {
                        break;
                    }
                    // extend match (overlap allowed: decoder copies byte by byte)
                    let mut length = 3;
                    while length < limit && data[p + length] == data[i + length] {
                        length += 1;
                    }
                    if length > best_len || (length == best_len && dist < best_dist) {
                        best_len = length;
                        best_dist = dist;
                        if length == limit {
                            break;
                        }
                    }
                    checked += 1;
                    if checked >= MAX_CHAIN {
                        break;
                    }
                }
            }
            // cheap repeat-offset check (same distance as previous match)
            let rep = coder.dict_pos_back;
            if (coder.have_data_back || literal_start < i) && rep <= i && rep <= max_dist {
                let mut length = 0;
                let limit = (n - i).min(MAX_SAVE_LENGTH);
                while length < limit && data[i - rep + length] == data[i + length] {
                    length += 1;
                }
                if length >= 3 && length + 1 >= best_len {
                    best_len = length;
                    best_dist = rep;
                }
            }
        }
        if best_len >= 3 {
            if literal_start < i {
                emit_literals(&mut coder, data, literal_start, i);
            }
            coder.out_dict(best_len, best_dist);
            let end = i + best_len;
            // index a bounded number of positions inside long matches
            let step = if best_len < 64 { 1 } else { (best_len / 32).max(1) };
            let mut j = i;
            while j < end {
                insert(&mut chains, j);
                j += step;
            }
            i = end;
            literal_start = i;
        } else {
            insert(&mut chains, i);
            i += 1;
        }
    }
    if literal_start < n {
        emit_literals(&mut coder, data, literal_start, n);
    }
    coder.out_stream_end();
    // Like the upstream encoder, record the largest distance actually used so
    // the decoder allocates the smallest possible dictionary.
    let used = coder.dict_size_max.min(dict_size) as u32;
    coder.code[0..4].copy_from_slice(&used.to_le_bytes());
    coder.code
}

/// Reference decoder (port of tuz_decompress_mem), used for self-tests.
pub fn decompress(code: &[u8]) -> Result<Vec<u8>, String> {
    struct R<'a> {
        code: &'a [u8],
        pos: usize,
        types: u32,
        type_count: u32,
    }
    impl R<'_> {
        fn lowbits(&mut self, mut bit_count: u32) -> Result<u32, String> {
            let count = self.type_count;
            let result = self.types;
            if count >= bit_count {
                self.type_count = count - bit_count;
                self.types = result >> bit_count;
                return Ok(result);
            }
            let v = *self.code.get(self.pos).ok_or("truncated stream")? as u32;
            self.pos += 1;
            bit_count -= count;
            self.type_count = MAX_TYPE_BIT_COUNT - bit_count;
            self.types = v >> bit_count;
            Ok((result | (v << count)) & 0xFF)
        }
        fn unpack_len(&mut self, read_bit: u32) -> Result<usize, String> {
            let mut v: usize = 0;
            loop {
                let low = self.lowbits(read_bit)? as usize;
                v = (v << (read_bit - 1)) + (low & ((1 << (read_bit - 1)) - 1));
                if low & (1 << (read_bit - 1)) == 0 {
                    return Ok(v);
                }
                v += 1;
            }
        }
        fn byte(&mut self) -> Result<u8, String> {
            let b = *self.code.get(self.pos).ok_or("truncated stream")?;
            self.pos += 1;
            Ok(b)
        }
    }
    let mut r = R { code, pos: DICT_SIZE_SAVED_BYTES, types: 0, type_count: 0 };
    let mut out: Vec<u8> = vec![];
    let mut dict_pos_back = 1usize;
    let mut have_data_back = false;
    loop {
        if r.lowbits(1)? & 1 == CODE_TYPE_DICT {
            let mut saved_len = r.unpack_len(2)?;
            let saved_pos;
            if have_data_back && (r.lowbits(1)? & 1) != 0 {
                saved_pos = dict_pos_back;
            } else {
                let mut p = r.byte()? as usize;
                if p >= (1 << 7) {
                    p = ((p & 0x7F) | (r.unpack_len(3)? << 7)) + (1 << 7);
                }
                if p > BIG_POS_FOR_LEN {
                    saved_len += 1;
                }
                saved_pos = p;
            }
            have_data_back = false;
            if saved_pos != 0 {
                let length = saved_len + MIN_DICT_MATCH_LEN;
                dict_pos_back = saved_pos;
                if saved_pos > out.len() {
                    return Err("dict pos error".into());
                }
                let start = out.len() - saved_pos;
                for k in 0..length {
                    let b = out[start + k];
                    out.push(b);
                }
            } else {
                if saved_len == CTRL_LITERAL_LINE {
                    let length = r.unpack_len(3)? + MIN_LITERAL_LEN;
                    if r.pos + length > code.len() {
                        return Err("truncated literal line".into());
                    }
                    out.extend_from_slice(&code[r.pos..r.pos + length]);
                    r.pos += length;
                    have_data_back = true;
                    continue;
                }
                dict_pos_back = 1;
                r.type_count = 0;
                if saved_len == CTRL_CLIP_END {
                    continue;
                }
                if saved_len == CTRL_STREAM_END {
                    return Ok(out);
                }
                return Err("unknown ctrl type".into());
            }
        } else {
            have_data_back = true;
            out.push(r.byte()?);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn matches_reference_encoder_output() {
        let data: Vec<u8> = [255u8, 0, 0].repeat(96);
        assert_eq!(hex(&compress(&data)), "03000000a7ff0000fe86030100");
    }

    #[test]
    fn roundtrip() {
        let mut seed: u64 = 1;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..40 {
            let n = (rnd() % 6000 + 1) as usize;
            let alphabet = rnd() % 12 + 1;
            let data: Vec<u8> = (0..n).map(|_| (rnd() % alphabet) as u8).collect();
            assert_eq!(decompress(&compress(&data)).unwrap(), data);
        }
        let data: Vec<u8> = (0..3000).map(|_| rnd() as u8).collect();
        assert_eq!(decompress(&compress(&data)).unwrap(), data);
    }
}
