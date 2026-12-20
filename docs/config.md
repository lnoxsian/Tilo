# Configuration

---

## Config File Location

| Condition | Path |
|---|---|
| `$XDG_CONFIG_HOME` is set | `$XDG_CONFIG_HOME/tilo/config` |
| `$XDG_CONFIG_HOME` is unset | `~/.config/tilo/config` |

If the file is absent on startup, tilo creates the parent directory and writes a built-in template, then parses it. The template contains example values and comments explaining every directive.

---

## Parser

The parser is line-oriented and whitespace-delimited:

- `#` starts a comment and is ignored until end of line, **except** when a `#RGB`, `#RRGGBB`, or `#RRGGBBAA` hex color token follows a directive on the same line.
- Quoted strings (`"like this"`) preserve internal spaces and allow multi-word font names.
- Numbers are parsed as `u32` integers or `f32` floats.
- Boolean values accept `true`/`false`, `1`/`0`, and `yes`/`no`.
- `$mod` in keybind definitions expands to the configured `mod_key`.

Parse errors report a line number and message. Invalid configurations during hot-reload keep the previous configuration intact.

---

## Defaults

| Setting | Default |
|---|---|
| Modifier | `Mod4` (Super / Win key) |
| Font | `monospace` |
| Terminal | `foot` |
| Layout | `bsp` |
| Border width | `2` px |
| Inner gap | `8` px |
| Outer gap | `8` px |
| Master ratio | `0.60` |
| Workspace click | enabled |
| Workspace wheel | enabled |
| Tab index display | disabled |
| Tab max width | `160` px |
| Tab click | enabled |
| Tab wheel | enabled |
| Focus on hover | disabled (`false`, click-to-focus) |

---

## General Directives

### Modifier Key

```
mod_key Mod4
```

Sets the primary modifier. Also accepted as `mod` or `modifier`.

Available modifiers: `Shift`, `Control` / `Ctrl`, `Alt` / `Mod1`, `Mod2`, `Mod3`, `Mod4` / `Super` / `Win`, `Mod5`, `Lock`.

### Font

```
font "monospace 10"
font "JetBrainsMono Nerd Font 11"
font 6x13
```

The font applies to both the status bar and launcher unless overridden by `bar_font` or `launcher_font`. See [themes.md](themes.md) for font format details.

### Terminal

```
terminal foot
terminal alacritty
terminal "xterm -fa monospace -fs 12"
```

Command used by `bind $mod+Return spawn $terminal` in the default bindings.

### Default Layout

```
layout bsp
layout master
layout grid
layout tabbed
layout monocle
```

See [layouts.md](layouts.md) for all layout names. This sets the starting layout for every workspace.

### Border Width

```
border_width 2
```

Width of the X11 border around managed windows, in pixels.

### Gaps

```
inner_gap 8    # space between neighboring tiled windows
outer_gap 8    # space between windows and monitor edges
```

Both values are in pixels. Set to `0` to disable gaps.

### Master Ratio

```
master_ratio 0.60
```

Proportion of the usable area given to the master pane in master-oriented layouts. Must be between `0.0` and `1.0`. Default is `0.60`.

---

## Theme and Color Directives

See [themes.md](themes.md) for the full color system reference. Quick reference:

```
# Global palette
bg #1a1b26
fg #c0caf5
active_bg #7aa2f7
active_fg #15161e
urgent_bg #f7768e
urgent_fg #15161e
inactive_fg #555566

# Window borders
border_focused #ffffff
border_normal #444444
border_urgent #ff0000

# Status bar overrides (prefix: bar_)
bar_bg #16161e
bar_fg #c0caf5
bar_font "monospace 10"
bar_opacity 1.0                   # 0.0..1.0 (default: 1.0, requires compositor like picom)
bar_transparency_mode window      # window | background | none

# Launcher overrides (prefix: launcher_)
launcher_bg #1a1b26
launcher_fg #c0caf5
launcher_font "monospace 11"
launcher_opacity 1.0              # 0.0..1.0 (default: 1.0, requires compositor like picom)
launcher_transparency_mode window # window | background | none
```

---

## Keybindings

### Syntax

```
bind <Modifier+...+Key> <Action> [Arguments...]
```

