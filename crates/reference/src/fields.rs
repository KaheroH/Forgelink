//! Per-area fields: what a book, a painting or a piece of writing carries beyond a plain task,
//! kept in Taskwarrior UDAs on the parent task. Cooking has none of its own: a dish's attempts
//! are its chunks (see `attempts`).
//!
//! Everything goes through one ordered list of `key: value` strings per area, so parsing the
//! export, editing in `$EDITOR` and the optimistic update after a save all build an `AreaData`
//! the same way.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::app::Row;

/// Whether a field holds text, a whole number, or minutes (a whole number typed and shown as
/// `11h42m`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Count,
    Minutes,
}

/// A field's UDA name, which is also its key in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub name: &'static str,
    /// What the detail pane calls it: short enough for its 10-column labels.
    pub label: &'static str,
    pub kind: Kind,
}

const fn text(name: &'static str, label: &'static str) -> Key {
    Key {
        name,
        label,
        kind: Kind::Text,
    }
}
const fn count(name: &'static str, label: &'static str) -> Key {
    Key {
        name,
        label,
        kind: Kind::Count,
    }
}
const fn mins(name: &'static str, label: &'static str) -> Key {
    Key {
        name,
        label,
        kind: Kind::Minutes,
    }
}

impl Key {
    /// A typed value as stored: minutes for a minutes field (`11h42m`, `11:42` or `702` in,
    /// `702` out), checked as a whole number for a count, and text as it is.
    pub fn normalise(&self, value: &str) -> Result<String, String> {
        match self.kind {
            Kind::Text => Ok(value.to_string()),
            Kind::Count => value.parse::<u32>().map(|n| n.to_string()).map_err(|_| format!("{} needs a whole number, not {value:?}", self.label)),
            Kind::Minutes => tend::media::parse_length(value)
                .map(|m| m.to_string())
                .ok_or_else(|| format!("{} needs a time (`11h42m`, `11:42` or minutes), not {value:?}", self.label)),
        }
    }

    /// A stored value as shown and edited: `11h42m` for minutes, else as stored.
    pub fn display(&self, value: &str) -> String {
        match (self.kind, value.parse::<u32>()) {
            (Kind::Minutes, Ok(m)) => tend::registry::position(m),
            _ => value.to_string(),
        }
    }
}

/// Books and papers, then audiobooks' own: [`keys_for`] shows one set or the other.
const READING: &[Key] = &[
    text("author", "author"),
    text("narrator", "narrator"),
    count("pages_total", "pages"),
    count("page", "page"),
    count("words_total", "words"),
    mins("length", "length"),
    mins("played", "listened"),
    count("released", "released"),
    text("venue", "venue"),
    text("doi", "doi"),
    text("asin", "asin"),
];
/// Reading fields only a printed text has, hidden on an audiobook.
const PRINT_ONLY: &[&str] = &["pages_total", "page", "words_total", "venue", "doi"];
/// Reading fields only an audiobook (`split = "listen"`) has, hidden on a book or paper.
const AUDIO_ONLY: &[&str] = &["narrator", "length", "played", "asin"];

/// Films, series and anime. tend's arrtui action fills these in from Radarr and Sonarr.
const WATCHING: &[Key] = &[
    count("released", "released"),
    count("runtime", "minutes"),
    text("director", "director"),
    text("genres", "genres"),
    count("episodes_total", "episodes"),
    count("episode", "episode"),
];

/// Albums and artists, from Lidarr.
const LISTENING: &[Key] = &[
    text("artist", "artist"),
    count("released", "released"),
    count("tracks", "tracks"),
    text("genres", "genres"),
];
/// Games. tend's game action fills these in from Wikidata and IGDB. `played` and `length` are
/// minutes: progress so far (the sum of finished sessions) and the time to beat.
const PLAYING: &[Key] = &[
    text("developer", "developer"),
    count("released", "released"),
    text("genres", "genres"),
    text("platforms", "platforms"),
    mins("played", "played"),
    mins("length", "length"),
];
const PAINTING: &[Key] = &[
    text("medium", "medium"),
    text("size", "size"),
    text("reference", "reference"),
];
const WRITING: &[Key] = &[
    text("note", "note"),
    count("words_target", "target"),
    count("words", "words"),
];

