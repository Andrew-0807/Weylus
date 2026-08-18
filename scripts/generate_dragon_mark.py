import os
from PIL import Image, ImageDraw

os.makedirs('www/static/fonts', exist_ok=True)
os.makedirs('www/static', exist_ok=True)

# Generate a high-res transparent 256x256 dragon mark PNG
img = Image.new('RGBA', (256, 256), (0, 0, 0, 0))
draw = ImageDraw.Draw(img)

# Polygon points defining a sharp, sleek stylized dragon/wyvern mark
# Wings extended, sharp geometric tail & head in electric ink violet (#6d5cff)
accent_color = (109, 92, 255, 255)
accent_light = (133, 119, 255, 255)
head_color = (244, 244, 248, 255)

# Outer wing outline & body points
wing_left = [(128, 45), (70, 75), (30, 115), (60, 135), (100, 125), (120, 145), (110, 185), (128, 225)]
wing_right = [(128, 45), (186, 75), (226, 115), (196, 135), (156, 125), (136, 145), (146, 185), (128, 225)]

draw.polygon(wing_left, fill=accent_color)
draw.polygon(wing_right, fill=accent_color)

# Dragon head crest
head = [(128, 20), (142, 50), (128, 65), (114, 50)]
draw.polygon(head, fill=head_color)

# Tail & diamond core
core = [(128, 65), (150, 110), (128, 160), (106, 110)]
draw.polygon(core, fill=accent_light)

# Resize to 128x128 with Lanczos for smooth crisp rendering
img_resized = img.resize((128, 128), Image.Resampling.LANCZOS)
img_resized.save('www/static/weylus-mark.png')
print("Successfully generated www/static/weylus-mark.png")
