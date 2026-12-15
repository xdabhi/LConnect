import os
import random

import pytest

from lconnect.proto import crypto, tinyuz


def test_tinyuz_matches_reference_encoder_output():
    # bytes produced by the upstream C++ tinyuz encoder (dict 4096) for 96 red LEDs
    assert tinyuz.compress(bytes([255, 0, 0]) * 96).hex() == "03000000a7ff0000fe86030100"


@pytest.mark.parametrize("seed", range(20))
def test_tinyuz_roundtrip(seed):
    rnd = random.Random(seed)
    n = rnd.randint(1, 6000)
    alphabet = rnd.randint(1, 12)
    data = bytes(rnd.randrange(alphabet) for _ in range(n))
    assert tinyuz.decompress(tinyuz.compress(data)) == data


def test_tinyuz_random_data():
    data = os.urandom(3000)
    assert tinyuz.decompress(tinyuz.compress(data)) == data


def test_crc16():
    assert crypto.crc16_ccitt(b"123456789") == 0x31C3
    assert crypto.crc16_ccitt(b"") == 0


def test_header_layout():
    b = crypto.PacketBuilder()
    h = b.jpeg(0x12345)
    assert len(h) == 512 and h[510:] == b"\xa1\x1a" and h[504:510] == bytes(6)
    plain = crypto.decrypt_header(h)
    assert len(plain) == 500
    assert plain[0] == crypto.CMD_PUSH_JPG and plain[2:4] == b"\x1a\x6d"
    assert plain[8:12] == (0x12345).to_bytes(4, "big")
    # timestamps strictly increase
    t1 = int.from_bytes(plain[4:8], "little")
    t2 = int.from_bytes(crypto.decrypt_header(b.get_ver())[4:8], "little")
    assert t2 > t1


def test_sync_pump_fan_crc():
    plain = crypto.decrypt_header(crypto.PacketBuilder().sync_pump_fan(0x0123, 10, 20, 30))
    p = plain[8:]
    assert p[:9] == bytes([0xFF, 0x0F, 0xA2, 0x00, 0x01, 0x23, 10, 20, 30])
    crc = crypto.crc16_ccitt(bytes(p[:12]))
    assert p[12:14] == crc.to_bytes(2, "big")