/// The fields an entry of `area` shows with this progress unit, in editor and detail-pane
/// order: reading splits into a book's (pages, words, venue, DOI) and an audiobook's (narrator,
/// length, listened, ASIN). Matches `tend::media::fields_for`.
pub fn keys_for(area: &str, split: Option<tend::Split>) -> Vec<Key> {
    let hidden = match (area, split) {
        ("reading", Some(tend::Split::Listen)) => PRINT_ONLY,
        ("reading", _) => AUDIO_ONLY,
        _ => &[],
    };
    keys(area).iter().filter(|k| !hidden.contains(&k.name)).copied().collect()
}

/// Every field an area can carry, in editor and detail-pane order. Empty for areas without any.
pub fn keys(area: &str) -> &'static [Key] {
    match area {
        "reading" => READING,
        "watching" => WATCHING,
        "listening" => LISTENING,
        "playing" => PLAYING,
        "painting" => PAINTING,
        "writing" => WRITING,
        _ => &[],
    }
}

/// The area UDAs as `task export` writes them. Flattened into `tracker::taskwarrior::Task`.
/// Numeric UDAs come back as JSON numbers, and Taskwarrior accepts fractions, so they're `f64`
/// here and checked for being whole when read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Uda {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages_total: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub medium: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words_target: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words_total: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub venue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doi: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub director: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genres: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episodes_total: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracks: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub developer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub played: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asin: Option<String>,
}

impl Uda {
    /// The raw value of `name` as editor text: a number without its `.0`.
    fn get(&self, name: &str) -> Option<String> {
        let number = |n: &Option<f64>| {
            n.map(|n| {
                if n.fract() == 0.0 {
                    format!("{n:.0}")
                } else {
                    n.to_string()
                }
            })
        };
        match name {
            "author" => self.author.clone(),
            "pages_total" => number(&self.pages_total),
            "page" => number(&self.page),
            "medium" => self.medium.clone(),
            "size" => self.size.clone(),
            "reference" => self.reference.clone(),
            "note" => self.note.clone(),
            "words" => number(&self.words),
            "words_target" => number(&self.words_target),
            "words_total" => number(&self.words_total),
            "released" => number(&self.released),
            "venue" => self.venue.clone(),
            "doi" => self.doi.clone(),
            "runtime" => number(&self.runtime),
            "director" => self.director.clone(),
            "genres" => self.genres.clone(),
            "episodes_total" => number(&self.episodes_total),
            "episode" => number(&self.episode),
            "artist" => self.artist.clone(),
            "tracks" => number(&self.tracks),
            "developer" => self.developer.clone(),
            "platforms" => self.platforms.clone(),
            "played" => number(&self.played),
            "length" => number(&self.length),
            "narrator" => self.narrator.clone(),
            "asin" => self.asin.clone(),
            _ => None,
        }
    }

    /// The UDAs forgelink defines on the command line, so `task` understands them without the
    /// home-manager taskrc.
    pub const OVERRIDES: &[&str] = &[
        "rc.uda.author.type=string",
        "rc.uda.author.label=Author",
        "rc.uda.pages_total.type=numeric",
        "rc.uda.pages_total.label=Pages",
        "rc.uda.page.type=numeric",
        "rc.uda.page.label=Page",
        "rc.uda.medium.type=string",
        "rc.uda.medium.label=Medium",
        "rc.uda.size.type=string",
        "rc.uda.size.label=Size",
        "rc.uda.reference.type=string",
        "rc.uda.reference.label=Reference",
        "rc.uda.note.type=string",
        "rc.uda.note.label=Note",
        "rc.uda.words.type=numeric",
        "rc.uda.words.label=Words",
        "rc.uda.words_target.type=numeric",
        "rc.uda.words_target.label=Word target",
    ];
}

