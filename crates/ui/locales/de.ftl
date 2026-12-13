app-name = Mirume

## Menus
menu-file = Ablage
menu-edit = Bearbeiten
menu-view = Darstellung
menu-go = Gehe zu
menu-window = Fenster
menu-help = Hilfe
menu-services = Dienste
menu-hide = { app-name } ausblenden
menu-hide-others = Andere ausblenden
menu-show-all = Alle einblenden
menu-minimize = Im Dock ablegen
menu-zoom = Zoomen
menu-bring-all-to-front = Alle nach vorne bringen
menu-help-item = { app-name }-Hilfe

## Commands (menu titles)
cmd-app-about = Über { app-name }
cmd-app-check-updates = Nach Updates suchen …
cmd-app-settings = Einstellungen …
cmd-app-quit = { app-name } beenden
cmd-window-new = Neues Fenster
cmd-window-close = Fenster schließen
cmd-window-full-screen = Vollbildmodus aktivieren
cmd-view-toggle-sidebar = Seitenleiste ein- oder ausblenden
cmd-view-toggle-inspector = Informationen ein- oder ausblenden
cmd-view-toggle-edit = Bearbeiten umschalten
cmd-view-focus-search = Mediathek durchsuchen
cmd-view-shortcuts = Tastaturkurzbefehle
cmd-view-zoom-toggle = Einpassen / 100 % umschalten
cmd-item-note-popover = Notiz schreiben
cmd-library-clear-cache = Vorschaubild-Cache leeren
cmd-view-toggle-test-animation = Testbild animieren
cmd-library-add-folder = Ordner hinzufügen …
cmd-library-remove-folder = Ordner entfernen
cmd-library-scan = Mediathek neu einlesen
cmd-library-thumbnails = Vorschaubilder erzeugen
cmd-library-status = Status der Mediathek
cmd-team-status = Team-Status
cmd-team-create = Team erstellen
cmd-team-join = Team beitreten
cmd-team-add-root = Ordner mit Team teilen
cmd-team-sync = Team jetzt synchronisieren
cmd-team-leave = Team verlassen
cmd-select-next = Nächstes
cmd-select-previous = Vorheriges
cmd-select-first = Erstes
cmd-select-last = Letztes
cmd-select-index = Objekt auswählen
cmd-item-rate = Bewertung festlegen
cmd-item-reject = Ablehnung umschalten
cmd-item-label = Farbetikett festlegen
cmd-item-bin = In den Papierkorb legen
cmd-item-note = Notiz festlegen
cmd-item-tag-add = Schlagwort hinzufügen
cmd-item-tag-remove = Schlagwort entfernen
cmd-album-create = Neues Album …
cmd-album-add-selected = Auswahl zum Album hinzufügen
cmd-album-remove-selected = Auswahl aus Album entfernen
cmd-album-delete = Album löschen
cmd-develop-status = Entwicklungsstatus
cmd-develop-set = Anpassung festlegen
cmd-develop-reset = Anpassungen zurücksetzen
cmd-develop-undo = Anpassung widerrufen
cmd-develop-redo = Anpassung wiederholen
cmd-develop-mask-add = Maske hinzufügen
cmd-develop-mask-clear = Masken löschen
cmd-develop-export = Bearbeitetes Bild exportieren
cmd-develop-export-sheet = Exportieren …
cmd-develop-copy = Anpassungen kopieren
cmd-develop-paste = Anpassungen einsetzen
cmd-develop-paste-selective = Anpassungen einsetzen …
cmd-develop-sync-selected = Anpassungen auf Auswahl übertragen
cmd-develop-snapshot-create = Neuer Schnappschuss
cmd-develop-style-save = Stil sichern …
cmd-copy-create = Virtuelle Kopie erstellen
cmd-view-open-selected = Betrachter öffnen oder schließen
cmd-view-cycle-log = Anzeige-LOG-LUT wechseln
cmd-view-toggle-focus = Fokusmodus umschalten
cmd-view-toggle-compare = Vorher/Nachher-Vergleich umschalten
cmd-view-toggle-filmstrip = Filmstreifen ein- oder ausblenden
cmd-tab-new = Neuer Tab
cmd-tab-close = Tab schließen
cmd-tab-reopen = Geschlossenen Tab wieder öffnen
cmd-tab-split = Geteilte Ansicht umschalten
cmd-video-toggle-play = Video abspielen oder pausieren
cmd-edit-undo = Widerrufen
cmd-edit-redo = Wiederholen
cmd-edit-cut = Ausschneiden
cmd-edit-copy = Kopieren
cmd-edit-paste = Einsetzen
cmd-edit-select-all = Alles auswählen

