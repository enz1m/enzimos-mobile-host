#!/usr/bin/env python3
"""Render the compositor's "on a call" notice for the monitor (desktop mode paused for a call) as an
8-bit coverage mask: android/src/main/rust/assets/call_notice.gray (W x H bytes, W/H in desktop.rs).
Needs PIL, the Inter variable font (INTER_FONT, else fontconfig's "Inter") and rsvg-convert, and the
shell repo beside this one (PHONE_ICON overrides the icon). Run from the repo root."""
import io, os, subprocess
from PIL import Image, ImageDraw, ImageFont

W, H = 960, 300
FONT = os.environ.get("INTER_FONT") or subprocess.run(["fc-match", "-f", "%{file}", "Inter"], capture_output=True, text=True).stdout
ICON = os.environ.get("PHONE_ICON", "../enzimos-mobile-shell/assets/icons/phone.svg")
OUT = "android/src/main/rust/assets/call_notice.gray"

def font(size, weight):
    f = ImageFont.truetype(FONT, size)
    try:
        f.set_variation_by_axes([min(max(size, 14), 32), weight])
    except Exception:
        pass
    return f

mask = Image.new("L", (W, H), 0)
d = ImageDraw.Draw(mask)
png = subprocess.run(["rsvg-convert", "-w", "88", "-h", "88", ICON], capture_output=True, check=True).stdout
icon = Image.open(io.BytesIO(png)).convert("RGBA")
mask.paste(Image.new("L", icon.size, 255), ((W - icon.width) // 2, 8), icon.split()[3])
title, sub = "On a call", "Answer and talk on the phone; the desktop comes back when the call ends"
ft, fs = font(54, 600), font(26, 400)
tw = d.textlength(title, font=ft)
d.text(((W - tw) / 2, 118), title, font=ft, fill=255)
sw = d.textlength(sub, font=fs)
d.text(((W - sw) / 2, 200), sub, font=fs, fill=190)
open(OUT, "wb").write(mask.tobytes())
print(OUT, W, H)
