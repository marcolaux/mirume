app-name = Mirume

## Menus
menu-file = File
menu-edit = Edit
menu-image = Image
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
cmd-library-add-files = Add Files in Place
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
cmd-item-bin = Move to Culled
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
cmd-edit-copy-filename = Copy Filename
cmd-edit-copy-path = Copy Path
cmd-edit-paste = Paste
cmd-edit-select-all = Select All
cmd-project-new = New Project…
cmd-project-open = Open Project…
cmd-project-save-as = Save Project As…
cmd-library-import-media = Import Media…
cmd-library-relink = Relink Missing Files…
cmd-library-duplicates = Find Duplicates…
cmd-library-import-capture-one = Import Capture One Catalog…
cmd-pane-split-right = Split Right
cmd-pane-split-down = Split Down
cmd-pane-focus-left = Focus Pane Left
cmd-pane-focus-right = Focus Pane Right
cmd-pane-focus-up = Focus Pane Up
cmd-pane-focus-down = Focus Pane Down
cmd-pane-focus-next = Next Pane
cmd-pane-focus-prev = Previous Pane
cmd-tab-next = Show Next Tab
cmd-tab-previous = Show Previous Tab
cmd-viewer-link-toggle = Link Viewer to Grid
cmd-view-focus-peaking = Focus Peaking
cmd-view-clipping-warning = Clipping Warnings
cmd-view-before-toggle = Show Original
cmd-view-mask-overlay = Show Mask Overlay
cmd-view-surround-cycle = Cycle Viewer Background
cmd-view-toggle-raw-jpeg = Toggle RAW / JPEG Companion
cmd-view-activity = Activity
cmd-develop-auto-light = Auto Light
cmd-develop-auto-wb = Auto White Balance
cmd-develop-auto-straighten = Auto Straighten
cmd-develop-export-lut = Export 3D LUT…
cmd-tool-crop = Crop Tool
cmd-tool-brush = Brush Mask Tool
cmd-tool-heal = Heal & Clone Tool
cmd-tool-brush-size-dec = Decrease Brush Size
cmd-tool-brush-size-inc = Increase Brush Size
cmd-video-shuttle-reverse = Shuttle Reverse
cmd-video-shuttle-pause = Pause Playback
cmd-video-shuttle-forward = Shuttle Forward
cmd-video-step-back = Step Back One Frame
cmd-video-step-forward = Step Forward One Frame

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
settings-appearance = Appearance
settings-appearance-system = System
settings-appearance-light = Light
settings-appearance-dark = Dark
settings-animate = Animate the test image
settings-updates = Updates
settings-auto-check = Check for updates automatically
settings-check-now = Check for Updates…
settings-updates-unavailable = Automatic updates are enabled in signed release builds.
settings-updates-flatpak = Updates are managed by Flatpak (flatpak update wtf.laux.Mirume).
settings-updates-checking = Checking for updates…
settings-updates-up-to-date = Mirume is up to date.
settings-updates-available = Update available: Version { $version }
settings-updates-download = Download Update
settings-updates-download-manual = Open Release Page…
settings-updates-downloading = Downloading Version { $version }… ({ $pct }%)
settings-updates-ready = Version { $version } is ready to install.
settings-updates-install = Restart & Update
settings-updates-release-notes = Release Notes…
about-title = About { app-name }
about-body = Fast, non-destructive RAW photo & video darkroom.
about-copyright = © Marco Laux
about-close = Close

## Sidebar
sidebar-all-media = All Media
sidebar-sources = Sources
sidebar-missing = Missing
sidebar-albums = Albums
sidebar-cameras = Cameras
sidebar-bin = Culled
sidebar-os-trash = Trash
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
filter-sort-size = Size
filter-sort-rating = Rating
filter-clear-all = Clear All
filter-rejected = Rejected
filter-edited = Edited

