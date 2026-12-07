"""깃털x 아이콘 가족 '깃털이'(알 시리즈)로 깃털 찾기 아이콘을 만듦.

같은 깃털 캐릭터(눈·볼·입) + 프로그램마다 색과 오른쪽 아래 소품만 바꿈.
큰 크기(32px 이상)는 얼굴·소품까지, 작은 크기(16~24px)는 또렷하게 줄인 모양을 따로 그림.

  python3 tools/make_icons.py   → res/app.ico, res/icons/*.png, res/icons/family-preview.png
필요: rsvg-convert, Pillow
"""
import io
import os
import struct
import subprocess

from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# 깃털이 원본 그림과 프리텐다드는 깃털 탐색기 저장소에서 가져옴
FE = os.environ.get("FEATHER_EXPLORER", os.path.join(os.path.dirname(ROOT), "feather-explorer"))
OUT = os.path.join(ROOT, "assets", "icon")

APPS = {
    # 이름: (밝은 색, 진한 색, 깃대 색, 소품) — 깃털 PDF·브라우저·플레이어·뷰와 같은 틀
    "pdf": ("#FF7A7A", "#F03E3E", "#C92A2A", "doc"),
    "browser": ("#5CC8FF", "#1C7ED6", "#1864AB", "globe"),
    "player": ("#B197FC", "#7048E8", "#5F3DC4", "play"),
    "view": ("#63E6BE", "#0CA678", "#087F5B", "photo"),
    "explorer": ("#FFD43B", "#F59F00", "#E67700", "folder"),
    "find": ("#F783AC", "#E64980", "#C2255C", "search"),
}
LABEL = {"pdf": "깃털 PDF", "browser": "깃털 브라우저", "player": "깃털 플레이어", "view": "깃털뷰", "explorer": "깃털 탐색기", "find": "깃털 찾기"}

# 깃털 몸통 (256 기준)
VANE = ("M142 12 C178 44 198 96 194 142 C190 186 160 214 126 216 "
        "C92 214 64 188 62 146 C60 100 92 50 142 12 Z")
# 깃털다운 갈라짐 (오른쪽 2개, 왼쪽 2개) — 마스크로 잘라 냄
NOTCHES = ["M197 70 L160 100 L195 86 Z", "M194 156 L160 182 L188 176 Z",
           "M60 98 L94 116 L61 112 Z", "M68 182 L104 200 L78 198 Z"]
NOTCH_SMALL = '<path d="M198 80 L144 126 L196 112 Z" fill="#000"/>'