`$mod` expands to the configured `mod_key`. The key name is case-insensitive and follows X11 keysym names (e.g. `Return`, `space`, `h`, `F1`, `Tab`, `grave`, `bracketleft`).

If **any** `bind` directive is present, it completely replaces the built-in default binding list. Start from the generated template to retain standard bindings.

### Available Actions

| Action | Arguments | Description |
|---|---|---|
| `spawn` | `<command>` | Launch via `sh -c "<command>"` |
| `close` | — | Close focused window (ICCCM WM_DELETE_WINDOW) |
| `focus` | `left`/`right`/`up`/`down` | Focus window in direction |
| `move` | `left`/`right`/`up`/`down` | Move focused window in direction |
| `workspace` | `1`–`9` | Switch to workspace |
| `move_to_workspace` | `1`–`9` | Send focused window to workspace |
| `toggle_floating` | — | Toggle floating state |
| `toggle_fullscreen` | — | Toggle fullscreen state |
| `launcher` | — | Open application launcher |
| `toggle_scratchpad` | — | Show/hide the scratchpad window |
| `set_scratchpad` | — | Designate focused window as scratchpad |
| `focus_monitor` | `left`/`right` | Focus adjacent monitor |
| `move_to_monitor` | `left`/`right` | Send window to adjacent monitor |
| `resize` | `left`/`right`/`up`/`down` | Resize focused tiled pane or floating window |
| `split` | `vertical`/`horizontal` | Preselect BSP split direction |
| `cycle_layout` | — | Cycle to next layout |
| `rotate_master` | — | Rotate master orientation |
| `layout` | `<layout_name>` | Switch to specific layout |
| `focus_tab` | `next`/`prev` | Focus next/previous tab |
| `close_tab` | — | Close focused tab |
| `reload` | — | Hot-reload configuration |
| `volume_up` | `[step]` | Increase volume by `step`% (default `5`) |
| `volume_down` | `[step]` | Decrease volume by `step`% (default `5`) |
| `volume_mute` | — | Toggle audio mute |
| `brightness_up` | `[step]` | Increase screen brightness by `step`% (default `5`, alias `bright_up`) |
| `brightness_down` | `[step]` | Decrease screen brightness by `step`% (default `5`, alias `bright_down`) |
| `exit` | — | Quit tilo |
| `exit_menu` | — | Open exit/power menu in launcher |
| `quit` | — | Alias for `exit` |

### Default Bindings

```
bind $mod+Return       spawn foot
bind $mod+d            launcher
bind $mod+Shift+q      exit_menu
bind $mod+q            close
bind $mod+Shift+r      reload

# Focus
bind $mod+h            focus left
bind $mod+j            focus down
bind $mod+k            focus up
bind $mod+l            focus right
bind $mod+Left         focus left
bind $mod+Down         focus down
bind $mod+Up           focus up
bind $mod+Right        focus right

# Move
bind $mod+Shift+h      move left
bind $mod+Shift+j      move down
bind $mod+Shift+k      move up
bind $mod+Shift+l      move right

# Workspaces
bind $mod+1            workspace 1
bind $mod+2            workspace 2
bind $mod+3            workspace 3
bind $mod+4            workspace 4
bind $mod+5            workspace 5
bind $mod+6            workspace 6
bind $mod+7            workspace 7
bind $mod+8            workspace 8
bind $mod+9            workspace 9

bind $mod+Shift+1      move_to_workspace 1
bind $mod+Shift+2      move_to_workspace 2
bind $mod+Shift+3      move_to_workspace 3
bind $mod+Shift+4      move_to_workspace 4
bind $mod+Shift+5      move_to_workspace 5
bind $mod+Shift+6      move_to_workspace 6
bind $mod+Shift+7      move_to_workspace 7
bind $mod+Shift+8      move_to_workspace 8
bind $mod+Shift+9      move_to_workspace 9

# Layouts
bind $mod+Space        cycle_layout
bind $mod+r            rotate_master
bind $mod+Shift+Space  toggle_floating
bind $mod+f            toggle_fullscreen

# BSP
bind $mod+v            split vertical
bind $mod+b            split horizontal
bind $mod+Ctrl+Left    resize left
bind $mod+Ctrl+Right   resize right
bind $mod+Ctrl+Up      resize up
bind $mod+Ctrl+Down    resize down

# Scratchpad
bind $mod+grave        toggle_scratchpad
bind $mod+Shift+grave  set_scratchpad

# Tabs
bind $mod+Tab          focus_tab next
bind $mod+Shift+Tab    focus_tab prev

# Monitors
bind $mod+comma        focus_monitor left
bind $mod+period       focus_monitor right
bind $mod+Shift+comma  move_to_monitor left
bind $mod+Shift+period move_to_monitor right
```

