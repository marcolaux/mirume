app-name = Mirume

## Menus
menu-file = File
menu-edit = Edit
menu-view = View
menu-go = Go
menu-window = Window
menu-help = Help
menu-services = Services
menu-hide = Hide { app-name }
menu-hide-others = Hide Others
menu-show-all = Show All
menu-minimize = Minimize
menu-zoom = Zoom
menu-bring-all-to-front = Bring All to Front
menu-help-item = { app-name } Help

## Commands (menu titles)
cmd-app-about = About { app-name }
cmd-app-check-updates = Check for Updates…
cmd-app-settings = Settings…
cmd-app-quit = Quit { app-name }
cmd-window-new = New Window
cmd-window-close = Close Window
cmd-window-full-screen = Enter Full Screen
cmd-view-toggle-sidebar = Show or Hide Sidebar
cmd-view-toggle-inspector = Show or Hide Inspector
cmd-view-toggle-test-animation = Animate Test Image
cmd-library-add-folder = Add Folder…
cmd-library-remove-folder = Remove Folder
cmd-library-scan = Rescan Library
cmd-library-thumbnails = Generate Thumbnails
cmd-library-status = Library Status
cmd-team-status = Team Status
cmd-team-create = Create Team
cmd-team-join = Join Team
cmd-team-add-root = Share Folder with Team
cmd-team-sync = Sync Team Now
cmd-team-leave = Leave Team
cmd-select-next = Next
cmd-select-previous = Previous
cmd-select-first = First
cmd-select-last = Last
cmd-select-index = Select Item
cmd-item-rate = Set Rating
cmd-view-open-selected = Open or Close Viewer
cmd-view-cycle-log = Cycle Display LOG LUT
cmd-video-toggle-play = Play or Pause Video
cmd-edit-undo = Undo
cmd-edit-redo = Redo
cmd-edit-cut = Cut
cmd-edit-copy = Copy
cmd-edit-paste = Paste
cmd-edit-select-all = Select All

## Window
toolbar-browse = Browse
toolbar-view = View
toolbar-search = Search
toolbar-sidebar-tip = Show or hide the sidebar
toolbar-inspector-tip = Show or hide the inspector
sidebar-library = Library
sidebar-no-folders = No folders yet
sidebar-remove = Remove from Library
sidebar-reveal = Show in Finder
empty-title = Drop folders here
empty-body = Pictures and videos appear sorted by date. { app-name } never changes them.
empty-add = Add Folder…
drop-title = Add to Library
drop-body = Release to add { $count ->
    [one] this folder
   *[other] these { $count } folders
}
status-items = { $count ->
    [0] No items
    [one] 1 item
   *[other] { $count } items
}
status-scanning = Scanning…
status-thumbnails = Generating thumbnails ({ $done } / { $total })…
status-scanned = Scanned { $files } files in { $seconds } s
status-unreadable = { $count } unreadable
viewer-back = Esc to go back
viewer-standin = Test image — pictures are drawn from milestone 1 on
inspector-image = Image
inspector-adjust = Adjustments
inspector-exposure = Exposure
inspector-contrast = Contrast
inspector-highlights = Highlights
inspector-shadows = Shadows
inspector-mono = Black and white
inspector-look = Look
inspector-look-natural = Natural
inspector-look-vivid = Vivid
inspector-look-film = Film
inspector-display = Display
inspector-surface = Surface
inspector-headroom = EDR headroom
inspector-frames = Frame rate
inspector-notes = Notes
inspector-notes-hint = Type here to try text input and IME
column-name = Name
column-kind = Kind
column-size = Size
column-date = Modified
kind-image = Image
kind-raw = RAW
kind-video = Video
kind-sidecar = Sidecar
settings-title = Settings
settings-language = Language
settings-language-system = System
settings-frame-rate = Frame rate while moving
settings-frame-rate-display = Display rate
settings-frame-rate-60 = 60 Hz
settings-animate = Animate the test image
settings-updates = Updates
settings-auto-check = Check for updates automatically
settings-check-now = Check for Updates…
settings-updates-unavailable = Automatic updates are enabled in signed release builds.
about-title = About { app-name }
about-body = Milestone 3 prototype of the Rust rewrite. Built with egui and wgpu.
about-close = Close
