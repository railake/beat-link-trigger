//! Related Tracks: rekordbox rule sets that list the tracks related to the one you
//! select. Each rule set's criteria are JSON, for example
//! `{"BPM": {"True": 1, "Type": 1, "Diff": {"Diff": 5, "HaDo": 1}}, "Key": {"True": 1}, …}`,
//! where `"True": 1` turns a criterion on and every criterion that is on must hold.
//!
//! The format is not documented, so this follows what the fields evidently mean:
//! BPM within a percentage (optionally at half or double tempo) or in a range;
//! harmonically compatible key; added within some days of the selected track; the
//! same genre, composer, remixer, label or color; at least some rating; a shared My
//! Tag; the same artist (optionally also named in titles); comment words; a year
//! within some distance or in a range; and played near the selected track in a
//! history. rekordbox's own suggestion engine ("Matching") and file format filters
//! are not reproduced.

use super::keys;
use super::model::{Library, Track};
use chrono::NaiveDate;
use serde_json::Value;
use std::collections::HashSet;

fn enabled(criteria: &Value, name: &str) -> Option<Value> {
    let c = criteria.get(name)?;
    (c.get("True").and_then(Value::as_i64) == Some(1)).then(|| c.clone())
}

fn int_at(v: &Value, path: &[&str]) -> Option<i64> {
    path.iter().try_fold(v, |v, p| v.get(p))?.as_i64()
}

fn same_text(a: &str, b: &str) -> bool {
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

fn date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok()
}

/// Tracks played within `distance` places of the seed in any history.
fn played_near(library: &Library, seed: usize, distance: usize) -> HashSet<usize> {
    let mut near = HashSet::new();
    for node in &library.histories.nodes {
        for (i, _) in node.entries.iter().enumerate().filter(|(_, &t)| t == seed) {
            let from = i.saturating_sub(distance);
            let to = (i + distance).min(node.entries.len().saturating_sub(1));
            near.extend(node.entries[from..=to].iter().copied());
        }
    }
    near
}

fn bpm_ok(c: &Value, seed: &Track, t: &Track) -> bool {
    let bpm = t.bpm();
    if int_at(c, &["Type"]) == Some(2) {
        let min = int_at(c, &["Rang", "Min"]).unwrap_or(0) as f64 / 100.0;
        let max = int_at(c, &["Rang", "Max"]).unwrap_or(i64::MAX) as f64 / 100.0;
        return bpm >= min && bpm <= max;
    }
    let percent = int_at(c, &["Diff", "Diff"]).unwrap_or(0) as f64 / 100.0;
    let within = |target: f64| target > 0.0 && (bpm - target).abs() <= target * percent;
    let half_double = int_at(c, &["Diff", "HaDo"]) == Some(1);
    within(seed.bpm()) || (half_double && (within(seed.bpm() / 2.0) || within(seed.bpm() * 2.0)))
}

fn year_ok(c: &Value, seed: &Track, t: &Track) -> bool {
    if t.year == 0 {
        return false;
    }
    if int_at(c, &["Type"]) == Some(2) {
        let min = int_at(c, &["Rang", "Min"]).unwrap_or(0);
        let max = int_at(c, &["Rang", "Max"]).unwrap_or(i64::MAX);
        return (min..=max).contains(&i64::from(t.year));
    }
    seed.year != 0
        && (i64::from(t.year) - i64::from(seed.year)).abs()
            <= int_at(c, &["Diff", "Diff"]).unwrap_or(0)
}

