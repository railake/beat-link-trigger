//! Intelligent playlists. rekordbox stores their rules as a small XML document,
//! for example:
//!
//! ```xml
//! <NODE Id="1246341442" LogicalOperator="1" AutomaticUpdate="0">
//!   <CONDITION PropertyName="stockDate" Operator="6" ValueUnit="month" ValueLeft="1" ValueRight=""/>
//!   <CONDITION PropertyName="bpm" Operator="3" ValueUnit="0" ValueLeft="15000" ValueRight="0"/>
//! </NODE>
//! ```
//!
//! and works out which tracks match whenever the playlist is shown, so we do the
//! same. Tempos are in hundredths of a BPM, dates are `YYYY-MM-DD`, My Tag and key
//! conditions name ids, and text comparisons ignore case. "Greater" and "less" are
//! strict, ranges include their ends.

use super::model::Track;
use chrono::{Days, Months, NaiveDate};

/// The value rekordbox uses in rules for a field with nothing in it.
const UNASSIGNED: &str = "(unassigned)";

/// How a condition compares (the `Operator` attribute).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    Equal,
    NotEqual,
    Greater,
    Less,
    InRange,
    InLast,
    NotInLast,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
}

impl Operator {
    fn from_code(code: &str) -> Option<Operator> {
        Some(match code.trim() {
            "1" => Operator::Equal,
            "2" => Operator::NotEqual,
            "3" => Operator::Greater,
            "4" => Operator::Less,
            "5" => Operator::InRange,
            "6" => Operator::InLast,
            "7" => Operator::NotInLast,
            "8" => Operator::Contains,
            "9" => Operator::NotContains,
            "10" => Operator::StartsWith,
            "11" => Operator::EndsWith,
            _ => return None,
        })
    }

    /// How rekordbox phrases the operator.
    pub fn describe(self) -> &'static str {
        match self {
            Operator::Equal => "is",
            Operator::NotEqual => "is not",
            Operator::Greater => "is greater than",
            Operator::Less => "is less than",
            Operator::InRange => "is in the range",
            Operator::InLast => "is in the last",
            Operator::NotInLast => "is not in the last",
            Operator::Contains => "contains",
            Operator::NotContains => "does not contain",
            Operator::StartsWith => "starts with",
            Operator::EndsWith => "ends with",
        }
    }
}

/// The track property a condition tests (the `PropertyName` attribute).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Property {
    Title,
    Artist,
    Album,
    AlbumArtist,
    OriginalArtist,
    Remixer,
    Composer,
    Lyricist,
    Genre,
    Label,
    MixName,
    Comments,
    FileName,
    Key,
    MyTag,
    Bpm,
    Rating,
    Color,
    PlayCount,
    Duration,
    Year,
    Bitrate,
    DateAdded,
    DateCreated,
    DateReleased,
}

impl Property {
    fn from_name(name: &str) -> Option<Property> {
        Some(match name {
            "name" | "title" => Property::Title,
            "artist" => Property::Artist,
            "album" => Property::Album,
            "albumArtist" => Property::AlbumArtist,
            "originalArtist" => Property::OriginalArtist,
            "remixedBy" | "remixer" => Property::Remixer,
            "producer" | "composer" => Property::Composer,
            "lyricist" => Property::Lyricist,
            "genre" => Property::Genre,
            "label" => Property::Label,
            "mixName" => Property::MixName,
            "comments" | "comment" => Property::Comments,
            "fileName" => Property::FileName,
            "key" => Property::Key,
            "myTag" => Property::MyTag,
            "bpm" => Property::Bpm,
            "rating" => Property::Rating,
            "color" | "colorID" | "grouping" => Property::Color,
            "counter" | "playCount" | "djPlayCount" => Property::PlayCount,
            "duration" | "time" | "length" => Property::Duration,
            "year" => Property::Year,
            "bitrate" | "bitRate" => Property::Bitrate,
            "stockDate" | "dateAdded" => Property::DateAdded,
            "dateCreated" => Property::DateCreated,
            "dateReleased" | "releaseDate" => Property::DateReleased,
            _ => return None,
        })
    }