---

## Status Bar Enable / Disable

The built-in status bar can be completely enabled or disabled:

```
# Completely disable the status bar (reclaims top 24px screen area for windows):
statusbar false

# Re-enable the status bar:
statusbar true
```

Supported aliases: `bar`, `enable_statusbar`, `statusbar_enabled`, `bar_enabled`.  
Accepted values: `true`/`false`, `on`/`off`, `yes`/`no`, `1`/`0`, `enable`/`disable`.

### Status Bar Position & Size

```
# Dock edge: top (default) or bottom
bar_position top

# Bar height in pixels (12..=200, default: 24)
bar_height 24
```

Supported aliases: `statusbar_position`, `bar_pos`, `statusbar_pos`, `statusbar_height`.

---

## Status Bar Modules

The modules on the right side of the status bar can be enabled, disabled, and rearranged in any order using `bar_modules` (or `statusbar_modules`, `modules`):

```
# Rearrange and enable modules in custom order:
bar_modules ip ram cpu battery volume clock
```

To display only a subset of modules, simply list the desired modules (omitted modules are disabled):

```
# Show only clock, volume, and battery percentage (in this order):
bar_modules clock volume battery
```

To disable all right-side modules entirely:
```
bar_modules none
```

### Supported Module Names and Aliases

| Module | Canonical Name | Supported Aliases |
|---|---|---|
| IP Address | `ip` | `ip_address`, `ip-address`, `ipaddress`, `network`, `net` |
| RAM Usage | `ram` | `ram_usage`, `ram-usage`, `ramusage`, `memory`, `mem` |
| CPU Usage | `cpu` | `cpu_usage`, `cpu-usage`, `cpuusage` |
| Battery Percentage | `battery` | `bat`, `battery_percentage`, `battery-percentage` |
| Volume Level | `volume` | `vol`, `audio`, `sound` |
| Day / Date / Time | `clock` | `day:date:time`, `time`, `date`, `datetime`, `day_date_time` |

### Individual Module Toggles

Individual modules can also be enabled or disabled:

```
bar_module ip false             # disable ip module
bar_module battery true         # enable battery module
enable_module volume            # enable volume
disable_module ram              # disable ram
bar_module_clock true           # toggle clock
```

---

## Workspace Tags and Icons

Workspaces 1 through 9 can be configured with custom identifiers, characters, words, or Nerd Font icons via `workspace_tags` (or `bar_workspace_tags`, `workspace_icons`):

```
# Nerd Font icons for workspaces 1 through 9:
workspace_tags     󰓇 󰙯 󰈹 󰓓 󰊴

# Roman numerals or descriptive names:
workspace_tags I II III IV V VI VII VIII IX
workspace_tags web dev term code chat music media game misc

# Quoted labels with spaces:
workspace_tags "1: web" "2: code" "3: term"

# Reset to default numbers 1-9:
workspace_tags default
```

If fewer than 9 tags are specified (e.g. `workspace_tags   `), the remaining workspaces automatically fall back to their numeric index (`4`, `5`, etc.).

### Individual Workspace Tags

Individual tags can also be set or overridden:

```
workspace_tag 1 
workspace_tag 2 
workspace_tag_3 
```

---

## Status Bar and Tab Directives

```
workspace_mouse true           # click workspace tags to switch
workspace_wheel_switch true    # scroll over workspace tags to cycle

tab_show_index false           # prepend 1-based index to tab labels
tab_max_width 160              # maximum tab pill width in pixels
tab_mouse true                 # click tab pills to focus; middle-click to close
tab_wheel_switch true          # scroll over tabs to cycle
```

---

## Focus Policy

```
# Focus window when mouse hovers over it (default: false / click-to-focus)
focus_on_hover false
```

Controls whether window focus follows the mouse pointer.

