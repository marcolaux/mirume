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
cmd-view-toggle-edit = Toggle Edit Mode
cmd-view-focus-search = Search Library
cmd-view-shortcuts = Keyboard Shortcuts
cmd-view-zoom-toggle = Toggle Fit / 100%
cmd-item-note-popover = Write Note
cmd-library-clear-cache = Clear Thumbnail Cache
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
cmd-item-reject = Toggle Reject
cmd-item-label = Set Color Label
cmd-item-bin = Move to Bin
cmd-item-note = Set Note
cmd-item-tag-add = Add Tag
cmd-item-tag-remove = Remove Tag
cmd-album-create = New Album…
cmd-album-add-selected = Add Selected to Album
cmd-album-remove-selected = Remove Selected from Album
cmd-album-delete = Delete Album
cmd-develop-status = Develop Status
cmd-develop-set = Set Adjustment
cmd-develop-reset = Reset Adjustments
cmd-develop-undo = Undo Adjustment
cmd-develop-redo = Redo Adjustment
cmd-develop-mask-add = Add Mask
cmd-develop-mask-clear = Clear Masks
cmd-develop-export = Export Edited Image
cmd-develop-export-sheet = Export…
cmd-develop-copy = Copy Adjustments
cmd-develop-paste = Paste Adjustments
cmd-develop-paste-selective = Paste Adjustments…
cmd-develop-sync-selected = Sync Adjustments to Selected
cmd-develop-snapshot-create = New Snapshot
cmd-develop-style-save = Save Style…
cmd-copy-create = Create Virtual Copy
cmd-view-open-selected = Open or Close Viewer
cmd-view-cycle-log = Cycle Display LOG LUT
cmd-view-toggle-focus = Toggle Focus Mode
cmd-view-toggle-compare = Toggle Before/After Compare
cmd-view-toggle-filmstrip = Show or Hide Filmstrip
cmd-tab-new = New Tab
cmd-tab-close = Close Tab
cmd-tab-reopen = Reopen Closed Tab
cmd-tab-split = Toggle Split View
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
inspector-reset = Reset
inspector-temp = Temp
inspector-tint = Tint
inspector-exposure = Exposure
inspector-contrast = Contrast
inspector-saturation = Saturation
inspector-highlights = Highlights
inspector-shadows = Shadows
inspector-whites = Whites
inspector-blacks = Blacks
inspector-clarity = Clarity
inspector-structure = Structure
inspector-compress = Compress
inspector-dehaze = Dehaze
inspector-clarity-mode = Operator
inspector-mode-llap = Local Laplacian
inspector-mode-guided = Guided
inspector-mono = Black and white
inspector-vignette = Vignette
inspector-grain = Grain
inspector-masks = Local Masks
inspector-mask-linear = + Linear
inspector-mask-radial = + Radial
inspector-mask-luma = + Luma
inspector-mask-clear = Clear
inspector-look = Look
inspector-look-natural = Natural
inspector-look-vivid = Vivid
inspector-look-film = Film
inspector-display = Display
inspector-surface = Surface
inspector-headroom = EDR headroom
inspector-frames = Frame rate
inspector-notes = Notes
inspector-notes-hint = Add a note…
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
about-body = Milestone 4 prototype of the Rust rewrite. Built with egui and wgpu.
about-close = Close

## Sidebar
sidebar-all-media = All Media
sidebar-sources = Sources
sidebar-missing = Missing
sidebar-albums = Albums
sidebar-cameras = Cameras
sidebar-bin = Bin
sidebar-filter-hint = Filter library…
sidebar-new-album = New Album…
sidebar-delete-album = Delete Album
sidebar-unknown-camera = Unknown Camera

## Grid header & filters
filter-rating = Rating
filter-rating-any = Any Rating
filter-rating-unrated = Unrated
filter-type = Type
filter-type-all = All Media
filter-type-photos = Photos
filter-type-raw = RAW
filter-type-video = Video
filter-label = Label
filter-label-any = Any Label
filter-tags = Tags
filter-tags-any = Any Tag
filter-sort = Sort
filter-sort-oldest = Oldest First
filter-sort-newest = Newest First
filter-sort-name = Name
filter-sort-rating = Rating
filter-clear-all = Clear All
filter-rejected = Rejected
filter-edited = Edited

## Inspector faces & modes
inspector-tab-info = Info
inspector-tab-edit = Edit
inspector-mode-easy = Easy
inspector-mode-advanced = Advanced
inspector-histogram = Histogram
inspector-exif = EXIF
inspector-camera = Camera
inspector-lens = Lens
inspector-exposure-info = Exposure
inspector-captured = Captured
inspector-file = File
inspector-tags = Tags
inspector-tags-hint = Add tag…
inspector-rating = Rating
inspector-label = Color Label
inspector-rejected = Rejected
inspector-multi-selected = { $count ->
    [one] 1 item selected
   *[other] { $count } items selected
}
inspector-layers = Layers
inspector-snapshots = Snapshots
inspector-history = History
inspector-styles = Styles
inspector-copy-edits = Copy Edits
inspector-paste-edits = Paste Edits
inspector-save-style = Save Style…
inspector-new-snapshot = New Snapshot
inspector-virtual-copy = Virtual Copy
inspector-section-light = Light
inspector-section-color = Color
inspector-section-hdr = High Dynamic Range
inspector-section-detail = Detail
inspector-section-effects = Effects
inspector-section-bw = Black & White
inspector-section-levels = Levels
inspector-brightness = Brightness
inspector-bw-red = Red
inspector-bw-green = Green
inspector-bw-blue = Blue
inspector-bw-tone = Tone
inspector-bw-strength = Strength
inspector-radius = Radius
inspector-levels-black = Black Point
inspector-levels-white = White Point
inspector-levels-midtone = Midtone