## Inspector faces & modes
inspector-tab-info = Info
inspector-tab-edit = Edit
inspector-mode-easy = Easy
inspector-mode-advanced = Advanced
inspector-pill-info = Info
inspector-pill-edit = Edit
inspector-pill-easy = Easy
inspector-pill-pro = Pro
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
ctx-move-to-bin = Move to Culled
ctx-restore-from-bin = Restore to Library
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
ctx-open-new-window = Open in New Window
ctx-include-whole-folder = Include Whole Folder
sidebar-partial-root-tip = Only the files you added from this folder.
ctx-rate = Rate
ctx-label = Label
ctx-copy-media = Copy Media
ctx-move-to-trash = Move to Trash…
ctx-empty-bin = Move All to Trash…
ctx-restore-all-culled = Restore All
ctx-put-back-all = Put Back All
ctx-open-trash-finder = Open Trash in Finder
ctx-show-original-folder = Show Original Folder
ctx-keep-on-picture = Keep on the Picture
ctx-rename = Rename
ctx-duplicate = Duplicate
ctx-delete = Delete
ctx-move-up = Move Up
ctx-move-down = Move Down
ctx-apply = Apply
ctx-update-snapshot = Update with Current Edits
ctx-jump-to-step = Jump to Step
ctx-snapshot-from-step = Snapshot from Step
ctx-move-tab-new-window = Move Tab to New Window
ctx-rescan-folder = Rescan Folder
ctx-relink-folder = Relink Folder…
ctx-remove-folder = Remove Folder from Library…
ctx-start-review = Start Review
ctx-end-review = End Review
ctx-take-over-review = Take Over Review from { $name }
ctx-import-from-card = Import from Card…
ctx-eject = Eject
ctx-locate-missing = Locate Missing Files…
ctx-sync-immich = Sync Immich Now
ctx-edit-smart-album = Edit Smart Album…
ctx-delete-smart-album = Delete Smart Album…
ctx-rename-group = Rename Group…
ctx-delete-group = Delete Group…
ctx-move-to-group = Move to Group
ctx-top-level = Top Level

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
empty-bin-title = Nothing Culled
empty-bin-body = Press ⌘⌫ in the library to stage photos here for review. Original files stay untouched on disk.
empty-trash-title = Trash is Empty
empty-trash-body = Files you move to the system Trash from Mirume appear here so you can put them back anytime before emptying Trash in Finder.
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
edit-navigator = Navigator
edit-layers-title = Layers & Masks
edit-image-layer = Image Layer
edit-layer-applies-to-image = These tools apply to Image Layer.
edit-show-mask = Show Mask (M)
edit-feather = Feather
edit-add-layer = Add Layer
edit-delete-layer = Delete Layer
edit-snapshots-empty = No snapshots yet. Click + to save the current look.
edit-history-empty = No edits yet.

## Viewer, Note Popover & Selective Paste
viewer-exit-focus = Exit Focus
viewer-fit = Fit
viewer-zoom-actual = 100%
viewer-pin-filmstrip = Pin Filmstrip
viewer-unpin-filmstrip = Unpin Filmstrip (Auto-Hide)
viewer-volume = Volume
viewer-back-to-grid = Back to Grid
viewer-compare-off = Off
viewer-mute = Mute (M)
viewer-step-back = Skip Back 5 s (J)
viewer-step-forward = Skip Forward 5 s (L)
note-popover-title = Quick Note
note-popover-hint = Return or Esc saves · Shift-Return for new line
paste-group-wb = White Balance
paste-group-tone = Exposure & Tone
paste-group-hdr = HDR Recovery
paste-group-clarity = Clarity & Local Contrast
paste-group-color-bw = Color & Black & White
paste-group-effects = Vignette & Grain
paste-group-masks = Local Masks
paste-modified-only = Modified Only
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
settings-xmp-ratings = Write Ratings & Labels to XMP Sidecars
settings-xmp-tags = Write Tags to XMP Sidecars
settings-viewer-bg = Default Viewer Background
settings-cache = Thumbnail Cache
settings-cache-clear = Clear Thumbnail Cache…
settings-cache-confirm-prompt = Are you sure?
settings-cache-confirm-btn = Confirm Clear Cache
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

