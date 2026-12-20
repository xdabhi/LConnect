import threading

from PIL import Image

from lconnect import effects, ids, render
from lconnect.devices import lcd as lcdmod
from lconnect.proto import crypto


class FakePanelUsb:
    def __init__(self):
        self.lock = threading.RLock()
        self.sent = []

    def exchange(self, packet, a=2000, b=2000):
        self.sent.append(bytes(packet))
        cmd = crypto.decrypt_header(packet[:512])[0]
        reply = bytearray(512)
        reply[0] = cmd
        if cmd == crypto.CMD_GET_VER:
            reply[8:16] = b"V1.2.3\x00\x00"
        if cmd == crypto.CMD_GET_H2_PARAMS:
            reply[13] = 30
            reply[20:22] = (2300).to_bytes(2, "big")
            reply[14:16] = (1100).to_bytes(2, "big")
        return bytes(reply)

    def write_full(self, data, timeout_ms=2000):
        self.sent.append(bytes(data))

    def read(self, size=512, timeout_ms=1000):
        return None

    def flush(self):
        pass


def make_panel(model_key):
    model = ids.LCD_MODELS[model_key]
    cls = lcdmod.HydroShift2 if model.is_aio else lcdmod.LcdPanel
    p = cls.__new__(cls)
    p.model, p.usb, p.builder = model, FakePanelUsb(), crypto.PacketBuilder()
    p.firmware, p.initialized, p._failures = None, False, 0
    p.lock = p.usb.lock
    if model.is_aio:
        p.square, p.wireless_mode, p._last_sync, p._telemetry, p._ring_payload = False, False, None, None, None
    return p


def test_panel_init_and_frame():
    p = make_panel((0x1CBE, 0xA088))
    p.push_image(Image.new("RGB", (480, 1920), (255, 0, 0)))
    assert p.firmware == "V1.2.3"
    cmds = [crypto.decrypt_header(x[:512])[0] for x in p.usb.sent]
    assert cmds[0] == crypto.CMD_STOP_PLAY and cmds[-1] == crypto.CMD_PUSH_JPG
    last = p.usb.sent[-1]
    size = int.from_bytes(crypto.decrypt_header(last[:512])[8:12], "big")
    assert size == len(last) - 512 and last[512:514] == b"\xff\xd8"


def test_h2_telemetry_and_cooling_rate_limit():
    p = make_panel((0x1CBE, 0xA021))
    t = p.telemetry()
    assert t.coolant_temp == 30 and t.pump_rpm == 2300 and t.fan_rpm[0] == 1100
    assert p.set_cooling(80, (100, 100, 100)) is True
    assert p.set_cooling(81, (101, 100, 100)) is False  # within deadband and 3.6 s
    assert p.set_cooling(80, (200, 200, 200)) is True


def test_effects_shapes():
    for name in effects.EFFECTS:
        spec = {"effect": name, "colors": ["#ff0000", "#00ff00"], "speed": 50, "brightness": 50}
        fr = effects.frame(spec, 1.23, [24, 24])
        assert len(fr) == 48 and all(0 <= c <= 255 for px in fr for c in px)
        frames, interval = effects.loop_frames(spec, [24, 24])
        assert frames and interval >= 10


def test_render_rotation():
    size = render.logical_size((480, 1920), 90)
    assert size == (1920, 480)
    img = render.render_dashboard(size, {"metrics": ["cpu_temp", "gpu_temp"]}, {"cpu_temp": 50})
    assert render.to_native(img, 90).size == (480, 1920)
    assert render.render_clock((480, 480), {}).size == (480, 480)


def test_zoned_frame_dims_one_zone():
    from lconnect import effects

    spec = {"effect": "static", "colors": ["#ffffff"], "brightness": 100,
            "regions": {"zone:1": {"effect": "static", "colors": ["#ffffff"], "brightness": 20}}}
    out = effects.zoned_frame(spec, 0.0, [2, 3, 1])
    assert len(out) == 6
    assert out[0] == (255, 255, 255) and out[5] == (255, 255, 255)
    assert out[2] == out[4] == (51, 51, 51)
    assert not effects.spec_animated(spec)
    assert effects.spec_animated({"effect": "static", "regions": {"zone:0": {"effect": "rainbow"}}})
