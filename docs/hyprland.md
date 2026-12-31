# Klangbild on Hyprland

Every Klangbild window is a normal top-level window. Hyprland can tile, float, group, pin and move
each one. To open a panel in a window of its own, press `Ctrl+N`, drag its tab out of the window, or
use the panel menu.

## Names to match

| Window | Class (app ID) | Title |
|---|---|---|
| Main window | `klangbild` | `Klangbild` |
| Detached windows | `klangbild.window-2`, `klangbild.window-3`, … | `Klangbild 2`, `Klangbild 3`, … |

- Names never change with the signal or the layout.
- A new window takes the lowest free number. A saved layout keeps the numbers of its windows, also
  after a restart, so rules keep matching.
- Settings → Windows lists the open windows. Click an app ID to copy it.
- `hyprctl clients` shows the same names as `class` and `title`.

## What Klangbild restores, and what it cannot

Wayland does not let an app place its own windows. Klangbild restores the windows of a layout, their
panels and the size it asks for. Position, workspace, monitor and the final size belong to Hyprland,
so set them with rules.

## Example rules

For Hyprland 0.55 or newer, in `~/.config/hypr/hyprland.lua`. Take what you need.

```lua
-- Main window on workspace 5, without switching to it.
hl.window_rule({
    name = "klangbild-main",
    match = { class = "klangbild" },
    workspace = "5 silent",
})

-- Second window: a small floating meter in the top right corner, on every workspace.
hl.window_rule({
    name = "klangbild-meter",
    match = { class = "klangbild\\.window-2" },
    float = true,
    pin = true,
    size = { 380, 460 },
    move = { "monitor_w-window_w-20", 20 },
    no_initial_focus = true,
})

-- All other detached windows share workspace 6.
hl.window_rule({
    name = "klangbild-others",
    match = { class = "klangbild\\.window-([3-9]|[0-9]{2,})" },
    workspace = "6 silent",
})
```

To send a window to a certain monitor, use for example `monitor = "DP-2"`. `hyprctl monitors` lists
the names.

Hyprland reads the class as a regular expression that must match completely, so `klangbild` does not
match the detached windows. The dot is escaped as `\\.` because it stands for any character.

## Tips

<img src="images/narrow.png" alt="All panels in a narrow tile" width="280">

- **Bare mode** (`B`) hides everything but the signal in one window, which suits small tiles. `B` or
  `Esc` brings the controls back. The layout remembers it for each window.
- Closing a detached window returns its panels to the main window. Settings → Windows can change that
  to closing them. `Ctrl+Shift+T` reopens a closed panel.
- Closing the main window quits the app and keeps the layout.
- On a hidden workspace a window is not drawn and uses no graphics time. Its history continues.
- The window library (winit 0.30) has no file drop on native Wayland. Use `Ctrl+O` or paste a
  path into the file audit.

The example rules and the `monitor` option were tested with Hyprland 0.57.2 in a nested session. For all options see the
[window rules](https://wiki.hypr.land/Configuring/Basics/Window-Rules/) in the Hyprland wiki.
