//! Songs und Setlists in SQLite, die PDFs als Kopien im Datenordner.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusqlite::{Connection, Row, params};

use crate::annotations::{Change, Key, Layer};
use crate::page_order;
use crate::renderer;
use crate::share::Added;

/// Inhalt des Datenordners.
pub const DATABASE: &str = "library.db";
const PDFS: &str = "pdfs";
/// Halbfertiges Backup. Nach einem Absturz ist es wertlos.
pub const TEMPORARY: &str = "backup.tmp";
/// Fertig geprüftes Backup, das die Bibliothek ersetzen soll.
const REPLACEMENT: &str = "backup.new";

/// Schritte von einer Version der Datenbank zur nächsten.
const VERSIONS: [&str; 5] = [
    "
    CREATE TABLE songs (
        id     INTEGER PRIMARY KEY AUTOINCREMENT,
        title  TEXT NOT NULL,
        artist TEXT NOT NULL,
        pages  INTEGER NOT NULL
    );
    CREATE TABLE setlists (
        id   INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL
    );
    CREATE TABLE setlist_entries (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        setlist_id INTEGER NOT NULL REFERENCES setlists(id),
        song_id    INTEGER NOT NULL REFERENCES songs(id),
        position   INTEGER NOT NULL
    );
    CREATE INDEX setlist_order ON setlist_entries(setlist_id, position);
    PRAGMA user_version = 1;
    ",
    "
    CREATE TABLE annotations (
        song_id INTEGER NOT NULL REFERENCES songs(id),
        page    INTEGER NOT NULL,
        layer   INTEGER NOT NULL,
        x       INTEGER NOT NULL,
        y       INTEGER NOT NULL,
        mask    BLOB NOT NULL,
        PRIMARY KEY (song_id, page, layer, x, y)
    );
    PRAGMA user_version = 2;
    ",
    // Immer genau eine Zeile.
    "
    CREATE TABLE state (
        dark     INTEGER NOT NULL,
        locked   INTEGER NOT NULL,
        song_id  INTEGER,
        entry_id INTEGER,
        page     INTEGER
    );
    INSERT INTO state (dark, locked) VALUES (0, 0);
    PRAGMA user_version = 3;
    ",
    // Leer: alle Seiten der Reihe nach.
    "
    ALTER TABLE songs ADD COLUMN page_order TEXT NOT NULL DEFAULT '';
    PRAGMA user_version = 4;
    ",
    "
    ALTER TABLE songs ADD COLUMN tonality TEXT NOT NULL DEFAULT '';
    ALTER TABLE songs ADD COLUMN tempo TEXT NOT NULL DEFAULT '';
    ALTER TABLE songs ADD COLUMN note TEXT NOT NULL DEFAULT '';
    ALTER TABLE state ADD COLUMN halves INTEGER NOT NULL DEFAULT 0;
    PRAGMA user_version = 5;
    ",
];

/// Kennzeichnet Datenbanken, in denen nur eine weitergegebene Setlist steht.
const SHARED: i64 = 0x4e54_534c;

type Result<T> = std::result::Result<T, String>;

/// Was beim Öffnen des Songs zu sehen ist. Alles darf leer sein.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub tonality: String,
    pub tempo: String,
    pub note: String,
}

impl Info {
    /// Tonart und Tempo in der ersten Zeile, die Notiz darunter.
    pub fn summary(&self) -> String {
        let is_number = self.tempo.chars().all(|c| c.is_ascii_digit());
        let tempo = if is_number && !self.tempo.is_empty() {
            format!("{} BPM", self.tempo)
        } else {
            self.tempo.clone()
        };
        let filled = |parts: [&str; 2], between: &str| {
            let parts = parts.into_iter().filter(|part| !part.is_empty());
            parts.collect::<Vec<_>>().join(between)
        };
        filled(
            [&filled([&self.tonality, &tempo], "  ·  "), &self.note],
            "\n",
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub id: i64,
    pub title: String,
    pub artist: String,
    /// Seitenzahl des PDFs.
    pub pages: usize,
    /// Seiten in der Reihenfolge, in der sie gespielt werden.
    pub order: Vec<usize>,
    pub info: Info,
}

impl Song {
    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        let pages = usize::try_from(row.get::<_, i64>("pages")?).unwrap_or(0);
        let order: String = row.get("page_order")?;
        Ok(Self {
            id: row.get("id")?,
            title: row.get("title")?,
            artist: row.get("artist")?,
            pages,
            order: page_order::parse(&order, pages).unwrap_or_else(|| page_order::plain(pages)),
            info: Info {
                tonality: row.get("tonality")?,
                tempo: row.get("tempo")?,
                note: row.get("note")?,
            },
        })
    }

    /// Jedes Wort muss in Titel oder Interpret vorkommen.
    pub fn matches(&self, query: &str) -> bool {
        let text = format!("{}\n{}", self.title, self.artist).to_lowercase();
        query
            .to_lowercase()
            .split_whitespace()
            .all(|word| text.contains(word))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Setlist {
    pub id: i64,
    pub name: String,
    pub songs: usize,
}

/// Ein Platz in einer Setlist. Ein Song darf mehrfach vorkommen.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: i64,
    pub song: Song,
}

/// Was nach einem Neustart wieder so sein soll wie vorher.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct State {
    pub dark: bool,
    /// Zeichnen ist gesperrt.
    pub locked: bool,
    /// Weiter geht es in halben Seiten.
    pub halves: bool,
    /// `None`, wenn keine Noten offen sind.
    pub place: Option<Place>,
}

/// Aufgeschlagene Seite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub song: i64,
    /// Platz in der Setlist, aus der gespielt wird.
    pub entry: Option<i64>,
    /// Stelle in der Seitenfolge des Songs.
    pub index: usize,
}

/// Geprüfte Kopie eines PDFs, die noch nicht in der Bibliothek steht.
#[derive(Debug)]
pub struct Import {
    copy: PathBuf,
    title: String,
    pages: usize,
}

