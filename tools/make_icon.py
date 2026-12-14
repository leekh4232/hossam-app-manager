"""앱 아이콘을 그려 assets/icon.ico와 docs의 PNG를 만든다.

실행: python tools/make_icon.py   (Pillow 필요)

크기마다 따로 그린다. 큰 그림을 줄이기만 하면 트레이에서 쓰는 16~24px에서 흐려진다.
"""

from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
TOP, BOTTOM = (20, 184, 150), (8, 112, 116)
TILE = (255, 255, 255, 255)
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
# 작은 크기의 (타일, 간격) 픽셀 수. 여백을 줄여 그림을 최대한 키운다.
HINTS = {16: (5, 2), 20: (7, 2), 24: (8, 2)}
SCALE = 16  # 크게 그린 뒤 줄여 가장자리를 매끄럽게 한다


def draw(size: int) -> Image.Image:
    full = size * SCALE
    small = size in HINTS
    margin = 0 if small else round(size * 0.04)
    # 타일의 위치와 크기를 정수 픽셀에 맞춰 작은 크기에서도 선명하게 한다.
    tile, gap = HINTS.get(size, (round(size * 0.27), max(2, round(size * 0.09))))
    start = (size - tile * 2 - gap) // 2
    second = start + tile + gap

    gradient = Image.new("RGBA", (1, full))
    for y in range(full):
        t = y / (full - 1)
        gradient.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM)) + (255,))
    mask = Image.new("L", (full, full), 0)
    edge = margin * SCALE
    ImageDraw.Draw(mask).rounded_rectangle(
        (edge, edge, full - edge - 1, full - edge - 1), radius=round((full - edge * 2) * 0.22), fill=255)
    image = gradient.resize((full, full))
    image.putalpha(mask)

    pen = ImageDraw.Draw(image)
    radius = round(tile * SCALE * 0.22)
    for x, y in ((start, start), (start, second), (second, second)):
        pen.rounded_rectangle(
            (x * SCALE, y * SCALE, (x + tile) * SCALE - 1, (y + tile) * SCALE - 1), radius=radius, fill=TILE)

    # 오른쪽 위 자리에는 "실행"을 뜻하는 화살표를 둔다.
    left, top = second * SCALE, start * SCALE
    width = tile * SCALE
    # 작은 크기에서는 화살촉을 정확히 1픽셀 두께로 그려야 번지지 않는다.
    thick = SCALE if small else width * 0.28
    pen.rectangle((left + width * 0.12, top, left + width - 1, top + thick), fill=TILE)
    pen.rectangle((left + width - thick, top, left + width - 1, top + width * 0.88), fill=TILE)
    half = (SCALE * 1.5 if small else thick) * 0.5 * 2 ** 0.5
    corner = (left + width - thick / 2, top + thick / 2)
    tail = (left + half * 0.5, top + width - half * 0.5)
    pen.polygon([(corner[0] - half / 1.4, corner[1] - half / 1.4), (corner[0] + half / 1.4, corner[1] + half / 1.4),
                 (tail[0] + half / 1.4, tail[1] + half / 1.4), (tail[0] - half / 1.4, tail[1] - half / 1.4)], fill=TILE)
    image.putalpha(ImageChops.multiply(image.getchannel("A"), mask))
    return image.resize((size, size), Image.Resampling.LANCZOS)


def main() -> None:
    images = {size: draw(size) for size in SIZES}
    (ROOT / "assets").mkdir(exist_ok=True)
    images[256].save(ROOT / "assets/icon.ico", sizes=[(s, s) for s in SIZES],
                     append_images=[images[s] for s in SIZES if s != 256])
    docs = ROOT / "docs/assets"
    docs.mkdir(parents=True, exist_ok=True)
    images[64].save(docs / "icon-64.png")
    draw(180).save(docs / "icon-180.png")


if __name__ == "__main__":
    main()