/// An area's fields, typed.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum AreaData {
    /// Coding, and any area without fields of its own.
    #[default]
    None,
    Reading {
        author: Option<String>,
        page: Option<u32>,
        pages_total: Option<u32>,
        /// Words in the whole text, for reading time: a paper's PDF count, or set by hand.
        words_total: Option<u32>,
        year: Option<u32>,
        venue: Option<String>,
        doi: Option<String>,
        /// An audiobook's: comma-separated narrators, minutes listened and in all, and its ASIN.
        narrator: Option<String>,
        played: Option<u32>,
        length: Option<u32>,
        asin: Option<String>,
    },
    Watching {
        year: Option<u32>,
        /// Minutes: the film, or one episode.
        runtime: Option<u32>,
        director: Option<String>,
        genres: Option<String>,
        episode: Option<u32>,
        episodes_total: Option<u32>,
    },
    Listening {
        artist: Option<String>,
        year: Option<u32>,
        tracks: Option<u32>,
        genres: Option<String>,
    },
    Playing {
        developer: Option<String>,
        year: Option<u32>,
        genres: Option<String>,
        platforms: Option<String>,
        /// Minutes played so far.
        played: Option<u32>,
        /// Minutes to beat it.
        length: Option<u32>,
    },
    Painting {
        medium: Option<String>,
        size: Option<String>,
        reference: Option<String>,
    },
    Writing {
        note: Option<String>,
        words: Option<u32>,
        words_target: Option<u32>,
    },
    Cooking,
}

/// A value that doesn't fit its field, from Taskwarrior or the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    pub key: &'static str,
    pub value: String,
}