## Viewer, Export, Tabs & Context menu
viewer-compare = Compare
viewer-before = Before
viewer-after = After
viewer-split = Split
viewer-focus = Focus
viewer-filmstrip = Filmstrip
viewer-filmstrip-left = Filmstrip Left
viewer-filmstrip-bottom = Filmstrip Bottom
viewer-bg = Background
viewer-bg-black = Black
viewer-bg-dark = Dark
viewer-bg-grey = Neutral Grey
viewer-bg-white = White
export-title = Export Image
export-format = Format
export-quality = Quality
export-destination = Destination
export-choose-folder = Choose Folder…
export-filename = File Name
export-run = Export
export-cancel = Cancel
export-done = Exported
tab-grid = Library
tab-viewer = Viewer
tab-split = Split View
tab-new = New Tab
ctx-add-to-album = Add to Album
ctx-move-to-bin = Move to Bin
ctx-restore-from-bin = Restore from Bin
ctx-create-copy = Create Virtual Copy
ctx-export = Export…
ctx-reject = Toggle Reject
ctx-write-note = Write Note…
ctx-remove-from-album = Remove from Album
ctx-new-album-selection = New Album from Selection…
ctx-put-back = Put Back
ctx-paste-edits = Paste Adjustments
ctx-duplicate-tab = Duplicate Tab
ctx-close-other-tabs = Close Other Tabs
ctx-reopen-tab = Reopen Closed Tab

## Additional Sidebar & Filter strings
filter-hide-rejected = Hide Rejected
filter-edited-only = Edited Only
filter-no-albums = No Albums
filter-none = None
sidebar-rename-album = Rename Album…
sidebar-delete-album-title = Delete Album
sidebar-delete-album-body = Are you sure you want to delete this album? Photos remain in your library.
sidebar-open-new-tab = Open in New Tab
sidebar-open-split = Open in Split View

## Empty collection states
empty-bin-title = Bin is Empty
empty-bin-body = Items you move to the Bin appear here before permanent removal.
empty-matches-title = Nothing Matches
empty-matches-body = Adjust or clear your active filters to see more media.
empty-show-all = Show All Media

## Additional Inspector & Develop strings
inspector-bw-yellow = Yellow
inspector-bw-cyan = Cyan
inspector-bw-magenta = Magenta
inspector-mode-blur = Blur
inspector-no-selection = No Selection
inspector-select-to-edit = Select a photo to edit adjustments.
inspector-add-note = Add Note
inspector-dimensions = Dimensions
inspector-folder = Folder
inspector-orientation = Orientation
inspector-duration = Duration
inspector-copy-path = Copy Path
inspector-show-in-finder = Show in Finder
inspector-save = Save
edit-tone-curve = Tone Curve
edit-history = History
edit-sync-selected = Sync to Selected
edit-original = Original
edit-base-image = Base Image
edit-opacity = Opacity
edit-invert-mask = Invert Mask
edit-mask-start = Start
edit-mask-end = End
edit-mask-center = Center
edit-mask-radius = Radius
edit-mask-feather = Feather
edit-mask-low = Low
edit-mask-high = High

## Viewer, Note Popover & Selective Paste
viewer-exit-focus = Exit Focus
viewer-fit = Fit
viewer-volume = Volume
viewer-back-to-grid = Back to Grid
viewer-compare-off = Off
viewer-mute = Mute (M)
viewer-step-back = Skip Back 5 s (J)
viewer-step-forward = Skip Forward 5 s (L)
note-popover-title = Quick Note
note-popover-hint = Return saves · Shift-Return for new line · Esc cancels
paste-group-wb = White Balance
paste-group-tone = Exposure & Tone
paste-group-hdr = HDR Recovery
paste-group-clarity = Clarity & Local Contrast
paste-group-color-bw = Color & Black & White
paste-group-effects = Vignette & Grain
paste-group-masks = Local Masks
paste-select-all = Select All
paste-apply = Paste Adjustments

## Export Resize & Batch
export-batch-title = Export { $count ->
    [one] 1 Selected Photo
   *[other] { $count } Selected Photos
}
export-resize = Resize
export-resize-original = Original
export-resize-long = Long Edge
export-resize-short = Short Edge
export-resize-percent = Percent
export-no-folder = No folder selected

## Settings Tabs, Cache & Team
settings-tab-general = General
settings-tab-team = Team
settings-xmp-ratings = Write ratings to .xmp sidecars
settings-viewer-bg = Default Viewer Background
settings-cache = Thumbnail Cache
settings-cache-clear = Clear Cache
team-connected = Connected
team-not-connected = Not Connected
team-name = Team Name
team-author = Author
team-create = Create Team…
team-join = Join Team…
team-sync = Sync Now
team-add-root = Add Shared Root…
team-leave = Leave Team
team-pending = Pending Changes

## Keyboard Shortcuts Reference
shortcuts-title = Keyboard Shortcuts
shortcuts-nav = Navigation & Views
shortcuts-cull = Rating & Culling
shortcuts-develop = Develop & Edits
shortcuts-video = Video
shortcuts-tabs = Tabs & Windows
shortcuts-raise-rating = Raise Rating
shortcuts-video-shuttle = Skip Back / Forward 5 s
shortcuts-video-step = Step Back / Forward 1 s
shortcuts-video-mute = Mute / Unmute
