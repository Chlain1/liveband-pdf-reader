//! Weitergeben an die Band: eine Setlist als Datei für diese App oder Songs samt
//! Anmerkungen als PDF. Alle Funktionen dürfen im Hintergrund laufen.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gtk::cairo::{self, Context, Format, ImageSurface, Operator, PdfSurface};

use crate::annotations::{Layer, Sheet, resolution};
use crate::backup::{self, Temporary, write_file};
use crate::library::{DATABASE, Library, Song, find_copies, text};
use crate::renderer::open_document;

type Result<T> = std::result::Result<T, String>;

/// Schreibt eine Setlist mit Songs, Anmerkungen und PDFs in die Datei `target`.
pub fn save_setlist(data: &Path, setlist: i64, target: &Path) -> Result<()> {
    let library = Library::open(data)?;
    let mut songs: Vec<Song> = Vec::new();
    for entry in library.entries(setlist)? {
        if songs.iter().all(|song| song.id != entry.song.id) {
            songs.push(entry.song);
        }
    }
    let folder = Temporary::new(data)?;
    library.copy_setlist(setlist, &folder.path().join(DATABASE))?;
    backup::pack(&library, &songs, &folder, target)
}

/// Entpackte und geprüfte Setlist. Unbenutzt verschwindet sie wieder.
pub struct Shared {
    folder: Temporary,
    /// Songs, deren PDF schon in der Bibliothek ist, und ihre Kennung dort.
    known: HashMap<i64, Vec<i64>>,
}

/// Entpackt eine Setlist neben der Bibliothek, ohne sie zu ändern.
pub fn read_setlist(data: &Path, source: &Path) -> Result<Shared> {
    let (folder, library) = backup::unpack(data, source)?;
    if !library.is_shared()? {
        return Err(
            "In der Datei ist keine weitergegebene Setlist. Ein Backup spielst du über „Backup einspielen“ ein."
                .into(),
        );
    }
    let own = Library::folder_in(data);
    let known = library
        .songs()?
        .iter()
        .map(|song| (song.id, find_copies(&library.path(song), &own)))
        .collect();
    Ok(Shared { folder, known })
}

/// Was dazugekommen ist.
#[derive(Debug, PartialEq)]
pub struct Added {
    pub setlist: String,
    /// Songs in der Setlist, ohne Wiederholungen.
    pub songs: usize,
    /// So viele davon waren schon in der Bibliothek und bleiben unverändert.
    pub known: usize,
}

impl Shared {
    /// Fügt die Setlist hinzu. Alles Vorhandene bleibt, wie es ist.
    pub fn add_to(self, library: &mut Library) -> Result<Added> {
        let shared = Library::open(self.folder.path())?;
        library.adopt(&shared, &self.known)
    }
}

/// Schreibt die Songs hintereinander in ein PDF, jeden in seiner Seitenfolge und
/// mit seinen Anmerkungen. Die Noten bleiben dabei so scharf wie im Original.
pub fn save_pdf(data: &Path, songs: &[i64], target: &Path) -> Result<()> {
    let library = Library::open(data)?;
    let all = library.songs()?;
    let songs: Vec<&Song> = songs
        .iter()
        .filter_map(|id| all.iter().find(|song| song.id == *id))
        .collect();
    if songs.is_empty() {
        return Err("Hier gibt es keine Seiten".into());
    }
    write_file(target, |unfinished| {
        // Die Größe setzt jede Seite selbst.
        let surface = PdfSurface::new(100.0, 100.0, unfinished).map_err(text)?;
        let cr = Context::new(&surface).map_err(text)?;
        for song in songs {
            add_song(&library, song, &surface, &cr)
                .map_err(|message| format!("„{}“: {message}", song.title))?;
        }
        drop(cr);
        surface.finish();
        surface.status().map_err(text)
    })
}

fn add_song(library: &Library, song: &Song, surface: &PdfSurface, cr: &Context) -> Result<()> {
    let document = open_document(&library.path(song))?;
    for index in &song.order {
        let page = i32::try_from(*index)
            .ok()
            .and_then(|index| document.page(index))
            .ok_or_else(|| format!("Seite {} nicht lesbar", index + 1))?;
        let size = page.size();
        surface.set_size(size.0, size.1).map_err(text)?;
        cr.save().map_err(text)?;
        page.render_for_printing(cr);
        cr.restore().map_err(text)?;
        let stored = library.annotations(song.id, *index)?;
        if !stored.is_empty() {
            print_sheet(&Sheet::new(size, stored)?, size, cr).map_err(text)?;
        }
        cr.show_page().map_err(text)?;
    }
    Ok(())
}