impl AreaData {
    /// Build from raw text values, looked up by key. A count that isn't a whole number is
    /// dropped and reported, so one bad value doesn't hide the rest.
    pub fn from_values(
        area: &str,
        get: impl Fn(&str) -> Option<String>,
    ) -> (AreaData, Vec<Invalid>) {
        let mut invalid = vec![];
        let text = |name: &'static str| get(name).filter(|v| !v.is_empty());
        let values: BTreeMap<&str, Option<String>> =
            keys(area).iter().map(|k| (k.name, text(k.name))).collect();
        let s = |name: &str| values.get(name).cloned().flatten();
        let mut n = |name: &'static str| {
            let raw = s(name)?;
            match raw.parse::<u32>() {
                Ok(n) => Some(n),
                Err(_) => {
                    invalid.push(Invalid {
                        key: name,
                        value: raw,
                    });
                    None
                }
            }
        };
        let data = match area {
            "reading" => AreaData::Reading {
                author: s("author"),
                page: n("page"),
                pages_total: n("pages_total"),
                words_total: n("words_total"),
                year: n("released"),
                venue: s("venue"),
                doi: s("doi"),
                narrator: s("narrator"),
                played: n("played"),
                length: n("length"),
                asin: s("asin"),
            },
            "watching" => AreaData::Watching {
                year: n("released"),
                runtime: n("runtime"),
                director: s("director"),
                genres: s("genres"),
                episode: n("episode"),
                episodes_total: n("episodes_total"),
            },
            "listening" => AreaData::Listening {
                artist: s("artist"),
                year: n("released"),
                tracks: n("tracks"),
                genres: s("genres"),
            },
            "playing" => AreaData::Playing {
                developer: s("developer"),
                year: n("released"),
                genres: s("genres"),
                platforms: s("platforms"),
                played: n("played"),
                length: n("length"),
            },
            "painting" => AreaData::Painting {
                medium: s("medium"),
                size: s("size"),
                reference: s("reference"),
            },
            "writing" => AreaData::Writing {
                note: s("note"),
                words: n("words"),
                words_target: n("words_target"),
            },
            "cooking" => AreaData::Cooking,
            _ => AreaData::None,
        };
        (data, invalid)
    }

    pub fn from_uda(area: &str, uda: &Uda) -> (AreaData, Vec<Invalid>) {
        AreaData::from_values(area, |name| uda.get(name))
    }

    /// The value of `key` as editor text.
    pub fn get(&self, key: &str) -> Option<String> {
        let n = |v: &Option<u32>| v.map(|v| v.to_string());
        match (self, key) {
            (AreaData::Reading { author, .. }, "author") => author.clone(),
            (AreaData::Reading { page, .. }, "page") => n(page),
            (AreaData::Reading { pages_total, .. }, "pages_total") => n(pages_total),
            (AreaData::Reading { year, .. }, "released") => n(year),
            (AreaData::Reading { words_total, .. }, "words_total") => n(words_total),
            (AreaData::Reading { venue, .. }, "venue") => venue.clone(),
            (AreaData::Reading { doi, .. }, "doi") => doi.clone(),
            (AreaData::Reading { narrator, .. }, "narrator") => narrator.clone(),
            (AreaData::Reading { played, .. }, "played") => n(played),
            (AreaData::Reading { length, .. }, "length") => n(length),
            (AreaData::Reading { asin, .. }, "asin") => asin.clone(),
            (AreaData::Watching { year, .. }, "released") => n(year),
            (AreaData::Watching { runtime, .. }, "runtime") => n(runtime),
            (AreaData::Watching { director, .. }, "director") => director.clone(),
            (AreaData::Watching { genres, .. }, "genres") => genres.clone(),
            (AreaData::Watching { episode, .. }, "episode") => n(episode),
            (AreaData::Watching { episodes_total, .. }, "episodes_total") => n(episodes_total),
            (AreaData::Listening { artist, .. }, "artist") => artist.clone(),
            (AreaData::Listening { year, .. }, "released") => n(year),
            (AreaData::Listening { tracks, .. }, "tracks") => n(tracks),
            (AreaData::Listening { genres, .. }, "genres") => genres.clone(),
            (AreaData::Playing { developer, .. }, "developer") => developer.clone(),
            (AreaData::Playing { year, .. }, "released") => n(year),
            (AreaData::Playing { genres, .. }, "genres") => genres.clone(),
            (AreaData::Playing { platforms, .. }, "platforms") => platforms.clone(),
            (AreaData::Playing { played, .. }, "played") => n(played),
            (AreaData::Playing { length, .. }, "length") => n(length),
            (AreaData::Painting { medium, .. }, "medium") => medium.clone(),
            (AreaData::Painting { size, .. }, "size") => size.clone(),
            (AreaData::Painting { reference, .. }, "reference") => reference.clone(),
            (AreaData::Writing { note, .. }, "note") => note.clone(),
            (AreaData::Writing { words, .. }, "words") => n(words),
            (AreaData::Writing { words_target, .. }, "words_target") => n(words_target),
            _ => None,
        }
    }

    /// The short form for the items list's progress column, or `None` when nothing is set.
    /// Cooking's comes from its attempts instead, see `cooking_progress`.
    pub fn progress(&self) -> Option<String> {
        match self {
            // An audiobook: its position against its running time.
            AreaData::Reading {
                played,
                length: Some(l),
                ..
            } => Some(format!("{}/{}", tend::registry::position(played.unwrap_or(0)), tend::registry::minutes(*l))),
            AreaData::Reading {
                page, pages_total, ..
            } => match (page, pages_total) {
                (None, None) => None,
                (Some(p), None) => Some(format!("p. {p}")),
                (p, Some(t)) => Some(format!("p. {}/{t}", p.unwrap_or(0))),
            },
            AreaData::Watching { year, runtime, episode, episodes_total, .. } => match (episode, episodes_total) {
                (e, Some(t)) => Some(format!("ep. {}/{t}", e.unwrap_or(0))),
                (Some(e), None) => Some(format!("ep. {e}")),
                (None, None) => {
                    let parts: Vec<String> = [year.map(|y| y.to_string()), runtime.map(|m| format!("{m} min"))].into_iter().flatten().collect();
                    (!parts.is_empty()).then(|| parts.join(" · "))
                }
            },
            AreaData::Listening { artist, year, .. } => {
                let parts: Vec<String> = [artist.clone(), year.map(|y| y.to_string())].into_iter().flatten().collect();
                (!parts.is_empty()).then(|| parts.join(" · "))
            }
            AreaData::Playing { developer, year, played, length, .. } => match (played, length) {
                (p, Some(l)) => Some(format!("{}/~{}", tend::registry::minutes(p.unwrap_or(0)), tend::registry::minutes(*l))),
                (Some(p), None) => Some(format!("{} played", tend::registry::minutes(*p))),
                (None, None) => {
                    let parts: Vec<String> = [year.map(|y| y.to_string()), developer.clone()].into_iter().flatten().collect();
                    (!parts.is_empty()).then(|| parts.join(" · "))
                }
            },
            AreaData::Painting { medium, size, .. } => {
                let size = size.as_deref().map(times);
                match (medium.as_deref(), size) {
                    (None, None) => None,
                    (Some(m), None) => Some(m.to_string()),
                    (None, Some(s)) => Some(s),
                    (Some(m), Some(s)) => Some(format!("{m} · {s}")),
                }
            }
            AreaData::Writing {
                words,
                words_target,
                ..
            } => match (words, words_target) {
                (None, None) => None,
                (Some(w), None) => Some(format!("{} w", thousands(*w))),
                (w, Some(t)) => Some(format!("{}/{} w", thousands(w.unwrap_or(0)), thousands(*t))),
            },
            AreaData::Cooking | AreaData::None => None,
        }
    }
}