pub struct Library {
    db: Connection,
    /// Ordner mit Datenbank und PDFs.
    data: PathBuf,
    folder: PathBuf,
}

impl Library {
    pub fn open(data: &Path) -> Result<Self> {
        let folder = Self::folder_in(data);
        finish_replacing(data).map_err(text)?;
        remove(fs::remove_dir_all(data.join(TEMPORARY))).map_err(text)?;
        fs::create_dir_all(&folder).map_err(text)?;
        remove_old_imports(&folder);
        let file = data.join(DATABASE);
        // Bei voller Platte fehlt der Platz für die gemeinsame Hilfsdatei. Allein geht
        // es ohne sie, dann sind die Noten wenigstens zu lesen.
        let (db, version) = connect(&file, false)
            .or_else(|_| connect(&file, true))
            .map_err(text)?;
        let missing = usize::try_from(version)
            .ok()
            .and_then(|version| VERSIONS.get(version..))
            .ok_or("Die Bibliothek stammt von einer neueren Version der App")?;
        for step in missing {
            db.execute_batch(&format!("BEGIN; {step} COMMIT;"))
                .map_err(text)?;
        }
        let data = data.to_owned();
        Ok(Self { db, data, folder })
    }

    /// Ordner mit den PDFs in einem Datenordner.
    pub fn folder_in(data: &Path) -> PathBuf {
        data.join(PDFS)
    }

    pub fn data(&self) -> &Path {
        &self.data
    }

    /// Schreibt eine vollständige Kopie der Datenbank in eine neue Datei.
    pub fn copy_database(&self, target: &Path) -> Result<()> {
        let target = target.to_str().ok_or("Ungültiger Pfad")?;
        self.execute("VACUUM INTO ?1", [target])
    }

    /// Schreibt eine neue Datenbank, in der nur diese Setlist mit ihren Songs steht.
    pub fn copy_setlist(&self, setlist: i64, target: &Path) -> Result<()> {
        self.copy_database(target)?;
        let copy = Connection::open(target).map_err(text)?;
        // Am Ende neu geschrieben, damit von allem anderen nichts übrig bleibt.
        copy.execute_batch(&format!(
            "BEGIN;
             DELETE FROM setlist_entries WHERE setlist_id != {setlist};
             DELETE FROM setlists WHERE id != {setlist};
             DELETE FROM annotations WHERE song_id NOT IN (SELECT song_id FROM setlist_entries);
             DELETE FROM songs WHERE id NOT IN (SELECT song_id FROM setlist_entries);
             UPDATE state SET dark = 0, locked = 0, halves = 0,
                 song_id = NULL, entry_id = NULL, page = NULL;
             PRAGMA application_id = {SHARED};
             COMMIT;
             VACUUM;"
        ))
        .map_err(text)
    }

    /// Steht hier nur eine weitergegebene Setlist?
    pub fn is_shared(&self) -> Result<bool> {
        self.db
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .map(|id: i64| id == SHARED)
            .map_err(text)
    }

    /// Übernimmt die Setlist aus einer weitergegebenen Bibliothek. Deren PDFs ziehen
    /// hierher um. `known` nennt zu Songs von dort die hier schon vorhandenen.
    pub fn adopt(&mut self, shared: &Self, known: &HashMap<i64, Vec<i64>>) -> Result<Added> {
        let mut moved = Vec::new();
        let result = self.adopt_into(shared, known, &mut moved);
        if result.is_err() {
            for pdf in moved {
                let _ = fs::remove_file(pdf);
            }
        }
        result
    }

