"""Command headers for Lian Li USB-bulk LCD panels (VID 0x1CBE).

Every command to the HydroShift II LCD, the 8.8" Universal Screen and the
other "lcd207"-family panels starts with a 512-byte header: a 500-byte
plaintext block encrypted with DES-CBC (key = IV = b"slv3tuzx", PKCS#7
padding -> 504 bytes), zero padded, with the trailer bytes 0xA1 0x1A.
Payloads (JPEG frames, RGB data) follow the header in the same transfer.

Plaintext layout:
    [0]     command
    [2..4]  0x1A 0x6D
    [4..8]  millisecond timestamp, little endian, strictly increasing
    [8..]   command parameters
"""

from __future__ import annotations

import datetime as _dt
import threading
import time

from Crypto.Cipher import DES
from Crypto.Util.Padding import pad

DES_KEY = b"slv3tuzx"

CMD_GET_VER = 0x0A
CMD_REBOOT = 0x0B
CMD_ROTATE = 0x0D
CMD_BRIGHTNESS = 0x0E
CMD_FRAME_RATE = 0x0F
CMD_GET_H264_BLOCK = 0x11
CMD_SET_CLOCK = 0x33
CMD_STOP_CLOCK = 0x34
CMD_PUSH_JPG = 0x65
CMD_PUSH_PNG = 0x66
CMD_CLEAR_PNG = 0x67
CMD_START_PLAY = 0x79
CMD_QUERY_BLOCK = 0x7A
CMD_STOP_PLAY = 0x7B
# HydroShift II AIO control
CMD_GET_H2_PARAMS = 0xFA
CMD_SYNC_PUMP_FAN = 0xFB
CMD_PUSH_RGB_DATA = 0xFC

HEADER_SIZE = 512


def crc16_ccitt(data: bytes) -> int:
    """CRC-16/XMODEM (poly 0x1021, init 0)."""
    crc = 0
    for byte in data:
        crc ^= byte << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) if crc & 0x8000 else (crc << 1)
            crc &= 0xFFFF
    return crc


class PacketBuilder:
    def __init__(self) -> None:
        self._start = time.monotonic()
        self._last_ts = 0
        self._lock = threading.Lock()

    def _timestamp(self) -> int:
        with self._lock:
            raw = int((time.monotonic() - self._start) * 1000) & 0xFFFFFFFF
            ts = self._last_ts + 1 if raw <= self._last_ts else raw
            self._last_ts = ts
            return ts

    def build(self, command: int, params: bytes = b"") -> bytes:
        plain = bytearray(500)
        plain[0] = command
        plain[2] = 0x1A
        plain[3] = 0x6D
        plain[4:8] = self._timestamp().to_bytes(4, "little")
        params = bytes(params)[:492]
        plain[8 : 8 + len(params)] = params
        enc = DES.new(DES_KEY, DES.MODE_CBC, iv=DES_KEY).encrypt(pad(bytes(plain), 8))
        assert len(enc) == 504
        out = bytearray(HEADER_SIZE)
        out[:504] = enc
        out[510] = 0xA1
        out[511] = 0x1A
        return bytes(out)

    # -- convenience builders -------------------------------------------
    def get_ver(self) -> bytes:
        return self.build(CMD_GET_VER)

    def jpeg(self, size: int) -> bytes:
        return self.build(CMD_PUSH_JPG, size.to_bytes(4, "big"))

    def png(self, size: int) -> bytes:
        return self.build(CMD_PUSH_PNG, size.to_bytes(4, "big"))

    def brightness(self, value: int) -> bytes:
        return self.build(CMD_BRIGHTNESS, bytes([max(0, min(100, value))]))

    def rotation(self, value: int) -> bytes:
        return self.build(CMD_ROTATE, bytes([value & 3]))

    def frame_rate(self, fps: int) -> bytes:
        return self.build(CMD_FRAME_RATE, bytes([max(1, min(255, fps))]))

    def stop_play(self) -> bytes:
        return self.build(CMD_STOP_PLAY)

    def stop_clock(self) -> bytes:
        return self.build(CMD_STOP_CLOCK, b"\x00")

    def query_block(self) -> bytes:
        return self.build(CMD_QUERY_BLOCK)

    def sync_clock(self, mode: int = 2) -> bytes:
        now = _dt.datetime.now()
        return self.build(
            CMD_SET_CLOCK,
            bytes([now.year >> 8, now.year & 0xFF, now.month, now.day, now.hour, now.minute, now.second, mode]),
        )

    def get_h2_params(self) -> bytes:
        return self.build(CMD_GET_H2_PARAMS)

    def sync_pump_fan(self, pump_pwm: int, fan1: int, fan2: int, fan3: int) -> bytes:
        payload = bytearray(492)
        payload[0:4] = b"\xFF\x0F\xA2\x00"
        payload[4] = (pump_pwm >> 8) & 0xFF
        payload[5] = pump_pwm & 0xFF
        payload[6] = fan1 & 0xFF
        payload[7] = fan2 & 0xFF
        payload[8] = fan3 & 0xFF
        crc = crc16_ccitt(bytes(payload[:12]))
        payload[12] = crc >> 8
        payload[13] = crc & 0xFF
        return self.build(CMD_SYNC_PUMP_FAN, bytes(payload))

    def push_rgb_data(self, payload_len: int) -> bytes:
        params = bytearray(8)
        params[4:8] = payload_len.to_bytes(4, "big")
        return self.build(CMD_PUSH_RGB_DATA, bytes(params))


def decrypt_header(header: bytes) -> bytes:
    """Decrypt a 512-byte header back to its 500-byte plaintext (for tests/diagnostics)."""
    from Crypto.Util.Padding import unpad

    return unpad(DES.new(DES_KEY, DES.MODE_CBC, iv=DES_KEY).decrypt(header[:504]), 8)
