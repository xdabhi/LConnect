"""Pure-Python encoder (and reference decoder) for the tinyuz stream format.

Lian Li's wireless receivers and the HydroShift II firmware decompress RGB
animation uploads with tinyuz (https://github.com/sisong/tinyuz, MIT).
This module writes a bit-exact compatible stream so no C/C++ toolchain is
needed at install time. The output is not byte-identical to the upstream
encoder (the match finder is simpler), but it decodes to the same data with
the upstream decoder, which is what the firmware runs. ``tests/`` checks this
against the real ``tuz_dec.c`` when a C compiler is available.

Stream layout:
    dict_size (4 bytes, little endian)
    codes...  (type bits are packed LSB-first into bytes that are inserted
               into the byte stream at the point the decoder first needs them)
    ctrl(streamEnd)
"""

from __future__ import annotations

DICT_SIZE_SAVED_BYTES = 4
MIN_LITERAL_LEN = 15
MIN_DICT_MATCH_LEN = 2
MAX_TYPE_BIT_COUNT = 8
BIG_POS_FOR_LEN = (1 << 11) + (1 << 9) + (1 << 7) - 1

CODE_TYPE_DICT = 0
CODE_TYPE_DATA = 1
CTRL_LITERAL_LINE = 1
CTRL_CLIP_END = 2
CTRL_STREAM_END = 3

DICT_LEN_PACK_BIT = 1
DICT_POS_LEN_PACK_BIT = 2

MAX_SAVE_LENGTH = 1024 * 64 - 1
DEFAULT_DICT_SIZE = 4096


class _Coder:
    def __init__(self) -> None:
        self.code = bytearray()
        self.types_index = 0
        self.type_count = 0
        self.have_data_back = False
        self.dict_pos_back = 1
        self.dict_size_max = 1

    # -- bit level -------------------------------------------------------
    def out_type(self, bit: int) -> None:
        if self.type_count == 0:
            self.types_index = len(self.code)
            self.code.append(0)
        self.code[self.types_index] |= (bit & 1) << self.type_count
        self.type_count += 1
        if self.type_count == MAX_TYPE_BIT_COUNT:
            self.type_count = 0

    def out_len(self, v: int, pack_bit: int) -> None:
        count = 1
        rest = v
        while True:
            m = 1 << (count * pack_bit)
            if rest < m:
                break
            rest -= m
            count += 1
        v = rest
        c = count
        while c:
            c -= 1
            for i in range(pack_bit):
                self.out_type((v >> (c * pack_bit + i)) & 1)
            self.out_type(1 if c > 0 else 0)

    def out_dict_pos(self, pos: int) -> None:
        is_out_len = 1 if pos >= (1 << 7) else 0
        if is_out_len:
            pos -= 1 << 7
        self.code.append((pos & 0x7F) | (is_out_len << 7))
        if is_out_len:
            self.out_len(pos >> 7, DICT_POS_LEN_PACK_BIT)

    # -- codes -----------------------------------------------------------
    def out_dict_size(self, size: int) -> None:
        for _ in range(DICT_SIZE_SAVED_BYTES):
            self.code.append(size & 0xFF)
            size >>= 8

    def out_ctrl(self, ctrl: int) -> None:
        self.out_type(CODE_TYPE_DICT)
        self.out_len(ctrl, DICT_LEN_PACK_BIT)
        if self.have_data_back:
            self.out_type(0)
        self.out_dict_pos(0)

    def out_data(self, data: bytes | memoryview) -> None:
        n = len(data)
        if n >= MIN_LITERAL_LEN:
            self.out_ctrl(CTRL_LITERAL_LINE)
            self.out_len(n - MIN_LITERAL_LEN, DICT_POS_LEN_PACK_BIT)
            self.code += data
        else:
            for b in bytes(data):
                self.out_type(CODE_TYPE_DATA)
                self.code.append(b)
        self.have_data_back = True

    def out_dict(self, match_len: int, distance: int) -> None:
        """Emit a back reference; ``distance`` >= 1 bytes back."""
        self.out_type(CODE_TYPE_DICT)
        saved_pos = distance
        if saved_pos > self.dict_size_max:
            self.dict_size_max = saved_pos
        same = saved_pos == self.dict_pos_back and self.have_data_back
        length = match_len - MIN_DICT_MATCH_LEN
        if not same and saved_pos > BIG_POS_FOR_LEN:
            assert match_len >= MIN_DICT_MATCH_LEN + 1
            length -= 1
        self.out_len(length, DICT_LEN_PACK_BIT)
        if self.have_data_back:
            self.out_type(1 if same else 0)
        if not same:
            self.out_dict_pos(saved_pos)
        self.have_data_back = False
        self.dict_pos_back = saved_pos

    def out_stream_end(self) -> None:
        self.out_ctrl(CTRL_STREAM_END)
        self.type_count = 0
        self.dict_pos_back = 1
        self.have_data_back = False