def badge(kind, s):
    """오른쪽 아래 소품. s=True 면 작은 크기용 (흰 바탕 안에 단순하게)"""
    if kind == "search":
        if s:
            return ('<g transform="translate(184 182)">'
                    '<circle r="70" fill="#fff"/>'
                    '<circle cx="-12" cy="-12" r="30" fill="none" stroke="#C2255C" stroke-width="20"/>'
                    '<path d="M12 12 L42 42" stroke="#C2255C" stroke-width="24" stroke-linecap="round"/></g>')
        return ('<g transform="translate(188 186)">'
                '<circle r="56" fill="#fff"/>'
                '<circle r="56" fill="none" stroke="#000" stroke-opacity="0.08" stroke-width="3"/>'
                '<path d="M8 8 L30 30" stroke="#C2255C" stroke-width="15" stroke-linecap="round"/>'
                '<circle cx="-8" cy="-8" r="25" fill="#FFF0F6" stroke="#E64980" stroke-width="11"/>'
                '<ellipse cx="-17" cy="-17" rx="6" ry="10" fill="#fff" transform="rotate(45 -17 -17)"/>'
                '</g>')
    if kind == "folder":
        if s:
            return ('<g transform="translate(184 182)">'
                    '<rect x="-70" y="-62" width="140" height="124" rx="30" fill="#fff"/>'
                    '<path d="M-56 -38 Q-56 -48 -46 -48 H-14 L-2 -36 H46 Q56 -36 56 -26 V36 Q56 46 46 46 H-46 Q-56 46 -56 36 Z" fill="#E8590C"/>'
                    '<rect x="-56" y="-20" width="112" height="66" rx="10" fill="#FD7E14"/>'
                    '</g>')
        # 큰 크기: 탭 두 개가 달린 폴더 (탭으로 여는 탐색기)
        return ('<g transform="translate(186 184)">'
                '<rect x="-62" y="-50" width="124" height="104" rx="24" fill="#fff"/>'
                '<rect x="-62" y="-50" width="124" height="104" rx="24" fill="none" stroke="#000" stroke-opacity="0.08" stroke-width="3"/>'
                # 뒤쪽 폴더와 탭 두 개
                '<path d="M-44 -26 Q-44 -34 -36 -34 H-12 Q-7 -34 -4 -30 L2 -22 H36 Q44 -22 44 -14 V30 Q44 38 36 38 H-36 Q-44 38 -44 30 Z" fill="#E8590C"/>'
                '<rect x="6" y="-31" width="22" height="12" rx="5" fill="#FFA94D"/>'
                # 앞쪽 덮개
                '<path d="M-44 -6 Q-44 -12 -38 -12 H38 Q44 -12 44 -6 V30 Q44 38 36 38 H-36 Q-44 38 -44 30 Z" fill="#FD7E14"/>'
                '<rect x="-30" y="2" width="36" height="7" rx="3.5" fill="#fff" opacity="0.75"/>'
                '</g>')
    if kind == "doc":
        if s:
            return ('<g transform="translate(124 104)">'
                    '<rect x="-12" y="-12" width="140" height="160" rx="30" fill="#fff"/>'
                    '<rect x="0" y="0" width="116" height="136" rx="20" fill="#E03131"/>'
                    '<rect x="16" y="20" width="84" height="18" rx="9" fill="#fff"/>'
                    '<rect x="16" y="54" width="60" height="18" rx="9" fill="#fff"/>'
                    '<rect x="16" y="88" width="84" height="18" rx="9" fill="#fff" opacity="0.6"/>'
                    '</g>')
        return ('<g transform="translate(140 122)">'
                '<path d="M14 0 H66 L96 30 V104 Q96 118 82 118 H14 Q0 118 0 104 V14 Q0 0 14 0 Z" fill="#fff"/>'
                '<path d="M66 0 V22 Q66 30 74 30 H96 Z" fill="#FFC9C9"/>'
                '<rect x="12" y="22" width="40" height="7" rx="3.5" fill="#DEE2E6"/>'
                '<rect x="12" y="36" width="52" height="7" rx="3.5" fill="#DEE2E6"/>'
                '<rect x="-8" y="58" width="88" height="40" rx="12" fill="#F03E3E"/>'
                '<path d="M14 0 H66 L96 30 V104 Q96 118 82 118 H14 Q0 118 0 104 V14 Q0 0 14 0 Z" fill="none" '
                'stroke="#000" stroke-opacity="0.08" stroke-width="3"/>'
                '</g>')
    if kind == "globe":
        if s:
            return ('<g transform="translate(184 182)">'
                    '<circle r="68" fill="#fff"/><circle r="56" fill="#1971C2"/>'
                    '<ellipse rx="22" ry="54" fill="none" stroke="#fff" stroke-width="12"/>'
                    '<path d="M-54 0 H54" stroke="#fff" stroke-width="12"/></g>')
        return ('<g transform="translate(188 186)">'
                '<circle r="56" fill="#fff"/><circle r="45" fill="#339AF0"/>'
                '<path d="M-30 -22 q12 -10 22 -2 q8 8 -4 16 q-10 6 -2 16 q6 8 -8 14 q-12 -4 -14 -18 Z" fill="#69DB7C"/>'
                '<path d="M10 -36 q16 4 22 18 q-10 6 -18 -2 q-8 -6 -4 -16 Z" fill="#69DB7C"/>'
                '<path d="M14 6 q14 -2 20 10 q-4 16 -18 20 q-8 -12 -2 -30 Z" fill="#69DB7C"/>'
                '<circle r="45" fill="none" stroke="#1C7ED6" stroke-width="4"/>'
                '</g>')
    if kind == "play":
        if s:
            return ('<g transform="translate(184 182)">'
                    '<rect x="-68" y="-68" width="136" height="136" rx="36" fill="#fff"/>'
                    '<rect x="-56" y="-56" width="112" height="112" rx="28" fill="#6741D9"/>'
                    '<path d="M-16 -28 L30 0 L-16 28 Z" fill="#fff" stroke="#fff" stroke-width="12" stroke-linejoin="round"/></g>')
        return ('<g transform="translate(188 186)">'
                '<rect x="-54" y="-50" width="108" height="100" rx="26" fill="#fff"/>'
                '<rect x="-54" y="-50" width="108" height="100" rx="26" fill="none" stroke="#000" stroke-opacity="0.08" stroke-width="3"/>'
                '<path d="M-14 -24 L28 0 L-14 24 Z" fill="#7048E8" stroke="#7048E8" stroke-width="12" stroke-linejoin="round"/>'
                '</g>')
    if kind == "photo":
        if s:
            return ('<g transform="translate(184 182)">'
                    '<rect x="-68" y="-62" width="136" height="124" rx="30" fill="#fff"/>'
                    '<rect x="-56" y="-50" width="112" height="100" rx="22" fill="#099268"/>'
                    '<path d="M-44 38 L-10 -4 L12 22 L26 8 L44 38 Z" fill="#fff"/>'
                    '<circle cx="22" cy="-20" r="13" fill="#FFD43B"/></g>')
        return ('<g transform="translate(188 186) rotate(6)">'
                '<rect x="-56" y="-48" width="112" height="98" rx="18" fill="#fff"/>'
                '<rect x="-46" y="-38" width="92" height="66" rx="10" fill="#E3FAFC"/>'
                '<path d="M-46 22 L-14 -12 L8 12 L22 -2 L46 22 V18 Q46 28 36 28 H-36 Q-46 28 -46 18 Z" fill="#20C997"/>'
                '<circle cx="24" cy="-20" r="10" fill="#FCC419"/>'
                '<rect x="-56" y="-48" width="112" height="98" rx="18" fill="none" stroke="#000" stroke-opacity="0.08" stroke-width="3"/>'
                '</g>')
    return ""