/// Malt die Anmerkungen in ihren Farben auf die Seite.
fn print_sheet(
    sheet: &Sheet,
    size: (f64, f64),
    cr: &Context,
) -> std::result::Result<(), cairo::Error> {
    for layer in Layer::ALL {
        let Some(print) = sheet.print(layer) else {
            continue;
        };
        let (width, height) = (print.width, print.mask.len() / print.width);
        let mut mask = ImageSurface::create(Format::A8, width as i32, height as i32)?;
        let stride = mask.stride() as usize;
        {
            let mut data = mask.data().map_err(|_| cairo::Error::SurfaceFinished)?;
            for (to, from) in data.chunks_mut(stride).zip(print.mask.chunks(width)) {
                to[..width].copy_from_slice(from);
            }
        }
        cr.save()?;
        let scale = 1.0 / (resolution(size) * print.fineness as f64);
        cr.scale(scale, scale);
        if layer == Layer::Marker {
            // Wie auf dem Bildschirm: Die Noten behalten ihre Farbe.
            cr.set_operator(Operator::Multiply);
        }
        let [red, green, blue] = layer.color().map(|channel| f64::from(channel) / 255.0);
        cr.set_source_rgb(red, green, blue);
        cr.mask_surface(&mask, print.left as f64, print.top as f64)?;
        cr.restore()?;
    }
    Ok(())
}

