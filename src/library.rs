//! Songs und Setlists in SQLite, die PDFs als Kopien im Datenordner.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusqlite::{Connection, Row, params};

use crate::renderer;

const SCHEMA: &str = "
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
";

type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub pages: usize,
}

impl Song {
    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            title: row.get("title")?,
            artist: row.get("artist")?,
            pages: usize::try_from(row.get::<_, i64>("pages")?).unwrap_or(0),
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Direction {
    Up,
    Down,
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
    folder: PathBuf,
}

impl Library {
    pub fn open(data: &Path) -> Result<Self> {
        let folder = data.join("pdfs");
        fs::create_dir_all(&folder).map_err(text)?;
        let db = Connection::open(data.join("library.db")).map_err(text)?;
        db.pragma_update(None, "foreign_keys", true).map_err(text)?;
        let version: i64 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(text)?;
        match version {
            0 => db
                .execute_batch(&format!("BEGIN; {SCHEMA} COMMIT;"))
                .map_err(text)?,
            1 => {}
            _ => return Err("Die Bibliothek stammt von einer neueren Version der App".into()),
        }
        Ok(Self { db, folder })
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
        transaction.commit().map_err(text)
    }

    pub fn update_song(&self, id: i64, title: &str, artist: &str) -> Result<()> {
        self.execute(
            "UPDATE songs SET title = ?2, artist = ?3 WHERE id = ?1",
            params![id, title, artist],
        )
    }

    /// Löscht den Song samt PDF-Kopie und nimmt ihn aus allen Setlists.
    pub fn delete_song(&mut self, id: i64) -> Result<()> {
        let transaction = self.db.transaction().map_err(text)?;
        transaction
            .execute("DELETE FROM setlist_entries WHERE song_id = ?1", [id])
            .map_err(text)?;
        transaction
            .execute("DELETE FROM songs WHERE id = ?1", [id])
            .map_err(text)?;
        transaction.commit().map_err(text)?;
        // Erst der Eintrag, dann die Datei: Kein Eintrag ohne PDF.
        match fs::remove_file(self.pdf(id)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(text(error)),
            _ => Ok(()),
        }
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

    /// Tauscht den Platz mit dem Nachbarn. Am Rand passiert nichts.
    pub fn move_entry(&mut self, setlist: i64, entry: i64, direction: Direction) -> Result<()> {
        let mut order: Vec<i64> = self.entries(setlist)?.iter().map(|e| e.id).collect();
        let Some(from) = order.iter().position(|id| *id == entry) else {
            return Ok(());
        };
        let to = match direction {
            Direction::Up => from.checked_sub(1),
            Direction::Down => Some(from + 1).filter(|to| *to < order.len()),
        };
        let Some(to) = to else {
            return Ok(());
        };
        order.swap(from, to);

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

/// Prüft und kopiert ein PDF nach `folder`. Darf im Hintergrund laufen.
pub fn prepare_import(source: &Path, folder: &Path) -> Result<Import> {
    static NUMBER: AtomicU32 = AtomicU32::new(0);

    let pages = renderer::page_count(source)?;
    let title = source
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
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

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gtk::cairo;

    /// Eigener Ordner je Test, der am Ende verschwindet.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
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

    fn with_songs(folder: &Folder, titles: &[&str]) -> Library {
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
            let song = &library.songs().unwrap()[0];
            library.update_song(song.id, "Neu", "Band").unwrap();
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
        assert_eq!(fs::read_dir(library.folder()).unwrap().count(), 0);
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
        library
            .move_entry(list, entries[2].id, Direction::Up)
            .unwrap();
        assert_eq!(titles(&library, list), ["A", "C", "B", "A"]);
        library
            .move_entry(list, entries[0].id, Direction::Up)
            .unwrap();
        library
            .move_entry(list, entries[3].id, Direction::Down)
            .unwrap();
        assert_eq!(titles(&library, list), ["A", "C", "B", "A"]);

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
    fn search_ignores_case_and_word_order() {
        let song = Song {
            id: 1,
            title: "Über den Wolken".into(),
            artist: "Die Band".into(),
            pages: 1,
        };
        assert!(song.matches(""));
        assert!(song.matches("über"));
        assert!(song.matches("BAND wolk"));
        assert!(!song.matches("band regen"));
    }
}
