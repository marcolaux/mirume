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
cmd-view-open-selected = Betrachter öffnen oder schließen
cmd-view-cycle-log = Anzeige-LOG-LUT wechseln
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
inspector-exposure = Belichtung
inspector-contrast = Kontrast
inspector-highlights = Lichter
inspector-shadows = Tiefen
inspector-mono = Schwarzweiß
inspector-look = Look
inspector-look-natural = Natürlich
inspector-look-vivid = Kräftig
inspector-look-film = Film
inspector-display = Anzeige
inspector-surface = Oberfläche
inspector-headroom = EDR-Spielraum
inspector-frames = Bildrate
inspector-notes = Notizen
inspector-notes-hint = Hier tippen, um Texteingabe und IME zu testen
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
about-body = Prototyp von Meilenstein 3 der Rust-Neufassung. Gebaut mit egui und wgpu.
about-close = Schließen
