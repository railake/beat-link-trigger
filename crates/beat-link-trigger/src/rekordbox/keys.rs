//! Musical keys as rekordbox writes them: classic names ("Am", "F#", "Dbm"),
//! alphanumeric/Camelot ("8A", "12B") or Open Key ("1m", "6d"). Collections often
//! mix them, depending on the display setting when each track was analyzed, so keys
//! are compared and matched harmonically through their Camelot position.

use std::cmp::Ordering;

/// A position on the Camelot wheel: 1-12, and whether it is minor ("A").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Camelot {
    pub number: u8,
    pub minor: bool,
}

impl Camelot {
    /// The Camelot name, such as "8A".
    pub fn name(self) -> String {
        format!("{}{}", self.number, if self.minor { 'A' } else { 'B' })
    }

    /// Whether two keys mix harmonically: the same key, a neighbor on the wheel
    /// (a fifth up or down), or the relative major or minor.
    pub fn is_compatible(self, other: Camelot) -> bool {
        if self.minor == other.minor {
            let diff = (i16::from(self.number) - i16::from(other.number)).rem_euclid(12);
            matches!(diff, 0 | 1 | 11)
        } else {
            self.number == other.number
        }
    }
}

fn pitch_class(note: &str) -> Option<u8> {
    let mut chars = note.chars();
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let shift: i8 = match chars.as_str() {
        "" => 0,
        "#" | "♯" => 1,
        "b" | "♭" => -1,
        _ => return None,
    };
    Some((base + shift).rem_euclid(12) as u8)
}

fn split_number(text: &str) -> Option<(u8, &str)> {
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let number: u8 = text[..digits].parse().ok()?;
    (1..=12)
        .contains(&number)
        .then_some((number, &text[digits..]))
}

/// Find where a key name sits on the Camelot wheel.
pub fn camelot(name: &str) -> Option<Camelot> {
    let name = name.trim();
    if let Some((number, rest)) = split_number(name) {
        return match rest {
            "A" | "a" => Some(Camelot {
                number,
                minor: true,
            }),
            "B" | "b" => Some(Camelot {
                number,
                minor: false,
            }),
            // Open Key 1m is A minor (8A), 1d is C major (8B).
            "m" | "M" => Some(Camelot {
                number: (number + 6) % 12 + 1,
                minor: true,
            }),
            "d" | "D" => Some(Camelot {
                number: (number + 6) % 12 + 1,
                minor: false,
            }),
            _ => None,
        };
    }
    let lower = name.to_lowercase();
    let (note, minor) = if let Some(n) = lower
        .strip_suffix("min")
        .or_else(|| lower.strip_suffix("minor"))
    {
        (n.trim().to_string(), true)
    } else if let Some(n) = lower
        .strip_suffix("maj")
        .or_else(|| lower.strip_suffix("major"))
    {
        (n.trim().to_string(), false)
    } else if let Some(n) = lower.strip_suffix('m') {
        (n.to_string(), true)
    } else {
        (lower.clone(), false)
    };
    // Lowercasing is safe: the first letter is the note, so "bb" is B flat.
    let pc = u16::from(pitch_class(&note)?);
    let number = if minor {
        (pc * 7 + 4) % 12 + 1
    } else {
        (pc * 7 + 7) % 12 + 1
    };
    Some(Camelot {
        number: number as u8,
        minor,
    })
}

/// Order keys around the Camelot wheel (1A, 1B, 2A…), with unrecognized names last.
pub fn compare(a: &str, b: &str) -> Ordering {
    match (camelot(a), camelot(b)) {
        (Some(x), Some(y)) => (x.number, !x.minor)
            .cmp(&(y.number, !y.minor))
            .then_with(|| a.cmp(b)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

/// Whether two key names mix harmonically (see [`Camelot::is_compatible`]).
pub fn compatible(a: &str, b: &str) -> bool {
    matches!((camelot(a), camelot(b)), (Some(x), Some(y)) if x.is_compatible(y))
}

/// Whether two key names are the same key, whatever notation each uses.
pub fn same(a: &str, b: &str) -> bool {
    match (camelot(a), camelot(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a.eq_ignore_ascii_case(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(n: u8, minor: bool) -> Option<Camelot> {
        Some(Camelot { number: n, minor })
    }

    #[test]
    fn reads_every_notation() {
        assert_eq!(camelot("Am"), c(8, true));
        assert_eq!(camelot("8A"), c(8, true));
        assert_eq!(camelot("1m"), c(8, true));
        assert_eq!(camelot("C"), c(8, false));
        assert_eq!(camelot("1d"), c(8, false));
        assert_eq!(camelot("Abm"), c(1, true));
        assert_eq!(camelot("G#m"), c(1, true));
        assert_eq!(camelot("Dbm"), c(12, true));
        assert_eq!(camelot("F#m"), c(11, true));
        assert_eq!(camelot("Bb"), c(6, false));
        assert_eq!(camelot("B"), c(1, false));
        assert_eq!(camelot("E"), c(12, false));
        assert_eq!(camelot("12B"), c(12, false));
        assert_eq!(camelot("Em"), c(9, true));
        assert_eq!(camelot(""), None);
        assert_eq!(camelot("13A"), None);
        assert_eq!(camelot("H"), None);
    }

    #[test]
    fn matches_harmonically_across_notations() {
        assert!(compatible("Am", "8A"));
        assert!(compatible("Am", "Em"));
        assert!(compatible("Am", "C"));
        assert!(compatible("1A", "12A"));
        assert!(!compatible("Am", "F#m"));
        assert!(!compatible("Am", "G"));
        assert!(same("Am", "8A"));
        assert!(!same("Am", "C"));
    }

    #[test]
    fn sorts_around_the_wheel() {
        let mut keys = vec!["8A", "C", "1A", "Abm", "weird", "12B"];
        keys.sort_by(|a, b| compare(a, b));
        assert_eq!(keys, vec!["1A", "Abm", "8A", "C", "12B", "weird"]);
    }
}
