# enzimOS boot animation: the sphere materialises from its particles, breathes while Android boots, fades out
import numpy as np, os, sys
from PIL import Image
S = os.path.dirname(os.path.abspath(__file__))  # src/ in, build/ out; W = H = 1080
def lum(p):  # white-on-transparent art → coverage
    im = Image.open(p).convert("RGBA"); a = np.asarray(im, dtype=np.float32) / 255.0
    return a[..., 3] * a[..., :3].mean(axis=2)
mark = lum(f"{S}/src/mark440.png")
stack = lum(f"{S}/src/stack560.png")
word = stack[int(stack.shape[0] * 0.80):]            # the ENZIMOS wordmark under the sphere
rows = np.where(word.max(axis=1) > 0.02)[0]; word = word[rows.min():rows.max() + 1]
pw = lum(f"{S}/src/powered.png")
rng = np.random.default_rng(7)
def place(canvas, art, cx, cy, alpha=1.0):
    h, w = art.shape; y, x = int(cy - h / 2), int(cx - w / 2)
    canvas[y:y + h, x:x + w] = np.maximum(canvas[y:y + h, x:x + w], art * alpha)
noise = rng.random(mark.shape).astype(np.float32)
# particles arrive roughly from the lit side first (top-left → bottom-right), with grain
yy, xx = np.mgrid[0:mark.shape[0], 0:mark.shape[1]].astype(np.float32) / mark.shape[0]
order = 0.55 * noise + 0.45 * (xx + yy) / 2.0
phase = rng.random(mark.shape).astype(np.float32) * 2 * np.pi
def ease(t): return 1 - (1 - min(max(t, 0), 1)) ** 3
def frame(sphere, text_a):
    c = np.zeros((H, W), np.float32)
    place(c, sphere, W / 2, 400)
    place(c, pw * 0.55, W / 2, 735, text_a)
    place(c, word * 0.95, W / 2, 800, text_a)
    return Image.fromarray((np.clip(c, 0, 1) * 255).astype(np.uint8), "L")
out = f"{S}/build"; os.system(f"rm -rf {out}; mkdir -p {out}/part0 {out}/part1 {out}/part2")
N0, N1, N2 = 42, 60, 15
for f in range(N0):  # intro 1.4 s
    u = min(f / (N0 - 10), 1.0); t = u * u * (3 - 2 * u)   # smoothstep: sphere done by frame 32
    m = np.clip((t * 1.25 - order) / 0.12, 0, 1)
    frame(mark * m, ease((f - 22) / 18)).save(f"{out}/part0/{f:03d}.png", optimize=True)
for f in range(N1):  # loop 2 s: particles shimmer, seamless
    tw = 0.86 + 0.14 * np.cos(2 * np.pi * f / N1 + phase)
    frame(mark * tw, 1.0).save(f"{out}/part1/{f:03d}.png", optimize=True)
for f in range(N2):  # outro 0.5 s
    k = 1 - ease((f + 1) / N2)
    frame(mark * k, k).save(f"{out}/part2/{f:03d}.png", optimize=True)
open(f"{out}/desc.txt", "w").write(f"{W} {H} 30\nc 1 0 part0 #000000\nc 0 0 part1 #000000\nc 1 0 part2 #000000\n")
