# dmgbuild settings for the Hotline installer disk image.
# Used by scripts/package.sh:  dmgbuild -s scripts/dmg_settings.py -D app=... -D background=...
import os

app = defines["app"]  # noqa: F821  (provided by dmgbuild)
background = defines["background"]  # noqa: F821
icon = defines.get("icon")  # noqa: F821

format = "UDZO"
filesystem = "HFS+"
files = [app]
symlinks = {"Applications": "/Applications"}

# Window: 660x420 of content plus the title bar.
window_rect = ((240, 160), (660, 448))
default_view = "icon-view"
show_status_bar = False
show_tab_view = False
show_toolbar = False
show_pathbar = False
show_sidebar = False
show_icon_preview = False
include_icon_view_settings = True
include_list_view_settings = False

arrange_by = None
grid_offset = (0, 0)
grid_spacing = 100
scroll_position = (0, 0)
label_pos = "bottom"
text_size = 13
icon_size = 128
icon_locations = {
    os.path.basename(app): (170, 205),
    "Applications": (490, 205),
}
