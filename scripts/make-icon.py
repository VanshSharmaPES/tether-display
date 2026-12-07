#!/usr/bin/env python3
"""Draw the tether app icon (1024x1024, opaque) with pycairo.

    python3 scripts/make-icon.py

Writes ios/Tether/Assets.xcassets/AppIcon.appiconset/icon-1024.png.
iOS rounds the corners itself, so we draw a full square.
Design: an iPad (landscape) cabled to a laptop, on a deep blue gradient.
"""
import io
import math
import os

import cairo
from PIL import Image

S = 1024
OUT = os.path.join(os.path.dirname(__file__), "..", "ios", "Tether", "Assets.xcassets",
                   "AppIcon.appiconset", "icon-1024.png")


def rrect(c, x, y, w, h, r):
    c.new_sub_path()
    c.arc(x + w - r, y + r, r, -math.pi / 2, 0)
    c.arc(x + w - r, y + h - r, r, 0, math.pi / 2)
    c.arc(x + r, y + h - r, r, math.pi / 2, math.pi)
    c.arc(x + r, y + r, r, math.pi, 3 * math.pi / 2)
    c.close_path()


def hexrgb(h, a=1.0):
    h = h.lstrip("#")
    return tuple(int(h[i:i + 2], 16) / 255 for i in (0, 2, 4)) + (a,)


surf = cairo.ImageSurface(cairo.FORMAT_ARGB32, S, S)
c = cairo.Context(surf)

# Background: deep navy -> blue diagonal gradient.
g = cairo.LinearGradient(0, 0, S, S)
g.add_color_stop_rgba(0, *hexrgb("#0b1026"))
g.add_color_stop_rgba(1, *hexrgb("#1e40af"))
c.set_source(g)
c.paint()

# Soft glow behind the iPad.
glow = cairo.RadialGradient(600, 420, 40, 600, 420, 520)
glow.add_color_stop_rgba(0, *hexrgb("#60a5fa", 0.35))
glow.add_color_stop_rgba(1, *hexrgb("#60a5fa", 0.0))
c.set_source(glow)
c.paint()

white = hexrgb("#f8fafc")

# --- Cable first (drawn under both devices): laptop side -> iPad bottom edge.
c.set_line_cap(cairo.LINE_CAP_ROUND)
c.set_line_width(30)
c.set_source_rgba(*hexrgb("#e2e8f0"))
c.move_to(395, 790)                 # leaves the laptop's right side
c.curve_to(560, 800, 640, 760, 640, 650)  # rises into the iPad's bottom edge
c.stroke()

# --- iPad (landscape), upper right.
ix, iy, iw, ih = 330, 190, 560, 430
c.set_source_rgba(*hexrgb("#020617", 0.45))   # shadow
rrect(c, ix + 10, iy + 18, iw, ih, 56)
c.fill()
c.set_source_rgba(*white)                      # bezel
rrect(c, ix, iy, iw, ih, 56)
c.fill()
sx, sy, sw, sh = ix + 34, iy + 34, iw - 68, ih - 68
scr = cairo.LinearGradient(sx, sy, sx + sw, sy + sh)
scr.add_color_stop_rgba(0, *hexrgb("#38bdf8"))
scr.add_color_stop_rgba(1, *hexrgb("#6366f1"))
c.set_source(scr)
rrect(c, sx, sy, sw, sh, 24)
c.fill()
# "Desktop windows" on the iPad screen.
c.set_source_rgba(1, 1, 1, 0.85)
rrect(c, sx + 40, sy + 44, 210, 140, 14)
c.fill()
c.set_source_rgba(1, 1, 1, 0.55)
rrect(c, sx + 280, sy + 110, 170, 200, 14)
c.fill()

# --- Laptop, lower left, overlapping the iPad slightly.
lx, ly, lw, lh = 110, 560, 310, 210
c.set_source_rgba(*hexrgb("#020617", 0.45))   # shadow
rrect(c, lx + 8, ly + 14, lw, lh, 26)
c.fill()
c.set_source_rgba(*hexrgb("#cbd5e1"))          # lid
rrect(c, lx, ly, lw, lh, 26)
c.fill()
c.set_source_rgba(*hexrgb("#0f172a"))          # screen
rrect(c, lx + 20, ly + 20, lw - 40, lh - 40, 12)
c.fill()
c.set_source_rgba(*hexrgb("#38bdf8", 0.9))     # same "window" as on the iPad
rrect(c, lx + 44, ly + 46, 110, 74, 8)
c.fill()
c.set_source_rgba(*hexrgb("#e2e8f0"))          # base
c.move_to(lx - 40, ly + lh + 10)
c.line_to(lx + lw + 40, ly + lh + 10)
c.line_to(lx + lw + 10, ly + lh + 42)
c.line_to(lx - 10, ly + lh + 42)
c.close_path()
c.fill()

# Plug where the cable meets the iPad.
c.set_source_rgba(*white)
rrect(c, 618, 612, 44, 40, 10)
c.fill()

# Export as opaque RGB PNG (App Store-style icons must not have alpha).
buf = io.BytesIO()
surf.write_to_png(buf)
img = Image.open(io.BytesIO(buf.getvalue())).convert("RGB")
os.makedirs(os.path.dirname(OUT), exist_ok=True)
img.save(OUT, optimize=True)
print("wrote", os.path.normpath(OUT), img.size, img.mode)