    pub fn describe(self) -> &'static str {
        match self {
            Property::Title => "Track Title",
            Property::Artist => "Artist",
            Property::Album => "Album",
            Property::AlbumArtist => "Album Artist",
            Property::OriginalArtist => "Original Artist",
            Property::Remixer => "Remixer",
            Property::Composer => "Composer",
            Property::Lyricist => "Lyricist",
            Property::Genre => "Genre",
            Property::Label => "Label",
            Property::MixName => "Mix Name",
            Property::Comments => "Comments",
            Property::FileName => "File Name",
            Property::Key => "Key",
            Property::MyTag => "My Tag",
            Property::Bpm => "BPM",
            Property::Rating => "Rating",
            Property::Color => "Color",
            Property::PlayCount => "DJ Play Count",
            Property::Duration => "Time",
            Property::Year => "Year",
            Property::Bitrate => "Bitrate",
            Property::DateAdded => "Date Added",
            Property::DateCreated => "Date Created",
            Property::DateReleased => "Release Date",
        }
    }
}

/// One rule of an intelligent playlist.
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    pub property: Property,
    pub operator: Operator,
    pub unit: String,
    pub left: String,
    pub right: String,
}

/// The rules of an intelligent playlist.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SmartList {
    /// Whether every condition must match (rekordbox's "All"), or any of them.
    pub match_all: bool,
    pub conditions: Vec<Condition>,
    /// Conditions we could not understand; they are left out when matching.
    pub unsupported: Vec<String>,
}

/// What a track offers for one property, ready to be compared.
enum Value<'a> {
    Text(&'a str),
    Number(f64),
    Date(Option<NaiveDate>),
    Tags(&'a [String]),
    Key(&'a str, &'a str),
}

fn parse_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok()
}

fn number(text: &str) -> Option<f64> {
    text.trim().parse().ok()
}

/// A My Tag id as its 32-bit pattern. rekordbox stores ids unsigned but writes them
/// signed in smart-list rules, so an id of 2^31 or more appears negative there.
fn tag_bits(id: &str) -> Option<u32> {
    let id = id.trim();
    id.parse::<u32>()
        .ok()
        .or_else(|| id.parse::<i32>().ok().map(|n| n as u32))
}