/// `40x50` as `40×50`: an `x` between two digits is a dimension.
fn times(size: &str) -> String {
    let chars: Vec<char> = size.chars().collect();
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let between_digits = i > 0
                && i + 1 < chars.len()
                && chars[i - 1].is_ascii_digit()
                && chars[i + 1].is_ascii_digit();
            if (c == 'x' || c == 'X') && between_digits {
                '×'
            } else {
                c
            }
        })
        .collect()
}

/// `3000` as `3,000`.
pub fn thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A dish's attempts: its finished chunks, and the day of the latest one.
pub fn attempts(rows: &[Row], dish: &str) -> (usize, Option<NaiveDate>) {
    rows.iter()
        .filter(|r| r.item.planning.parent.as_deref() == Some(dish))
        .filter_map(|r| r.item.planning.completed)
        .fold((0, None), |(n, last), day| (n + 1, last.max(Some(day))))
}

/// `3 attempts · Dec 20`, or `no attempts` for a dish not cooked yet.
pub fn cooking_progress(count: usize, last: Option<NaiveDate>) -> String {
    match (count, last) {
        (0, _) | (_, None) => "no attempts".into(),
        (1, Some(day)) => format!("1 attempt · {}", day.format("%b %d")),
        (n, Some(day)) => format!("{n} attempts · {}", day.format("%b %d")),
    }
}

/// The text `f` opens in `$EDITOR`.
pub fn editor_text(title: &str, area: &str, split: Option<tend::Split>, data: &AreaData) -> String {
    let mut out = format!(
        "# Fields for \"{title}\" ({area}). One `key: value` per line; an empty value clears it.\n\
         # Counts are whole numbers, and times (length, listened, played) are `11h42m`, `11:42` or\n\
         # minutes. Lines starting with # are ignored, and a key left out stays as it is. Exit the\n\
         # editor with an error (:cq in vim) to back out.\n"
    );
    for key in keys_for(area, split) {
        out.push_str(&format!(
            "{}: {}\n",
            key.name,
            data.get(key.name).map(|v| key.display(&v)).unwrap_or_default()
        ));
    }
    out
}