## Window
toolbar-browse = Übersicht
toolbar-view = Betrachter
toolbar-search = Suchen
toolbar-sidebar-tip = Seitenleiste ein- oder ausblenden
toolbar-inspector-tip = Informationen ein- oder ausblenden
sidebar-library = Mediathek
sidebar-no-folders = Noch keine Ordner
sidebar-remove = Aus der Mediathek entfernen
sidebar-reveal = Im Finder zeigen
empty-title = Ordner hierher ziehen
empty-body = Bilder und Videos erscheinen nach Datum sortiert. { app-name } verändert sie nie.
empty-add = Ordner hinzufügen …
drop-title = Zur Mediathek hinzufügen
drop-body = Loslassen, um { $count ->
    [one] diesen Ordner
   *[other] diese { $count } Ordner
} hinzuzufügen
status-items = { $count ->
    [0] Keine Objekte
    [one] 1 Objekt
   *[other] { $count } Objekte
}
status-scanning = Wird eingelesen …
status-thumbnails = Vorschaubilder ({ $done } / { $total }) …
status-scanned = { $files } Dateien in { $seconds } s eingelesen
status-unreadable = { $count } nicht lesbar
viewer-back = Esc für zurück
viewer-standin = Testbild – Bilder werden ab Meilenstein 1 gezeichnet
inspector-image = Bild
inspector-adjust = Anpassungen
inspector-reset = Zurücksetzen
inspector-temp = Temp.
inspector-tint = Tönung
inspector-exposure = Belichtung
inspector-contrast = Kontrast
inspector-saturation = Sättigung
inspector-highlights = Lichter
inspector-shadows = Tiefen
inspector-whites = Weiß
inspector-blacks = Schwarz
inspector-clarity = Klarheit
inspector-structure = Struktur
inspector-compress = Kompression
inspector-dehaze = Dunst entfernen
inspector-clarity-mode = Operator
inspector-mode-llap = Local Laplacian
inspector-mode-guided = Guided
inspector-mono = Schwarzweiß
inspector-vignette = Vignette
inspector-grain = Körnung
inspector-masks = Lokale Masken
inspector-mask-linear = + Linear
inspector-mask-radial = + Radial
inspector-mask-luma = + Luma
inspector-mask-clear = Löschen
inspector-look = Look
inspector-look-natural = Natürlich
inspector-look-vivid = Kräftig
inspector-look-film = Film
inspector-display = Anzeige
inspector-surface = Oberfläche
inspector-headroom = EDR-Spielraum
inspector-frames = Bildrate
inspector-notes = Notizen
inspector-notes-hint = Notiz hinzufügen …
column-name = Name
column-kind = Art
column-size = Größe
column-date = Geändert
kind-image = Bild
kind-raw = RAW
kind-video = Video
kind-sidecar = Sidecar
settings-title = Einstellungen
settings-language = Sprache
settings-language-system = System
settings-frame-rate = Bildrate bei Bewegung
settings-frame-rate-display = Wie Display
settings-frame-rate-60 = 60 Hz
settings-animate = Testbild animieren
settings-updates = Updates
settings-auto-check = Automatisch nach Updates suchen
settings-check-now = Nach Updates suchen …
settings-updates-unavailable = Automatische Updates sind in signierten Release-Builds aktiv.
about-title = Über { app-name }
about-body = Prototyp von Meilenstein 4 der Rust-Neufassung. Gebaut mit egui und wgpu.
about-close = Schließen

## Seitenleiste
sidebar-all-media = Alle Medien
sidebar-sources = Quellen
sidebar-missing = Fehlend
sidebar-albums = Alben
sidebar-cameras = Kameras
sidebar-bin = Aussortiert
sidebar-filter-hint = Mediathek filtern …
sidebar-new-album = Neues Album …
sidebar-delete-album = Album löschen
sidebar-unknown-camera = Unbekannte Kamera

