//! Text und fertige Zeichen zum Aufstempeln.
//!
//! Die Zeichen sind selbst gezeichnet, weil Notenschriften nicht auf jedem Gerät
//! installiert sind. Gedruckt wird in die Masken der Anmerkungen, also in
//! derselben Auflösung wie Striche.

use std::f64::consts::{PI, TAU};

use gtk::cairo::{
    self, Context, FontOptions, FontSlant, FontWeight, Format, HintMetrics, ImageSurface, LineCap,
    LineJoin,
};

/// So viel feiner wird gezeichnet, bevor daraus Maskenpixel werden.
const FINE: usize = 4;
/// Längere Texte wären breiter als eine Seite.
pub const MOST_LETTERS: i32 = 60;
/// So breit darf ein Text höchstens sein, in Maskenpixeln. Eine A4-Seite hat
/// hochkant 1131.
const MOST_WIDTH: f64 = 1100.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Breath,
    Caesura,
    Fermata,
    Segno,
    Coda,
    Crescendo,
    Decrescendo,
    Accent,
    Piano,
    MezzoPiano,
    MezzoForte,
    Forte,
    Sharp,
    Flat,
    Natural,
    Glasses,
}

impl Sign {
    pub const ALL: [Self; 16] = [
        Self::Breath,
        Self::Caesura,
        Self::Fermata,
        Self::Segno,
        Self::Coda,
        Self::Crescendo,
        Self::Decrescendo,
        Self::Accent,
        Self::Piano,
        Self::MezzoPiano,
        Self::MezzoForte,
        Self::Forte,
        Self::Sharp,
        Self::Flat,
        Self::Natural,
        Self::Glasses,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Breath => "Atemzeichen",
            Self::Caesura => "Zäsur",
            Self::Fermata => "Fermate",
            Self::Segno => "Segno",
            Self::Coda => "Coda",
            Self::Crescendo => "Crescendo",
            Self::Decrescendo => "Decrescendo",
            Self::Accent => "Akzent",
            Self::Piano => "piano",
            Self::MezzoPiano => "mezzopiano",
            Self::MezzoForte => "mezzoforte",
            Self::Forte => "forte",
            Self::Sharp => "Kreuz",
            Self::Flat => "Be",
            Self::Natural => "Auflösungszeichen",
            Self::Glasses => "Achtung",
        }
    }

    /// Breite und Höhe, 1 ist die Schriftgröße.
    pub fn size(self) -> (f64, f64) {
        match self {
            Self::Crescendo | Self::Decrescendo => (2.4, 0.7),
            Self::MezzoPiano | Self::MezzoForte => (1.7, 1.2),
            Self::Glasses => (1.4, 0.9),
            _ => (1.0, 1.2),
        }
    }

    /// Zeichnet um den Nullpunkt, in der Farbe von `cr`.
    pub fn draw(self, cr: &Context) -> Result<(), cairo::Error> {
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        let line = |width: f64, points: &[(f64, f64)]| {
            cr.set_line_width(width);
            cr.new_path();
            for (x, y) in points {
                cr.line_to(*x, *y);
            }
            cr.stroke()
        };
        let dot = |x: f64, y: f64, radius: f64| {
            cr.new_path();
            cr.arc(x, y, radius, 0.0, TAU);
            cr.fill()
        };
        match self {
            Self::Breath => {
                dot(0.0, -0.2, 0.15)?;
                cr.move_to(0.15, -0.2);
                cr.curve_to(0.19, 0.04, 0.04, 0.25, -0.13, 0.35);
                cr.curve_to(0.0, 0.2, 0.05, 0.05, 0.0, -0.08);
                cr.close_path();
                cr.fill()
            }
            Self::Caesura => {
                line(0.09, &[(-0.25, 0.4), (-0.03, -0.4)])?;
                line(0.09, &[(0.03, 0.4), (0.25, -0.4)])
            }
            Self::Fermata => {
                // Außen ein Halbkreis, innen flacher: in der Mitte dick.
                cr.arc(0.0, 0.22, 0.46, PI, TAU);
                cr.curve_to(0.36, -0.2, -0.36, -0.2, -0.46, 0.22);
                cr.close_path();
                cr.fill()?;
                line(0.05, &[(-0.44, 0.22), (-0.44, 0.2)])?;
                line(0.05, &[(0.44, 0.22), (0.44, 0.2)])?;
                dot(0.0, 0.16, 0.08)
            }
            Self::Segno => {
                cr.set_line_width(0.11);
                cr.move_to(0.17, -0.27);
                cr.curve_to(0.1, -0.5, -0.32, -0.42, -0.24, -0.16);
                cr.curve_to(-0.17, 0.04, 0.17, -0.04, 0.24, 0.16);
                cr.curve_to(0.32, 0.42, -0.1, 0.5, -0.17, 0.27);
                cr.stroke()?;
                line(0.05, &[(-0.32, 0.45), (0.32, -0.45)])?;
                dot(-0.32, 0.08, 0.07)?;
                dot(0.32, -0.08, 0.07)
            }
            Self::Coda => {
                // Ein Oval, an den Seiten dicker.
                cr.save()?;
                cr.scale(0.27, 0.35);
                cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
                cr.restore()?;
                cr.set_line_width(0.09);
                cr.stroke()?;
                line(0.05, &[(0.0, -0.53), (0.0, 0.53)])?;
                line(0.05, &[(-0.45, 0.0), (0.45, 0.0)])
            }
            Self::Crescendo => line(0.07, &[(1.1, -0.25), (-1.1, 0.0), (1.1, 0.25)]),
            Self::Decrescendo => line(0.07, &[(-1.1, -0.25), (1.1, 0.0), (-1.1, 0.25)]),
            Self::Accent => line(0.09, &[(-0.38, -0.2), (0.38, 0.0), (-0.38, 0.2)]),
            Self::Piano => letters(cr, "p"),
            Self::MezzoPiano => letters(cr, "mp"),
            Self::MezzoForte => letters(cr, "mf"),
            Self::Forte => letters(cr, "f"),
            Self::Sharp => {
                line(0.06, &[(-0.1, -0.4), (-0.1, 0.45)])?;
                line(0.06, &[(0.1, -0.45), (0.1, 0.4)])?;
                line(0.12, &[(-0.22, -0.12), (0.22, -0.22)])?;
                line(0.12, &[(-0.22, 0.22), (0.22, 0.12)])
            }
            Self::Flat => {
                line(0.06, &[(-0.16, -0.5), (-0.16, 0.38)])?;
                cr.set_line_width(0.09);
                cr.move_to(-0.15, 0.06);
                cr.curve_to(0.02, -0.12, 0.28, -0.04, 0.18, 0.13);
                cr.curve_to(0.12, 0.24, -0.02, 0.3, -0.15, 0.38);
                cr.stroke()
            }
            Self::Natural => {
                line(0.06, &[(-0.14, -0.48), (-0.14, 0.2)])?;
                line(0.06, &[(0.14, -0.2), (0.14, 0.48)])?;
                line(0.11, &[(-0.13, -0.12), (0.13, -0.18)])?;
                line(0.11, &[(-0.13, 0.18), (0.13, 0.12)])
            }
            Self::Glasses => {
                cr.set_line_width(0.08);
                for x in [-0.32, 0.32] {
                    cr.new_path();
                    cr.arc(x, 0.1, 0.21, 0.0, TAU);
                    cr.stroke()?;
                }
                cr.arc(0.0, 0.1, 0.12, PI * 1.1, PI * 1.9);
                cr.stroke()?;
                line(0.08, &[(-0.52, 0.04), (-0.6, -0.3), (-0.48, -0.34)])?;
                line(0.08, &[(0.52, 0.04), (0.6, -0.3), (0.48, -0.34)])
            }
        }
    }
}

