# Noten

[![Tests](https://github.com/Chlain1/liveband-pdf-reader/actions/workflows/tests.yml/badge.svg?branch=main)](https://github.com/Chlain1/liveband-pdf-reader/actions/workflows/tests.yml)

Noten-App für ein Linux-Tablet mit GNOME: PDFs verwalten, mit dem Stift
beschriften und auf der Bühne mit den Pfeiltasten durchblättern. Alles läuft
offline, die Original-PDFs bleiben unverändert.

> **Hinweis:** Getestet ist die App nur auf Arch Linux mit GNOME. Auf anderen
> Distributionen und Desktops kann sie laufen, geprüft ist das aber nicht.

## Installation

Für Arch Linux:

```
git clone https://github.com/Chlain1/liveband-pdf-reader.git
cd liveband-pdf-reader
./install.sh
```

Das Skript installiert fehlende Pakete über `pacman`, baut die App und legt den
Starter „Noten“ im Anwendungsmenü an. Zum Aktualisieren:

```
git pull && ./install.sh
```

Auf anderen Distributionen sollte `cargo build --release` genügen. Nötig sind Rust ab
1.92, GTK ab 4.14, libadwaita ab 1.5 (besser ab 1.6.3), Poppler (GLib) und SQLite.

## Bedienung

### Bibliothek

Zwischen Songs und Setlists wechselst du oben oder durch Wischen zur Seite.

- **PDFs importieren:** Plus oben links. Die App legt eigene Kopien an. Sind
  Duplikate dabei, fragt sie vorher, ob sie alle, nur die neuen oder keine PDFs
  importieren soll.
- **Titel und Interpret ändern oder Song löschen:** Stift neben dem Song.
- **Tonart, Tempo und Notiz:** ebenfalls über den Stift. Die Angaben erscheinen
  oben, wenn der Song beginnt, und immer, wenn die Leisten zu sehen sind.
- **Seitenfolge für Wiederholungen, D.S. und Coda:** Stift neben dem Song, dann
  zum Beispiel `1-2-1-3` eintragen. Weiterblättern folgt dieser Reihenfolge.
- **Setlist anlegen:** Reiter „Setlists“, dann Plus oben links.
- **Setlist füllen und sortieren:** Setlist öffnen, Songs über das Plus
  hinzufügen, am Griff links ziehen oder mit den Pfeilen verschieben. Steht ein
  Song schon in der Setlist, fragt die App nach.
- **Spielen:** Song antippen, in der Setlist auch über den Startknopf oben.

### Noten

| Eingabe | Wirkung |
|---|---|
| Pfeil rechts/links, Bild ab/auf | blättern, am Songende weiter zum nächsten Song |
| Wischen | blättern |
| Tippen | Leisten ein- und ausblenden |
| Doppelt tippen | zurück ins Vollbild |
| Zwei Finger | vergrößern, danach mit einem Finger verschieben |
| Stift | schreiben, dicker mit mehr Druck |
| Radierer-Ende des Stifts | radieren |

In der oberen Leiste stehen vier Farben, Textmarker, Radierer, Text und Zeichen,
Auswählen, Stiftstärke und Rückgängig (10 Schritte, bis zum Umblättern). Anmerkungen
speichert die App von selbst.

- **Text und Zeichen:** Akkord zusammentippen, eigenen Text schreiben oder ein
  Zeichen wählen, zum Beispiel Atemzeichen oder Fermate. Gestempelt wird, was
  zuletzt gewählt oder getippt wurde. Wer die Auswahl wieder öffnet, beginnt mit dem
  ersten Baustein einen neuen Akkord. Dann mit dem Stift auf die Stelle tippen und
  vor dem Absetzen zurechtschieben. Farbe und Größe kommen von der letzten Farbe
  und der Stiftstärke.
- **Auswählen** (Schlinge): Zeichen, Text oder Handschrift mit dem Stift
  einkreisen. Im blauen Rahmen ziehen verschiebt alles darin, der Knopf „Löschen“
  daneben entfernt es. Was zur Hälfte eingekreist ist, kommt ganz mit. Eng
  stehende Buchstaben wie bei einem Akkord zählen als ein Stück.
- **Zwei Seiten:** Im Querformat stehen zwei Seiten eines Songs nebeneinander.
- **Halbe Seiten blättern** (Menü mit den drei Punkten): Oben steht schon die
  nächste Seite, unten noch der Rest der aktuellen. Im Querformat wechselt zuerst
  die linke Seite.

Weiße Ränder schneidet die App beim Anzeigen ab, damit die Noten größer sind.
Anmerkungen im Rand bleiben sichtbar. Um dort zu schreiben, vorher vergrößern.

- **Songliste** (untere Leiste): springt direkt zu einem Song der Setlist.
- **Schloss:** sperrt das Zeichnen, damit auf der Bühne nichts passiert.
- **Mond:** Dunkelmodus mit hellen Noten auf Schwarz.

Solange die App zu sehen ist, bleibt der Bildschirm an. Nach einem Absturz oder
Neustart öffnet sie wieder dieselbe Seite.

### Weitergeben

- **Setlist als Datei:** Setlist öffnen, Knopf mit dem Pfeil, „Als Datei für diese
  App“. In der Bibliothek der anderen über das Menü mit „Setlist aus Datei“
  hinzufügen. Songs, die es dort schon gibt, bleiben mit ihren Anmerkungen, wie
  sie sind.
- **Als PDF mit Anmerkungen:** am selben Knopf für die ganze Setlist, in den Noten
  über die drei Punkte für einen Song. Das PDF lässt sich überall öffnen.

### Backup

Im Menü der Bibliothek:

- **Backup speichern:** packt Songs, Setlists, Anmerkungen und PDFs in eine
  `.tar`-Datei, zum Beispiel auf einen USB-Stick.
- **Backup einspielen:** ersetzt nach einer Rückfrage die ganze Bibliothek durch
  das Backup.
- **Automatisches Backup:** einen Ordner wählen, am besten auf einem USB-Stick oder
  einer SD-Karte. Die App sichert dorthin gleich und dann einmal pro Woche, wenn die
  Bibliothek zu sehen ist. Die letzten drei dieser Backups (`Noten-Autobackup …`)
  bleiben erhalten, andere Dateien rührt sie nicht an. Ist der Ordner nicht
  erreichbar, meldet sie das und versucht es später wieder.

Die Daten liegen in `~/.local/share/liveband-pdf-reader`. Lässt sich die
Bibliothek einmal nicht öffnen, benenne diesen Ordner um, starte die App neu und
spiele das letzte Backup ein.

## Entwicklung

```
cargo run -- --dev
```

Im Entwicklungsmodus zeichnet die Maus anstelle des Stifts, die rechte Maustaste
tippt. Die App bleibt im Fenster und schreibt Renderzeiten auf die Konsole. Sie
benutzt dieselbe Bibliothek wie die installierte App.

- `cargo test`, `cargo clippy --all-targets` und `cargo fmt` vor jedem Commit
- GitHub prüft dasselbe bei jedem Push und Pull Request und einmal pro Woche, in einem
  Container mit aktuellem Arch Linux. Clippy-Warnungen gelten dort als Fehler.
- `./.github/starttest.sh` startet den Release-Build ohne Bildschirm und prüft, ob eine
  Seite erscheint (braucht `weston` und `librsvg`)
- `cargo run --release --example stifttest` zeigt, was GTK von Stift und Fingern
  meldet
- `./check.sh` sammelt Systemdaten des Tablets, ohne etwas zu ändern

## Lizenz

[MIT](LICENSE): Du darfst den Code frei nutzen, ändern und weitergeben, solange der
Lizenztext dabeibleibt. Die App benutzt Poppler, das unter der GPL steht. Wer sie
fertig gebaut weitergibt, muss deshalb auch die GPL beachten.
