"""Draws the 8-bit icon from the letters below and writes vrompt.ico, vrompt.icns and vrompt.png. python icon.py (needs Pillow)"""
from PIL import Image
P = {'.': (0, 0, 0, 0), 'k': (22, 18, 44, 255), 'v': (74, 52, 150, 255), 'V': (104, 78, 196, 255), 'L': (150, 124, 236, 255), 'd': (52, 36, 110, 255),
     'w': (244, 240, 255, 255), 'g': (186, 176, 222, 255), 'r': (255, 72, 72, 255), 'R': (186, 30, 58, 255), 'p': (255, 168, 160, 255)}
BIG = """
................................
................................
....kkkkkkkkkkkkkkkkkkkkkkkk....
...kLLLLLLLLLLLLLLLLLLLLLLLLk...
..kLLVVVVVVVVVVVVVVVVVVVVVVVVk..
..kLVVVVVVVVVVVVVVVVVVVVVVVVvk..
..kLVVVVVVVVVVVVVVVVVVVVVVVVvk..
..kLVVVVVVVVVVVVVVVVVVVVVVVVvk..
..kLVVkkkkVVVVVVVVVkkkkkkVVVvk..
..kLVVkwwkkVVVVVVkkrrrrrrkkVvk..
..kLVVkwwwkkVVVVVkrrprrrrrkVvk..
..kLVVkkwwwkkVVVkrrpprrrrrrkvk..
..kLVVVkkwwwkkVVkrrprrrrrrrkvk..
..kLVVVVkkwwwkVVkrrrrrrrrrrkvk..
..kLVVVVkkwwgkVVkrrrrrrrrrRkvk..
..kLVVVkkwwgkkVVkrrrrrrrrrRkvk..
..kLVVkkwwgkkVVVkrrrrrrrrRRkvk..
..kLVVkwwgkkVVVVVkrrrrrrRRkVvk..
..kLVVkggkkVVVVVVkkRRRRRRkkVvk..
..kLVVkkkkVVVVVVVVVkkkkkkVVVvk..
..kLVVVVVVVVVVVVVVVVVVVVVVVVvk..
..kLVVVVVVVVVVVVVVVVVVVVVVVVvk..
..kVVVVVVVVVVVVVVVVVVVVVVVVvvk..
...kvvvvvvvvvvvvvvvvvvvvvvvvk...
....kkkkkvvvvvkkkkkkkkkkkkkk....
........kvvvvk..................
........kvvvk...................
........kvvk....................
........kvk.....................
........kk......................
................................
................................
"""
SMALL = """
................
.kkkkkkkkkkkkkk.
kLLLLLLLLLLLLLLk
kLVVVVVVVVVVVVvk
kLwwVVVVVrrrrVvk
kLVwwVVVrprrrrvk
kLVVwwVVrrrrrrvk
kLVVwwVVrrrrrRvk
kLVwwVVVrrrrRRvk
kLwwVVVVVRRRRVvk
kLVVVVVVVVVVVVvk
kvvvvvvvvvvvvvvk
.kkkvvkkkkkkkkk.
...kvk..........
...kk...........
................
"""
def draw(t):
    rows = t.split(); n = len(rows); assert all(len(r) == n for r in rows), [len(r) for r in rows]
    i = Image.new('RGBA', (n, n)); i.putdata([P[c] for r in rows for c in r]); return i
big, small = draw(BIG), draw(SMALL)
def at(n): return (small if n < 32 else big).resize((n, n), Image.NEAREST if n % (16 if n < 32 else 32) == 0 else Image.BOX)
sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
all_ = [at(n) for n in sizes]
all_[-1].save('vrompt.ico', sizes=[(n, n) for n in sizes], append_images=all_[:-1])
at(1024).save('vrompt.icns', append_images=[at(n) for n in (16, 32, 64, 128, 256, 512)])
at(512).save('vrompt.png', optimize=True)