/// Lautstärken stehen in fetter kursiver Schrift mit Serifen.
fn letters(cr: &Context, text: &str) -> Result<(), cairo::Error> {
    cr.select_font_face("serif", FontSlant::Italic, FontWeight::Bold);
    cr.set_font_size(1.0);
    let size = cr.text_extents(text)?;
    cr.move_to(
        -size.x_bearing() - size.width() / 2.0,
        -size.y_bearing() - size.height() / 2.0,
    );
    cr.show_text(text)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stamp {
    Text(String),
    Sign(Sign),
}

/// Deckung je Maskenpixel, bereit zum Aufstempeln.
#[derive(Debug, Clone, PartialEq)]
pub struct Print {
    pub width: usize,
    pub mask: Vec<u8>,
}

impl Print {
    pub fn height(&self) -> usize {
        self.mask.len().checked_div(self.width).unwrap_or(0)
    }
}

impl Stamp {
    /// Text zum Stempeln. Vorzeichen, die in vielen Schriften fehlen und dann nur ein
    /// leeres Kästchen wären, stehen darin so, wie man sie tippt.
    pub fn text(text: &str) -> Self {
        let plain = |letter: char| match letter {
            '♭' => 'b',
            '♯' => '#',
            letter if letter.is_control() => ' ',
            letter => letter,
        };
        Self::Text(text.trim().chars().map(plain).collect())
    }

    /// Druckt in dieser Schriftgröße, gemessen in Maskenpixeln.
    pub fn print(&self, size: f64) -> Result<Print, String> {
        self.paint(size).map_err(|error| error.to_string())
    }

    fn paint(&self, mut size: f64) -> Result<Print, cairo::Error> {
        let (width, height, baseline) = match self {
            Self::Sign(sign) => {
                let (width, height) = sign.size();
                (width * size, height * size, 0.0)
            }
            Self::Text(text) => {
                let cr = Context::new(ImageSurface::create(Format::A8, 1, 1)?)?;
                choose_font(&cr, size)?;
                let width = cr.text_extents(text)?.x_advance();
                if width > MOST_WIDTH {
                    size *= MOST_WIDTH / width;
                    choose_font(&cr, size)?;
                }
                let font = cr.font_extents()?;
                let height = font.ascent() + font.descent();
                (cr.text_extents(text)?.x_advance(), height, font.ascent())
            }
        };
        // Platz für die weiche Kante.
        let pixels = |length: f64| length.ceil().max(1.0) as usize + 2;
        let (width, height) = (pixels(width), pixels(height));
        let fine = |length: usize| (length * FINE) as i32;
        let mut surface = ImageSurface::create(Format::A8, fine(width), fine(height))?;
        {
            let cr = Context::new(&surface)?;
            cr.scale(FINE as f64, FINE as f64);
            match self {
                Self::Sign(sign) => {
                    cr.translate(width as f64 / 2.0, height as f64 / 2.0);
                    cr.scale(size, size);
                    sign.draw(&cr)?;
                }
                Self::Text(text) => {
                    choose_font(&cr, size)?;
                    cr.move_to(1.0, 1.0 + baseline);
                    cr.show_text(text)?;
                }
            }
        }
        let stride = surface.stride() as usize;
        let data = surface.data().map_err(|_| cairo::Error::SurfaceFinished)?;
        Ok(Print {
            width,
            mask: soften(&data, stride, width, height),
        })
    }
}

fn choose_font(cr: &Context, size: f64) -> Result<(), cairo::Error> {
    cr.select_font_face("sans", FontSlant::Normal, FontWeight::Bold);
    cr.set_font_size(size);
    // Ohne gerundete Buchstabenbreiten passt der gemessene Platz genau.
    let mut options = FontOptions::new()?;
    options.set_hint_metrics(HintMetrics::Off);
    cr.set_font_options(&options);
    Ok(())
}

/// Jedes Maskenpixel ist der Durchschnitt über zwei mal zwei Pixel. So bekommt
/// die Kante dieselbe Rampe wie bei Strichen und bleibt vergrößert scharf.
fn soften(fine: &[u8], stride: usize, width: usize, height: usize) -> Vec<u8> {
    let around = |pixel: usize, length: usize| {
        let start = (pixel * FINE).saturating_sub(FINE / 2);
        start..((pixel + 1) * FINE + FINE / 2).min(length * FINE)
    };
    let mut mask = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let sum: usize = around(y, height)
                .map(|y| {
                    let row = &fine[y * stride..][..width * FINE];
                    row[around(x, width)]
                        .iter()
                        .map(|alpha| usize::from(*alpha))
                        .sum::<usize>()
                })
                .sum();
            mask.push((sum / (4 * FINE * FINE)) as u8);
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pixel, die mindestens halb gedeckt sind.
    fn ink(print: &Print) -> usize {
        print.mask.iter().filter(|alpha| **alpha > 127).count()
    }

    /// Ist der äußerste Rand frei? Sonst wäre das Zeichen abgeschnitten.
    fn is_complete(print: &Print) -> bool {
        let (width, height) = (print.width, print.height());
        let is_edge = |index: usize| {
            let (x, y) = (index % width, index / width);
            x == 0 || y == 0 || x == width - 1 || y == height - 1
        };
        (0..print.mask.len()).all(|index| !is_edge(index) || print.mask[index] < 128)
    }

    #[test]
    fn every_sign_is_visible_and_complete() {
        for size in [24.0, 34.0, 52.0] {
            for sign in Sign::ALL {
                let print = Stamp::Sign(sign).print(size).unwrap();
                assert_eq!(print.mask.len(), print.width * print.height());
                assert!(ink(&print) > 20, "{sign:?} in {size}");
                assert!(is_complete(&print), "{sign:?} in {size}");
            }
        }
    }

    #[test]
    fn signs_look_different() {
        let prints = Sign::ALL.map(|sign| Stamp::Sign(sign).print(34.0).unwrap());
        for (index, print) in prints.iter().enumerate() {
            assert!(!prints[..index].contains(print));
        }
    }

    #[test]
    fn text_grows_with_letters_and_size() {
        let print = |text: &str, size| Stamp::Text(text.into()).print(size).unwrap();
        let (short, long, large) = (
            print("Am", 34.0),
            print("Am7 lauter", 34.0),
            print("Am", 52.0),
        );
        assert!(is_complete(&short) && is_complete(&long));
        assert!(long.width > 2 * short.width && long.height() == short.height());
        assert!(large.width > short.width && large.height() > short.height());
        assert!(ink(&print("Übergang jäh", 34.0)) > ink(&long));
        assert_eq!(ink(&print("", 34.0)), 0);
    }

    #[test]
    fn text_is_typed_and_fits_on_the_page() {
        let text = |text: &str| Stamp::text(text) == Stamp::Text("Bb7 F# x".into());
        assert!(text(" B♭7 F♯\tx\n"));
        let line = "W".repeat(MOST_LETTERS as usize);
        for size in [24.0, 34.0, 52.0] {
            let print = Stamp::text(&line).print(size).unwrap();
            assert!(print.width as f64 <= MOST_WIDTH + 10.0, "{}", print.width);
            assert!(is_complete(&print));
        }
    }

    #[test]
    fn edges_are_as_soft_as_strokes() {
        // Ein breites Feld, das genau auf einer Pixelgrenze beginnt.
        let (width, height) = (8, 3);
        let fine: Vec<u8> = (0..width * height * FINE * FINE)
            .map(|index| {
                if index % (width * FINE) >= 4 * FINE {
                    255
                } else {
                    0
                }
            })
            .collect();
        let mask = soften(&fine, width * FINE, width, height);
        assert_eq!(mask[width..][..7], [0, 0, 0, 63, 191, 255, 255]);
    }
}
