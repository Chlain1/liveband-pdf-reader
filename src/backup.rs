//! Backup: Bibliothek, Setlists, Anmerkungen und PDFs in einer tar-Datei.
//!
//! Gepackt wird mit dem Programm `tar`, das bei Arch zum Grundsystem gehört. So
//! kommt man an die PDFs auch ohne die App. Speichern und Lesen dürfen im
//! Hintergrund laufen.

use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

use gtk::gio::{self, prelude::FileExt};
use gtk::glib;

use crate::library::{DATABASE, Library, Song, TEMPORARY, sync_folder, text};

type Result<T> = std::result::Result<T, String>;

/// Einstellung zum automatischen Backup, im Datenordner. Sie gehört zum Gerät und
/// steht deshalb nicht in der Datenbank, die ein Backup ersetzt.
const SETTINGS: &str = "backup.ini";
const GROUP: &str = "Backup";
/// Sekunden zwischen zwei automatischen Backups.
const WEEK: i64 = 7 * 24 * 60 * 60;
/// So viele automatische Backups bleiben erhalten.
const KEPT: usize = 3;
/// Daran erkennt die App ihre automatischen Backups. Dahinter steht das Datum.
const AUTOMATIC: &str = "Noten-Autobackup ";

/// Automatisches Backup, wenn es eingeschaltet ist.
#[derive(Debug, Clone, PartialEq)]
pub struct Automatic {
    pub folder: PathBuf,
    /// Zeitpunkt des letzten in diesem Ordner, in Sekunden seit 1970.
    pub last: Option<i64>,
}

impl Automatic {
    /// `None`, wenn es ausgeschaltet ist.
    pub fn load(data: &Path) -> Option<Self> {
        let file = glib::KeyFile::new();
        file.load_from_file(data.join(SETTINGS), glib::KeyFileFlags::NONE)
            .ok()?;
        // Als Adresse, denn Pfade sind nicht immer gültiger Text.
        let folder = gio::File::for_uri(&file.string(GROUP, "folder").ok()?).path()?;
        let last = file.int64(GROUP, "last").ok();
        Some(Self { folder, last })
    }

    pub fn store(&self, data: &Path) -> Result<()> {
        let file = glib::KeyFile::new();
        file.set_string(GROUP, "folder", &gio::File::for_path(&self.folder).uri());
        if let Some(last) = self.last {
            file.set_int64(GROUP, "last", last);
        }
        file.save_to_file(data.join(SETTINGS)).map_err(text)
    }

    pub fn turn_off(data: &Path) -> Result<()> {
        match fs::remove_file(data.join(SETTINGS)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(text(error)),
            _ => Ok(()),
        }
    }

    /// Auch fällig, wenn das letzte laut Uhr erst noch kommt. Dann ging sie falsch.
    pub fn is_due(&self, now: i64) -> bool {
        self.last
            .is_none_or(|last| !(0..WEEK).contains(&(now - last)))
    }
}

/// Schreibt ein automatisches Backup nach `folder` und löscht danach die ältesten.
/// `today` ist das Datum in der Form 2027-01-31.
pub fn save_automatic(data: &Path, folder: &Path, today: &str) -> Result<()> {
    // Nicht anlegen: Der USB-Stick steckt dann nicht.
    if !folder.is_dir() {
        return Err("Der Ordner ist nicht erreichbar.".into());
    }
    // Reste, falls die App beim letzten Mal mittendrin beendet wurde.
    for rest in automatic_files(folder, ".tar.part")? {
        let _ = fs::remove_file(rest);
    }
    let target = folder.join(format!("{AUTOMATIC}{today}.tar"));
    save(data, &target)?;
    // Das neue bleibt in jedem Fall, auch wenn die Uhr falsch geht.
    let mut older = automatic_files(folder, ".tar")?;
    older.retain(|file| *file != target);
    older.sort();
    for file in older.iter().rev().skip(KEPT - 1) {
        let _ = fs::remove_file(file);
    }
    Ok(())
}