## Wave-3: Projects, Smart Albums, Camera Cards, Relink, Duplicates, Capture One, Immich, Develop & Activity
project-untitled = Untitled Project
project-recent = Recent Projects
sidebar-camera-cards = Camera Cards
sidebar-smart-albums = Smart Albums
sidebar-new-smart-album = New Smart Album…
sidebar-new-album-group = New Album Group…
sidebar-immich = Immich
sidebar-immich-all = All Immich Photos
sidebar-immich-bin = Immich Bin
sidebar-eject-card = Eject Card
import-title = Import Media
import-source = Source
import-destination = Destination
import-subfolder = Subfolder Pattern
import-companions = Copy RAW + JPEG + XMP companions together
import-date-prefix = Prefix filenames with capture date (YYYYMMDD_)
import-skip-duplicates = Skip files already in library
import-eject-after = Eject card when finished
import-run = Start Verified Import
import-cancel-running = Stop Import
relink-title = Relink Missing Files
relink-choose-folder = Choose Search Folder…
relink-run = Relink Files
duplicates-title = Duplicate Files
duplicates-scan = Scan for Duplicates
duplicates-trash-selected = Move Selected to Trash
duplicates-keep = Keep
capture-one-title = Import Capture One Catalog
capture-one-choose = Choose .cocatalog / .cocatalogdb…
capture-one-run = Import Catalog
export-lut-title = Export 3D LUT (.cube)
export-lut-size = Lattice Size
export-lut-lumix = Panasonic Lumix Real Time LUT (#LUMIXPHOTOSTYLE)
export-lut-run = Export .cube
activity-title = Activity
activity-empty = No background tasks running.
activity-cancel = Cancel
settings-tab-immich = Immich
settings-xmp-edits = Write Develop Edits to XMP Sidecars
settings-read-foreign-xmp = Read Foreign XMP (Lightroom)
settings-auto-log = Automatic Video LOG Preview
settings-liquid-glass = Translucent sidebar & Liquid Glass controls
settings-rating-chime = Play chime when rating photos
immich-server-url = Server URL
immich-api-key = API Key
immich-test = Test Connection
immich-sync-now = Sync Now
immich-find-mine = Find My Mappings
immich-publish-edits = Publish non-destructive __edit renders
immich-connected = Connected to Immich
immich-disconnected = Not Connected
foreign-xmp-banner = External edits from { $app } detected in .xmp sidecar.
foreign-xmp-import = Import Settings
foreign-xmp-keep = Keep Mine
team-claim-active = Claimed for review by { $author }
team-claim-take = Claim Folder
team-claim-release = Release Claim
team-force-read = Read Again
develop-tab-base = Base
develop-tab-crop = Crop & Optics
develop-tab-tone = Tone
develop-tab-color = Color
develop-tab-looks = Looks
develop-tab-portrait = Portrait
develop-tab-detail = Detail
develop-film-luts = Film Emulations
develop-look-match = Match a Look
develop-look-subtle = Subtle
develop-look-balanced = Balanced
develop-look-bold = Bold
develop-portrait-skin = Skin
develop-portrait-eyes = Eyes
develop-portrait-teeth = Teeth
develop-portrait-lips = Lips
develop-ai-subject = AI Subject
develop-ai-people = AI People
develop-ai-select = AI Select
viewer-bg-light-grey = Light Grey
viewer-peaking = Focus Peaking
viewer-clipping = Clipping Warnings
viewer-raw-jpeg-badge = JPEG Companion
pane-tear-off = Move Tab to New Window
pane-linked = Linked to Grid

## Wave-B: Menu Submenus, Smart Album, Capture One, LUT Domains, Immich & Team Settings
inspector-info = Info
menu-rate-clear = Clear Rating
label-red = Red
label-orange = Orange
label-yellow = Yellow
label-green = Green
label-blue = Blue
label-purple = Purple
label-pink = Pink
smart-album-rejected = Rejected
smart-album-live-matches = { $count ->
    [one] 1 matching item
   *[other] { $count } matching items
}
duplicates-remove-library = Remove from Library
capture-one-desc = Non-destructively import ratings, color labels, albums, and keywords from a Capture One catalog (.cocatalogdb). Your original catalog is opened read-only.
capture-one-options = Import Metadata
capture-one-ratings = Ratings
capture-one-labels = Color Labels
capture-one-albums = Albums
capture-one-keywords = Keywords
capture-one-folder-mappings = Folder Mappings
capture-one-applied = Ratings & Metadata Applied
export-lut-domain = Target Input / LOG Domain
immich-choose-edits-root = Choose Edits Root…
immich-publish-now = Publish Selected Edits Now
team-shared-roots = Shared Roots
team-locate-root = Locate…
team-root-missing = Not located on this Mac
team-colleagues = Colleagues
team-active-reviews = Active Reviews
team-end-review = End Review
pane-drag-handle-tooltip = Drag to move or rearrange pane
viewer-edit-disabled-multi = Editing is unavailable while viewing multiple selected images
viewer-multi-selected = { $count } selected
grid-open-full-view = Open in Full View
confirm-bin-title-named = Move “{ $name }” to Bin?

## M7.5: B&W Presets, Safe Confirmations & Develop Polish
develop-bw-film-stocks = B&W Film Stocks
develop-monochrome-styles = Monochrome Styles
develop-darkroom-toning = Darkroom Toning
develop-color-sensitivity = Color Sensitivity
develop-split-toning = Split Toning
develop-save-style-hint = Save current edits as Style…
develop-portrait-rescan = Re-scan
confirm-delete-smart-album = Delete Smart Album?
confirm-delete-album-group = Delete Album Group?
confirm-leave-team = Leave Team?
grid-undated = Undated
confirm-bin-title-count = { $count ->
    [one] Move 1 Item to Bin?
   *[other] Move { $count } Items to Bin?
}
confirm-bin-body = Original files on disk are not deleted. You can restore items from the Bin at any time.
confirm-delete-action = Delete
confirm-delete-smart-album-title = Delete Smart Album “{ $name }”?
confirm-delete-smart-album-body = Only the smart album definition is removed. Your photos are untouched.
confirm-delete-album-group-title = Delete Group “{ $name }”?
confirm-delete-album-group-body = Albums inside the group will be moved to the top level. Your photos are untouched.
confirm-remove-root-title = Remove “{ $name }” from Library?
confirm-remove-root-body = No files on disk are modified or deleted. You can add the folder back at any time.
confirm-remove-root-action = Remove Folder
confirm-leave-team-body = You will disconnect from this shared team folder. Your local library and photos remain untouched.

## Active Tool HUD, Empty Bin, Viewer Overflow & Toasts
hud-done = Done
hud-tool-brush = Brush
hud-hint-brush = E / ⌥ Erase · [ ] Size · M Mask · Esc
hud-tool-eraser = Eraser
hud-hint-eraser = E Brush · ⌥ Paint · [ ] Size · M Mask · Esc
hud-tool-heal = Heal
hud-tool-clone = Clone
hud-hint-retouch = ⌥ Source · [ ] Size · Esc
hud-tool-linear = Linear Gradient
hud-tool-radial = Radial Gradient
hud-tool-control-point = Control Point
hud-hint-mask-drag = Drag to place · M Mask · Esc
hud-tool-ai-select = AI Select
hud-hint-ai-select = Click subject · ⌥ Exclude · Esc
hud-tool-ai-select-exclude = AI Select (−)
hud-hint-ai-select-exclude = Click to exclude · Esc
hud-tool-wb-eyedropper = WB Eyedropper
hud-hint-wb-eyedropper = Click neutral area · Esc
hud-tool-color-range = Color Range
hud-hint-color-range = Click color to sample · Esc
hud-tool-luma-range = Luma Range
hud-hint-luma-range = Click tone to sample · Esc
hud-tool-skin-tone = Skin Tone
hud-hint-skin-tone = Click skin tone · Esc
confirm-empty-bin-title = Move to Trash?
confirm-empty-bin-body = Original files will be moved to the macOS Trash. You can put them back until you empty the Trash in Finder.
confirm-empty-bin-body-count = { $count ->
    [one] 1 file will be moved to the macOS Trash. You can put it back until you empty the Trash in Finder.
   *[other] { $count } files will be moved to the macOS Trash. You can put them back until you empty the Trash in Finder.
}
confirm-empty-bin-action = Move to Trash
viewer-survey-remove = Remove from selection
viewer-more-controls = More viewer controls
viewer-compare-side-by-side = Side-by-Side
viewer-compare-split-wipe = Split Wipe
viewer-focus-peaking-shortcut = Focus Peaking (P)
viewer-clipping-warnings-shortcut = Clipping Warnings (W)
viewer-inspection-loupe = 100% Inspection Loupe
viewer-prev-frame-shortcut = Previous Frame (<)
viewer-next-frame-shortcut = Next Frame (>)
paste-toggle-category = Toggle all tools in this category
toast-copied-path = Copied path
toast-copied-filename = Copied filename
toast-copied-paths = { $count ->
    [one] Copied 1 path
   *[other] Copied { $count } paths
}
toast-added-to-album = Added to album
toast-added-to-album-named = Added to { $name }
toast-deleted-layer = Deleted layer
toast-removed-mask = Removed mask
toast-reset-edits = Reset edits
toast-synced-edits = Synced edits
toast-synced-edits-many = { $count ->
    [one] Synced edits to 1 photo
   *[other] Synced edits to { $count } photos
}
toast-pasted-edits = Pasted edits
toast-pasted-edits-many = { $count ->
    [one] Pasted edits to 1 photo
   *[other] Pasted edits to { $count } photos
}
toast-copied-edits = Copied edits
toast-created-virtual-copy = Created virtual copy

## Two-Stage Culled & OS Trash Workflow
culled-bar-summary = { $count ->
    [one] 1 culled · { $size }
   *[other] { $count } culled · { $size }
}
culled-bar-selected = { $count ->
    [one] 1 selected · { $size }
   *[other] { $count } selected · { $size }
}
culled-bar-restore-selected = Restore Selected ({ $count })
culled-bar-restore-all = Restore All
culled-bar-trash-selected = Move Selected to Trash…
culled-bar-trash-all = Move All to Trash…
trash-bar-summary = { $count ->
    [one] In macOS Trash · 1 item · { $size } · Empty Trash in Finder to delete permanently
   *[other] In macOS Trash · { $count } items · { $size } · Empty Trash in Finder to delete permanently
}
trash-bar-selected = { $count ->
    [one] 1 selected · { $size }
   *[other] { $count } selected · { $size }
}
trash-bar-put-back-selected = Put Back Selected ({ $count })
trash-bar-put-back-all = Put Back All
trash-bar-open-finder = Open Trash in Finder
trash-offline-badge = Offline
trash-offline-tip = Connect “{ $volume }” to put this file back.
trash-sort-trashed = Trashed Date
trash-inspector-original = Original Folder
trash-inspector-trashed-at = Moved to Trash
trash-inspector-offline = Volume offline — reconnect to put back
confirm-trash-title-named = Move “{ $name }” to Trash?
confirm-trash-title-files = { $count ->
    [one] Move 1 File to Trash?
   *[other] Move { $count } Files to Trash?
}
confirm-trash-title-mixed = { $files ->
    [one] Move 1 File to Trash & Remove { $copies } Virtual { $copies ->
        [one] Copy
       *[other] Copies
    }?
   *[other] Move { $files } Files to Trash & Remove { $copies } Virtual { $copies ->
        [one] Copy
       *[other] Copies
    }?
}
confirm-trash-title-copies = { $count ->
    [one] Remove 1 Virtual Copy?
   *[other] Remove { $count } Virtual Copies?
}
confirm-trash-body-files = { $count ->
    [one] This file ({ $size }) will be moved to the macOS Trash. You can put it back from Trash until you empty it in Finder.
   *[other] { $count } files ({ $size }) will be moved to the macOS Trash. You can put them back from Trash until you empty it in Finder.
}
confirm-trash-body-mixed = { $files ->
    [one] 1 file ({ $size }) will be moved to the macOS Trash (recoverable until emptied in Finder). { $copies } virtual { $copies ->
        [one] copy will be
       *[other] copies will be
    } permanently removed from your library; original masters stay untouched.
   *[other] { $files } files ({ $size }) will be moved to the macOS Trash (recoverable until emptied in Finder). { $copies } virtual { $copies ->
        [one] copy will be
       *[other] copies will be
    } permanently removed from your library; original masters stay untouched.
}
confirm-trash-body-copies = Virtual copies are removed from your library. Original master files on disk remain untouched.
confirm-trash-action-files = Move to Trash
confirm-trash-action-copies = Remove Virtual Copies
toast-culled = { $count ->
    [one] Moved 1 item to Culled — ⌘Z to undo
   *[other] Moved { $count } items to Culled — ⌘Z to undo
}
toast-restored-culled = { $count ->
    [one] Restored 1 item to Library
   *[other] Restored { $count } items to Library
}
toast-moved-to-trash = { $count ->
    [one] Moved 1 file to Trash
   *[other] Moved { $count } files to Trash
}
toast-put-back = { $count ->
    [one] Put back 1 file from Trash
   *[other] Put back { $count } files from Trash
}
toast-put-back-conflict = { $count ->
    [one] Could not put back 1 file — another file already exists at the original path
   *[other] Could not put back { $count } files — files already exist at their original paths
}