    fn adopt_into(
        &mut self,
        shared: &Self,
        known: &HashMap<i64, Vec<i64>>,
        moved: &mut Vec<PathBuf>,
    ) -> Result<Added> {
        let setlist = shared.setlists()?.pop().ok_or("Die Setlist fehlt")?;
        let here = self.songs()?;
        let folder = self.folder.clone();
        let transaction = self.db.transaction().map_err(text)?;
        // Kennung dort und hier.
        let mut ids = HashMap::new();
        for song in shared.songs()? {
            // Aus einem Liederbuch gibt es dasselbe PDF mehrmals, je Song mit eigener
            // Seitenfolge. Derselbe Song ist es nur, wenn Titel oder Folge passen.
            let copies = known.get(&song.id).map_or(&[][..], Vec::as_slice);
            let same = here
                .iter()
                .filter(|own| copies.contains(&own.id))
                .map(|own| (own.title == song.title, own.order == song.order, own.id))
                .filter(|(title, order, _)| *title || *order)
                .max();
            if let Some((.., id)) = same {
                ids.insert(song.id, id);
                continue;
            }
            transaction
                .execute(
                    "INSERT INTO songs (title, artist, pages, page_order, tonality, tempo, note)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        song.title,
                        song.artist,
                        song.pages as i64,
                        page_order::text(&song.order, song.pages),
                        song.info.tonality,
                        song.info.tempo,
                        song.info.note,
                    ],
                )
                .map_err(text)?;
            let id = transaction.last_insert_rowid();
            ids.insert(song.id, id);
            // Erst die Datei, dann der Eintrag: Kein Eintrag ohne PDF.
            let pdf = folder.join(format!("{id}.pdf"));
            fs::rename(shared.path(&song), &pdf).map_err(text)?;
            moved.push(pdf);
            for page in 0..song.pages {
                for (key, mask) in shared.annotations(song.id, page)? {
                    save_tile(&transaction, id, page, key, &mask)?;
                }
            }
        }
        transaction
            .execute("INSERT INTO setlists (name) VALUES (?1)", [&setlist.name])
            .map_err(text)?;
        let list = transaction.last_insert_rowid();
        for (position, entry) in (1_i64..).zip(shared.entries(setlist.id)?) {
            transaction
                .execute(
                    "INSERT INTO setlist_entries (setlist_id, song_id, position)
                     VALUES (?1, ?2, ?3)",
                    [list, ids[&entry.song.id], position],
                )
                .map_err(text)?;
        }
        sync_folder(&folder);
        transaction.commit().map_err(text)?;
        Ok(Added {
            setlist: setlist.name,
            songs: ids.len(),
            known: ids.len() - moved.len(),
        })
    }

    /// Prüft, ob die Datenbank unbeschädigt ist.
    pub fn check(&self) -> Result<()> {
        let result: String = self
            .db
            .pragma_query_value(None, "quick_check", |row| row.get(0))
            .map_err(text)?;
        if result == "ok" { Ok(()) } else { Err(result) }
    }

    /// Ersetzt alles durch den Datenordner `new`, der danach verschwunden ist.
    /// Dunkelmodus und Sperre bleiben, wie sie sind.
    pub fn replace(&mut self, new: &Path) -> Result<()> {
        let state = State {
            place: None,
            ..self.state()?
        };
        // Schließt die alte Datenbank, bevor ihre Datei verschwindet.
        self.db = Connection::open_in_memory().map_err(text)?;
        let moved = fs::rename(new, self.data.join(REPLACEMENT));
        *self = Self::open(&self.data.clone())?;
        moved.map_err(text)?;
        self.save_state(&state)
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn path(&self, song: &Song) -> PathBuf {
        self.pdf(song.id)
    }

    fn pdf(&self, id: i64) -> PathBuf {
        self.folder.join(format!("{id}.pdf"))
    }

    pub fn songs(&self) -> Result<Vec<Song>> {
        let mut songs = self.query("SELECT * FROM songs", [], Song::from_row)?;
        songs.sort_by_cached_key(|song| {
            (
                gtk::glib::CollationKey::from(song.title.to_lowercase()),
                song.id,
            )
        });
        Ok(songs)
    }

    pub fn add(&mut self, import: Import) -> Result<()> {
        let result = self.insert(&import);
        if result.is_err() {
            let _ = fs::remove_file(&import.copy);
        }
        result
    }

    fn insert(&mut self, import: &Import) -> Result<()> {
        let transaction = self.db.transaction().map_err(text)?;
        transaction
            .execute(
                "INSERT INTO songs (title, artist, pages) VALUES (?1, '', ?2)",
                params![import.title, import.pages as i64],
            )
            .map_err(text)?;
        let target = self
            .folder
            .join(format!("{}.pdf", transaction.last_insert_rowid()));
        // Erst die Datei, dann der Eintrag: Kein Eintrag ohne PDF.
        fs::rename(&import.copy, target).map_err(text)?;
        sync_folder(&self.folder);
        transaction.commit().map_err(text)
    }

    /// Speichert Titel, Interpret, Seitenfolge und Infos.
    pub fn update_song(&self, song: &Song) -> Result<()> {
        let order = page_order::text(&song.order, song.pages);
        self.execute(
            "UPDATE songs SET title = ?2, artist = ?3, page_order = ?4,
                 tonality = ?5, tempo = ?6, note = ?7
             WHERE id = ?1",
            params![
                song.id,
                song.title,
                song.artist,
                order,
                song.info.tonality,
                song.info.tempo,
                song.info.note,
            ],
        )
    }

    /// Löscht den Song samt PDF-Kopie und Anmerkungen und nimmt ihn aus allen
    /// Setlists.
    pub fn delete_song(&mut self, id: i64) -> Result<()> {
        let transaction = self.db.transaction().map_err(text)?;
        transaction
            .execute("DELETE FROM annotations WHERE song_id = ?1", [id])
            .map_err(text)?;
        transaction
            .execute("DELETE FROM setlist_entries WHERE song_id = ?1", [id])
            .map_err(text)?;
        transaction
            .execute("DELETE FROM songs WHERE id = ?1", [id])
            .map_err(text)?;
        transaction.commit().map_err(text)?;
        // Erst der Eintrag, dann die Datei: Kein Eintrag ohne PDF.
        remove(fs::remove_file(self.pdf(id))).map_err(text)
    }

    /// In so vielen Setlists kommt der Song vor.
    pub fn setlists_with(&self, song: i64) -> Result<usize> {
        let count: i64 = self
            .db
            .query_row(
                "SELECT count(DISTINCT setlist_id) FROM setlist_entries WHERE song_id = ?1",
                [song],
                |row| row.get(0),
            )
            .map_err(text)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub fn setlists(&self) -> Result<Vec<Setlist>> {
        self.query(
            "SELECT id, name, (SELECT count(*) FROM setlist_entries WHERE setlist_id = setlists.id)
             FROM setlists ORDER BY id DESC",
            [],
            |row| {
                Ok(Setlist {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    songs: usize::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
                })
            },
        )
    }

    pub fn create_setlist(&self, name: &str) -> Result<()> {
        self.execute("INSERT INTO setlists (name) VALUES (?1)", [name])
    }

    /// Löscht die Setlist. Ihre Songs bleiben in der Bibliothek.
    pub fn delete_setlist(&mut self, id: i64) -> Result<()> {
        let transaction = self.db.transaction().map_err(text)?;
        transaction
            .execute("DELETE FROM setlist_entries WHERE setlist_id = ?1", [id])
            .map_err(text)?;
        transaction
            .execute("DELETE FROM setlists WHERE id = ?1", [id])
            .map_err(text)?;
        transaction.commit().map_err(text)
    }

    pub fn entries(&self, setlist: i64) -> Result<Vec<Entry>> {
        self.query(
            "SELECT songs.*, e.id AS entry FROM setlist_entries e
             JOIN songs ON songs.id = e.song_id
             WHERE e.setlist_id = ?1 ORDER BY e.position",
            [setlist],
            |row| {
                Ok(Entry {
                    id: row.get("entry")?,
                    song: Song::from_row(row)?,
                })
            },
        )
    }

    /// Hängt den Song hinten an.
    pub fn add_entry(&self, setlist: i64, song: i64) -> Result<()> {
        self.execute(
            "INSERT INTO setlist_entries (setlist_id, song_id, position)
             SELECT ?1, ?2, coalesce(max(position), 0) + 1
             FROM setlist_entries WHERE setlist_id = ?1",
            [setlist, song],
        )
    }

    pub fn remove_entry(&self, entry: i64) -> Result<()> {
        self.execute("DELETE FROM setlist_entries WHERE id = ?1", [entry])
    }

    /// Verschiebt einen Platz der Setlist, gezählt ab 0. Die Songs dazwischen
    /// rücken nach.
    pub fn move_entry(&mut self, setlist: i64, from: usize, to: usize) -> Result<()> {
        let mut order: Vec<i64> = self.entries(setlist)?.iter().map(|e| e.id).collect();
        if from.max(to) >= order.len() {
            return Ok(());
        }
        let entry = order.remove(from);
        order.insert(to, entry);

        let transaction = self.db.transaction().map_err(text)?;
        for (position, id) in (1_i64..).zip(&order) {
            transaction
                .execute(
                    "UPDATE setlist_entries SET position = ?2 WHERE id = ?1",
                    [*id, position],
                )
                .map_err(text)?;
        }
        transaction.commit().map_err(text)
    }

    /// Setlist, zu der ein Platz gehört. `None`, wenn es ihn nicht mehr gibt.
    pub fn setlist_of(&self, entry: i64) -> Result<Option<Setlist>> {
        let ids = self.query(
            "SELECT setlist_id FROM setlist_entries WHERE id = ?1",
            [entry],
            |row| row.get::<_, i64>(0),
        )?;
        let mut setlists = self.setlists()?;
        setlists.retain(|setlist| ids.contains(&setlist.id));
        Ok(setlists.pop())
    }

    pub fn state(&self) -> Result<State> {
        self.db
            .query_row("SELECT * FROM state", [], |row| {
                let song: Option<i64> = row.get("song_id")?;
                let entry = row.get("entry_id")?;
                let index: Option<i64> = row.get("page")?;
                Ok(State {
                    dark: row.get("dark")?,
                    locked: row.get("locked")?,
                    halves: row.get("halves")?,
                    place: song.map(|song| Place {
                        song,
                        entry,
                        index: index.and_then(|index| index.try_into().ok()).unwrap_or(0),
                    }),
                })
            })
            .map_err(text)
    }

    pub fn save_state(&self, state: &State) -> Result<()> {
        let place = state.place;
        self.execute(
            "UPDATE state SET dark = ?1, locked = ?2, song_id = ?3, entry_id = ?4, page = ?5,
                 halves = ?6",
            params![
                state.dark,
                state.locked,
                place.map(|place| place.song),
                place.and_then(|place| place.entry),
                place.map(|place| place.index as i64),
                state.halves,
            ],
        )
    }

    /// Gespeicherte Kacheln einer Seite, komprimiert.
    pub fn annotations(&self, song: i64, page: usize) -> Result<Vec<(Key, Vec<u8>)>> {
        let rows = self.query(
            "SELECT layer, x, y, mask FROM annotations WHERE song_id = ?1 AND page = ?2",
            [song, page as i64],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let key = |layer: i64, x: i64, y: i64| {
            Some(Key {
                layer: Layer::from_number(layer)?,
                x: usize::try_from(x).ok()?,
                y: usize::try_from(y).ok()?,
            })
        };
        rows.into_iter()
            .map(|(layer, x, y, mask)| Some((key(layer, x, y)?, mask)))
            .collect::<Option<_>>()
            .ok_or_else(|| "Unbekannte Anmerkung".into())
    }

    /// Schreibt nur die geänderten Kacheln, leere werden gelöscht.
    pub fn save_annotations(&mut self, song: i64, page: usize, changes: &[Change]) -> Result<()> {
        let transaction = self.db.transaction().map_err(text)?;
        for Change { key, mask } in changes {
            if let Some(mask) = mask {
                save_tile(&transaction, song, page, *key, mask)?;
                continue;
            }
            let place = (
                song,
                page as i64,
                key.layer as i64,
                key.x as i64,
                key.y as i64,
            );
            transaction
                .execute(
                    "DELETE FROM annotations
                     WHERE song_id = ?1 AND page = ?2 AND layer = ?3 AND x = ?4 AND y = ?5",
                    place,
                )
                .map_err(text)?;
        }
        transaction.commit().map_err(text)
    }

    fn execute(&self, sql: &str, params: impl rusqlite::Params) -> Result<()> {
        self.db.execute(sql, params).map(drop).map_err(text)
    }

    fn query<T>(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
        read: impl FnMut(&Row) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut statement = self.db.prepare(sql).map_err(text)?;
        let rows = statement.query_map(params, read).map_err(text)?;
        rows.collect::<rusqlite::Result<_>>().map_err(text)
    }
}

fn save_tile(db: &Connection, song: i64, page: usize, key: Key, mask: &[u8]) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO annotations (song_id, page, layer, x, y, mask)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            song,
            page as i64,
            key.layer as i64,
            key.x as i64,
            key.y as i64,
            mask
        ],
    )
    .map(drop)
    .map_err(text)
}

