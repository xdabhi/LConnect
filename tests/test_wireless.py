from lconnect.devices import wireless as w


def record(mac=bytes([1, 2, 3, 4, 5, 6]), master=bytes([9] * 6), ch=8, rx=2, dtype=0, fans=3, ftype=40, pwm=(0, 0, 0, 0), seq=5, rpm=(1000, 1100, 1200, 0)):
    r = bytearray(42)
    r[0:6] = mac
    r[6:12] = master
    r[12] = ch
    r[13] = rx
    r[18] = dtype
    r[19] = fans
    r[24:28] = bytes([ftype] * min(fans, 4) + [0] * (4 - min(fans, 4)))
    for i, v in enumerate(rpm):
        r[28 + 2 * i] = (v >> 8) & 0x0F
        r[29 + 2 * i] = v & 0xFF
    r[36:40] = bytes(pwm)
    r[40] = seq
    r[41] = 0x1C
    return bytes(r)


def test_parse_cl_record():
    d = w.parse_record(record())
    assert d.kind == "cl" and d.fan_count == 3 and d.fan_rpms[:3] == [1000, 1100, 1200]
    assert d.zone_led_counts() == [24, 24, 24]
    assert w.parse_record(record()[:41]) is None
    bad = bytearray(record()); bad[41] = 0
    assert w.parse_record(bytes(bad)) is None
    master = bytearray(record()); master[18] = 0xFF
    assert w.parse_record(bytes(master)) is None


def test_parse_hydroshift_wireless():
    rec = bytearray(record(dtype=10, fans=3, ftype=40))
    rec[27] = 31  # coolant in last slot
    d = w.parse_record(bytes(rec))
    assert d.kind == "h2c" and d.is_aio and d.coolant_temp == 31
    assert d.zone_led_counts() == [24, 24, 24, 24]


def test_pwm_constraints_match_reference_vectors():
    d = w.parse_record(record())
    assert w.apply_pwm_constraints(d, [153, 154, 155, 255]) == [152, 152, 156, 0]
    assert w.apply_pwm_constraints(d, [0, 1, 255, 255]) == [0, 25, 255, 0]


def test_rgb_packets():
    frames = [[(255, 0, 0)] * 72, [(0, 255, 0)] * 72]
    pk = w.rgb_upload_packets(bytes([1] * 6), bytes([9] * 6), frames, 100)
    assert all(len(p) == 240 for p in pk)
    head = pk[0]
    assert head[:2] == bytes([0x12, 0x20]) and head[18] == 0 and head[19] == len(pk)
    clen = int.from_bytes(head[20:24], "big")
    assert int.from_bytes(head[25:27], "big") == 2 and head[27] == 72
    assert int.from_bytes(head[32:34], "big") == 160  # 100 ms = 160 ticks
    assert head[14] & 0x80
    data = b"".join(p[20:240] for p in pk[1:])[:clen]
    from lconnect.proto import tinyuz
    assert tinyuz.decompress(data) == bytes([255, 0, 0] * 72 + [0, 255, 0] * 72)


def test_pump_timer_tables():
    assert w.pump_rpm_to_timer(1600, "h2c") == 1500
    assert w.pump_rpm_to_timer(2500, "h2c") == 10
    assert w.pump_rpm_to_timer(3200, "h2s") == 0
    p = w.build_aio_params(pump_rpm=2000, kind="h2c", cpu_temp=50)
    assert len(p) == 32 and p[0] == 50 and p[8] == 1 and int.from_bytes(p[28:30], "big") == 840


class FakeBulk:
    """Simulates the TX/RX dongles."""

    def __init__(self, role, records):
        import threading
        self.role, self.records, self.lock = role, records, threading.RLock()
        self.pending = []
        self.sent = []

    def flush(self):
        self.pending.clear()

    def write(self, data, timeout_ms=1000):
        data = bytes(data)
        self.sent.append(data)
        if self.role == "tx" and data[0] == 0x11:
            if data[1] == 8:
                self.pending.append(bytes([0x11]) + bytes([9] * 6) + (1000).to_bytes(4, "big") + bytes(53))
        elif self.role == "rx" and data[0] == 0x10:
            body = bytes([0x10, len(self.records), 0, 0]) + b"".join(self.records)
            self.pending.append(body)
        return len(data)

    def read(self, size=512, timeout_ms=1000):
        return self.pending.pop(0) if self.pending else None

    def read_until_silence(self, max_bytes, a=100, b=10):
        return self.read() or b""

    def close(self):
        pass