## Übersicht-Kopfzeile & Filter
filter-rating = Bewertung
filter-rating-any = Beliebige Bewertung
filter-rating-unrated = Unbewertet
filter-type = Typ
filter-type-all = Alle Medien
filter-type-photos = Fotos
filter-type-raw = RAW
filter-type-video = Video
filter-label = Etikett
filter-label-any = Beliebiges Etikett
filter-tags = Schlagwörter
filter-tags-any = Beliebiges Schlagwort
filter-sort = Sortierung
filter-sort-oldest = Älteste zuerst
filter-sort-newest = Neueste zuerst
filter-sort-name = Name
filter-sort-rating = Bewertung
filter-clear-all = Alle löschen
filter-rejected = Abgelehnt
filter-edited = Bearbeitet

## Informations- & Bearbeitungsbereich
inspector-tab-info = Info
inspector-tab-edit = Bearbeiten
inspector-mode-easy = Einfach
inspector-mode-advanced = Erweitert
inspector-histogram = Histogramm
inspector-exif = EXIF
inspector-camera = Kamera
inspector-lens = Objektiv
inspector-exposure-info = Belichtung
inspector-captured = Aufgenommen
inspector-file = Datei
inspector-tags = Schlagwörter
inspector-tags-hint = Schlagwort hinzufügen …
inspector-rating = Bewertung
inspector-label = Farbetikett
inspector-rejected = Abgelehnt
inspector-multi-selected = { $count ->
    [one] 1 Objekt ausgewählt
   *[other] { $count } Objekte ausgewählt
}
inspector-layers = Ebenen
inspector-snapshots = Schnappschüsse
inspector-history = Verlauf
inspector-styles = Stile
inspector-copy-edits = Anpassungen kopieren
inspector-paste-edits = Anpassungen einsetzen
inspector-save-style = Stil sichern …
inspector-new-snapshot = Neuer Schnappschuss
inspector-virtual-copy = Virtuelle Kopie
inspector-section-light = Licht
inspector-section-color = Farbe
inspector-section-hdr = Dynamikumfang (HDR)
inspector-section-detail = Details
inspector-section-effects = Effekte
inspector-section-bw = Schwarzweiß
inspector-section-levels = Tonwertkorrektur
inspector-brightness = Helligkeit
inspector-bw-red = Rot
inspector-bw-green = Grün
inspector-bw-blue = Blau
inspector-bw-tone = Tönung
inspector-bw-strength = Stärke
inspector-radius = Radius
inspector-levels-black = Schwarzpunkt
inspector-levels-white = Weißpunkt
inspector-levels-midtone = Mitteltöne

## Betrachter, Export, Tabs & Kontextmenü
viewer-compare = Vergleichen
viewer-before = Vorher
viewer-after = Nachher
viewer-split = Teilen
viewer-focus = Fokus
viewer-filmstrip = Filmstreifen
viewer-filmstrip-left = Filmstreifen links
viewer-filmstrip-bottom = Filmstreifen unten
viewer-bg = Hintergrund
viewer-bg-black = Schwarz
viewer-bg-dark = Dunkel
viewer-bg-grey = Neutralgrau
viewer-bg-white = Weiß
export-title = Bild exportieren
export-format = Format
export-quality = Qualität
export-destination = Zielordner
export-choose-folder = Ordner wählen …
export-filename = Dateiname
export-run = Exportieren
export-cancel = Abbrechen
export-done = Exportiert
tab-grid = Mediathek
tab-viewer = Betrachter
tab-split = Geteilte Ansicht
tab-new = Neuer Tab
ctx-add-to-album = Zum Album hinzufügen
ctx-move-to-bin = In den Papierkorb legen
ctx-restore-from-bin = Aus dem Papierkorb wiederherstellen
ctx-create-copy = Virtuelle Kopie erstellen
ctx-export = Exportieren …
ctx-reject = Ablehnung umschalten
ctx-write-note = Notiz schreiben …
ctx-remove-from-album = Aus Album entfernen
ctx-new-album-selection = Neues Album aus Auswahl …
ctx-put-back = Zurücklegen
ctx-paste-edits = Anpassungen einsetzen
ctx-duplicate-tab = Tab duplizieren
ctx-close-other-tabs = Andere Tabs schließen
ctx-reopen-tab = Geschlossenen Tab wieder öffnen

## Zusätzliche Seitenleisten- & Filter-Texte
filter-hide-rejected = Abgelehnte ausblenden
filter-edited-only = Nur bearbeitete
filter-no-albums = Keine Alben
filter-none = Keine
sidebar-rename-album = Album umbenennen …
sidebar-delete-album-title = Album löschen
sidebar-delete-album-body = Möchtest du dieses Album wirklich löschen? Fotos bleiben in deiner Mediathek erhalten.
sidebar-open-new-tab = In neuem Tab öffnen
sidebar-open-split = In geteilter Ansicht öffnen

