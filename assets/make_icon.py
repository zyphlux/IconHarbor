"""Render IconHarbor.svg into IconHarbor.ico (11 sizes) and IconHarbor.png (256 px).

16, 20, 24 and 32 px (the tray at 100-200% scaling) come from hand-tuned IconHarbor-<size>.svg files.

Run from anywhere: python assets/make_icon.py
Needs Python with Playwright (pip install playwright); it renders through the installed Microsoft Edge.
"""
import io
import pathlib
import struct

from playwright.sync_api import sync_playwright

HERE = pathlib.Path(__file__).resolve().parent
SIZES = [16, 20, 24, 30, 32, 36, 40, 48, 64, 96, 256]


def render() -> dict[int, bytes]:
    # Sizes with a hand-tuned IconHarbor-<size>.svg use it; the rest scale IconHarbor.svg.
    master = (HERE / "IconHarbor.svg").read_text(encoding="utf-8")
    out = {}
    with sync_playwright() as p:
        browser = p.chromium.launch(channel="msedge", headless=True)
        page = browser.new_page(device_scale_factor=1)
        for s in SIZES:
            small = HERE / f"IconHarbor-{s}.svg"
            svg = small.read_text(encoding="utf-8") if small.exists() else master
            page.set_viewport_size({"width": s, "height": s})
            page.set_content(
                "<html><body style='margin:0;background:transparent'>"
                f"<img src='data:image/svg+xml;base64,{_b64(svg)}' width='{s}' height='{s}' style='display:block'>"
                "</body></html>")
            page.wait_for_function("document.images[0].complete")
            out[s] = page.screenshot(omit_background=True, clip={"x": 0, "y": 0, "width": s, "height": s})
        browser.close()
    return out


def _b64(text: str) -> str:
    import base64
    return base64.b64encode(text.encode("utf-8")).decode("ascii")


def write_ico(pngs: dict[int, bytes], path: pathlib.Path) -> None:
    # ICO with PNG-compressed entries (supported by Windows Vista and later).
    sizes = sorted(pngs)
    header = struct.pack("<HHH", 0, 1, len(sizes))
    offset = 6 + 16 * len(sizes)
    entries, blobs = b"", b""
    for s in sizes:
        data = pngs[s]
        dim = 0 if s >= 256 else s
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        blobs += data
        offset += len(data)
    path.write_bytes(header + entries + blobs)


if __name__ == "__main__":
    pngs = render()
    write_ico(pngs, HERE / "IconHarbor.ico")
    (HERE / "IconHarbor.png").write_bytes(pngs[256])
    print("wrote IconHarbor.ico", sorted(pngs), "and IconHarbor.png")