/// Why a saved fields file was refused. Nothing is written when there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    NoColon(usize),
    Unknown {
        line: usize,
        key: String,
    },
    Repeated {
        line: usize,
        key: String,
    },
    NotACount {
        line: usize,
        key: String,
        value: String,
    },
    NotATime {
        line: usize,
        key: String,
        value: String,
    },
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::NoColon(line) => write!(f, "line {line} has no `key: value`"),
            ParseError::Unknown { line, key } => {
                write!(f, "line {line}: `{key}` isn't a field here")
            }
            ParseError::Repeated { line, key } => write!(f, "line {line}: `{key}` appears twice"),
            ParseError::NotACount { line, key, value } => {
                write!(
                    f,
                    "line {line}: `{key}` needs a whole number, not `{value}`"
                )
            }
            ParseError::NotATime { line, key, value } => {
                write!(f, "line {line}: `{key}` needs a time (`11h42m`, `11:42` or minutes), not `{value}`")
            }
        }
    }
}

/// One field to write: its new value, or `None` to clear it.
pub type Change = (&'static str, Option<String>);

/// The changes in a saved fields file against `current`. Only keys whose value differs are
/// returned, in the area's key order. Times are stored as minutes.
pub fn parse(area: &str, split: Option<tend::Split>, current: &AreaData, text: &str) -> Result<Vec<Change>, ParseError> {
    let keys = keys_for(area, split);
    let mut seen: BTreeMap<&'static str, Option<String>> = BTreeMap::new();
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (k, v) = trimmed.split_once(':').ok_or(ParseError::NoColon(line))?;
        let (k, v) = (k.trim(), v.trim());
        let key =
            keys
                .iter()
                .find(|key| key.name == k)
                .ok_or_else(|| ParseError::Unknown {
                    line,
                    key: k.into(),
                })?;
        if key.kind == Kind::Count && !v.is_empty() && v.parse::<u32>().is_err() {
            return Err(ParseError::NotACount {
                line,
                key: k.into(),
                value: v.into(),
            });
        }
        let value = match (key.kind, v.is_empty()) {
            (_, true) => None,
            (Kind::Minutes, false) => Some(key.normalise(v).map_err(|_| ParseError::NotATime {
                line,
                key: k.into(),
                value: v.into(),
            })?),
            _ => Some(v.to_string()),
        };
        if seen.insert(key.name, value).is_some() {
            return Err(ParseError::Repeated {
                line,
                key: k.into(),
            });
        }
    }
    Ok(keys
        .iter()
        .filter_map(|key| {
            let new = seen.get(key.name)?;
            (*new != current.get(key.name)).then(|| (key.name, new.clone()))
        })
        .collect())
}

/// `current` with `changes` applied, for showing a save before Taskwarrior confirms it.
pub fn apply(area: &str, current: &AreaData, changes: &[Change]) -> AreaData {
    AreaData::from_values(area, |name| {
        match changes.iter().find(|(k, _)| *k == name) {
            Some((_, v)) => v.clone(),
            None => current.get(name),
        }
    })
    .0
}