/// Kennungen aller Songs, deren PDF in `folder` genau denselben Inhalt hat. Darf im
/// Hintergrund laufen.
pub fn find_copies(source: &Path, folder: &Path) -> Vec<i64> {
    let (Ok(own), Ok(entries)) = (fs::metadata(source), fs::read_dir(folder)) else {
        return Vec::new();
    };
    let copies = entries.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let id = name.to_str()?.strip_suffix(".pdf")?.parse().ok()?;
        let same = entry.metadata().ok()?.len() == own.len()
            && same_content(source, &entry.path()).unwrap_or(false);
        same.then_some(id)
    });
    copies.collect()
}

/// Sucht Duplikate unter PDFs, die importiert werden sollen. Nennt zu jedem den Titel
/// des Songs, der es schon hat, oder den Namen eines gleichen PDFs weiter vorn in
/// `sources`. Darf im Hintergrund laufen.
pub fn find_duplicates(sources: &[PathBuf], folder: &Path, songs: &[Song]) -> Vec<Option<String>> {
    let title = |(index, source): (usize, &PathBuf)| {
        let ids = find_copies(source, folder);
        if let Some(song) = songs.iter().find(|song| ids.contains(&song.id)) {
            return Some(song.title.clone());
        }
        let length = fs::metadata(source).ok()?.len();
        let same = |other: &&PathBuf| {
            fs::metadata(other).is_ok_and(|other| other.len() == length)
                && same_content(source, other).unwrap_or(false)
        };
        sources[..index]
            .iter()
            .find(same)
            .map(|other| title_of(other))
    };
    sources.iter().enumerate().map(title).collect()
}

