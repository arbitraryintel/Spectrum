"""Builds the logo SVGs, PNGs and spectrum.ico. Needs Python and Microsoft Edge; run: python build.py"""
import pathlib, struct, subprocess, tempfile

HERE = pathlib.Path(__file__).resolve().parent
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
STOPS = ["#ff4d5e", "#ff9f2e", "#ffd93d", "#3ddc84", "#2ec5ff", "#7b61ff", "#c65cff"]


def gradient(x1, x2):
    stops = "".join(f'<stop offset="{i / (len(STOPS) - 1):.3f}" stop-color="{c}"/>' for i, c in enumerate(STOPS))
    return f'<linearGradient id="s" gradientUnits="userSpaceOnUse" x1="{x1}" y1="0" x2="{x2}" y2="0">{stops}</linearGradient>'


def svg(w, h, body, grad):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">'
            f"<defs>{grad}</defs>{body}</svg>\n")


# Headset: spectrum headband and ear cups, boom mic on the left.
HEADSET = ('<g transform="translate(0 -10)">'
           '<path d="M108 290V252a148 148 0 0 1 296 0v38" fill="none" stroke="url(#s)" stroke-width="40" stroke-linecap="round"/>'
           '<rect x="70" y="254" width="84" height="128" rx="36" fill="url(#s)"/>'
           '<rect x="358" y="254" width="84" height="128" rx="36" fill="url(#s)"/>'
           '<path d="M112 370c0 46 42 66 108 66" fill="none" stroke="url(#s)" stroke-width="22" stroke-linecap="round"/>'
           '<rect x="208" y="414" width="68" height="44" rx="22" fill="url(#s)"/>'
           "</g>")
BADGE = '<rect x="8" y="8" width="496" height="496" rx="112" fill="#15171e"/>'
icon = svg(512, 512, BADGE + f'<g transform="translate(25.6 25.6) scale(.9)">{HEADSET}</g>', gradient(70, 442))
mark = svg(512, 512, HEADSET, gradient(70, 442))
# Small sizes (16-32 px): no badge, no boom, heavier shapes.
small = svg(512, 512,
            '<path d="M84 300V250a172 172 0 0 1 344 0v50" fill="none" stroke="url(#s)" stroke-width="72" stroke-linecap="round"/>'
            '<rect x="32" y="260" width="140" height="210" rx="56" fill="url(#s)"/>'
            '<rect x="340" y="260" width="140" height="210" rx="56" fill="url(#s)"/>', gradient(32, 480))


def wordmark(colour):
    return svg(1440, 400,
               f'<g transform="translate(0 -56)">{HEADSET}</g>'
               f'<text x="500" y="262" font-family="\'Segoe UI Variable Display\',\'Segoe UI\',sans-serif" '
               f'font-weight="600" font-size="200" letter-spacing="-4" fill="{colour}">Spectrum</text>', gradient(70, 442))


def render(text, w, h, out):
    with tempfile.TemporaryDirectory() as tmp:
        page = pathlib.Path(tmp) / "p.html"
        sized = text.replace(f'width="{text.split(chr(34))[3]}"', f'width="{w}"', 1)
        sized = sized.replace(f'height="{text.split(chr(34))[5]}"', f'height="{h}"', 1)
        page.write_text(f'<!doctype html><style>html,body{{margin:0;overflow:hidden}}svg{{display:block}}</style>{sized}', "utf-8")
        shot = pathlib.Path(tmp) / "shot.png"
        subprocess.run([EDGE, "--headless=new", "--disable-gpu", f"--user-data-dir={tmp}/profile",
                        "--force-device-scale-factor=1", "--default-background-color=00000000",
                        f"--window-size={w},{h}", f"--screenshot={shot}", page.as_uri()],
                       check=True, capture_output=True, timeout=60)
        out.write_bytes(shot.read_bytes())


def ico(pngs, out):
    head = struct.pack("<HHH", 0, 1, len(pngs))
    offset = 6 + 16 * len(pngs)
    entries, data = b"", b""
    for size, png in pngs:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(png), offset + len(data))
        data += png
    out.write_bytes(head + entries + data)


for name, text in [("spectrum-icon", icon), ("spectrum-mark", mark), ("spectrum-small", small),
                   ("spectrum-wordmark-dark", wordmark("#15171e")), ("spectrum-wordmark-light", wordmark("#f4f5f8"))]:
    (HERE / f"{name}.svg").write_text(text, "utf-8")

png_dir = HERE / "png"
png_dir.mkdir(exist_ok=True)
frames = []
for size in (16, 20, 24, 32, 48, 64, 128, 256, 512):
    out = png_dir / f"spectrum-{size}.png"
    render(small if size <= 32 else icon, size, size, out)
    if size <= 256:
        frames.append((size, out.read_bytes()))
ico(frames, HERE / "spectrum.ico")
render(wordmark("#15171e"), 1440, 400, png_dir / "wordmark-dark.png")
render(wordmark("#f4f5f8"), 1440, 400, png_dir / "wordmark-light.png")
