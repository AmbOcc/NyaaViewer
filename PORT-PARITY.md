# Rust port parity checklist

This project is isolated from the Electron version. `web/index.html` is copied from the current app and remains the visual source of truth; `web/bridge.js` adapts its existing `nyaaViewer` interface to Tauri.

## Must match before calling the port complete

- [ ] Window: transparent frameless shell, custom titlebar, fixed-size centered control glyphs, drag, resize, minimize, maximize/restore, close.
- [ ] Setup: initial folder chooser, saved folder in user-local app settings, changing root in Settings, player disclaimer after first folder selection.
- [ ] Library: recursive supported-video scan, series grouping, filename parsing, sorting, search, compact rows, themes, title-font customization, tabs and custom sections.
- [ ] Interactions: series/episode selection, background deselect and marquee selection, drag selected series to status tabs, tab reordering, all context-menu actions, episode status cycle, artwork pan/tilt.
- [ ] Media: open video using the selected player or Windows `.mkv` default, player selection/clear, live folder refresh, series/episode file validation, move to Windows Trash.
- [ ] Data and metadata: preferences/status/progress/root persisted locally; AniList artwork lookup and cache; cover resolution setting; system font list.
- [ ] Release: icon embedded, Windows package under 50 MB, no source/library/cache/dev files mixed into the Electron project.

## Known implementation notes

- [ ] Verify Tauri's WebView2 rendering against the Electron interface, especially transparent window corners, backdrop blur, pointer dragging, drag-and-drop, and custom titlebar behavior.
- [ ] Verify the exact Windows default `.mkv` app label and launch behavior with both a system default and an app-specific player.
