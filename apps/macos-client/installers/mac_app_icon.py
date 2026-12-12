"""Package the existing PiuLink light icon for macOS."""

from pathlib import Path
import subprocess
import tempfile


SOURCE = Path(__file__).resolve().parents[2] / "ios-client" / "PiuLink.png"
ICON_NAME = "PiuLink.icns"


def build_app_icon(destination):
    with tempfile.TemporaryDirectory(prefix="piulink-icon-") as temporary:
        iconset = Path(temporary) / "PiuLink.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            for scale, suffix in ((1, ""), (2, "@2x")):
                pixels = str(size * scale)
                output = iconset / f"icon_{size}x{size}{suffix}.png"
                subprocess.run(["sips", "-z", pixels, pixels, SOURCE, "--out", output],
                               stdout=subprocess.DEVNULL, check=True)
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", destination], check=True)