/// Automatische Backups in `folder`. Alles andere dort geht die App nichts an.
fn automatic_files(folder: &Path, ending: &str) -> Result<Vec<PathBuf>> {
    let is_date = |text: &str| {
        text.len() == 10
            && text.bytes().enumerate().all(|(index, byte)| match index {
                4 | 7 => byte == b'-',
                _ => byte.is_ascii_digit(),
            })
    };
    let files = fs::read_dir(folder).map_err(text)?.flatten();
    Ok(files
        .filter(|file| {
            let name = file.file_name();
            name.to_str()
                .and_then(|name| name.strip_prefix(AUTOMATIC)?.strip_suffix(ending))
                .is_some_and(is_date)
        })
        .map(|file| file.path())
        .collect())
}

/// Schreibt die Bibliothek aus dem Datenordner in die Datei `target`. Ein altes
/// Backup an dieser Stelle bleibt stehen, bis das neue fertig ist. Songs dürfen
/// währenddessen dazukommen und verschwinden.
pub fn save(data: &Path, target: &Path) -> Result<()> {
    let library = Library::open(data)?;
    let ids = || -> Result<Vec<i64>> {
        let songs = library.songs()?;
        Ok(songs.iter().map(|song| song.id).collect())
    };
    loop {
        let before = ids()?;
        let folder = Temporary::new(data)?;
        library.copy_database(&folder.0.join(DATABASE))?;
        let songs = library.songs()?;
        // Sonst stünde in der Kopie vielleicht ein Song, dessen PDF im Backup fehlt.
        if !songs.iter().map(|song| song.id).eq(before.iter().copied()) {
            continue;
        }
        let result = pack(&library, &songs, &folder, target);
        // Ein PDF fehlt, weil sein Song gerade gelöscht wurde: noch einmal ohne ihn.
        if result.is_err() {
            let now = ids()?;
            if before.iter().any(|id| !now.contains(id)) {
                continue;
            }
        }
        return result;
    }
}

/// Packt die Datenbank aus `folder` und die PDFs der Songs in die Datei `target`.
pub fn pack(library: &Library, songs: &[Song], folder: &Temporary, target: &Path) -> Result<()> {
    if let Some(song) = songs.iter().find(|song| !library.path(song).is_file()) {
        return Err(format!(
            "Das PDF zu „{}“ fehlt. Lösche den Song oder importiere ihn neu.",
            song.title
        ));
    }
    let data = library.data();
    write_file(target, |unfinished| {
        let file = File::create(unfinished).map_err(text)?;
        let mut tar = Command::new("tar");
        // Über die Ausgabe, weil `tar` Namen mit Doppelpunkt für Rechner hält.
        tar.stdout(file.try_clone().map_err(text)?)
            .args(["--create", "--file=-", "--directory"])
            .arg(&folder.0)
            .arg(DATABASE)
            .arg("--directory")
            .arg(data);
        for song in songs {
            tar.arg(library.path(song).strip_prefix(data).map_err(text)?);
        }
        run(&mut tar)
    })
}

/// Schreibt mit `write` erst daneben. Eine alte Datei bleibt stehen, bis die neue
/// fertig ist, und nach einem Fehler bleibt nichts zurück.
pub fn write_file(target: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let mut unfinished = OsString::from(target);
    unfinished.push(".part");
    let unfinished = PathBuf::from(unfinished);
    let finish = || {
        // Damit ein USB-Stick gleich danach abgezogen werden kann.
        File::open(&unfinished)?.sync_all()?;
        fs::rename(&unfinished, target)?;
        // Auch der Name muss auf dem Stick stehen.
        target.parent().map(sync_folder);
        Ok::<_, std::io::Error>(())
    };
    write(&unfinished)
        .and_then(|()| finish().map_err(text))
        .inspect_err(|_| {
            let _ = fs::remove_file(&unfinished);
        })
}

/// Entpacktes und geprüftes Backup, das die Bibliothek ersetzen kann.
/// Unbenutzt verschwindet es wieder.
pub struct Backup {
    folder: Temporary,
    pub songs: usize,
    pub setlists: usize,
}