/// Dateiname aus einem Titel, in dem auch Schrägstriche vorkommen dürfen.
pub fn file_name(title: &str, ending: &str) -> PathBuf {
    let name: String = title
        .chars()
        .map(|c| if c == '/' || c.is_control() { '-' } else { c })
        .collect();
    let name = name.trim().trim_start_matches('.');
    let name = if name.is_empty() { "Noten" } else { name };
    PathBuf::from(format!("{name}.{ending}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::{Change, Tool, Width};
    use crate::library::tests::{Folder, with_songs};
    use crate::library::{Info, prepare_import};
    use std::fs;

    fn data(folder: &Folder) -> PathBuf {
        folder.0.join("data")
    }

    /// Waagerechter Strich in der Mitte einer Seite zu 100 × 100 Punkt.
    fn stroke(layer: Layer) -> Vec<Change> {
        let mut sheet = Sheet::new((100.0, 100.0), Vec::new()).unwrap();
        sheet.pen_down(Tool::Pen(layer, Width::Bold), 400.0, 800.0, 1.0);
        sheet.pen_move(1200.0, 800.0, 1.0);
        sheet.pen_up().1
    }

    /// Eigenes PDF je Song, sonst gälten alle als dasselbe.
    fn library(folder: &Folder, titles: &[&str]) -> Library {
        let mut library = with_songs(folder, &[]);
        for title in titles {
            let path = folder.0.join(format!("{title}.pdf"));
            let surface = PdfSurface::new(100.0, 100.0, &path).unwrap();
            let cr = Context::new(&surface).unwrap();
            for page in 1..=2 {
                cr.move_to(5.0, 20.0);
                cr.show_text(&format!("{title}{page}")).unwrap();
                cr.show_page().unwrap();
            }
            surface.finish();
            let import = prepare_import(&path, library.folder()).unwrap();
            library.add(import).unwrap();
        }
        library
    }

    fn entries(library: &Library, name: &str) -> Vec<String> {
        let setlists = library.setlists().unwrap();
        let setlist = setlists
            .iter()
            .find(|setlist| setlist.name == name)
            .unwrap();
        let entries = library.entries(setlist.id).unwrap();
        entries.into_iter().map(|entry| entry.song.title).collect()
    }

    #[test]
    fn setlist_reaches_another_device() {
        let (from, to) = (Folder::new("share-from"), Folder::new("share-to"));
        let mut source = library(&from, &["A", "B", "Geheim"]);
        let songs = source.songs().unwrap();
        let info = Info {
            tonality: "Am".into(),
            tempo: "120".into(),
            note: "Kapo 2".into(),
        };
        let song = Song {
            artist: "Band".into(),
            order: vec![0, 1, 0],
            info,
            ..songs[1].clone()
        };
        source.update_song(&song).unwrap();
        source
            .save_annotations(song.id, 1, &stroke(Layer::Red))
            .unwrap();
        source
            .save_annotations(songs[0].id, 0, &stroke(Layer::Blue))
            .unwrap();
        for name in ["Andere", "Silvester"] {
            source.create_setlist(name).unwrap();
        }
        let list = source.setlists().unwrap()[0].id;
        for index in [1, 0, 1] {
            source.add_entry(list, songs[index].id).unwrap();
        }
        let file = from.0.join("Silvester.tar");
        save_setlist(&data(&from), list, &file).unwrap();
        // Fremdes geht nicht mit hinaus.
        let bytes = fs::read(&file).unwrap();
        for secret in ["Geheim", "Andere"] {
            assert!(
                !bytes
                    .windows(secret.len())
                    .any(|part| part == secret.as_bytes())
            );
        }

        // Song A gibt es dort schon, mit eigenem Titel und eigener Anmerkung.
        let mut target = with_songs(&to, &[]);
        let import = prepare_import(&from.0.join("A.pdf"), target.folder()).unwrap();
        target.add(import).unwrap();
        let mut own = target.songs().unwrap().remove(0);
        own.title = "Mein A".into();
        target.update_song(&own).unwrap();
        target
            .save_annotations(own.id, 0, &stroke(Layer::Green))
            .unwrap();
        let mine = target.annotations(own.id, 0).unwrap();

        let shared = read_setlist(&data(&to), &file).unwrap();
        assert_eq!(target.songs().unwrap().len(), 1);
        let added = shared.add_to(&mut target).unwrap();
        let expected = Added {
            setlist: "Silvester".into(),
            songs: 2,
            known: 1,
        };
        assert_eq!(added, expected);

        assert_eq!(entries(&target, "Silvester"), ["B", "Mein A", "B"]);
        assert_eq!(target.annotations(own.id, 0).unwrap(), mine);
        let songs = target.songs().unwrap();
        assert_eq!(songs.len(), 2);
        let new = &songs[0];
        assert_eq!(
            (&new.artist, &new.order, &new.info),
            (&song.artist, &song.order, &song.info)
        );
        assert_eq!(
            target.annotations(new.id, 1),
            source.annotations(song.id, 1)
        );
        assert_eq!(
            fs::read(target.path(new)).unwrap(),
            fs::read(source.path(&song)).unwrap()
        );

        // Noch einmal: eine zweite Setlist, aber keine doppelten Songs.
        let shared = read_setlist(&data(&to), &file).unwrap();
        assert_eq!(shared.add_to(&mut target).unwrap().known, 2);
        assert_eq!(target.songs().unwrap().len(), 2);
        assert_eq!(target.setlists().unwrap().len(), 2);
        assert_eq!(fs::read_dir(target.folder()).unwrap().count(), 2);
        assert!(!data(&to).join(crate::library::TEMPORARY).exists());
    }

    /// Aus einem Liederbuch ist jeder Song dasselbe PDF mit eigener Seitenfolge.
    #[test]
    fn songs_from_one_book_stay_apart() {
        let add = |library: &mut Library, pdf: &Path, title: &str, order: &[usize]| {
            let import = prepare_import(pdf, library.folder()).unwrap();
            library.add(import).unwrap();
            let mut songs = library.songs().unwrap();
            let song = songs.iter_mut().max_by_key(|song| song.id).unwrap();
            song.title = title.into();
            song.order = order.to_vec();
            library.update_song(song).unwrap();
        };
        let (from, to) = (Folder::new("book-from"), Folder::new("book-to"));
        let mut source = library(&from, &["Buch"]);
        let book = from.0.join("Buch.pdf");
        source.delete_song(source.songs().unwrap()[0].id).unwrap();
        add(&mut source, &book, "X", &[0]);
        add(&mut source, &book, "Y", &[1]);
        source.create_setlist("Probe").unwrap();
        let setlist = source.setlists().unwrap()[0].id;
        for song in source.songs().unwrap() {
            source.add_entry(setlist, song.id).unwrap();
        }
        let file = from.0.join("Probe.tar");
        save_setlist(&data(&from), setlist, &file).unwrap();

        // Dort ist schon X, aber noch nicht Y. Beim zweiten Mal sind beide da.
        let mut target = library(&to, &[]);
        add(&mut target, &book, "X", &[0]);
        for known in [1, 2] {
            let shared = read_setlist(&data(&to), &file).unwrap();
            assert_eq!(shared.add_to(&mut target).unwrap().known, known);
            let newest = target.setlists().unwrap();
            let newest = newest.iter().max_by_key(|setlist| setlist.id).unwrap().id;
            let entries = target.entries(newest).unwrap();
            let songs: Vec<_> = entries
                .iter()
                .map(|entry| (entry.song.title.as_str(), entry.song.order.as_slice()))
                .collect();
            assert_eq!(songs, [("X", &[0][..]), ("Y", &[1][..])]);
            assert_eq!(target.songs().unwrap().len(), 2);
        }
    }

    #[test]
    fn backups_and_setlists_are_not_mixed_up() {
        let folder = Folder::new("share-mixed");
        let library = library(&folder, &["A"]);
        library.create_setlist("Probe").unwrap();
        let list = library.setlists().unwrap()[0].id;
        library
            .add_entry(list, library.songs().unwrap()[0].id)
            .unwrap();
        let (setlist, whole) = (folder.0.join("setlist.tar"), folder.0.join("backup.tar"));
        save_setlist(&data(&folder), list, &setlist).unwrap();
        backup::save(&data(&folder), &whole).unwrap();

        let error = backup::read(&data(&folder), &setlist).err().unwrap();
        assert!(error.contains("einzelne Setlist"), "{error}");
        let error = read_setlist(&data(&folder), &whole).err().unwrap();
        assert!(error.contains("Backup einspielen"), "{error}");
        assert!(read_setlist(&data(&folder), &folder.0.join("A.pdf")).is_err());
        assert_eq!(library.setlists().unwrap().len(), 1);
    }

    /// Farbe eines Punkts der Seite, in Rot, Grün, Blau.
    fn color(page: &poppler::Page, x: f64, y: f64) -> [u8; 3] {
        let mut surface = ImageSurface::create(Format::ARgb32, 400, 400).unwrap();
        let cr = Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().unwrap();
        cr.scale(4.0, 4.0);
        page.render(&cr);
        drop(cr);
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let at = (y * 4.0) as usize * stride + (x * 4.0) as usize * 4;
        [data[at + 2], data[at + 1], data[at]]
    }

    #[test]
    fn pdf_contains_songs_in_order_with_annotations() {
        let folder = Folder::new("share-pdf");
        let mut library = library(&folder, &["A", "B"]);
        let mut songs = library.songs().unwrap();
        songs[1].order = vec![1, 0, 1];
        library.update_song(&songs[1]).unwrap();
        library
            .save_annotations(songs[1].id, 1, &stroke(Layer::Red))
            .unwrap();
        library
            .save_annotations(songs[0].id, 0, &stroke(Layer::Marker))
            .unwrap();
        let original = fs::read(library.path(&songs[1])).unwrap();

        let file = folder.0.join("Alles.pdf");
        save_pdf(&data(&folder), &[songs[1].id, songs[0].id], &file).unwrap();
        let document = open_document(&file).unwrap();
        let pages: Vec<_> = (0..document.n_pages())
            .map(|page| document.page(page).unwrap())
            .collect();
        // Der Text ist noch Text und kein Bild.
        let texts: Vec<_> = pages
            .iter()
            .map(|page| page.text().unwrap().trim().to_owned())
            .collect();
        assert_eq!(texts, ["B2", "B1", "B2", "A1", "A2"]);
        assert!(pages.iter().all(|page| page.size() == (100.0, 100.0)));

        let near = |is: [u8; 3], should: [u8; 3]| {
            let far = is
                .iter()
                .zip(should)
                .any(|(is, should)| is.abs_diff(should) > 3);
            assert!(!far, "{is:?} statt {should:?}");
        };
        for page in [0, 2] {
            near(color(&pages[page], 50.0, 50.0), Layer::Red.color());
            near(color(&pages[page], 50.0, 46.0), [255; 3]);
        }
        near(color(&pages[1], 50.0, 50.0), [255; 3]);
        near(color(&pages[3], 50.0, 50.0), Layer::Marker.color());
        assert_eq!(fs::read(library.path(&songs[1])).unwrap(), original);
    }

    #[test]
    fn failed_pdf_leaves_nothing_behind() {
        let folder = Folder::new("share-failed");
        let library = library(&folder, &["A"]);
        let song = library.songs().unwrap().remove(0);
        let file = folder.0.join("alt.pdf");
        fs::write(&file, "bleibt").unwrap();
        fs::write(library.path(&song), "kein PDF").unwrap();
        let error = save_pdf(&data(&folder), &[song.id], &file).unwrap_err();
        assert!(error.contains("„A“"), "{error}");
        assert!(save_pdf(&data(&folder), &[], &file).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"bleibt");
        assert!(!folder.0.join("alt.pdf.part").exists());
    }

    #[test]
    fn titles_become_file_names() {
        assert_eq!(file_name("AC/DC live", "pdf"), Path::new("AC-DC live.pdf"));
        assert_eq!(file_name(" ..Nr. 1", "tar"), Path::new("Nr. 1.tar"));
        assert_eq!(file_name("", "pdf"), Path::new("Noten.pdf"));
    }
}