/// Titel, den ein Song nach dem Import bekommt: der Dateiname ohne Endung.
pub fn title_of(source: &Path) -> String {
    let name = source.file_stem().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Vergleicht stückweise, denn Scans können groß sein.
fn same_content(a: &Path, b: &Path) -> io::Result<bool> {
    let mut a = BufReader::new(fs::File::open(a)?);
    let mut b = BufReader::new(fs::File::open(b)?);
    loop {
        let (left, right) = (a.fill_buf()?, b.fill_buf()?);
        let length = left.len().min(right.len());
        if length == 0 {
            return Ok(left.len() == right.len());
        }
        if left[..length] != right[..length] {
            return Ok(false);
        }
        a.consume(length);
        b.consume(length);
    }
}

/// Poppler öffnet auch andere Dateien, sobald irgendwo darin ein PDF steckt, etwa
/// eine weitergegebene Setlist. Die Kennung muss deshalb am Anfang stehen, davor
/// sind höchstens ein paar fremde Bytes üblich.
fn starts_like_a_pdf(path: &Path) -> io::Result<bool> {
    let mut start = Vec::new();
    fs::File::open(path)?.take(1024).read_to_end(&mut start)?;
    Ok(start.windows(5).any(|bytes| bytes == b"%PDF-"))
}

/// Löscht Kopien, die beim Beenden mitten im Import liegen blieben. Laufende Importe
/// dieser App tragen ihre Prozessnummer im Namen und bleiben.
fn remove_old_imports(folder: &Path) {
    let own = format!("import-{}-", std::process::id());
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("import-") && name.ends_with(".tmp") && !name.starts_with(&own) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Prüft und kopiert ein PDF nach `folder`. Darf im Hintergrund laufen.
pub fn prepare_import(source: &Path, folder: &Path) -> Result<Import> {
    static NUMBER: AtomicU32 = AtomicU32::new(0);

    if !starts_like_a_pdf(source).map_err(text)? {
        return Err("Die Datei ist kein PDF".into());
    }
    let pages = renderer::page_count(source)?;
    let title = title_of(source);
    let copy = folder.join(format!(
        "import-{}-{}.tmp",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    ));
    let copied = fs::copy(source, &copy).and_then(|_| {
        // Eine schreibgeschützte Vorlage gibt ihre Rechte an die Kopie weiter,
        // zum Sichern auf die Platte genügt Lesezugriff.
        fs::File::open(&copy)?.sync_all()
    });
    if let Err(error) = copied {
        let _ = fs::remove_file(&copy);
        return Err(text(error));
    }
    Ok(Import { copy, title, pages })
}

/// Öffnet die Datenbank und liest ihre Version.
fn connect(file: &Path, alone: bool) -> rusqlite::Result<(Connection, i64)> {
    let db = Connection::open(file)?;
    if alone {
        db.pragma_update(None, "locking_mode", "exclusive")?;
    }
    db.pragma_update(None, "foreign_keys", true)?;
    // Speichert nach jedem Strich mit einem statt mehreren Zugriffen auf die Platte.
    db.pragma_update(None, "journal_mode", "wal")?;
    // In KB. Sonst behält SQLite bis zu 2 MB, die auch das System schon vorhält.
    db.pragma_update(None, "cache_size", -256)?;
    let version = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok((db, version))
}

/// Setzt ein geprüftes Backup an die Stelle der Bibliothek. Nach einem Absturz
/// geht es beim nächsten Öffnen hier weiter.
fn finish_replacing(data: &Path) -> io::Result<()> {
    let new = data.join(REPLACEMENT);
    if new.join(DATABASE).exists() {
        // Reste der alten Datenbank würde SQLite sonst in die neue übernehmen.
        for rest in ["wal", "shm"] {
            remove(fs::remove_file(data.join(format!("{DATABASE}-{rest}"))))?;
        }
        fs::rename(new.join(DATABASE), data.join(DATABASE))?;
    }
    if new.join(PDFS).exists() {
        remove(fs::remove_dir_all(data.join(PDFS)))?;
        fs::rename(new.join(PDFS), data.join(PDFS))?;
    }
    remove(fs::remove_dir_all(new))
}

/// Sichert neue Namen in einem Ordner auf die Platte. Das Sichern der Datei selbst
/// genügt dafür nicht. Dateisysteme, die das nicht können, bleiben, wie sie sind.
pub fn sync_folder(folder: &Path) {
    let _ = fs::File::open(folder).and_then(|folder| folder.sync_all());
}

/// Was schon fehlt, muss nicht gelöscht werden.
fn remove(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use gtk::cairo;

    /// Eigener Ordner je Test, der am Ende verschwindet.
    pub struct Folder(pub PathBuf);

    impl Folder {
        pub fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("liveband-library-{}-{name}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn pdf(&self, name: &str, pages: usize) -> PathBuf {
            let path = self.0.join(name);
            let surface = cairo::PdfSurface::new(100.0, 100.0, &path).unwrap();
            let cr = cairo::Context::new(&surface).unwrap();
            for _ in 0..pages {
                cr.show_page().unwrap();
            }
            surface.finish();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn with_songs(folder: &Folder, titles: &[&str]) -> Library {
        let mut library = Library::open(&folder.0.join("data")).unwrap();
        for title in titles {
            let source = folder.pdf(&format!("{title}.pdf"), 1);
            let import = prepare_import(&source, library.folder()).unwrap();
            library.add(import).unwrap();
        }
        library
    }

    fn titles(library: &Library, setlist: i64) -> Vec<String> {
        let entries = library.entries(setlist).unwrap();
        entries.into_iter().map(|entry| entry.song.title).collect()
    }

    #[test]
    fn import_copies_and_survives_reopening() {
        let folder = Folder::new("import");
        let source = folder.pdf("Mein Song.pdf", 3);
        let original = fs::read(&source).unwrap();
        let data = folder.0.join("data");
        {
            let mut library = Library::open(&data).unwrap();
            let import = prepare_import(&source, library.folder()).unwrap();
            library.add(import).unwrap();
            let mut song = library.songs().unwrap().remove(0);
            assert_eq!(song.order, [0, 1, 2]);
            song.title = "Neu".into();
            song.artist = "Band".into();
            song.order = vec![0, 1, 0, 2];
            assert_eq!(song.info, Info::default());
            song.info.tempo = "120".into();
            library.update_song(&song).unwrap();
        }
        assert_eq!(fs::read(&source).unwrap(), original);
        fs::remove_file(&source).unwrap();

        let library = Library::open(&data).unwrap();
        let songs = library.songs().unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(
            (
                songs[0].title.as_str(),
                songs[0].artist.as_str(),
                songs[0].pages
            ),
            ("Neu", "Band", 3)
        );
        assert_eq!(songs[0].order, [0, 1, 0, 2]);
        assert_eq!(songs[0].info.tempo, "120");
        assert_eq!(fs::read(library.path(&songs[0])).unwrap(), original);
        assert_eq!(fs::read_dir(library.folder()).unwrap().count(), 1);
    }

    #[test]
    fn rejects_files_that_are_no_pdf() {
        let folder = Folder::new("reject");
        let library = with_songs(&folder, &[]);
        let source = folder.0.join("kein.pdf");
        fs::write(&source, "Text").unwrap();
        assert!(prepare_import(&source, library.folder()).is_err());
        // Ein Archiv mit einem PDF darin ist auch keins, ein paar Bytes davor schon.
        let pdf = fs::read(folder.pdf("echt.pdf", 1)).unwrap();
        fs::write(&source, [&[0; 2048], pdf.as_slice()].concat()).unwrap();
        assert!(prepare_import(&source, library.folder()).is_err());
        assert_eq!(fs::read_dir(library.folder()).unwrap().count(), 0);
        fs::write(&source, [b"\n\n", pdf.as_slice()].concat()).unwrap();
        assert!(prepare_import(&source, library.folder()).is_ok());
    }

    #[test]
    fn finds_the_same_pdf_under_another_name() {
        let folder = Folder::new("copy");
        let library = with_songs(&folder, &["A"]);
        let song = library.songs().unwrap().remove(0);
        // Größer als ein Stück beim Vergleichen.
        let mut content = vec![7; 100_000];
        fs::write(library.path(&song), &content).unwrap();
        // Rest eines abgebrochenen Imports, kein Song.
        fs::write(library.folder().join("import-1-1.tmp"), &content).unwrap();

        let source = folder.0.join("Anderer Name.pdf");
        fs::write(&source, &content).unwrap();
        assert_eq!(find_copies(&source, library.folder()), [song.id]);

        // Ein Byte anders, ein Byte länger, gar nicht da.
        content[99_999] = 8;
        fs::write(&source, &content).unwrap();
        assert_eq!(find_copies(&source, library.folder()), [0_i64; 0]);
        content[99_999] = 7;
        content.push(7);
        fs::write(&source, &content).unwrap();
        assert_eq!(find_copies(&source, library.folder()), [0_i64; 0]);
        fs::remove_file(&source).unwrap();
        assert_eq!(find_copies(&source, library.folder()), [0_i64; 0]);
    }

    #[test]
    fn finds_duplicates_in_library_and_selection() {
        let folder = Folder::new("duplicates");
        let mut library = with_songs(&folder, &[]);
        let source = |name: &str, content: &str| {
            let path = folder.0.join(name);
            fs::write(&path, content).unwrap();
            path
        };
        let first = source("Alt.pdf", "%PDF-alt");
        let copy = library.folder().join("import.tmp");
        fs::copy(&first, &copy).unwrap();
        let title = "Mein Song".to_owned();
        library
            .add(Import {
                copy,
                title,
                pages: 1,
            })
            .unwrap();

        let sources = [
            source("Neu.pdf", "%PDF-neu"),
            first,
            source("Auch neu.pdf", "%PDF-neu"),
            source("Anders.pdf", "%PDF-xyz"),
            folder.0.join("fehlt.pdf"),
            PathBuf::new(),
        ];
        let found = find_duplicates(&sources, library.folder(), &library.songs().unwrap());
        let found: Vec<_> = found.iter().map(Option::as_deref).collect();
        assert_eq!(
            found,
            [None, Some("Mein Song"), Some("Neu"), None, None, None]
        );
    }

    #[test]
    fn remains_of_an_interrupted_import_disappear() {
        let folder = Folder::new("remains");
        let library = with_songs(&folder, &["A"]);
        let old = library.folder().join("import-1-0.tmp");
        let running = format!("import-{}-9.tmp", std::process::id());
        let running = library.folder().join(running);
        fs::write(&old, "alt").unwrap();
        fs::write(&running, "neu").unwrap();
        let data = library.data().to_owned();
        drop(library);

        let library = Library::open(&data).unwrap();
        assert!(!old.exists());
        assert!(running.exists());
        assert!(library.path(&library.songs().unwrap()[0]).exists());
    }

    #[test]
    fn failed_import_leaves_nothing_behind() {
        let folder = Folder::new("failed");
        let mut library = with_songs(&folder, &[]);
        let source = folder.pdf("a.pdf", 1);
        let import = prepare_import(&source, library.folder()).unwrap();
        fs::remove_file(&import.copy).unwrap();
        assert!(library.add(import).is_err());
        assert!(library.songs().unwrap().is_empty());
    }

    #[test]
    fn setlist_order_and_repeats() {
        let folder = Folder::new("setlist");
        let mut library = with_songs(&folder, &["A", "B", "C"]);
        library.create_setlist("Probe").unwrap();
        library.create_setlist("Andere").unwrap();
        let lists = library.setlists().unwrap();
        let (other, list) = (lists[0].id, lists[1].id);
        let songs = library.songs().unwrap();
        for index in [0, 1, 2, 0] {
            library.add_entry(list, songs[index].id).unwrap();
        }
        library.add_entry(other, songs[2].id).unwrap();
        assert_eq!(titles(&library, list), ["A", "B", "C", "A"]);
        assert_eq!(library.setlists().unwrap()[1].songs, 4);

        let entries = library.entries(list).unwrap();
        library.move_entry(list, 2, 1).unwrap();
        assert_eq!(titles(&library, list), ["A", "C", "B", "A"]);
        // Über mehrere Plätze, die Songs dazwischen rücken nach.
        library.move_entry(list, 1, 3).unwrap();
        assert_eq!(titles(&library, list), ["A", "B", "A", "C"]);
        library.move_entry(list, 3, 1).unwrap();
        // Plätze, die es nicht gibt, ändern nichts.
        library.move_entry(list, 3, 4).unwrap();
        library.move_entry(list, 9, 0).unwrap();
        assert_eq!(titles(&library, list), ["A", "C", "B", "A"]);
        assert_eq!(titles(&library, other), ["C"]);

        library.remove_entry(entries[0].id).unwrap();
        library.add_entry(list, songs[1].id).unwrap();
        assert_eq!(titles(&library, list), ["C", "B", "A", "B"]);
        assert_eq!(titles(&library, other), ["C"]);
    }

    #[test]
    fn deleting_a_song_removes_file_and_entries() {
        let folder = Folder::new("delete-song");
        let mut library = with_songs(&folder, &["A", "B"]);
        library.create_setlist("Eins").unwrap();
        library.create_setlist("Zwei").unwrap();
        let songs = library.songs().unwrap();
        let (a, b) = (&songs[0], &songs[1]);
        let lists = library.setlists().unwrap();
        for (list, song) in [(0, a), (0, b), (0, a), (1, a)] {
            library.add_entry(lists[list].id, song.id).unwrap();
        }
        assert_eq!(library.setlists_with(a.id), Ok(2));
        assert_eq!(library.setlists_with(b.id), Ok(1));

        library.delete_song(a.id).unwrap();
        assert_eq!(library.songs().unwrap(), std::slice::from_ref(b));
        assert_eq!(titles(&library, lists[0].id), ["B"]);
        assert!(titles(&library, lists[1].id).is_empty());
        assert!(!library.path(a).exists());
        assert!(library.path(b).exists());
        // Das Original gehört nicht der App.
        assert!(folder.0.join("A.pdf").exists());

        // Eine schon fehlende Kopie darf das Löschen nicht verhindern.
        fs::remove_file(library.path(b)).unwrap();
        library.delete_song(b.id).unwrap();
        assert!(library.songs().unwrap().is_empty());
    }

    fn change(layer: Layer, x: usize, mask: Option<&[u8]>) -> Change {
        Change {
            key: Key { layer, x, y: 6 },
            mask: mask.map(<[u8]>::to_vec),
        }
    }

    #[test]
    fn annotations_are_kept_per_page() {
        let folder = Folder::new("annotations");
        let data = folder.0.join("data");
        let id = {
            let mut library = with_songs(&folder, &["A"]);
            let id = library.songs().unwrap()[0].id;
            let first = [
                change(Layer::Red, 1, Some(b"alt")),
                change(Layer::Marker, 1, Some(b"gelb")),
            ];
            library.save_annotations(id, 0, &first).unwrap();
            let second = [
                change(Layer::Red, 1, Some(b"neu")),
                change(Layer::Marker, 1, None),
                change(Layer::Green, 9, None),
            ];
            library.save_annotations(id, 0, &second).unwrap();
            library
                .save_annotations(id, 1, &[change(Layer::Blue, 0, Some(b"blau"))])
                .unwrap();
            id
        };
        let library = Library::open(&data).unwrap();
        let key = |layer, x| Key { layer, x, y: 6 };
        assert_eq!(
            library.annotations(id, 0).unwrap(),
            [(key(Layer::Red, 1), b"neu".to_vec())]
        );
        assert_eq!(
            library.annotations(id, 1).unwrap(),
            [(key(Layer::Blue, 0), b"blau".to_vec())]
        );
        assert!(library.annotations(id, 2).unwrap().is_empty());
    }

    #[test]
    fn deleting_a_song_removes_only_its_annotations() {
        let folder = Folder::new("delete-annotations");
        let mut library = with_songs(&folder, &["A", "B"]);
        let songs = library.songs().unwrap();
        let mark = [change(Layer::Red, 0, Some(b"x"))];
        for song in &songs {
            library.save_annotations(song.id, 0, &mark).unwrap();
        }
        library.delete_song(songs[0].id).unwrap();
        assert!(library.annotations(songs[0].id, 0).unwrap().is_empty());
        assert_eq!(library.annotations(songs[1].id, 0).unwrap().len(), 1);
    }

    #[test]
    fn older_libraries_are_updated() {
        let folder = Folder::new("update");
        let data = folder.0.join("data");
        fs::create_dir_all(&data).unwrap();
        let old = Connection::open(data.join("library.db")).unwrap();
        old.execute_batch(VERSIONS[0]).unwrap();
        old.execute_batch(
            "INSERT INTO songs (title, artist, pages) VALUES ('Alt', 'Band', 2);
             INSERT INTO setlists (name) VALUES ('Probe');
             INSERT INTO setlist_entries (setlist_id, song_id, position) VALUES (1, 1, 1);",
        )
        .unwrap();
        drop(old);

        // Beim zweiten Öffnen ist nichts mehr zu tun.
        for _ in 0..2 {
            let mut library = Library::open(&data).unwrap();
            assert_eq!(titles(&library, 1), ["Alt"]);
            assert_eq!(library.songs().unwrap()[0].order, [0, 1]);
            library
                .save_annotations(1, 0, &[change(Layer::Red, 0, Some(b"x"))])
                .unwrap();
            assert_eq!(library.annotations(1, 0).unwrap().len(), 1);
            assert_eq!(library.state(), Ok(State::default()));
        }

        let newer = Connection::open(data.join("library.db")).unwrap();
        newer.pragma_update(None, "user_version", 99).unwrap();
        assert!(Library::open(&data).is_err());
    }

    #[test]
    fn state_survives_reopening() {
        let folder = Folder::new("state");
        let data = folder.0.join("data");
        let mut state = State {
            dark: true,
            locked: false,
            halves: true,
            place: Some(Place {
                song: 7,
                entry: Some(3),
                index: 4,
            }),
        };
        let library = Library::open(&data).unwrap();
        assert_eq!(library.state(), Ok(State::default()));
        library.save_state(&state).unwrap();
        assert_eq!(Library::open(&data).unwrap().state(), Ok(state));

        state.locked = true;
        state.place = None;
        library.save_state(&state).unwrap();
        assert_eq!(Library::open(&data).unwrap().state(), Ok(state));
    }

    #[test]
    fn interrupted_replacing_is_finished() {
        let (old, new) = (Folder::new("replace-old"), Folder::new("replace-new"));
        drop(with_songs(&old, &["Alt", "Weg"]));
        drop(with_songs(&new, &["Neu"]));
        let data = old.0.join("data");
        let waiting = data.join(REPLACEMENT);
        fs::rename(new.0.join("data"), &waiting).unwrap();
        // Abgestürzt, als erst die Datenbank an ihrem Platz war.
        fs::rename(waiting.join(DATABASE), data.join(DATABASE)).unwrap();
        fs::create_dir(data.join(TEMPORARY)).unwrap();

        let library = Library::open(&data).unwrap();
        let songs = library.songs().unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].title, "Neu");
        assert!(library.path(&songs[0]).exists());
        assert_eq!(fs::read_dir(library.folder()).unwrap().count(), 1);
        assert!(!waiting.exists() && !data.join(TEMPORARY).exists());
    }

    #[test]
    fn finds_the_setlist_of_an_entry() {
        let folder = Folder::new("setlist-of");
        let library = with_songs(&folder, &["A"]);
        library.create_setlist("Eins").unwrap();
        library.create_setlist("Zwei").unwrap();
        let song = library.songs().unwrap()[0].id;
        for setlist in library.setlists().unwrap() {
            library.add_entry(setlist.id, song).unwrap();
            let entry = library.entries(setlist.id).unwrap()[0].id;
            let found = library.setlist_of(entry).unwrap().unwrap();
            assert_eq!((found.id, found.name), (setlist.id, setlist.name));
            library.remove_entry(entry).unwrap();
            assert_eq!(library.setlist_of(entry), Ok(None));
        }
    }

    #[test]
    fn ids_of_deleted_songs_are_not_reused() {
        let folder = Folder::new("reuse");
        let mut library = with_songs(&folder, &["A"]);
        let old = library.songs().unwrap()[0].id;
        library.delete_song(old).unwrap();
        let import = prepare_import(&folder.pdf("B.pdf", 2), library.folder()).unwrap();
        library.add(import).unwrap();
        assert_ne!(library.songs().unwrap()[0].id, old);
    }

    #[test]
    fn deleting_a_setlist_keeps_songs() {
        let folder = Folder::new("delete-setlist");
        let mut library = with_songs(&folder, &["A"]);
        library.create_setlist("Bleibt").unwrap();
        library.create_setlist("Weg").unwrap();
        let song = library.songs().unwrap()[0].clone();
        let lists = library.setlists().unwrap();
        let (gone, kept) = (lists[0].id, lists[1].id);
        library.add_entry(gone, song.id).unwrap();
        library.add_entry(kept, song.id).unwrap();

        library.delete_setlist(gone).unwrap();
        let lists = library.setlists().unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!((lists[0].name.as_str(), lists[0].songs), ("Bleibt", 1));
        assert!(library.entries(gone).unwrap().is_empty());
        assert!(library.path(&song).exists());
    }

    #[test]
    fn info_shows_only_what_is_filled_in() {
        let summary = |tonality: &str, tempo: &str, note: &str| {
            let [tonality, tempo, note] = [tonality, tempo, note].map(str::to_owned);
            Info {
                tonality,
                tempo,
                note,
            }
            .summary()
        };
        assert_eq!(summary("", "", ""), "");
        assert_eq!(summary("Am", "120", "Kapo 2"), "Am  ·  120 BPM\nKapo 2");
        assert_eq!(summary("Am", "", "Kapo 2"), "Am\nKapo 2");
        assert_eq!(summary("", "langsam", ""), "langsam");
        assert_eq!(summary("", "", "Kapo 2"), "Kapo 2");
    }

    #[test]
    fn search_ignores_case_and_word_order() {
        let song = Song {
            id: 1,
            title: "Über den Wolken".into(),
            artist: "Die Band".into(),
            pages: 1,
            order: vec![0],
            info: Info::default(),
        };
        assert!(song.matches(""));
        assert!(song.matches("über"));
        assert!(song.matches("BAND wolk"));
        assert!(!song.matches("band regen"));
    }
}