fn comment_ok(c: &Value, seed: &Track, t: &Track) -> bool {
    let words: Vec<String> = c
        .get("Word")
        .and_then(Value::as_array)
        .map(|w| {
            w.iter()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_default();
    let comment = t.comments.to_lowercase();
    if words.is_empty() {
        return same_text(&seed.comments, &t.comments);
    }
    if int_at(c, &["Type"]) == Some(2) {
        words.iter().all(|w| comment.contains(w))
    } else {
        words.iter().any(|w| comment.contains(w))
    }
}

/// The tracks a Related Tracks rule set relates to the track at `seed`.
pub fn related_tracks(
    library: &Library,
    criteria: &Value,
    seed: usize,
    _today: NaiveDate,
) -> Vec<usize> {
    let s = &library.tracks[seed];
    let history = enabled(criteria, "Hist")
        .map(|c| played_near(library, seed, int_at(&c, &["Diff"]).unwrap_or(3) as usize));
    let bpm = enabled(criteria, "BPM");
    let key = enabled(criteria, "Key");
    let added = enabled(criteria, "DAdd").and_then(|c| int_at(&c, &["Days"]));
    let genre = enabled(criteria, "Genr").is_some();
    let composer = enabled(criteria, "Comp").is_some();
    let remixer = enabled(criteria, "Remi").is_some();
    let label = enabled(criteria, "Labe").is_some();
    let color = enabled(criteria, "Colo").is_some();
    let rating = enabled(criteria, "Rate").and_then(|c| int_at(&c, &["Rate"]));
    let tags = enabled(criteria, "MTag");
    let artist = enabled(criteria, "Arti");
    let comments = enabled(criteria, "Comm");
    let year = enabled(criteria, "Year");
    let any_on = history.is_some()
        || bpm.is_some()
        || key.is_some()
        || added.is_some()
        || genre
        || composer
        || remixer
        || label
        || color
        || rating.is_some()
        || tags.is_some()
        || artist.is_some()
        || comments.is_some()
        || year.is_some();
    if !any_on {
        return Vec::new();
    }
    let seed_added = date(&s.date_added);

    let accepts = |i: usize, t: &Track| -> bool {
        history.as_ref().map_or(true, |near| near.contains(&i))
            && bpm.as_ref().map_or(true, |c| bpm_ok(c, s, t))
            && key
                .as_ref()
                .map_or(true, |_| keys::compatible(&s.key, &t.key))
            && added.map_or(true, |days| match (seed_added, date(&t.date_added)) {
                (Some(a), Some(b)) => (a - b).num_days().abs() <= days,
                _ => false,
            })
            && (!genre || same_text(&s.genre, &t.genre))
            && (!composer || same_text(&s.composer, &t.composer))
            && (!remixer || same_text(&s.remixer, &t.remixer))
            && (!label || same_text(&s.label, &t.label))
            && (!color || (s.color != 0 && s.color == t.color))
            && rating.map_or(true, |r| i64::from(t.rating) >= r)
            && tags.as_ref().map_or(true, |c| {
                if int_at(c, &["Type"]) == Some(1) {
                    !s.my_tags.is_empty() && s.my_tags.iter().all(|tag| t.my_tags.contains(tag))
                } else {
                    s.my_tags.iter().any(|tag| t.my_tags.contains(tag))
                }
            })
            && artist.as_ref().map_or(true, |c| {
                same_text(&s.artist, &t.artist)
                    || (int_at(c, &["Titl"]) == Some(1)
                        && !s.artist.is_empty()
                        && t.title.to_lowercase().contains(&s.artist.to_lowercase()))
            })
            && comments.as_ref().map_or(true, |c| comment_ok(c, s, t))
            && year.as_ref().map_or(true, |c| year_ok(c, s, t))
    };
    library
        .tracks
        .iter()
        .enumerate()
        .filter(|&(i, t)| i != seed && accepts(i, t))
        .map(|(i, _)| i)
        .collect()
}

/// Describe the criteria that are switched on, for display.
pub fn describe(criteria: &Value) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(c) = enabled(criteria, "BPM") {
        if int_at(&c, &["Type"]) == Some(2) {
            let (min, max) = (
                int_at(&c, &["Rang", "Min"]).unwrap_or(0),
                int_at(&c, &["Rang", "Max"]).unwrap_or(0),
            );
            parts.push(format!("BPM {}–{}", min / 100, max / 100));
        } else {
            let half = if int_at(&c, &["Diff", "HaDo"]) == Some(1) {
                ", or half/double"
            } else {
                ""
            };
            parts.push(format!(
                "BPM within ±{}%{half}",
                int_at(&c, &["Diff", "Diff"]).unwrap_or(0)
            ));
        }
    }
    let simple = [
        ("Key", "compatible key"),
        ("Genr", "same genre"),
        ("Comp", "same composer"),
        ("Remi", "same remixer"),
        ("Labe", "same label"),
        ("Colo", "same color"),
        ("Arti", "same artist"),
        ("MTag", "shared My Tag"),
        ("Comm", "comments"),
        ("Year", "year"),
    ];
    parts.extend(
        simple
            .iter()
            .filter(|(k, _)| enabled(criteria, k).is_some())
            .map(|(_, d)| d.to_string()),
    );
    if let Some(days) = enabled(criteria, "DAdd").and_then(|c| int_at(&c, &["Days"])) {
        parts.push(format!("added within {days} days"));
    }
    if let Some(r) = enabled(criteria, "Rate").and_then(|c| int_at(&c, &["Rate"])) {
        parts.push(format!("rated {r}+"));
    }
    if let Some(d) = enabled(criteria, "Hist").and_then(|c| int_at(&c, &["Diff"])) {
        parts.push(format!("played within {d} tracks in a history"));
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rekordbox::browse::tests::sample_library;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
    }

    #[test]
    fn bpm_and_key_rule() {
        let lib = sample_library();
        // Seed is "Track 2": 128 BPM, Am. "Track 10" is 150 BPM in 8A; "Opener" 120 BPM in F#m.
        let rule: Value = serde_json::from_str(
            r#"{"BPM": {"True": 1, "Type": 1, "Diff": {"Diff": 7, "HaDo": 1}}, "Key": {"Typ1": 1}}"#,
        )
        .unwrap();
        assert_eq!(related_tracks(&lib, &rule, 1, today()), vec![2]);
        let rule: Value = serde_json::from_str(r#"{"Key": {"True": 1}}"#).unwrap();
        assert_eq!(related_tracks(&lib, &rule, 1, today()), vec![0]);
        assert_eq!(describe(&rule), vec!["compatible key".to_string()]);
    }

    #[test]
    fn nothing_enabled_means_nothing_related() {
        let lib = sample_library();
        let rule: Value = serde_json::from_str(r#"{"BPM": {"Type": 1}, "Genr": {}}"#).unwrap();
        assert!(related_tracks(&lib, &rule, 0, today()).is_empty());
    }

    #[test]
    fn genre_tags_and_date_added() {
        let lib = sample_library();
        let rule: Value =
            serde_json::from_str(r#"{"Genr": {"True": 1}, "DAdd": {"True": 1, "Days": 30}}"#)
                .unwrap();
        assert_eq!(related_tracks(&lib, &rule, 0, today()), vec![1, 2]);
        let rule: Value = serde_json::from_str(r#"{"MTag": {"True": 1, "Type": 0}}"#).unwrap();
        assert_eq!(related_tracks(&lib, &rule, 0, today()), vec![1]);
    }
}