/// `task modify` arguments for `changes`: `key:value`, or `key:` to clear. Each is one argv
/// token, so a value with spaces stays whole.
pub fn modify_args(changes: &[Change]) -> Vec<String> {
    changes
        .iter()
        .map(|(k, v)| format!("{k}:{}", v.as_deref().unwrap_or_default()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_shows_time_played_against_its_length() {
        let g = |played: Option<String>, length: Option<String>| AreaData::from_values("playing", |k| match k {
            "played" => played.clone(),
            "length" => length.clone(),
            "released" => Some("2020".into()),
            "developer" => Some("Supergiant Games".into()),
            _ => None,
        }).0;
        assert_eq!(g(Some("200".into()), Some("1320".into())).progress().as_deref(), Some("3h20m/~22h"));
        assert_eq!(g(Some("90".into()), None).progress().as_deref(), Some("1h30m played"));
        assert_eq!(g(None, None).progress().as_deref(), Some("2020 · Supergiant Games"));
        assert_eq!(g(None, None).get("developer").as_deref(), Some("Supergiant Games"));
    }

    #[test]
    fn an_audiobook_shows_hours_instead_of_pages() {
        let listen = Some(tend::Split::Listen);
        let names = |split| keys_for("reading", split).iter().map(|k| k.name).collect::<Vec<_>>();
        assert_eq!(names(listen), ["author", "narrator", "length", "played", "released", "asin"]);
        assert_eq!(names(Some(tend::Split::Pages)), ["author", "pages_total", "page", "words_total", "released", "venue", "doi"]);
        let (book, invalid) = AreaData::from_values("reading", |k| match k {
            "author" => Some("Andy Weir".into()),
            "narrator" => Some("Ray Porter".into()),
            "played" => Some("310".into()),
            "length" => Some("970".into()),
            _ => None,
        });
        assert!(invalid.is_empty());
        assert_eq!(book.progress().as_deref(), Some("5h10m/16h10m"));
        let text = editor_text("Project Hail Mary", "reading", listen, &book);
        assert!(text.contains("length: 16h10m\nplayed: 5h10m\n"), "{text}");
        assert!(!text.contains("pages_total"), "{text}");
        assert_eq!(parse("reading", listen, &book, &text), Ok(vec![]), "times read back as the minutes stored");
        let changes = parse("reading", listen, &book, &text.replace("played: 5h10m", "played: 6:00")).unwrap();
        assert_eq!(changes, vec![("played", Some("360".into()))]);
        assert!(matches!(parse("reading", listen, &book, "played: soon"), Err(ParseError::NotATime { line: 1, .. })));
        assert!(matches!(parse("reading", listen, &book, "page: 3"), Err(ParseError::Unknown { .. })), "a book's field isn't an audiobook's");
    }

    fn reading(page: Option<u32>, total: Option<u32>) -> AreaData {
        AreaData::Reading {
            words_total: None,
            author: None,
            page,
            pages_total: total,
            year: None,
            venue: None,
            doi: None,
            narrator: None,
            played: None,
            length: None,
            asin: None,
        }
    }

    #[test]
    fn watching_and_listening_show_episodes_or_facts() {
        let (w, _) = AreaData::from_values("watching", |k| match k {
            "released" => Some("1995".into()),
            "runtime" => Some("170".into()),
            _ => None,
        });
        assert_eq!(w.progress().as_deref(), Some("1995 · 170 min"));
        let (s, _) = AreaData::from_values("watching", |k| match k {
            "episode" => Some("3".into()),
            "episodes_total" => Some("10".into()),
            _ => None,
        });
        assert_eq!(s.progress().as_deref(), Some("ep. 3/10"));
        let (l, _) = AreaData::from_values("listening", |k| (k == "artist").then(|| "Radiohead".into()));
        assert_eq!(l.progress().as_deref(), Some("Radiohead"));
    }

    #[test]
    fn progress_renders_each_areas_short_form() {
        assert_eq!(
            reading(Some(142), Some(412)).progress().as_deref(),
            Some("p. 142/412")
        );
        assert_eq!(
            reading(None, Some(412)).progress().as_deref(),
            Some("p. 0/412")
        );
        assert_eq!(reading(Some(9), None).progress().as_deref(), Some("p. 9"));
        assert_eq!(reading(None, None).progress(), None);
        let writing = AreaData::Writing {
            note: None,
            words: Some(1240),
            words_target: Some(3000),
        };
        assert_eq!(writing.progress().as_deref(), Some("1,240/3,000 w"));
        let painting = AreaData::Painting {
            medium: Some("oil".into()),
            size: Some("40x50".into()),
            reference: None,
        };
        assert_eq!(painting.progress().as_deref(), Some("oil · 40×50"));
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        assert_eq!(cooking_progress(3, Some(day)), "3 attempts · Dec 20");
        assert_eq!(cooking_progress(1, Some(day)), "1 attempt · Dec 20");
        assert_eq!(cooking_progress(0, None), "no attempts");
    }

    #[test]
    fn uda_values_become_typed_fields_and_bad_counts_are_reported() {
        let uda = Uda {
            author: Some("Frank Herbert".into()),
            page: Some(12.5),
            pages_total: Some(412.0),
            ..Uda::default()
        };
        let (data, invalid) = AreaData::from_uda("reading", &uda);
        assert_eq!(
            data,
            AreaData::Reading {
                words_total: None,
                author: Some("Frank Herbert".into()),
                page: None,
                pages_total: Some(412),
                year: None,
                venue: None,
                doi: None,
                narrator: None,
                played: None,
                length: None,
                asin: None,
            }
        );
        assert_eq!(
            invalid,
            vec![Invalid {
                key: "page",
                value: "12.5".into()
            }]
        );
        assert_eq!(AreaData::from_uda("coding", &uda).0, AreaData::None);
    }

    #[test]
    fn the_editor_round_trips_and_returns_only_changes() {
        let current = AreaData::Reading {
            words_total: None,
            author: Some("Frank Herbert".into()),
            page: Some(12),
            pages_total: Some(412),
            year: None,
            venue: None,
            doi: None,
            narrator: None,
            played: None,
            length: None,
            asin: None,
        };
        let text = editor_text("Dune", "reading", Some(tend::Split::Pages), &current);
        assert_eq!(parse("reading", None, &current, &text), Ok(vec![]));
        let edited = text
            .replace("page: 12", "page: 142")
            .replace("author: Frank Herbert", "author:");
        let changes = parse("reading", None, &current, &edited).unwrap();
        assert_eq!(
            changes,
            vec![("author", None), ("page", Some("142".into()))]
        );
        assert_eq!(modify_args(&changes), vec!["author:", "page:142"]);
        assert_eq!(
            apply("reading", &current, &changes),
            AreaData::Reading {
                words_total: None,
                author: None,
                page: Some(142),
                pages_total: Some(412),
                year: None,
                venue: None,
                doi: None,
                narrator: None,
                played: None,
                length: None,
                asin: None,
            }
        );
    }

    #[test]
    fn a_bad_fields_file_is_refused_with_its_line() {
        let none = reading(None, None);
        assert_eq!(
            parse("reading", None, &none, "page: ten"),
            Err(ParseError::NotACount {
                line: 1,
                key: "page".into(),
                value: "ten".into()
            })
        );
        assert_eq!(
            parse("reading", None, &none, "# x\nmedium: oil"),
            Err(ParseError::Unknown {
                line: 2,
                key: "medium".into()
            })
        );
        assert_eq!(
            parse("reading", None, &none, "page: 1\npage: 2"),
            Err(ParseError::Repeated {
                line: 2,
                key: "page".into()
            })
        );
        assert_eq!(
            parse("reading", None, &none, "just words"),
            Err(ParseError::NoColon(1))
        );
        assert_eq!(
            parse("reading", None, &none, "author: A: B").unwrap(),
            vec![("author", Some("A: B".into()))]
        );
    }

    #[test]
    fn attempts_count_a_dishs_finished_chunks() {
        use crate::model::sample;
        let row = |url: &str, parent: Option<&str>, done: Option<u32>| {
            let mut item = sample(url);
            item.planning.parent = parent.map(Into::into);
            item.planning.completed = done.map(|d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap());
            Row {
                item,
                priority: None,
            }
        };
        let rows = vec![
            row("task:dish", None, None),
            row("task:a1", Some("task:dish"), Some(12)),
            row("task:a2", Some("task:dish"), Some(20)),
            row("task:a3", Some("task:dish"), None),
            row("task:other", Some("task:x"), Some(21)),
        ];
        assert_eq!(
            attempts(&rows, "task:dish"),
            (2, NaiveDate::from_ymd_opt(2026, 12, 20))
        );
    }
}