| Directive | Default | Description |
|---|---|---|
| `focus_on_hover` | `false` | When `false`, click-to-focus is used (clicking a window or using keyboard focus shortcuts is required). When `true`, moving the mouse pointer over a window automatically gives it focus. |

Accepted aliases: `focus_follows_mouse`, `focus_hover`, `focus_mouse`.
Accepts booleans: `true`/`false`, `yes`/`no`, `1`/`0`, `on`/`off`.

---

## Screen Locker

```
lock_cmd i3lock -c 000000
lock_cmd "betterlockscreen -l dim"
lock_cmd slock
lock_cmd none    # disables screen locking (default)
```

Configures an external screen locking application. By default, it is disabled (`None`).

| Directive | Default | Description |
|---|---|---|
| `lock_cmd` | *(disabled)* | External screen locker command to execute. Aliases: `lock_command`, `screenlock`, `screen_lock`. Set to `none`, `off`, `disabled`, or `false` to disable. |

When configured:
- A **`Lock`** option is dynamically displayed in the exit/power menu overlay (`Mod+Shift+q` / `exit_menu`).
- The locker can also be mapped directly to a key shortcut using the `lock` action:
  ```
  bind $mod+l lock
  ```
- Triggering `Lock` closes the launcher overlay (releasing all input grabs) and spawns the locker as a detached process without closing windows or terminating the desktop session.

---

## Autostart Directives

```
autostart nm-applet
autostart dunst
autostart feh --bg-fill "/path/to/wallpaper.jpg"
autostart "picom --backend glx"
```

Commands are parsed into a program and argument vector. They are launched detached after initialization and never awaited. Failures are logged as warnings and do not stop remaining autostart commands.

> [!IMPORTANT]
> Autostart uses a direct program/argument vector — shell syntax is **not** available. Use `spawn sh -c "..."` in a keybinding instead if shell features are needed.

### External Panels (e.g., `xfce4-panel`)

Tilo supports external EWMH dock/panel applications via `_NET_WM_WINDOW_TYPE_DOCK` and `_NET_WM_STRUT_PARTIAL` / `_NET_WM_STRUT`. To replace Tilo's built-in bar with `xfce4-panel` (or run an external panel alongside it):

```ini
# Optional: disable Tilo's built-in status bar so only the external panel occupies the top edge
statusbar false

# Launch xfce4-panel as a detached process at WM startup
autostart xfce4-panel
```

Tilo handles panel reservations, workarea updates (`_NET_WORKAREA`), and tiling around the panel automatically via X11 events. Note that Tilo launches `xfce4-panel` strictly as a detached `autostart` process and does **not** implement XFCE session-manager (`xfce4-session` / XSMP) integration.

---

## Hot Reload

Reload the configuration without restarting:

```
bind $mod+Shift+r  reload
```

Or from a terminal:
```bash
kill -HUP "$(pidof tilo)"
```

On reload, tilo:

1. Parses the configuration file from disk.
2. If parsing fails, keeps the previous configuration (no partial application).
3. If parsing succeeds, applies:
   - Border colors and widths
   - Gap sizes and master ratio
   - Active layout (current and all workspaces)
   - Key grabs (releases old grabs, installs new ones)
   - Bar and launcher theme and font
   - Retiles all workspaces

Running clients are **not** closed or moved during reload.

---

## Window Rules

The rule engine matches windows before their first map and can assign workspace, floating, or fullscreen state. Rules support shell wildcard glob matching (`*` and `?`) on window properties.

### Directives

#### `assign`
Assigns windows matching criteria to a specific workspace ID or workspace name.

```
assign [criteria] <workspace>
```

Examples:
```
# Assign Firefox to workspace 2
assign [class="Firefox"] 2

# Assign Discord to workspace 3
assign [class="discord"] 3

# Assign Slack to a named workspace
assign [class="Slack"] chat

# Assign Steam by window class with glob wildcard
assign [class="Steam*"] 4
```

#### `for_window`
Applies one or more actions (workspace assignment, floating mode, fullscreen mode) to matching windows.

```
for_window [criteria] <action>
```

Available actions:
- `workspace <id|name>`: Assign to a workspace
- `floating enable` / `floating disable`: Toggle floating state
- `fullscreen enable` / `fullscreen disable`: Toggle fullscreen state

