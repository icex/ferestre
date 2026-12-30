"""The pictures of the games in the README's screenshots, all drawn here.

None of these games exists, so the screenshots hold no one's artwork. Each game
has a painter for its scene. `covers` makes the three pictures that Ferestre
keeps for a game: a portrait cover, a wide one, and a small one for lists.

    python3 tools/readme_art.py FOLDER      # all of them, to look at
"""
import math
from pathlib import Path
import random
import subprocess
import sys

try:
    from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont
except ImportError:  # The tests in CI only need the names below.
    pass

LARGER = 2  # Everything is drawn this much larger and made smaller, for smooth edges.
NIGHT = "#14162c"


def rgb(colour):
    return tuple(int(colour[at:at + 2], 16) for at in (1, 3, 5))


def mix(a, b, share):
    return tuple(int(x + (y - x) * share) for x, y in zip(rgb(a) if isinstance(a, str) else a,
                                                           rgb(b) if isinstance(b, str) else b))


class Scene:
    """A picture whose subject stands around (0, 0), in hundredths of the shorter
    side, so that one painter does for a tall and a wide picture. y goes down."""

    def __init__(self, width, height, middle, seed, across=.5, size=1):
        self.w, self.h = width * LARGER, height * LARGER
        self.unit = min(self.w, self.h) / 100 * size
        self.x, self.y = self.w * across, self.h * middle
        self.image = Image.new("RGB", (self.w, self.h))
        self.pen = ImageDraw.Draw(self.image)
        self.chance = random.Random(seed)
        self.left, self.right = -self.x / self.unit, (self.w - self.x) / self.unit
        self.top, self.bottom = -self.y / self.unit, (self.h - self.y) / self.unit

    def at(self, *points):
        return [(self.x + x * self.unit, self.y + y * self.unit) for x, y in points]

    def sky(self, *stops, top=None, bottom=None):
        top = self.top if top is None else top
        bottom = self.bottom if bottom is None else bottom
        (_, first), (_, last) = self.at((0, top), (0, bottom))
        for y in range(max(int(first), 0), min(int(last) + 1, self.h)):
            place = (y - first) / max(last - first, 1) * (len(stops) - 1)
            step = min(int(place), len(stops) - 2)
            self.pen.line((0, y, self.w, y), mix(stops[step], stops[step + 1], place - step))

    def shape(self, colour, *points):
        self.pen.polygon(self.at(*points), colour)

    def box(self, colour, x, y, width, height, round_=0):
        (a, b), (c, d) = self.at((x, y), (x + width, y + height))
        self.pen.rounded_rectangle((a, b, c, d), round_ * self.unit, colour)

    def disc(self, colour, x, y, rx, ry=None):
        ry = rx if ry is None else ry
        (a, b), (c, d) = self.at((x - rx, y - ry), (x + rx, y + ry))
        self.pen.ellipse((a, b, c, d), colour)

    def line(self, colour, thick, *points):
        self.pen.line(self.at(*points), colour, max(int(thick * self.unit), 1), joint="curve")

    def arc(self, colour, thick, x, y, r, start, end):
        (a, b), (c, d) = self.at((x - r, y - r), (x + r, y + r))
        self.pen.arc((a, b, c, d), start, end, colour, max(int(thick * self.unit), 1))

    def glow(self, colour, x, y, r, strength=1.0):
        """Light around a place, added to what is there."""
        small = 8
        mask = Image.new("L", (self.w // small, self.h // small))
        (a, b), (c, d) = self.at((x - r, y - r), (x + r, y + r))
        ImageDraw.Draw(mask).ellipse([v / small for v in (a, b, c, d)], int(255 * strength))
        mask = mask.filter(ImageFilter.GaussianBlur(r * self.unit / small * .45)).resize(self.image.size)
        light = Image.new("RGB", self.image.size)
        light.paste(rgb(colour), mask=mask)
        self.image.paste(ImageChops.screen(self.image, light))
        self.pen = ImageDraw.Draw(self.image)

    def ridge(self, colour, y, rise, step=9, smooth=False):
        """Hills or mountains from one side to the other, down to the bottom."""
        points, x = [], self.left - step
        while x < self.right + 2 * step:
            points.append((x, y - rise * self.chance.uniform(.1, 1)))
            x += step
        if smooth:
            fine = []
            for (x1, y1), (x2, y2) in zip(points, points[1:]):
                for part in range(12):
                    share = (1 - math.cos(part / 12 * math.pi)) / 2
                    fine.append((x1 + (x2 - x1) * part / 12, y1 + (y2 - y1) * share))
            points = fine
        self.shape(colour, (points[0][0], self.bottom), *points, (points[-1][0], self.bottom))

    def stars(self, count, below=0, colour="#f2f0ff"):
        for _ in range(count):
            x, y = self.chance.uniform(self.left, self.right), self.chance.uniform(self.top, below)
            self.disc(mix(colour, "#606080", self.chance.random() * .6), x, y, self.chance.choice((.16, .22, .34)))

    def cloud(self, colour, x, y, size):
        for dx, dy, r in ((-9, 0, 5), (-3, -3, 7), (5, -2, 6), (11, 1, 4)):
            self.disc(colour, x + dx * size, y + dy * size, r * size)
        self.box(colour, x - 13 * size, y, 27 * size, 5 * size, 2.5 * size)

    def pine(self, colour, x, y, size):
        self.box(colour, x - .8 * size, y - 3 * size, 1.6 * size, 4 * size)
        for level in range(3):
            wide, foot = (8 - 2 * level) * size, y - (2 + 5.5 * level) * size
            self.shape(colour, (x - wide, foot), (x + wide, foot), (x, foot - 10 * size))


def harbour(s):
    s.sky("#1a1e44", "#54397a", "#c86268", "#fbb070", bottom=8)
    s.stars(60, -30)
    s.glow("#ffd090", -18, 6, 30, .8)
    s.disc("#ffe6b0", -18, 6, 9)
    s.sky("#d08a78", "#4a4478", "#161c38", top=8)
    s.ridge("#6a4a78", 8, 9)
    s.sky("#d08a78", "#4a4478", "#161c38", top=8)
    for _ in range(90):
        y = s.chance.uniform(10, s.bottom)
        x = s.chance.gauss(-18, 5 + y * .4)
        s.line("#f6b888", .4 + y * .008, (x, y), (x + 2 + y * .1, y))
    s.shape("#221f38", (8, 20), (14, 10), (24, 7), (38, 9), (52, 18), (60, 26), (2, 26))
    s.shape("#ece0d4", (21, 9), (24, -32), (34, -32), (37, 9))
    for y in (-26, -12, 2):
        lean = (y + 32) * 3 / 41
        s.shape("#b84242", (24 - lean, y), (34 + lean, y), (34.5 + lean, y + 6), (23.5 - lean, y + 6))
    s.box("#221f38", 22, -34.5, 14, 2.5)
    s.box("#ffeca8", 25, -41, 8, 6.5)
    s.shape("#221f38", (23.5, -41), (29, -47), (34.5, -41))
    s.glow("#ffe9a0", 29, -38, 15, .9)
    s.shape("#2a2440", (-32, 24), (-6, 24), (-10, 30), (-28, 30))
    s.shape("#f0ddc8", (-19.5, 0), (-19.5, 23), (-31, 23))
    s.shape("#d49a88", (-18.5, 4), (-18.5, 23), (-9, 23))


def farm(s):
    s.sky("#5cb8e0", "#a8dcec", "#f4ecc4", bottom=10)
    s.glow("#fff4c0", 26, -22, 22, .8)
    s.disc("#fff4c8", 26, -22, 6)
    s.cloud("#ffffff", -26, -22, .8)
    s.cloud("#f4fafc", 40, -34, .5)
    s.ridge("#8cc27a", 8, 12, 26, True)
    s.ridge("#6aae58", 14, 9, 30, True)
    s.shape("#5a9a48", (s.left, 13), (s.right, 13), (s.right, s.bottom), (s.left, s.bottom))
    for row in range(-9, 10):
        s.shape("#4c8640" if row % 2 else "#7a5a38", (row * 2.2 - 1.1, 15), (row * 2.2 + 1.1, 15),
                (row * 13 + 6.5, s.bottom), (row * 13 - 6.5, s.bottom))
    for level in range(5):
        y = 20 + level * level * 2.3 + level * 3
        size = .7 + level * .42
        for row in range(-7, 8, 2):
            x = row * 2.2 * (1 + (y - 15) / 14)
            s.disc("#3c7434", x, y, 2.6 * size, 1.8 * size)
            for dx, dy in ((-1, -.6), (.9, -.8), (0, .3)):
                s.disc("#ffa53c", x + dx * size, y + dy * size, .62 * size)
    s.shape("#c04438", (-22, 16), (-22, -2), (-13, -11), (-4, -2), (-4, 16))
    s.line("#f6ece0", 1.1, (-23.5, -1), (-13, -11.8), (-2.5, -1))
    s.box("#f6ece0", -17.5, 4, 9, 12)
    s.box("#8c2e28", -16.5, 5, 7, 11)
    s.line("#f6ece0", .7, (-16.5, 5), (-9.5, 16))
    s.line("#f6ece0", .7, (-9.5, 5), (-16.5, 16))
    s.box("#c8ccd4", 1, -6, 8, 22)
    s.disc("#9aa4b4", 5, -6, 4)


def rally(s):
    s.sky("#2a5a8c", "#f0a060", "#ffd890", bottom=12)
    # A comet, over the desert that the race goes through.
    s.glow("#fff0c0", 22, -30, 9, 1)
    for wide, colour in ((3.2, "#ffc888"), (1.8, "#fff2d0")):
        s.shape(colour, (22, -30 - wide), (22 + wide, -30 + wide / 2), (-22, -40))
    s.disc("#fffaf0", 22, -30, 2.8)
    for x, y, wide, tall in ((-38, 12, 22, 20), (36, 12, 26, 26), (-70, 12, 26, 28), (72, 12, 24, 18)):
        s.shape("#b45a3c", (x - wide / 2, y), (x - wide * .4, y - tall), (x + wide * .36, y - tall), (x + wide / 2, y))
        s.shape("#d07848", (x - wide * .4, y - tall), (x + wide * .36, y - tall), (x + wide * .4, y - tall * .7),
                (x - wide * .43, y - tall * .74))
    s.sky("#e08c50", "#a04c30", top=12)
    s.shape("#4a4048", (-3, 12), (3, 12), (56, s.bottom), (-56, s.bottom))
    for y, tall, wide in ((14, 1.6, .3), (18, 2.6, .6), (24, 5, 1.1)):
        s.box("#f8e8c0", -wide / 2, y, wide, tall)
    for dx, r in ((-30, 8), (-24, 6), (28, 7), (34, 9), (-36, 5), (39, 5)):
        s.disc("#d89868", dx, 40, r, r * .62)
    s.disc("#33262c", 0, 47, 27, 3)
    for x in (-23, 14):
        s.box("#1c1a20", x, 34, 9, 13, 2)
    s.shape("#a84a20", (-17, 27), (-12, 17), (12, 17), (17, 27))
    s.shape("#30485c", (-14, 26), (-10.4, 18.6), (10.4, 18.6), (14, 26))
    s.box("#d86a2c", -24, 26, 48, 14, 4)
    s.box("#f2a04c", -4, 26, 8, 14)
    s.box("#8a3a1c", -22, 38, 44, 5, 2)
    for x in (-17, 17):
        s.disc("#fff6d0", x, 32.5, 4, 3)
    s.glow("#fff0c0", -17, 32.5, 8, .6)
    s.glow("#fff0c0", 17, 32.5, 8, .6)


def rockets(s):
    s.sky("#0e1030", "#2a1e5c", "#5c3a8c")
    s.stars(170, s.bottom)
    s.glow("#58e0d0", 30, 22, 34, .3)
    s.disc("#2a8c90", 32, 30, 20)
    for y, wide in ((20, 17), (30, 20), (38, 18)):
        s.box("#3cb0a8", 32 - wide, y, wide * 2, 3, 1.5)
    s.disc("#e8c06a", -34, -18, 5)
    s.disc("#c89c4c", -36, -19, 1.2)
    s.disc("#c89c4c", -32, -16, .9)
    for x, y, size, body, fin in ((-6, 0, 1, "#d8dce4", "#e8503c"), (26, -20, .42, "#f0c850", "#3c78c8"),
                                  (-34, 24, .5, "#e88898", "#5a3c90")):
        def put(colour, *points):
            s.shape(colour, *((x + (px * .94 + py * -.34) * size, y + (px * .34 + py * .94) * size) for px, py in points))
        s.glow("#ffb050", x - 9 * size, y + 27 * size, 14 * size, .8)
        put("#ffb040", (-5, 22), (5, 22), (0, 46))
        put("#fff0b0", (-2.6, 22), (2.6, 22), (0, 35))
        put(fin, (-8, 6), (-17, 24), (-7, 20))
        put(fin, (8, 6), (17, 24), (7, 20))
        curve = [(9 * math.sin((t + 26) / 48 * math.pi) ** .7, t) for t in range(-25, 23)]
        put(body, *[(-a, b) for a, b in curve], *reversed(curve))
        put(mix(body, "#404858", .25), *[(a * .35, b) for a, b in curve], *reversed(curve))
        put(fin, *[(-a, b) for a, b in curve[:10]], *reversed(curve[:10]))
        for r, colour in ((5, "#505868"), (3.8, "#90e0f0")):
            s.disc(colour, x + 5 * .34 * size, y - 5 * .94 * size, r * size)
        for px, py in ((-6, 12), (6, 12), (-5, 18), (5, 18)):
            put("#707888", (px - .6, py - .6), (px + .6, py - .6), (px + .6, py + .6), (px - .6, py + .6))


def lanterns(s):
    s.sky("#0c1430", "#26285a", "#6a4470", bottom=30)
    s.stars(80, 0)
    s.disc("#f0e8d0", 28, -32, 6)
    s.disc("#141a3c", 31, -34, 5.4)
    walls = ("#3a2a4c", "#4c3450", "#2e2e54", "#54384a")
    x, number = s.left - 4, 0
    while x < s.right:
        wide, tall = s.chance.uniform(15, 20), s.chance.uniform(24, 40)
        wall = walls[number % 4]
        s.box(wall, x, 30 - tall, wide, tall + 2)
        s.shape(mix(wall, "#080818", .5), (x - 1.5, 30 - tall), (x + wide + 1.5, 30 - tall), (x + wide / 2, 18 - tall))
        for row in range(int(tall / 10)):
            for column in (.26, .68):
                lit = s.chance.random() < .6
                s.box("#ffd070" if lit else "#1c1c38", x + wide * column - 2, 34 - tall + row * 10, 4, 5.5, .8)
        x, number = x + wide, number + 1
    s.sky("#2a2444", "#120f22", top=31)
    for y in range(3):
        for at in range(-8, 9):
            s.disc("#3a3254", at * 13 + y * 6, 36 + y * 7, 5, 1)
    for left, right, high in ((s.left, s.right, -2),):
        rope = [(left + (right - left) * t / 60, high + 9 * abs(math.sin(t / 60 * math.pi * 4))) for t in range(61)]
        s.line("#0c0c1c", .5, *rope)
        for number, (px, py) in enumerate(rope[2:-1:5]):
            colour = ("#ff8c42", "#ffc850", "#f0586a")[number % 3]
            s.glow(colour, px, py + 5, 11, .75)
            s.disc(colour, px, py + 5, 3.4, 4.2)
            s.disc("#fff0c0", px, py + 5, 1.5, 2.6)
            s.box("#2a1a2c", px - 1.6, py + .4, 3.2, 1.2)
            s.box("#2a1a2c", px - 1.6, py + 8.6, 3.2, 1.2)


def orchard(s):
    s.sky("#f8d8c8", "#fcecd8", "#e8f0e0", bottom=16)
    s.disc("#f8b098", 24, -22, 9)
    s.shape("#fcd0bc", (24, -31), (33, -22), (24, -13))
    s.ridge("#c8dcd0", 12, 20, 16)
    s.ridge("#a4c8bc", 16, 14, 13)
    s.sky("#90b89c", "#5c8c7c", top=16)
    fruit = ("#f06a5c", "#f8a848", "#f4d058")
    for x, y, size in ((-44, 22, .62), (46, 22, .66), (-72, 26, .7), (74, 25, .7), (22, 25, .72), (-24, 28, .8), (0, 40, 1.15)):
        s.shape("#4c7868", (x - 9 * size, y + 2 * size), (x + 16 * size, y), (x + 6 * size, y + 4 * size))
        s.shape("#a87858", (x - 2 * size, y), (x + 2 * size, y), (x, y - 14 * size))
        s.shape("#845a40", (x, y), (x + 2 * size, y), (x, y - 14 * size))
        # The leaves are folded paper: a light side and a dark one.
        for wide, foot, tall, light, dark in ((16, 10, 17, "#58b090", "#3c8c74"), (13, 20, 16, "#70c49c", "#4a9c80"),
                                              (9, 30, 16, "#94d8ac", "#60b090")):
            s.shape(light, (x - wide * size, y - foot * size), (x, y - (foot + tall) * size), (x, y - (foot - 3) * size))
            s.shape(dark, (x + wide * size, y - foot * size), (x, y - (foot + tall) * size), (x, y - (foot - 3) * size))
        for number, (dx, dy) in enumerate(((-8, 13), (6, 15), (-4, 23), (5, 27), (-2, 35))):
            r, px, py = 1.9 * size, x + dx * size, y - dy * size
            s.shape(fruit[number % 3], (px - r, py), (px, py - r), (px + r, py), (px, py + r))
            s.shape("#fff0dc", (px - r, py), (px, py - r), (px, py))
    for x, y in ((-20, -14), (-10, -20), (8, -8)):
        s.shape("#ffffff", (x - 5, y - 2), (x, y), (x - .5, y + 2.6))
        s.shape("#e0e4e8", (x + 5, y - 3), (x, y), (x - .5, y + 2.6))


def ember(s):
    s.sky("#0c1c20", "#1c3c38", "#3c5c44", bottom=24)
    for colour, y, size in (("#24483f", 14, 1.7), ("#183730", 20, 2.1)):
        x = s.left
        while x < s.right + 10:
            s.pine(colour, x, y + s.chance.uniform(-2, 3), size * s.chance.uniform(.8, 1.2))
            x += 9 * size * .7
    s.sky("#1c3424", "#0a1410", top=20)
    s.glow("#ff8030", 0, 14, 40, .75)
    for x, y, r in ((-24, 30, 9), (26, 32, 11), (-46, 28, 8), (50, 30, 10), (-12, 40, 7)):
        s.disc("#34302c", x, y, r, r * .62)
        s.disc("#5c8c3c", x, y - r * .22, r * .94, r * .42)
    for x in (-34, 38):
        s.pine("#081412", x * 1.35, 44, 3.4)
    for lean in (-1, 1):
        s.line("#4a2c1c", 3.2, (-13 * lean, 27), (11 * lean, 21))
    for size, colour in ((1, "#e8501c"), (.7, "#ff9030"), (.4, "#ffe080")):
        s.shape(colour, *((x * size, 24 + y * size) for x, y in (
            (-9, 0), (-12, -9), (-7, -17), (-6, -11), (-2, -30), (3, -17), (6, -22), (11, -9), (8, 0))))
    s.glow("#ffb050", 0, 12, 16, .6)
    for _ in range(46):
        y = s.chance.uniform(-44, 10)
        s.disc("#ffc060", s.chance.gauss(0, 6 + (10 - y) * .3), y, s.chance.uniform(.2, .6))


def teapot(s):
    s.sky("#7a9ce0", "#c4b8ec", "#fce0d8", bottom=26)
    s.cloud("#ffffff", -34, -20, .7)
    s.cloud("#fff4f4", 36, -30, .6)
    s.ridge("#a8b8e0", 26, 18, 18, True)
    s.ridge("#90c0a0", 32, 10, 24, True)
    s.disc("#68a870", 0, 56, 62, 32)
    s.shape("#ecdcb0", (-3, 25), (3, 25), (16, s.bottom), (-16, s.bottom))
    # A castle that is a teapot.
    s.line("#e87888", 4.4, (18, 14), (30, 6), (33, -6), (38, -10))
    s.shape("#e87888", (35, -8), (37, -13), (42, -12), (41, -7))
    s.arc("#e87888", 4, -21, 4, 11, 70, 290)
    s.disc("#f49aa4", 0, 6, 24, 20)
    s.disc("#f8b4b8", -7, 0, 13, 11)
    s.box("#f8e4c8", -24, 5, 48, 5)
    for x in range(-21, 24, 7):
        s.disc("#e8a848", x, 7.5, 1.4)
    for x, wall in ((-14, "#fbeee0"), (8, "#fbeee0"), (-4, "#fff8ee")):
        tall = 20 if x == -4 else 13
        s.box(wall, x, -12 - tall, 7 if x != -4 else 8, tall + 1)
        s.shape("#6474c0", (x - 1.4, -12 - tall), (x + 8.8, -12 - tall), (x + 3.7, -23 - tall))
        s.box("#54609c", x + 2.4, -8.6 - tall, 2.6, 4.4, 1.3)
    s.disc("#f49aa4", 0, -11, 17, 4)
    s.shape("#9c5468", (-5, 25), (-5, 16), (5, 16), (5, 25))
    s.disc("#9c5468", 0, 16, 5)
    s.box("#f8d880", -.4, 14, .8, 11)
    s.shape("#ffd858", (0, -43), (8, -40.5), (0, -38))
    for number, (x, y) in enumerate(((40, -18), (43, -25), (39, -33))):
        s.disc(mix("#ffffff", "#c4b8ec", .2 * number), x, y, 3 + number)


def doors(s):
    s.sky("#2c3a4c", "#465a6c")
    x = s.left - s.left % 12 - 12
    while x < s.right:
        s.box("#51677a", x, s.top, .5, s.bottom - s.top)
        x += 12
    s.glow("#ffe0a0", 0, 0, 46, .35)
    colours = ("#e0584c", "#f0a040", "#f0d05c", "#6cb45c", "#48a8a0", "#4c88d0", "#7c68c8", "#c868a8", "#e8dcc8")
    for number, colour in enumerate(colours):
        x, y = (number % 3 - 1) * 24, (number // 3 - 1) * 27 + 3
        s.box("#1c2632", x - 9, y - 12, 18, 24.5, 1.5)
        s.box("#f4ead8", x - 8.4, y - 11.6, 16.8, 23.6, 1)
        if number == 4:  # One of them is open.
            s.box("#ffe9a8", x - 7, y - 10.2, 14, 22.2)
            s.glow("#ffe9a8", x, y, 15, .5)
            s.shape(colour, (x - 7, y - 10.2), (x - 1.6, y - 7.4), (x - 1.6, y + 14), (x - 7, y + 12))
            s.disc("#fff4d0", x - 2.8, y + 3, .7)
            continue
        s.box(colour, x - 7, y - 10.2, 14, 22.2)
        for top, tall in ((-8, 8), (2, 8)):
            s.box(mix(colour, "#201830", .22), x - 5, y + top, 10, tall, .6)
            s.box(mix(colour, "#ffffff", .12), x - 4.2, y + top + .8, 8.4, tall - 1.6, .4)
        s.disc("#fff0c0", x + 5.6, y + 1, .8)


def glass(s):
    s.sky("#0c2038", "#1c5878", "#80c8d0")
    s.glow("#c0fff0", 0, -6, 44, .5)
    s.ridge("#2c7890", 28, 16, 8)
    for x, y, wide, tall, turn in ((-34, 40, 9, 40, -.3), (34, 42, 10, 44, .3), (-18, 42, 10, 58, -.14), (19, 44, 10, 60, .16),
                                   (0, 46, 13, 84, 0), (-56, 44, 8, 34, -.4), (58, 46, 9, 36, .4), (-9, 48, 7, 30, -.35),
                                   (11, 50, 7, 28, .4)):
        def put(colour, *points):
            s.shape(colour, *((x + px * wide - py * tall * turn, y + py * tall) for px, py in points))
        put("#d8fff8", (-1, 0), (-1, -.72), (-.3, -1), (-.3, 0))
        put("#70d0dc", (-.3, 0), (-.3, -1), (.45, -.8), (.45, 0))
        put("#3490b0", (.45, 0), (.45, -.8), (1, -.62), (1, 0))
        put("#a8f0f0", (-1, -.72), (-.3, -1), (.45, -.8), (-.25, -.62))
    s.shape("#0c2c44", (s.left, 40), (-30, 36), (0, 42), (34, 36), (s.right, 40), (s.right, s.bottom), (s.left, s.bottom))
    for number, colour in enumerate(("#ff8c98", "#ffd070", "#90f0a0", "#80b0ff")):
        s.line(colour, .8, (0, -20), (s.right, -34 + number * 6))
    s.line("#ffffff", 1, (s.left, -10), (0, -20))


def signal(s):
    s.sky("#081424", "#143c4c", "#e07850", bottom=26)
    s.stars(110, 0)
    s.ridge("#1c3444", 26, 14, 10)
    s.ridge("#0c1c28", 34, 9, 14)
    for r in range(4):
        s.arc(mix("#ffd080", "#205060", r * .25), 1.3, 0, -26, 11 + r * 9, 205, 250)
        s.arc(mix("#ffd080", "#205060", r * .25), 1.3, 0, -26, 11 + r * 9, 290, 335)
    s.line("#d8dce0", 1, (-13, 34), (-1.5, -24))
    s.line("#d8dce0", 1, (13, 34), (1.5, -24))
    for step in range(8):
        y, below = 34 - step * 7.2, 34 - (step + 1) * 7.2
        a, b = 13 - step * 1.43, 13 - (step + 1) * 1.43
        s.line("#c05048" if step % 2 else "#d8dce0", .7, (-a, y), (b, below))
        s.line("#c05048" if step % 2 else "#d8dce0", .7, (a, y), (-b, below))
    s.glow("#ff6050", 0, -26, 10, 1)
    s.disc("#ffe0d0", 0, -26, 1.8)
    s.box("#182830", 16, 24, 17, 11)
    s.shape("#0c1820", (14, 24), (35, 24), (30, 18), (19, 18))
    s.box("#ffd070", 20, 27, 5, 4)
    s.sky("#0a161e", "#04080c", top=34)


def tide(s):
    s.sky("#f8c0a0", "#fce4c0", "#c0e4e0", bottom=10)
    s.disc("#fff4e0", -22, -22, 8)
    for number, colour in enumerate(("#6cc0c0", "#3c9cac", "#1f7690")):
        y = 6 + number * 13
        wave = [(s.left + (s.right - s.left) * t / 120, y + 3 * math.sin(t / 120 * math.pi * 9 + number * 1.7))
                for t in range(121)]
        if number == 1:  # A whale between the first wave and the second.
            s.disc("#28406c", 8, 14, 26, 17)
            s.shape("#28406c", (-14, 12), (-34, -6), (-44, -8), (-37, -1), (-41, 8), (-32, 5), (-12, 22))
            s.disc("#e8f0f0", 14, 22, 19, 8)
            s.disc("#101c38", 24, 10, 1.6)
            s.disc("#ffffff", 24.5, 9.5, .5)
            for dx in (-1, 0, 1):
                s.line("#e8fcfc", 1.2, (10, -4), (10 + dx * 3, -16), (10 + dx * 9, -18 + abs(dx) * 5))
        s.shape(colour, *wave, (s.right, s.bottom), (s.left, s.bottom))
        s.line("#eafaf6", .9, *wave)
    s.shape("#d86048", (-46, 38), (-24, 38), (-28, 44), (-42, 44))
    s.shape("#ffffff", (-34, 18), (-34, 37), (-25, 37))
    s.shape("#f0e0d0", (-35, 22), (-35, 37), (-42, 37))


def bakery(s):
    s.sky("#241848", "#583078", "#b05890")
    s.stars(130, s.bottom)
    s.glow("#ffc8a0", 0, 4, 42, .35)
    s.disc("#d89a58", 0, 5, 30)
    s.disc("#f080a8", 0, 3, 28)
    s.disc("#f8a0c0", -3, 0, 22)
    s.disc("#c07c40", 0, 4, 10.5)
    s.disc("#4a2868", 0, 5, 9)
    sweets = ("#ffe070", "#70e0d8", "#ffffff", "#8090f0")
    for number in range(34):
        turn = number * 2.399
        r = 14 + number % 4 * 3.4
        x, y = r * math.cos(turn), 2 + r * math.sin(turn)
        s.line(sweets[number % 4], 1.3, (x, y), (x + 2.4 * math.cos(turn * 3), y + 2.4 * math.sin(turn * 3)))
    # The oven that goes around it.
    s.arc("#ffe8d0", .5, 0, 5, 41, 200, 330)
    s.box("#e8ecf4", 28, -30, 15, 11, 2)
    s.box("#ffb050", 31, -27, 9, 5, 1)
    s.glow("#ffb050", 35, -25, 8, .5)
    for x in (18, 44):
        s.box("#5878c8", x, -28, 9, 7, .5)
    s.shape("#d86048", (31, -30), (40, -30), (35.5, -36))
    s.disc("#f0c888", -40, 30, 6)
    s.disc("#583078", -40, 30, 2)


def snail(s):
    s.sky("#fce8b0", "#f8c890", "#e89878", bottom=22)
    s.disc("#fff8e0", 30, -26, 8)
    s.ridge("#c88068", 22, 20, 15, True)
    s.ridge("#8c9c58", 26, 10, 22, True)
    s.sky("#6c8848", "#3c5434", top=25)
    s.line("#6a4a38", 1.1, (s.left, 33), (s.right, 33))
    s.line("#6a4a38", 1.1, (s.left, 37), (s.right, 37))
    at = s.left - s.left % 6 - 6
    while at < s.right:
        s.box("#523828", at, 32, 1.6, 6.4)
        at += 6
    for x, colour in ((-38, "#4c80a8"), (-62, "#c85c50"), (-86, "#d8a848")):
        s.box(colour, x - 10, 14, 20, 17, 2)
        s.box("#f4ecd8", x - 11, 12, 22, 3.4, 1.5)
        for dx in (-6, 1):
            s.box("#fff0b8", x + dx, 18, 5, 6, .8)
        for dx in (-5, 5):
            s.disc("#3a3034", x + dx, 32, 3)
        s.line("#3a3034", 1.2, (x + 10, 28), (x + 15, 28))
    s.box("#e8c088", -20, 25, 46, 9, 4.5)
    s.disc("#e8c088", 29, 20, 7, 9)
    s.line("#e8c088", 5, (24, 29), (29, 20))
    for x, y in ((28, 1), (36, 3)):
        s.line("#e8c088", 1.5, (31, 15), (x, y))
        s.disc("#ffffff", x, y, 2.6)
        s.disc("#2a2030", x + .7, y, 1.2)
    s.arc("#8a5a48", .8, 30, 20, 4, 20, 100)
    s.disc("#a85c48", 0, 10, 20)
    spiral = [((17 - t * .125) * math.cos(t * .16), 10 + (17 - t * .125) * math.sin(t * .16)) for t in range(128)]
    s.line("#f0b878", 2.6, *spiral)
    s.box("#6a4a50", -6, -20, 7, 12, 1)
    s.box("#8a6468", -8, -22, 11, 3.4, 1)
    for number, (x, y) in enumerate(((-6, -27), (-13, -33), (-23, -37))):
        s.disc(mix("#ffffff", "#f8c890", .15 + .15 * number), x, y, 3.4 + number * 1.3)


def ferry(s):
    s.sky("#9cb0b8", "#c4d0d0", "#dce0d8")
    s.disc("#f8f0dc", 20, -26, 7)
    s.glow("#fff4dc", 20, -26, 20, .5)
    s.ridge("#a8b8bc", 6, 24, 11)
    s.ridge("#8ea2a8", 12, 14, 9)
    x = s.left
    while x < s.right:
        s.pine("#748c90", x, 14 + s.chance.uniform(-1, 2), s.chance.uniform(.7, 1.2))
        x += s.chance.uniform(6, 12)
    s.sky("#88a0a4", "#3c5860", top=15)
    s.shape("#28424c", (-30, 18), (32, 18), (26, 32), (-24, 32))
    s.shape("#c4584c", (-26.6, 26), (28.7, 26), (26, 32), (-24, 32))
    s.box("#f0ece0", -20, 6, 38, 12, 1)
    s.box("#f0ece0", -10, -3, 20, 10, 1)
    s.box("#28424c", -12, -5, 24, 2.4, 1)
    for at in range(5):
        s.disc("#ffd070", -14 + at * 7, 12, 1.9)
    s.box("#34525c", -7, 0, 14, 4, .8)
    s.box("#e0a040", 11, -10, 5, 17)
    s.box("#28424c", 11, -10, 5, 4)
    s.glow("#ffe8a8", -7, 1, 12, .7)
    for _ in range(24):
        y = s.chance.uniform(34, s.bottom)
        x = s.chance.uniform(s.left, s.right)
        s.line("#b4c8c8", .5, (x, y), (x + s.chance.uniform(5, 18), y))
    fog = Image.new("L", (s.w // 8, s.h // 8))
    pen = ImageDraw.Draw(fog)
    for _ in range(16):
        (x, y), = s.at((s.chance.uniform(s.left, s.right), s.chance.uniform(16, 40)))
        wide = s.unit * s.chance.uniform(14, 34)
        pen.ellipse([v / 8 for v in (x - wide, y - wide * .11, x + wide, y + wide * .11)], 150)
    s.image.paste((226, 232, 230), mask=fog.filter(ImageFilter.GaussianBlur(6)).resize(s.image.size))


def marble(s):
    s.sky("#183c4c", "#2c6c74", "#e8c080")
    for x, tall in ((-44, 60), (-20, 44), (6, 52), (30, 38), (54, 58), (-70, 50), (80, 48)):
        s.box("#215460", x, 40 - tall, 10, tall + 60)
    ramps = (((-40, -30), (22, -18)), ((36, -8), (-26, 6)), ((-38, 16), (26, 30)))
    for (x1, y1), (x2, y2) in ramps:
        s.line("#7a4c30", 4.4, (x1, y1 + 2), (x2, y2 + 2))
        s.line("#e8b070", 2, (x1, y1), (x2, y2))
        for share in (.15, .5, .85):
            x, y = x1 + (x2 - x1) * share, y1 + (y2 - y1) * share
            s.box("#9c6840", x - 1, y + 3, 2, 7)
    for x, y, r, colour in ((-2, -30, 7, "#4cc0e0"), (6, -9, 5, "#f06a50"), (-14, 14, 6, "#a878e0")):
        s.disc("#143038", x + 1.4, y + 1.2, r)
        s.disc(colour, x, y, r)
        s.arc(mix(colour, "#ffffff", .55), r * .3, x, y, r * .66, 20, 140)
        s.disc("#ffffff", x - r * .36, y - r * .4, r * .24)
    s.box("#c05840", 24, 34, 16, 13, 1.5)
    s.box("#f4e8d0", 26, 37, 12, 7, .8)
    s.shape("#c05840", (26, 37), (32, 41), (38, 37))


# The name: its painter, the colour of its title and of the edge around it.
GAMES = {
    "Harbour Lights": (harbour, "#ffe9b8", "#2a2048"),
    "Cloudberry Farm": (farm, "#ffffff", "#2c6a48"),
    "Copper Comet Rally": (rally, "#fff2d0", "#8a2f1c"),
    "Tin Rockets": (rockets, "#ffd45c", "#3a1c5c"),
    "Lantern Row": (lanterns, "#ffd890", "#1a1230"),
    "Paper Orchard": (orchard, "#d8584c", "#fff6ea"),
    "Moss and Ember": (ember, "#ffb860", "#0c1c18"),
    "Teapot Kingdoms": (teapot, "#ffffff", "#54488c"),
    "Nine Small Doors": (doors, "#fff0d0", "#18222e"),
    "Glass Meridian": (glass, "#e8fffc", "#0c3450"),
    "Quiet Signal": (signal, "#f0f4f4", "#0c2430"),
    "Second Tide": (tide, "#1f5c78", "#fff6e8"),
    "Low Orbit Bakery": (bakery, "#fff0f4", "#702c68"),
    "The Snail Express": (snail, "#8c3c34", "#fff4d8"),
    "Fogbound Ferry": (ferry, "#28424c", "#f0f2ec"),
    "Marble Courier": (marble, "#ffe8c0", "#143440"),
}


def font_file():
    """A bold typeface that this computer has."""
    found = subprocess.run(["fc-match", "-f", "%{file}", "DejaVu Sans:bold:condensed"], capture_output=True, text=True)
    return found.stdout or "DejaVuSans-Bold.ttf"


def title(image, name, colour, edge):
    """The game's name, in lines: above the subject of a tall picture, and
    beside that of a wide one."""
    width, height = image.size
    words, tall = name.upper().split(), height > width
    half = (len(words) + 1) // 2 if words[1] != "AND" else 1
    lines = [" ".join(words[:half]), " ".join(words[half:])]
    # In lists only the square middle of a cover is shown, on its card the badge
    # and the menu are at the top, and Home cuts the upper and lower edge of a wide
    # picture. The name keeps out of all that.
    path, size = font_file(), int(width * (.105 if tall else .075))
    pen = ImageDraw.Draw(image)
    while max(pen.textlength(line, ImageFont.truetype(path, size)) for line in lines) > width * (.86 if tall else .42):
        size -= 2
    font, y = ImageFont.truetype(path, size), height * (.178 if tall else .265)
    for line in lines:
        pen.text((width * (.5 if tall else .06), y), line, colour, font, anchor="ma" if tall else "la", stroke_width=max(size // 11, 2), stroke_fill=edge)
        y += size * 1.04


def picture(name, width, height, middle, lettered=True, **place):
    painter, colour, edge = GAMES[name]
    scene = Scene(width, height, middle, name, **place)
    painter(scene)
    if lettered:
        title(scene.image, name, colour, edge)
    return scene.image.resize((width, height), Image.LANCZOS)


def covers(name, folder, product_id):
    """The three files that the catalogue keeps, under their names there."""
    folder = Path(folder)
    picture(name, 600, 900, .66, size=.88).save(folder / f"{product_id}-cover-600.png")
    picture(name, 960, 540, .5, across=.7, size=.74).save(folder / f"{product_id}-hero-960.png")
    picture(name, 256, 256, .52, False).resize((64, 64), Image.LANCZOS).save(folder / f"{product_id}-64.png")


if __name__ == "__main__":
    for each in GAMES:
        covers(each, sys.argv[1], each.lower().replace(" ", "-"))