impl Condition {
    fn value<'a>(&self, t: &'a Track) -> Value<'a> {
        match self.property {
            Property::Title => Value::Text(&t.title),
            Property::Artist => Value::Text(&t.artist),
            Property::Album => Value::Text(&t.album),
            Property::AlbumArtist => Value::Text(&t.album_artist),
            Property::OriginalArtist => Value::Text(&t.original_artist),
            Property::Remixer => Value::Text(&t.remixer),
            Property::Composer => Value::Text(&t.composer),
            Property::Lyricist => Value::Text(&t.lyricist),
            Property::Genre => Value::Text(&t.genre),
            Property::Label => Value::Text(&t.label),
            Property::MixName => Value::Text(&t.mix_name),
            Property::Comments => Value::Text(&t.comments),
            Property::FileName => Value::Text(&t.file_name),
            Property::Key => Value::Key(&t.key_id, &t.key),
            Property::MyTag => Value::Tags(&t.my_tags),
            Property::Bpm => Value::Number(f64::from(t.bpm_x100)),
            Property::Rating => Value::Number(f64::from(t.rating)),
            Property::Color => Value::Number(f64::from(t.color)),
            Property::PlayCount => Value::Number(f64::from(t.play_count)),
            Property::Duration => Value::Number(f64::from(t.length)),
            Property::Year => Value::Number(f64::from(t.year)),
            Property::Bitrate => Value::Number(f64::from(t.bitrate)),
            Property::DateAdded => Value::Date(parse_date(&t.date_added)),
            Property::DateCreated => Value::Date(parse_date(&t.date_created)),
            Property::DateReleased => Value::Date(parse_date(&t.release_date)),
        }
    }

    /// A rule's number, allowing for ratings stored on rekordbox's 0-255 scale.
    fn rule_number(&self, text: &str) -> Option<f64> {
        let n = number(text)?;
        Some(if self.property == Property::Rating && n > 5.0 {
            (n / 51.0).round()
        } else {
            n
        })
    }

    /// The earliest date that is "in the last" N units before `today`.
    fn cutoff(&self, today: NaiveDate) -> Option<NaiveDate> {
        let n: u32 = self.left.trim().parse().ok()?;
        match self.unit.trim().trim_end_matches('s') {
            "day" | "" => today.checked_sub_days(Days::new(u64::from(n))),
            "week" => today.checked_sub_days(Days::new(7 * u64::from(n))),
            "month" => today.checked_sub_months(Months::new(n)),
            "year" => today.checked_sub_months(Months::new(12 * n)),
            _ => None,
        }
    }

    fn matches_text(&self, value: &str) -> bool {
        let value = value.to_lowercase();
        // rekordbox writes "(unassigned)" for rules about an empty field.
        let left = if self.left.trim() == UNASSIGNED {
            String::new()
        } else {
            self.left.to_lowercase()
        };
        match self.operator {
            Operator::Equal => value == left,
            Operator::NotEqual => value != left,
            Operator::Contains => value.contains(&left),
            Operator::NotContains => !value.contains(&left),
            Operator::StartsWith => value.starts_with(&left),
            Operator::EndsWith => value.ends_with(&left),
            Operator::Greater => value > left,
            Operator::Less => value < left,
            Operator::InRange => value >= left && value <= self.right.to_lowercase(),
            Operator::InLast | Operator::NotInLast => false,
        }
    }

    fn matches_number(&self, value: f64) -> bool {
        let Some(left) = self.rule_number(&self.left) else {
            return false;
        };
        match self.operator {
            Operator::Equal => value == left,
            Operator::NotEqual => value != left,
            Operator::Greater => value > left,
            Operator::Less => value < left,
            Operator::InRange => self
                .rule_number(&self.right)
                .is_some_and(|right| value >= left && value <= right),
            _ => self.matches_text(&value.to_string()),
        }
    }

    fn matches_date(&self, value: Option<NaiveDate>, today: NaiveDate) -> bool {
        let Some(value) = value else {
            // A track without the date only satisfies negative rules.
            return matches!(self.operator, Operator::NotEqual | Operator::NotInLast);
        };
        match self.operator {
            Operator::InLast => self.cutoff(today).is_some_and(|c| value >= c),
            Operator::NotInLast => self.cutoff(today).is_some_and(|c| value < c),
            _ => {
                let Some(left) = parse_date(&self.left) else {
                    return false;
                };
                match self.operator {
                    Operator::Equal => value == left,
                    Operator::NotEqual => value != left,
                    Operator::Greater => value > left,
                    Operator::Less => value < left,
                    Operator::InRange => {
                        parse_date(&self.right).is_some_and(|right| value >= left && value <= right)
                    }
                    _ => false,
                }
            }
        }
    }

    /// Whether a track satisfies this condition on `today`.
    pub fn matches(&self, track: &Track, today: NaiveDate) -> bool {
        match self.value(track) {
            Value::Text(v) => self.matches_text(v),
            Value::Number(v) => self.matches_number(v),
            Value::Date(v) => self.matches_date(v, today),
            Value::Tags(tags) => {
                let wanted = self.left.trim();
                let bits = tag_bits(wanted);
                let has = tags
                    .iter()
                    .any(|t| t == wanted || (bits.is_some() && tag_bits(t) == bits));
                match self.operator {
                    Operator::NotEqual | Operator::NotContains => !has,
                    _ => has,
                }
            }
            Value::Key(id, name) => {
                let left = self.left.trim();
                let same = id == left || super::keys::same(name, left);
                match self.operator {
                    Operator::NotEqual | Operator::NotContains => !same,
                    Operator::Equal | Operator::Contains => same,
                    _ => self.matches_text(name),
                }
            }
        }
    }

    /// The rule as rekordbox would show it, e.g. "BPM is greater than 150".
    pub fn describe(&self) -> String {
        let show = |v: &str| match self.property {
            Property::Bpm => number(v)
                .map(|n| format!("{}", n / 100.0))
                .unwrap_or_else(|| v.to_string()),
            _ => v.to_string(),
        };
        let value = match self.operator {
            Operator::InRange => format!("{} – {}", show(&self.left), show(&self.right)),
            Operator::InLast | Operator::NotInLast => format!("{} {}(s)", self.left, self.unit),
            _ => show(&self.left),
        };
        format!(
            "{} {} {}",
            self.property.describe(),
            self.operator.describe(),
            value
        )
    }
}