## Leere Sammlungszustände
empty-bin-title = Aussortiert ist leer
empty-bin-body = Aussortierte Objekte erscheinen hier vor dem endgültigen Entfernen.
empty-matches-title = Keine Treffer
empty-matches-body = Passe deine aktiven Filter an oder lösche sie, um mehr Medien zu sehen.
empty-show-all = Alle Medien anzeigen

## Zusätzliche Informations- & Bearbeitungs-Texte
inspector-bw-yellow = Gelb
inspector-bw-cyan = Cyan
inspector-bw-magenta = Magenta
inspector-mode-blur = Weichzeichner
inspector-no-selection = Keine Auswahl
inspector-select-to-edit = Wähle ein Foto zum Bearbeiten aus.
inspector-add-note = Notiz hinzufügen
inspector-dimensions = Abmessungen
inspector-folder = Ordner
inspector-orientation = Ausrichtung
inspector-duration = Dauer
inspector-copy-path = Pfad kopieren
inspector-show-in-finder = Im Finder zeigen
inspector-save = Sichern
edit-tone-curve = Gradationskurve
edit-history = Verlauf
edit-sync-selected = Auf Auswahl übertragen
edit-original = Original
edit-base-image = Basisbild
edit-opacity = Deckkraft
edit-invert-mask = Maske umkehren
edit-mask-start = Start
edit-mask-end = Ende
edit-mask-center = Zentrum
edit-mask-radius = Radius
edit-mask-feather = Weiche Kante
edit-mask-low = Tief
edit-mask-high = Hoch

## Betrachter, Schnellnotiz & Selektives Einsetzen
viewer-exit-focus = Fokus beenden
viewer-fit = Einpassen
viewer-volume = Lautstärke
viewer-back-to-grid = Zur Übersicht
viewer-compare-off = Aus
viewer-mute = Stummschalten (M)
viewer-step-back = 5 s zurück (J)
viewer-step-forward = 5 s vor (L)
note-popover-title = Schnellnotiz
note-popover-hint = Eingabe sichert · Umschalt-Eingabe für Zeilenumbruch · Esc bricht ab
paste-group-wb = Weißabgleich
paste-group-tone = Belichtung & Tonwerte
paste-group-hdr = HDR-Wiederherstellung
paste-group-clarity = Klarheit & Lokaler Kontrast
paste-group-color-bw = Farbe & Schwarzweiß
paste-group-effects = Vignette & Körnung
paste-group-masks = Lokale Masken
paste-select-all = Alle auswählen
paste-apply = Anpassungen einsetzen

## Export-Größenänderung & Stapelverarbeitung
export-batch-title = { $count ->
    [one] 1 ausgewähltes Foto exportieren
   *[other] { $count } ausgewählte Fotos exportieren
}
export-resize = Größe ändern
export-resize-original = Original
export-resize-long = Lange Kante
export-resize-short = Kurze Kante
export-resize-percent = Prozent
export-no-folder = Kein Ordner ausgewählt

## Einstellungen-Tabs, Cache & Team
settings-tab-general = Allgemein
settings-tab-team = Team
settings-xmp-ratings = Bewertungen in .xmp-Sidecars schreiben
settings-viewer-bg = Standard-Betrachterhintergrund
settings-cache = Vorschaubild-Cache
settings-cache-clear = Cache leeren
team-connected = Verbunden
team-not-connected = Nicht verbunden
team-name = Teamname
team-author = Autor
team-create = Team erstellen …
team-join = Team beitreten …
team-sync = Jetzt synchronisieren
team-add-root = Geteilten Ordner hinzufügen …
team-leave = Team verlassen
team-pending = Ausstehende Änderungen

## Tastaturkurzbefehle-Übersicht
shortcuts-title = Tastaturkurzbefehle
shortcuts-nav = Navigation & Ansichten
shortcuts-cull = Bewerten & Auswählen
shortcuts-develop = Entwickeln & Bearbeiten
shortcuts-video = Video
shortcuts-tabs = Tabs & Fenster
shortcuts-raise-rating = Bewertung erhöhen
shortcuts-video-shuttle = 5 s zurück / vor
shortcuts-video-step = 1 s zurück / vor
shortcuts-video-mute = Ton aus / ein