def svg(app, small=False):
    light, deep, quill, kind = APPS[app]
    mask = "".join(f'<path d="{n}" fill="#000"/>' for n in NOTCHES)
    tilt = "translate(-22 -4) rotate(24 128 128) scale(0.9) translate(14 8)"
    face = "" if small else (
        '<g>'
        '<ellipse cx="104" cy="128" rx="11" ry="14" fill="#212529"/>'
        '<ellipse cx="150" cy="128" rx="11" ry="14" fill="#212529"/>'
        '<circle cx="108" cy="122" r="4" fill="#fff"/><circle cx="154" cy="122" r="4" fill="#fff"/>'
        '<ellipse cx="88" cy="152" rx="13" ry="8" fill="#FF8FA3" opacity="0.75"/>'
        '<ellipse cx="166" cy="152" rx="13" ry="8" fill="#FF8FA3" opacity="0.75"/>'
        '<path d="M118 150 Q127 160 136 150" fill="none" stroke="#212529" stroke-width="6" stroke-linecap="round"/>'
        '</g>')
    vein = "" if small else (
        f'<path d="M128 170 C127 186 127 200 126 214" fill="none" stroke="{quill}" stroke-opacity="0.55" '
        'stroke-width="7" stroke-linecap="round"/>'
        '<path d="M140 30 C136 50 133 70 131 88" fill="none" stroke="#fff" stroke-opacity="0.45" '
        'stroke-width="6" stroke-linecap="round"/>')
    gloss = "" if small else (
        '<ellipse cx="96" cy="72" rx="20" ry="34" fill="#fff" opacity="0.28" transform="rotate(28 96 72)"/>')
    body = (
        f'<g transform="{tilt}">'
        f'<path d="M126 206 C126 228 120 240 106 252" fill="none" stroke="{quill}" stroke-width="{18 if small else 12}" '
        'stroke-linecap="round"/>'
        f'<path d="{VANE}" fill="url(#g)" mask="url(#m)"/>'
        f'{vein}{gloss}{face}'
        '</g>')
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" width="256" height="256">'
        '<defs>'
        f'<linearGradient id="g" x1="0.2" y1="0" x2="0.8" y2="1"><stop offset="0" stop-color="{light}"/>'
        f'<stop offset="1" stop-color="{deep}"/></linearGradient>'
        '<mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="256" height="256">'
        f'<rect width="256" height="256" fill="#fff"/>{NOTCH_SMALL if small else mask}</mask>'
        '<filter id="sh" x="-20%" y="-20%" width="140%" height="140%">'
        '<feDropShadow dx="0" dy="6" stdDeviation="6" flood-color="#000" flood-opacity="0.18"/></filter>'
        '</defs>'
        f'<g filter="{"" if small else "url(#sh)"}">{body}{badge(kind, small)}</g>'
        '</svg>')