def compress(data: bytes, dict_size: int = DEFAULT_DICT_SIZE) -> bytes:
    """Compress ``data`` into a tinyuz stream."""
    if not data:
        raise ValueError("tinyuz: cannot compress empty input")
    data = bytes(data)
    n = len(data)
    coder = _Coder()
    coder.out_dict_size(dict_size)

    max_dist = dict_size - 1
    chains: dict[bytes, list[int]] = {}
    max_chain = 48

    def insert(pos: int) -> None:
        if pos + 3 <= n:
            key = data[pos : pos + 3]
            lst = chains.get(key)
            if lst is None:
                chains[key] = [pos]
            else:
                lst.append(pos)
                if len(lst) > 256:
                    del lst[:128]

    literal_start = 0
    i = 0
    while i < n:
        best_len = 0
        best_dist = 0
        if i + 3 <= n:
            cands = chains.get(data[i : i + 3])
            if cands:
                limit = min(n - i, MAX_SAVE_LENGTH)
                checked = 0
                for p in reversed(cands):
                    dist = i - p
                    if dist > max_dist:
                        break
                    # extend match (overlap allowed: decoder copies byte by byte)
                    length = 3
                    while length < limit and data[p + length] == data[i + length]:
                        length += 1
                    if length > best_len or (length == best_len and dist < best_dist):
                        best_len, best_dist = length, dist
                        if length == limit:
                            break
                    checked += 1
                    if checked >= max_chain:
                        break
            # cheap repeat-offset check (same distance as previous match)
            rep = coder.dict_pos_back
            if coder.have_data_back or literal_start < i:
                if rep <= i and rep <= max_dist:
                    length = 0
                    limit = min(n - i, MAX_SAVE_LENGTH)
                    while length < limit and data[i - rep + length] == data[i + length]:
                        length += 1
                    if length >= 3 and length + 1 >= best_len:
                        best_len, best_dist = length, rep
        if best_len >= 3:
            if literal_start < i:
                _emit_literals(coder, data, literal_start, i)
            coder.out_dict(best_len, best_dist)
            end = i + best_len
            # index a bounded number of positions inside long matches
            step = 1 if best_len < 64 else max(1, best_len // 32)
            j = i
            while j < end:
                insert(j)
                j += step
            i = end
            literal_start = i
        else:
            insert(i)
            i += 1
    if literal_start < n:
        _emit_literals(coder, data, literal_start, n)
    coder.out_stream_end()
    # Like the upstream encoder, record the largest distance actually used so
    # the decoder allocates the smallest possible dictionary.
    used = min(coder.dict_size_max, dict_size)
    coder.code[0:DICT_SIZE_SAVED_BYTES] = used.to_bytes(DICT_SIZE_SAVED_BYTES, "little")
    return bytes(coder.code)


def _emit_literals(coder: _Coder, data: bytes, start: int, end: int) -> None:
    while start < end:
        chunk = min(end - start, MAX_SAVE_LENGTH)
        coder.out_data(memoryview(data)[start : start + chunk])
        start += chunk


# ---------------------------------------------------------------------------
# Reference decoder (port of tuz_decompress_mem) used for self-tests.
# ---------------------------------------------------------------------------
class TinyuzError(ValueError):
    pass


def decompress(code: bytes) -> bytes:
    pos = DICT_SIZE_SAVED_BYTES
    types = 0
    type_count = 0
    out = bytearray()
    dict_pos_back = 1
    have_data_back = False

    def read_lowbits(bit_count: int) -> int:
        nonlocal pos, types, type_count
        count = type_count
        result = types
        if count >= bit_count:
            type_count = count - bit_count
            types = result >> bit_count
            return result
        if pos >= len(code):
            raise TinyuzError("truncated stream")
        v = code[pos]
        pos += 1
        bit_count -= count
        type_count = MAX_TYPE_BIT_COUNT - bit_count
        types = v >> bit_count
        return (result | (v << count)) & 0xFF

    def unpack_len(read_bit: int) -> int:
        v = 0
        while True:
            lowbit = read_lowbits(read_bit)
            v = (v << (read_bit - 1)) + (lowbit & ((1 << (read_bit - 1)) - 1))
            if not (lowbit & (1 << (read_bit - 1))):
                return v
            v += 1

    def read_byte() -> int:
        nonlocal pos
        if pos >= len(code):
            raise TinyuzError("truncated stream")
        b = code[pos]
        pos += 1
        return b

    while True:
        if (read_lowbits(1) & 1) == CODE_TYPE_DICT:
            saved_len = unpack_len(2)
            if have_data_back and (read_lowbits(1) & 1):
                saved_pos = dict_pos_back
            else:
                saved_pos = read_byte()
                if saved_pos >= (1 << 7):
                    saved_pos = ((saved_pos & 0x7F) | (unpack_len(3) << 7)) + (1 << 7)
                saved_len += 1 if saved_pos > BIG_POS_FOR_LEN else 0
            have_data_back = False
            if saved_pos:
                length = saved_len + MIN_DICT_MATCH_LEN
                dict_pos_back = saved_pos
                if saved_pos > len(out):
                    raise TinyuzError("dict pos error")
                start = len(out) - saved_pos
                for k in range(length):
                    out.append(out[start + k])
            else:
                if saved_len == CTRL_LITERAL_LINE:
                    length = unpack_len(3) + MIN_LITERAL_LEN
                    if pos + length > len(code):
                        raise TinyuzError("truncated literal line")
                    out += code[pos : pos + length]
                    pos += length
                    have_data_back = True
                    continue
                dict_pos_back = 1
                type_count = 0
                if saved_len == CTRL_CLIP_END:
                    continue
                if saved_len == CTRL_STREAM_END:
                    return bytes(out)
                raise TinyuzError("unknown ctrl type")
        else:
            have_data_back = True
            out.append(read_byte())