Examples:
```
# Open Spotify on workspace 9 in floating mode
for_window [class="Spotify"] workspace 9 floating enable

# Open audio control utility floating
for_window [class="Pavucontrol"] floating enable

# Open media player fullscreen
for_window [class="mpv"] fullscreen enable
```

### Match Criteria

Criteria filters are enclosed in `[...]`:

| Criteria Key | Description | Example |
|---|---|---|
| `class="<pattern>"` | Second part of `WM_CLASS` (glob) | `[class="Firefox"]` |
| `instance="<pattern>"` | First part of `WM_CLASS` (glob) | `[instance="spotify"]` |
| `title="<pattern>"` | Window title `WM_NAME` / `_NET_WM_NAME` (glob) | `[title="*Discord*"]` |
| `window_role="<pattern>"` | `WM_WINDOW_ROLE` property (glob) | `[window_role="browser"]` |
| `window_type="<pattern>"` | `_NET_WM_WINDOW_TYPE` property (glob) | `[window_type="dialog"]` |

Rules are evaluated in order; later matching rules take precedence for overlapping properties. Window rules can also be hot-reloaded without restarting the window manager.

---

## Example Configuration

```
# ~/.config/tilo/config

mod_key Mod4
font "JetBrainsMono 10"
terminal alacritty
layout bsp
border_width 2
inner_gap 6
outer_gap 6
master_ratio 0.55

# Nord theme
bg #2e3440
fg #d8dee9
active_bg #88c0d0
active_fg #2e3440
urgent_bg #bf616a
urgent_fg #2e3440
inactive_fg #4c566a
border_focused #88c0d0
border_normal #3b4252
border_urgent #bf616a

# Statusbar
workspace_mouse true
workspace_wheel_switch true
tab_show_index true
tab_max_width 180
tab_mouse true

# Autostart
autostart nm-applet
autostart feh --bg-fill ~/wallpaper.png

# Keybindings
bind $mod+Return  spawn alacritty
bind $mod+d       launcher
bind $mod+q       close
bind $mod+h       focus left
bind $mod+j       focus down
bind $mod+k       focus up
bind $mod+l       focus right
bind $mod+Shift+h move left
bind $mod+Shift+j move down
bind $mod+Shift+k move up
bind $mod+Shift+l move right
bind $mod+1       workspace 1
bind $mod+2       workspace 2
bind $mod+3       workspace 3
bind $mod+4       workspace 4
bind $mod+5       workspace 5
bind $mod+6       workspace 6
bind $mod+7       workspace 7
bind $mod+8       workspace 8
bind $mod+9       workspace 9
bind $mod+Shift+1 move_to_workspace 1
bind $mod+Shift+2 move_to_workspace 2
bind $mod+Shift+3 move_to_workspace 3
bind $mod+Shift+4 move_to_workspace 4
bind $mod+Shift+5 move_to_workspace 5
bind $mod+Shift+6 move_to_workspace 6
bind $mod+Shift+7 move_to_workspace 7
bind $mod+Shift+8 move_to_workspace 8
bind $mod+Shift+9 move_to_workspace 9
bind $mod+Space   cycle_layout
bind $mod+r       rotate_master
bind $mod+Shift+Space toggle_floating
bind $mod+f       toggle_fullscreen
bind $mod+v       split vertical
bind $mod+b       split horizontal
bind $mod+Ctrl+Left  resize left
bind $mod+Ctrl+Right resize right
bind $mod+Ctrl+Up    resize up
bind $mod+Ctrl+Down  resize down
bind $mod+grave   toggle_scratchpad
bind $mod+Shift+grave set_scratchpad
bind $mod+Tab     focus_tab next
bind $mod+Shift+Tab focus_tab prev
bind $mod+comma   focus_monitor left
bind $mod+period  focus_monitor right
bind $mod+Shift+comma  move_to_monitor left
bind $mod+Shift+period move_to_monitor right
bind $mod+Shift+r reload
bind $mod+Shift+q exit_menu
```

---

## Safety

> [!CAUTION]
> Always test configuration changes in Xephyr before reloading a production display. An invalid `bind` can leave you without a way to close windows or exit the WM.

Use the Xephyr harness with your config:
```bash
./scripts/run-xephyr.sh --config ~/.config/tilo/config
```