def render(svg_text, size):
    p = subprocess.run(["rsvg-convert", "-w", str(size), "-h", str(size), "-f", "png"],
                       input=svg_text.encode(), capture_output=True, check=True)
    return Image.open(io.BytesIO(p.stdout)).convert("RGBA")


def write_ico(path, images):
    """크기마다 따로 그린 그림을 PNG 로 담은 .ico (Vista 이상)"""
    blobs = []
    for im in images:
        b = io.BytesIO()
        im.save(b, "PNG", optimize=True)
        blobs.append(b.getvalue())
    head = struct.pack("<HHH", 0, 1, len(images))
    off = 6 + 16 * len(images)
    dirs = b""
    for im, data in zip(images, blobs):
        w, h = im.size
        dirs += struct.pack("<BBBBHHII", w % 256, h % 256, 0, 0, 1, 32, len(data), off)
        off += len(data)
    with open(path, "wb") as f:
        f.write(head + dirs + b"".join(blobs))


SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]


def build(app):
    big, small = svg(app), svg(app, True)
    imgs = [render(small if s <= 24 else big, s) for s in SIZES]
    if app == "find":
        with open(os.path.join(OUT, f"feather-{app}.svg"), "w") as f:
            f.write(big)
        with open(os.path.join(OUT, f"feather-{app}-small.svg"), "w") as f:
            f.write(small)
        write_ico(os.path.join(OUT, "app.ico"), imgs)
        imgs[-1].save(os.path.join(OUT, f"feather-{app}-256.png"))
        imgs[SIZES.index(64)].save(os.path.join(OUT, f"feather-{app}-64.png"))
    return imgs


def find_font(size):
    for cand in [os.path.join(FE, "fonts", "Pretendard-SemiBold.otf")]:
        if os.path.exists(cand):
            return ImageFont.truetype(cand, size)
    return None


def sheet(all_imgs, path):
    """가족 한눈에 보기 (밝은·어두운 바탕, 여러 크기, 작은 크기는 3배 확대)"""
    font = find_font(20)
    n = len(APPS)
    W, H = n * 300, 2 * 470
    out = Image.new("RGB", (W, H), "#FFFFFF")
    d = ImageDraw.Draw(out)
    d.rectangle([0, 470, W, H], fill="#202124")
    for row in range(2):
        for i, app in enumerate(APPS):
            imgs = all_imgs[app]
            x0, y0 = i * 300, row * 470
            if app == "find":
                d.rounded_rectangle([x0 + 8, y0 + 8, x0 + 292, y0 + 462], 18, outline="#3182F6", width=3)
            big = imgs[SIZES.index(128)]
            out.paste(big, (x0 + 86, y0 + 30), big)
            d.text((x0 + 150, y0 + 182), LABEL[app], fill="#191F28" if row == 0 else "#F1F3F5", font=font, anchor="mm")
            x = x0 + 26
            for s in [64, 48, 32]:
                im = imgs[SIZES.index(s)]
                out.paste(im, (x, y0 + 290 - s), im)
                x += s + 16
            x = x0 + 26
            for s in [24, 16]:
                im = imgs[SIZES.index(s)].resize((s * 3, s * 3), Image.NEAREST)
                out.paste(im, (x, y0 + 300), im)
                x += s * 3 + 16
    out.save(path)


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    all_imgs = {app: build(app) for app in APPS}
    sheet(all_imgs, os.path.join(OUT, "family-preview.png"))
    print("ok", OUT)
