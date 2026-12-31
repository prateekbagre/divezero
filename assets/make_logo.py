"""Generate the DiveZero logo: depth-gradient badge + ring/waterline/dive mark.

Run: python assets/make_logo.py
Output: assets/logo.png (1024x1024, transparent corners via rounded badge).
"""
from PIL import Image, ImageDraw

S = 4  # supersample factor for anti-aliasing
W = 1024 * S

img = Image.new("RGBA", (W, W), (0, 0, 0, 0))
d = ImageDraw.Draw(img)

# Badge: rounded square mask + vertical depth gradient (light surface -> deep)
top = (56, 189, 248, 255)    # #38BDF8  (divezero accent)
bot = (3, 105, 161, 255)     # #0369A1  deep ocean
radius = int(W * 0.20)
mask = Image.new("L", (W, W), 0)
ImageDraw.Draw(mask).rounded_rectangle([0, 0, W - 1, W - 1], radius=radius, fill=255)
grad = Image.new("RGBA", (W, W))
for y in range(W):
    t = y / (W - 1)
    col = tuple(int(top[i] + (bot[i] - top[i]) * t) for i in range(3)) + (255,)
    ImageDraw.Draw(grad).line([(0, y), (W, y)], fill=col)
img.paste(grad, (0, 0), mask)

cx = W // 2
cy = W // 2
WHITE = (255, 255, 255, 255)

# Ring (the "zero"): donut via outer circle minus inner circle
ring_r = int(W * 0.30)
ring_w = int(W * 0.105)
inner_r = ring_r - ring_w

ring = Image.new("RGBA", (W, W), (0, 0, 0, 0))
rd = ImageDraw.Draw(ring)
rd.ellipse([cx - ring_r, cy - ring_r, cx + ring_r, cy + ring_r], fill=WHITE)
rd.ellipse([cx - inner_r, cy - inner_r, cx + inner_r, cy + inner_r], fill=(0, 0, 0, 0))
img.paste(ring, (0, 0), ring.getchannel("A"))

# Water: white fill clipped to the ring's inner circle, lower portion
mask = Image.new("L", (W, W), 0)
ImageDraw.Draw(mask).ellipse(
    [cx - inner_r, cy - inner_r, cx + inner_r, cy + inner_r], fill=255
)
water = Image.new("RGBA", (W, W), (0, 0, 0, 0))
water_y = cy + inner_r // 4  # waterline a quarter up from the bottom
ImageDraw.Draw(water).rectangle(
    [cx - inner_r, water_y, cx + inner_r, cy + inner_r + ring_w], fill=WHITE
)
img.paste(water, (0, 0), mask)

# Dive marker: small triangle above the ring pointing down at it
tri_base_y = int(W * 0.155)
tri_h = int(W * 0.155)
half_w = int(W * 0.075)
ImageDraw.Draw(img).polygon(
    [(cx - half_w, tri_base_y), (cx + half_w, tri_base_y), (cx, tri_base_y + tri_h)],
    fill=WHITE,
)

img = img.resize((1024, 1024), Image.LANCZOS)
img.save("assets/logo.png")
print("saved assets/logo.png", img.size)