impl Backup {
    pub fn folder(&self) -> &Path {
        &self.folder.0
    }
}

/// Entpackt ein Backup neben der Bibliothek, ohne sie zu ändern.
pub fn read(data: &Path, source: &Path) -> Result<Backup> {
    let (folder, library) = unpack(data, source)?;
    if library.is_shared()? {
        return Err(
            "Das ist nur eine einzelne Setlist. Füge sie über „Setlist aus Datei“ hinzu.".into(),
        );
    }
    Ok(Backup {
        folder,
        songs: library.songs()?.len(),
        setlists: library.setlists()?.len(),
    })
}

/// Entpackt und prüft, was `pack` geschrieben hat.
pub fn unpack(data: &Path, source: &Path) -> Result<(Temporary, Library)> {
    let folder = Temporary::new(data)?;
    let file = File::open(source).map_err(text)?;
    run(Command::new("tar")
        .stdin(file)
        .args(["--extract", "--file=-", "--directory"])
        .arg(&folder.0))
    .map_err(|message| format!("Die Datei ist nicht vollständig ({message})"))?;

    let is_file = |path: &Path| fs::symlink_metadata(path).is_ok_and(|entry| entry.is_file());
    if !is_file(&folder.0.join(DATABASE)) {
        return Err("Die Datei stammt nicht aus dieser App".into());
    }
    let library = Library::open(&folder.0)?;
    library.check()?;
    let songs = library.songs()?;
    for song in &songs {
        let pdf = library.path(song);
        if !is_file(&pdf) {
            return Err(format!("In der Datei fehlt das PDF zu „{}“", song.title));
        }
        File::open(pdf)
            .and_then(|pdf| pdf.sync_all())
            .map_err(text)?;
    }
    if songs.is_empty() && library.setlists()?.is_empty() {
        return Err("Die Datei ist leer".into());
    }
    Ok((folder, library))
}

/// Ordner neben der Bibliothek, der am Ende verschwindet.
pub struct Temporary(PathBuf);