impl SmartList {
    /// Read the rules from rekordbox's XML.
    pub fn parse(xml: &str) -> SmartList {
        let mut list = SmartList {
            match_all: true,
            ..Default::default()
        };
        for element in elements(xml) {
            match element.name {
                "NODE" => {
                    list.match_all = element.attr("LogicalOperator").map(str::trim) != Some("2")
                }
                "CONDITION" => {
                    let name = element.attr("PropertyName").unwrap_or_default();
                    let code = element.attr("Operator").unwrap_or_default();
                    match (Property::from_name(name), Operator::from_code(code)) {
                        (Some(property), Some(operator)) => list.conditions.push(Condition {
                            property,
                            operator,
                            unit: element.attr("ValueUnit").unwrap_or_default().to_string(),
                            left: element.attr("ValueLeft").unwrap_or_default().to_string(),
                            right: element.attr("ValueRight").unwrap_or_default().to_string(),
                        }),
                        _ => list.unsupported.push(format!("{name} (operator {code})")),
                    }
                }
                _ => {}
            }
        }
        list
    }

    /// Whether a track belongs in the playlist on `today`.
    pub fn matches(&self, track: &Track, today: NaiveDate) -> bool {
        if self.conditions.is_empty() {
            return false;
        }
        if self.match_all {
            self.conditions.iter().all(|c| c.matches(track, today))
        } else {
            self.conditions.iter().any(|c| c.matches(track, today))
        }
    }
}

// ------------------------------------------------------------------ minimal XML reading

/// An XML start (or empty) tag with its attributes, entity references decoded.
struct Element<'a> {
    name: &'a str,
    attributes: Vec<(&'a str, String)>,
}