def test_controller_flow():
    c = w.WirelessController()
    c.tx = FakeBulk("tx", [])
    c.rx = FakeBulk("rx", [record(), record(mac=bytes([7] * 6), master=bytes([3] * 6))])
    c.discover_master()
    assert c.master_mac == bytes([9] * 6) and c.channel == 8
    c.poll()
    assert list(c.devices) == ["01:02:03:04:05:06"] and len(c.others) == 1
    c.tx.sent.clear()
    vals = c.set_fan_pwm("01:02:03:04:05:06", [128, 128, 128, 128])
    assert vals == [128, 128, 128, 0]
    chunks = c.tx.sent
    assert len(chunks) == 4 and all(len(x) == 64 for x in chunks)
    assert [x[1] for x in chunks] == [0, 1, 2, 3] and chunks[0][2] == 8 and chunks[0][3] == 2
    rf = b"".join(x[4:] for x in chunks)
    assert rf[:21] == bytes([0x12, 0x10, 1, 2, 3, 4, 5, 6] + [9] * 6 + [2, 8, 1, 128, 128, 128, 0])


# Alpha's HydroShift II LCD-S 360 CL, as the receiver reports it: 0 fans, though
# three CL fans hang off the pump head and L-Connect 3 drives them through the AIO.
H2S_CL = bytes.fromhex(
    "63c687e566e18269dd6232dc080500a98c8d0b00f833317c0000001e0000000000000b0500000080001c"
)


def test_wireless_aio_reporting_no_fans_drives_three():
    d = w.parse_record(H2S_CL)
    assert d.kind == "h2s" and d.reported_fans == 0 and d.fan_count == 3
    assert d.zone_led_counts() == [24, 24, 24, 24]
    pwm = w.apply_pwm_constraints(d, [120, 120, 120, 128])
    assert pwm[:3] == [120, 120, 120] and pwm[3] == 128


def test_fan_count_override_from_config():
    c = w.WirelessController()
    c.tx = FakeBulk("tx", [])
    rec = bytearray(H2S_CL)
    rec[6:12] = bytes([9] * 6)  # bound to the fake master
    c.rx = FakeBulk("rx", [bytes(rec)])
    c.discover_master()
    c.poll()
    assert c.devices["63:c6:87:e5:66:e1"].fan_count == 3
    c.fan_overrides = {"63:c6:87:e5:66:e1": 0}
    c.poll()
    d = c.devices["63:c6:87:e5:66:e1"]
    assert d.fan_count == 0 and d.zone_led_counts() == [24]
    assert w.apply_pwm_constraints(d, [120, 120, 120, 128]) == [0, 0, 0, 128]


def test_group_sensor_overrides_curve_sensor():
    from lconnect.service import Service
    svc = Service.__new__(Service)
    svc._smoothed = {}

    class S:
        def read(self, name):
            return {"cpu_temp": 30.0, "gpu_temp": 85.0}.get(name)
    svc.sensors = S()
    curves = {"Balanced": {"sensor": "cpu_temp", "points": [[30, 30], [85, 100]]}}
    assert svc._target_pct({"mode": "curve", "curve": "Balanced", "sensor": ""}, curves) == 30
    assert svc._target_pct({"mode": "curve", "curve": "Balanced", "sensor": "gpu_temp"}, curves) == 100


def test_aio_reporting_no_fans_flags_rpm_sync():
    from lconnect.devices.wireless import parse_record
    d = parse_record(H2S_CL)
    assert d.rpm_sync_suspected and d.to_dict()["rpm_sync"]
    rec = bytearray(H2S_CL)
    rec[19] = 3
    d = parse_record(bytes(rec))
    assert d.fan_count == 3 and not d.rpm_sync_suspected