impl Temporary {
    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn new(data: &Path) -> Result<Self> {
        let folder = data.join(TEMPORARY);
        if folder.exists() {
            fs::remove_dir_all(&folder).map_err(text)?;
        }
        fs::create_dir(&folder).map_err(text)?;
        Ok(Self(folder))
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(tar: &mut Command) -> Result<()> {
    let output = tar
        .output()
        .map_err(|error| format!("tar lässt sich nicht starten: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    // Die erste Zeile nennt die Ursache.
    let message = String::from_utf8_lossy(&output.stderr);
    Err(message
        .lines()
        .next()
        .unwrap_or("unbekannter Fehler")
        .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::{Change, Key, Layer};
    use crate::library::tests::{Folder, with_songs};
    use crate::library::{Info, Place, State};

    /// Zwei Songs, eine Setlist und eine Anmerkung.
    fn filled(folder: &Folder) -> Library {
        let mut library = with_songs(folder, &["A", "B"]);
        let songs = library.songs().unwrap();
        let song = Song {
            artist: "Band".into(),
            order: vec![0, 0],
            info: Info {
                note: "Kapo 2".into(),
                ..Info::default()
            },
            ..songs[1].clone()
        };
        library.update_song(&song).unwrap();
        library.create_setlist("Silvester").unwrap();
        let setlist = library.setlists().unwrap()[0].id;
        for song in [&songs[1], &songs[0], &songs[1]] {
            library.add_entry(setlist, song.id).unwrap();
        }
        let change = Change {
            key: Key {
                layer: Layer::Red,
                x: 2,
                y: 3,
            },
            mask: Some(b"Strich".to_vec()),
        };
        library.save_annotations(songs[0].id, 0, &[change]).unwrap();
        library
    }

    fn data(folder: &Folder) -> PathBuf {
        folder.0.join("data")
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn restores_everything_on_another_device() {
        let (old, new) = (Folder::new("backup-old"), Folder::new("backup-new"));
        let source = filled(&old);
        // Doppelpunkt und Leerzeichen sind für `tar` heikel.
        let file = old.0.join("Noten 20:15.tar");
        fs::write(&file, "altes Backup").unwrap();
        save(&data(&old), &file).unwrap();
        assert!(names(&old.0).iter().all(|name| !name.ends_with(".part")));

        let mut target = with_songs(&new, &["X", "Y", "Z"]);
        let state = State {
            dark: true,
            locked: true,
            halves: true,
            place: Some(Place {
                song: 1,
                entry: None,
                index: 0,
            }),
        };
        target.save_state(&state).unwrap();
        let backup = read(&data(&new), &file).unwrap();
        assert_eq!((backup.songs, backup.setlists), (2, 1));
        // Bis zur Zustimmung ist nichts geändert.
        assert_eq!(target.songs().unwrap().len(), 3);
        target.replace(backup.folder()).unwrap();
        drop(backup);

        // Gilt sofort und nach einem Neustart.
        for library in [target, Library::open(&data(&new)).unwrap()] {
            let songs = library.songs().unwrap();
            assert_eq!((&songs[0].order, &songs[1].order), (&vec![0], &vec![0, 0]));
            assert_eq!(songs, source.songs().unwrap());
            for song in &songs {
                let pdf = |library: &Library| fs::read(library.path(song)).unwrap();
                assert_eq!(pdf(&library), pdf(&source));
                assert_eq!(
                    library.annotations(song.id, 0),
                    source.annotations(song.id, 0)
                );
            }
            assert_eq!(library.setlists(), source.setlists());
            let setlist = library.setlists().unwrap()[0].id;
            assert_eq!(library.entries(setlist), source.entries(setlist));
            // Einstellungen gehören zum Gerät.
            let place = None;
            assert_eq!(library.state(), Ok(State { place, ..state }));
        }
        assert_eq!(names(&data(&new).join("pdfs")).len(), 2);
        let rest = names(&data(&new));
        assert!(
            rest.iter()
                .all(|name| name == "pdfs" || name.starts_with(DATABASE))
        );
    }

    #[test]
    fn unusable_files_change_nothing() {
        let folder = Folder::new("backup-broken");
        let library = filled(&folder);
        let good = folder.0.join("gut.tar");
        save(&data(&folder), &good).unwrap();

        let broken = folder.0.join("kaputt.tar");
        let bytes = fs::read(&good).unwrap();
        fs::write(&broken, &bytes[..bytes.len() / 2]).unwrap();
        assert!(read(&data(&folder), &broken).is_err());
        assert!(read(&data(&folder), &folder.0.join("A.pdf")).is_err());

        // Ein fremdes Archiv, eines mit leerer Datenbank und eines ohne PDFs.
        let (empty, bare) = (folder.0.join("leer"), folder.0.join("ohne"));
        for new in [&empty, &bare] {
            fs::create_dir(new).unwrap();
        }
        File::create(empty.join(DATABASE)).unwrap();
        library.copy_database(&bare.join(DATABASE)).unwrap();
        for (from, name, reason) in [
            (&folder.0, "A.pdf", "nicht aus dieser App"),
            (&empty, DATABASE, "leer"),
            (&bare, DATABASE, "fehlt das PDF zu „A“"),
        ] {
            let mut tar = Command::new("tar");
            tar.stdout(File::create(&broken).unwrap())
                .args(["--create", "--file=-", "--directory"])
                .arg(from)
                .arg(name);
            run(&mut tar).unwrap();
            let error = read(&data(&folder), &broken).err().unwrap();
            assert!(error.contains(reason), "{error}");
        }

        assert!(!data(&folder).join(TEMPORARY).exists());
        assert_eq!(library.songs().unwrap().len(), 2);
        assert!(read(&data(&folder), &good).is_ok());
    }

    #[test]
    fn automatic_backup_is_due_once_a_week() {
        let folder = Folder::new("backup-settings");
        let mut automatic = Automatic {
            folder: folder.0.join("Stick: ä %20"),
            last: None,
        };
        assert_eq!(Automatic::load(&folder.0), None);
        for last in [None, Some(1_800_000_000)] {
            automatic.last = last;
            automatic.store(&folder.0).unwrap();
            assert_eq!(Automatic::load(&folder.0).as_ref(), Some(&automatic));
        }
        let due = |later| automatic.is_due(1_800_000_000 + later);
        assert!(!due(0) && !due(WEEK - 1) && due(WEEK));
        // Die Uhr ging beim letzten Mal vor.
        assert!(due(-1));
        let last = None;
        assert!(Automatic { last, ..automatic }.is_due(0));

        for _ in 0..2 {
            Automatic::turn_off(&folder.0).unwrap();
            assert_eq!(Automatic::load(&folder.0), None);
        }
    }

    #[test]
    fn only_the_last_automatic_backups_remain() {
        let folder = Folder::new("backup-automatic");
        let library = filled(&folder);
        let stick = folder.0.join("stick");
        let save = |today: &str| save_automatic(&data(&folder), &stick, today);
        assert!(save("2027-01-01").unwrap_err().contains("nicht erreichbar"));
        assert!(!stick.exists());

        fs::create_dir(&stick).unwrap();
        let foreign = [
            "Noten-Autobackup 2020-01-01 (Kopie).tar",
            "Noten-Autobackup alt.tar",
            "Noten-Backup 2020-01-01.tar",
        ];
        for name in foreign {
            fs::write(stick.join(name), "bleibt").unwrap();
        }
        fs::write(stick.join("Noten-Autobackup 2026-12-25.tar.part"), "Rest").unwrap();
        // Am selben Tag noch einmal ersetzt nur das von diesem Tag.
        let days = [
            "2027-01-01",
            "2027-01-08",
            "2027-01-15",
            "2027-01-22",
            "2027-01-22",
        ];
        for today in days {
            save(today).unwrap();
        }
        let remaining = |days: [&str; 3]| {
            let mut all: Vec<_> = foreign.map(String::from).into();
            all.extend(days.map(|day| format!("{AUTOMATIC}{day}.tar")));
            all.sort();
            all
        };
        assert_eq!(names(&stick), remaining([days[1], days[2], days[3]]));
        let newest = stick.join(format!("{AUTOMATIC}{}.tar", days[3]));
        assert_eq!(read(&data(&folder), &newest).unwrap().songs, 2);

        // Mit falscher Uhr bleibt das neue trotzdem, nach einem Fehler bleiben alle.
        save("2001-01-01").unwrap();
        let kept = remaining(["2001-01-01", days[2], days[3]]);
        assert_eq!(names(&stick), kept);
        fs::remove_file(library.path(&library.songs().unwrap()[0])).unwrap();
        assert!(save("2027-01-29").is_err());
        assert_eq!(names(&stick), kept);
    }

    #[test]
    fn songs_may_change_during_a_backup() {
        let folder = Folder::new("backup-busy");
        let titles: Vec<_> = (0..40).map(|number| format!("Song {number}")).collect();
        let titles: Vec<_> = titles.iter().map(String::as_str).collect();
        let mut library = with_songs(&folder, &titles);
        let (data, file) = (data(&folder), folder.0.join("backup.tar"));
        let songs = library.songs().unwrap();
        std::thread::scope(|scope| {
            let saving = scope.spawn(|| (0..5).try_for_each(|_| save(&data, &file)));
            for song in &songs[1..] {
                library.delete_song(song.id).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            saving.join().unwrap().unwrap();
        });
        assert!(read(&data, &file).is_ok());
    }

    #[test]
    fn failed_backup_keeps_the_old_one() {
        let folder = Folder::new("backup-failed");
        let library = filled(&folder);
        let file = folder.0.join("backup.tar");
        save(&data(&folder), &file).unwrap();
        let before = fs::read(&file).unwrap();

        fs::remove_file(library.path(&library.songs().unwrap()[0])).unwrap();
        assert!(save(&data(&folder), &file).unwrap_err().contains("„A“"));
        assert_eq!(fs::read(&file).unwrap(), before);
        assert!(save(&data(&folder), Path::new("/gibt/es/nicht.tar")).is_err());
    }
}