impl Element<'_> {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest.find(';') else { break };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The start tags of a simple XML document (rekordbox's rules have no text content,
/// comments or CDATA).
fn elements(xml: &str) -> Vec<Element<'_>> {
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        if rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('!') {
            continue;
        }
        let name_end = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        let mut attrs = &rest[name_end..];
        let mut attributes = Vec::new();
        loop {
            attrs = attrs.trim_start();
            if attrs.is_empty() || attrs.starts_with('>') || attrs.starts_with("/>") {
                break;
            }
            let Some(eq) = attrs.find('=') else { break };
            let attr_name = attrs[..eq].trim();
            let after = attrs[eq + 1..].trim_start();
            let Some(quote) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else {
                break;
            };
            let Some(close) = after[1..].find(quote) else {
                break;
            };
            attributes.push((attr_name, decode_entities(&after[1..1 + close])));
            attrs = &after[close + 2..];
        }
        rest = attrs;
        found.push(Element { name, attributes });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
    }

    fn track(genre: &str, bpm: f64, added: &str) -> Track {
        Track {
            genre: genre.into(),
            bpm_x100: (bpm * 100.0) as u32,
            date_added: added.into(),
            ..Default::default()
        }
    }

    #[test]
    fn parses_rekordbox_rules() {
        let list = SmartList::parse(
            r#"<NODE Id="1478637040" LogicalOperator="1" AutomaticUpdate="0"><CONDITION PropertyName="bpm" Operator="3" ValueUnit="0" ValueLeft="15400" ValueRight="17000"/><CONDITION PropertyName="genre" Operator="8" ValueUnit="" ValueLeft="Drum &amp; Bass" ValueRight=""/><CONDITION PropertyName="mystery" Operator="1" ValueUnit="" ValueLeft="x" ValueRight=""/></NODE>"#,
        );
        assert!(list.match_all);
        assert_eq!(list.conditions.len(), 2);
        assert_eq!(list.conditions[0].property, Property::Bpm);
        assert_eq!(list.conditions[0].operator, Operator::Greater);
        assert_eq!(list.conditions[1].left, "Drum & Bass");
        assert_eq!(list.unsupported, vec!["mystery (operator 1)".to_string()]);
        assert_eq!(list.conditions[0].describe(), "BPM is greater than 154");
    }

    #[test]
    fn all_and_any() {
        let xml = |op: u8| {
            format!(
                r#"<NODE LogicalOperator="{op}"><CONDITION PropertyName="bpm" Operator="3" ValueUnit="0" ValueLeft="15000" ValueRight="0"/><CONDITION PropertyName="genre" Operator="8" ValueUnit="" ValueLeft="techno" ValueRight=""/></NODE>"#
            )
        };
        let all = SmartList::parse(&xml(1));
        let any = SmartList::parse(&xml(2));
        let fast_house = track("House", 152.0, "");
        let slow_techno = track("Hard Techno", 140.0, "");
        let fast_techno = track("Techno", 155.0, "");
        assert!(!all.matches(&fast_house, today()));
        assert!(all.matches(&fast_techno, today()));
        assert!(any.matches(&fast_house, today()));
        assert!(any.matches(&slow_techno, today()));
        // Greater is strict.
        assert!(!all.matches(&track("Techno", 150.0, ""), today()));
    }

    #[test]
    fn bpm_ranges_include_their_ends() {
        let list = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="bpm" Operator="5" ValueUnit="0" ValueLeft="14500" ValueRight="15500"/></NODE>"#,
        );
        assert!(list.matches(&track("", 145.0, ""), today()));
        assert!(list.matches(&track("", 155.0, ""), today()));
        assert!(!list.matches(&track("", 155.01, ""), today()));
    }

    #[test]
    fn dates_in_the_last_month_and_not_equal() {
        let recent = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="stockDate" Operator="6" ValueUnit="month" ValueLeft="1" ValueRight=""/></NODE>"#,
        );
        assert!(recent.matches(&track("", 0.0, "2026-11-20"), today()));
        assert!(recent.matches(&track("", 0.0, "2026-11-04"), today()));
        assert!(!recent.matches(&track("", 0.0, "2026-11-03"), today()));
        assert!(!recent.matches(&track("", 0.0, ""), today()));
        let everything = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="stockDate" Operator="2" ValueUnit="" ValueLeft="1950-01-01" ValueRight=""/></NODE>"#,
        );
        assert!(everything.matches(&track("", 0.0, "2024-01-16"), today()));
    }

    #[test]
    fn text_is_case_insensitive_and_tags_use_ids() {
        let list = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="genre" Operator="1" ValueLeft="hardcore"/><CONDITION PropertyName="myTag" Operator="1" ValueLeft="64408507"/></NODE>"#,
        );
        let mut t = track("Hardcore", 180.0, "");
        assert!(!list.matches(&t, today()));
        t.my_tags = vec!["64408507".into()];
        assert!(list.matches(&t, today()));
    }

    #[test]
    fn tag_ids_written_negative_match_their_unsigned_ids() {
        assert_eq!(tag_bits("-1758883739"), Some(2_536_083_557));
        assert_eq!(tag_bits(" 2536083557 "), Some(2_536_083_557));
        assert_eq!(tag_bits("64408507"), Some(64_408_507));
        assert_eq!(tag_bits("-1"), Some(u32::MAX));
        assert_eq!(tag_bits("peak"), None);
        assert_eq!(tag_bits("4294967296"), None);

        let has = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="myTag" Operator="8" ValueLeft="-1758883739"/></NODE>"#,
        );
        let lacks = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="myTag" Operator="9" ValueLeft="-1758883739"/></NODE>"#,
        );
        let mut t = track("", 128.0, "");
        t.my_tags = vec!["64408507".into()];
        assert!(!has.matches(&t, today()));
        assert!(lacks.matches(&t, today()));
        t.my_tags.push("2536083557".into());
        assert!(has.matches(&t, today()));
        assert!(!lacks.matches(&t, today()));
    }

    #[test]
    fn unassigned_means_empty() {
        let list = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="genre" Operator="1" ValueUnit="" ValueLeft="(unassigned)" ValueRight=""/></NODE>"#,
        );
        assert!(list.matches(&track("", 151.0, ""), today()));
        assert!(!list.matches(&track("Techno", 151.0, ""), today()));
        let not = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="genre" Operator="2" ValueLeft="(unassigned)"/></NODE>"#,
        );
        assert!(not.matches(&track("Techno", 151.0, ""), today()));
    }

    #[test]
    fn keys_match_by_id_or_notation() {
        let list = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="key" Operator="1" ValueLeft="8A"/></NODE>"#,
        );
        let t = Track {
            key: "Am".into(),
            key_id: "433720120".into(),
            ..Default::default()
        };
        assert!(list.matches(&t, today()));
        let by_id = SmartList::parse(
            r#"<NODE LogicalOperator="1"><CONDITION PropertyName="key" Operator="2" ValueLeft="433720120"/></NODE>"#,
        );
        assert!(!by_id.matches(&t, today()));
    }

    #[test]
    fn decodes_numeric_entities() {
        assert_eq!(
            decode_entities("Beyonc&#233; &#x26; &lt;3 &bogus;"),
            "Beyoncé & <3 &bogus;"
        );
    }
}
