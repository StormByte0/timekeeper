#!/usr/bin/env python3
"""Generate Timekeeper icon assets: app icon + the five tray states (O3).

Tray states (spec §9.1 / O3): idle, active, ping outstanding, paused,
triage reopened. Neutral, calm shapes — no red, no warning triangles.
"""
from PIL import Image, ImageDraw

INK = (31, 36, 48)
PAPER = (247, 245, 241)
ACCENT = (44, 122, 123)
MUTED = (107, 114, 128)
SAND = (196, 181, 148)
AMBER = (196, 154, 62)


def circle(draw, box, color, width=None):
    draw.ellipse(box, fill=color, outline=INK, width=width or 0)


def app_icon(size=512):
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    pad = size // 16
    # Rounded-square background
    d.rounded_rectangle(
        [pad, pad, size - pad, size - pad],
        radius=size // 6,
        fill=ACCENT,
    )
    # Clock face: a warm dot with a hand pointing to "now"
    cx, cy = size // 2, size // 2
    r = size // 3
    d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=PAPER)
    d.ellipse([cx - r // 3, cy - r // 3, cx + r // 3, cy + r // 3], fill=ACCENT)
    # Count-up arc (a segment of a ring)
    ring = size // 4
    d.arc(
        [cx - ring, cy - r - size // 10, cx + ring, cy - r + size // 24],
        start=280,
        end=60,
        fill=AMBER,
        width=size // 36,
    )
    return img


def tray(state, size=32):
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    cx = cy = size // 2
    r = size // 2 - 2
    if state == "idle":
        # open circle: waiting for a day
        d.ellipse([cx - r, cy - r, cx + r, cy + r], outline=INK, width=3)
    elif state == "active":
        # filled teal: a block is running
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=ACCENT)
    elif state == "ping":
        # teal with a paper dot: check-in outstanding
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=ACCENT)
        d.ellipse([cx - r // 2, cy - r // 2, cx + r // 2, cy + r // 2], fill=PAPER)
    elif state == "paused":
        # hollow teal: paused
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=None, outline=ACCENT, width=4)
    elif state == "triage":
        # amber: morning triage waiting
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=AMBER)
    return img


def main():
    import os

    base = os.path.join(os.path.dirname(__file__), "..", "apps", "timekeeper-shell", "icons")
    os.makedirs(base, exist_ok=True)
    app_icon().save(os.path.join(base, "icon.png"))
    for state in ["idle", "active", "ping", "paused", "triage"]:
        tray(state).save(os.path.join(base, f"tray-{state}.png"))
    print("icons written to", base)


if __name__ == "__main__":
    main()
