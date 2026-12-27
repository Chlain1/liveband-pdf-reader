//! Backup: Bibliothek, Setlists, Anmerkungen und PDFs in einer tar-Datei.
//!
//! Gepackt wird mit dem Programm `tar`, das bei Arch zum Grundsystem gehört. So
//! kommt man an die PDFs auch ohne die App. Beide Funktionen dürfen im
//! Hintergrund laufen.

use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::library::{DATABASE, Library, Song, TEMPORARY, sync_folder, text};

type Result<T> = std::result::Result<T, String>;

/// Schreibt die Bibliothek aus dem Datenordner in die Datei `target`. Ein altes
/// Backup an dieser Stelle bleibt stehen, bis das neue fertig ist.
pub fn save(data: &Path, target: &Path) -> Result<()> {
    let library = Library::open(data)?;
    let folder = Temporary::new(data)?;
    library.copy_database(&folder.0.join(DATABASE))?;
    pack(&library, &library.songs()?, &folder, target)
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
