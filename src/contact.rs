//! Entscheidet am Druck, wann der Stift wirklich schreibt.
//!
//! libinput meldet das Abheben erst, wenn der Druck ganz auf null gefallen ist.
//! Manche Stifte melden aber dicht über dem Bildschirm noch etwas Restdruck und
//! würden in der Luft weiterschreiben.

/// Darunter gilt der Stift immer als abgehoben.
const LIFTED: f64 = 0.04;
/// Ebenso unter diesem Anteil des bisher stärksten Drucks.
const LIFTED_SHARE: f64 = 0.1;
/// Um so viel stärker muss er drücken, um wieder zu schreiben. Sonst zerfiele
/// ein sehr leichter Strich in Stücke.
const AGAIN: f64 = 1.5;

/// Was mit dem nächsten gemeldeten Punkt geschieht.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Begin,
    Continue,
    End,
    Skip,
}

/// Der Stift vom gemeldeten Aufsetzen bis zum gemeldeten Abheben.
#[derive(Debug, Clone, Copy, Default)]
pub struct Contact {
    strongest: f64,
    writing: bool,
}

impl Contact {
    pub fn step(&mut self, pressure: f64) -> Step {
        self.strongest = self.strongest.max(pressure);
        let lifted = LIFTED.max(self.strongest * LIFTED_SHARE);
        let limit = if self.writing { lifted } else { lifted * AGAIN };
        let writes = pressure >= limit;
        match (std::mem::replace(&mut self.writing, writes), writes) {
            (false, true) => Step::Begin,
            (true, true) => Step::Continue,
            (true, false) => Step::End,
            (false, false) => Step::Skip,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Step::*;
    use super::*;

    fn steps(pressures: &[f64]) -> Vec<Step> {
        let mut contact = Contact::default();
        pressures.iter().map(|p| contact.step(*p)).collect()
    }

    #[test]
    fn stops_before_the_pen_is_reported_as_lifted() {
        assert_eq!(
            steps(&[0.08, 0.4, 0.5, 0.2, 0.04, 0.02, 0.01]),
            [Begin, Continue, Continue, Continue, End, Skip, Skip]
        );
    }

    #[test]
    fn touching_again_starts_a_new_stroke() {
        // Zwischen zwei Buchstaben fällt der Druck nicht ganz auf null.
        assert_eq!(
            steps(&[0.5, 0.5, 0.03, 0.06, 0.03, 0.3, 0.4]),
            [Begin, Continue, End, Skip, Skip, Begin, Continue]
        );
    }

    #[test]
    fn light_strokes_stay_in_one_piece() {
        assert_eq!(
            steps(&[0.02, 0.07, 0.05, 0.045, 0.06, 0.05]),
            [Skip, Begin, Continue, Continue, Continue, Continue]
        );
    }

    #[test]
    fn mouse_without_pressure_always_writes() {
        assert_eq!(steps(&[0.5, 0.5, 0.5]), [Begin, Continue, Continue]);
    }
}
