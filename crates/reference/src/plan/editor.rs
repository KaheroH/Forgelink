//! Breaking an issue into chunks in `$EDITOR`.
//!
//! The file lists the issue's open chunks, one per line, and saving it turns the edits into
//! changes – the same idea as `git rebase -i`. A line looks like:
//!
//! ```text
//! [3f2a1b9c] write the migration ~2h @2026-12-16
//! ```
//!
//! `[3f2a1b9c]` is the first eight characters of the chunk's uuid; a line without one is a new
//! chunk. `~` is the estimate and `@` the do-date, and both are only read from the end of the
//! line, so a title with an `@` in it survives. Every `~` or `@` word in that trailing run has to
//! be valid, though: a typo like `~2x` is an error rather than part of the title. Dates are kept as typed and resolved later by
//! `task calc`, so `@fri`, `@eow` and `@today+3d` mean exactly what they mean to Taskwarrior.
//!
//! Removing an existing chunk's line deletes it. Saving a file with no chunk lines at all
//! changes nothing, which is how to back out.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate};
use tracing::{debug, trace};
use uuid::Uuid;

use crate::model::WorkItem;

/// A do-date as typed after `@`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DateSpec {
    /// `@2026-12-16`, which needs no resolving.
    Day(NaiveDate),
    /// Anything else, for `task calc` to resolve.
    Expr(String),
}

impl DateSpec {
    pub fn parse(raw: &str) -> DateSpec {
        raw.parse()
            .map_or_else(|_| DateSpec::Expr(raw.to_string()), DateSpec::Day)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewChunk {
    pub text: String,
    pub estimate: Option<Duration>,
    pub date: Option<DateSpec>,
}

/// What changed on an existing chunk. A `None` field is untouched; `Some(None)` clears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub uuid: Uuid,
    pub text: Option<String>,
    pub estimate: Option<Option<Duration>>,
    pub date: Option<Option<DateSpec>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub create: Vec<NewChunk>,
    pub edit: Vec<Edit>,
    pub delete: Vec<Uuid>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.create.is_empty() && self.edit.is_empty() && self.delete.is_empty()
    }
}

/// A line the file can't be read with. Shown back to the user in the file so they can fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineError {
    /// 1-based, as editors count.
    pub line: usize,
    pub message: String,
}

const ID_LEN: usize = 8;

fn short_id(uuid: Uuid) -> String {
    uuid.to_string()[..ID_LEN].to_string()
}

/// A chunk's Taskwarrior description: its text after the parent's reference, so Timewarrior –
/// which tags intervals with the description – says which issue the time went to.
pub fn chunk_description(parent_reference: &str, text: &str) -> String {
    format!("{parent_reference} {text}")
}

/// The text of a chunk, without the parent's reference in front. A chunk made by hand without
/// one comes back whole.
pub fn chunk_text<'a>(parent_reference: &str, description: &'a str) -> &'a str {
    description
        .strip_prefix(parent_reference)
        .and_then(|rest| rest.strip_prefix(' '))
        .unwrap_or(description)
}

/// `2h`, `1h30m`, `45m`.
pub fn format_estimate(estimate: Duration) -> String {
    let minutes = estimate.num_minutes().max(0);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h{m}m"),
    }
}

/// Read what follows `~`: hours and minutes in any mix (`2h`, `1h30m`, `90m`), or decimal hours
/// (`1.5h`). Zero is refused, since a chunk that takes no time isn't a chunk.
pub fn parse_estimate(raw: &str) -> Option<Duration> {
    let mut minutes = 0.0;
    let mut number = String::new();
    for c in raw.chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            'h' | 'm' => {
                let n: f64 = number.parse().ok()?;
                minutes += if c == 'h' { n * 60.0 } else { n };
                number.clear();
            }
            _ => return None,
        }
    }
    (number.is_empty() && minutes >= 1.0).then(|| Duration::minutes(minutes.round() as i64))
}

/// The file to hand to the editor for `parent`. `chunks` are its tasks, open and finished;
/// finished ones go in as comments, for context.
pub fn render(parent: &WorkItem, chunks: &[&WorkItem]) -> String {
    let mut out = format!(
        "# Break down {} – {}\n\
         #\n\
         # One chunk per line: the text, then optionally ~estimate and @do-date.\n\
         #   ~2h ~1h30m ~90m ~1.5h      estimate\n\
         #   @2026-12-18 @fri @today+3d do-date, in Taskwarrior's date syntax\n\
         # [id] lines are existing chunks: edit them in place, or remove the line to delete one.\n\
         # A line without an [id] adds a chunk. Saving with no chunk lines changes nothing.\n\
         \n",
        parent.reference, parent.title
    );
    let (done, open): (Vec<&&WorkItem>, Vec<&&WorkItem>) = chunks.iter().partition(|c| c.is_done());
    let mut open = open;
    open.sort_by_key(|c| (c.do_date().is_none(), c.do_date()));
    for chunk in open {
        let Some(uuid) = chunk.task_uuid() else {
            continue;
        };
        out.push_str(&format!(
            "[{}] {}",
            short_id(uuid),
            chunk_text(&parent.reference, &chunk.title)
        ));
        if let Some(estimate) = chunk.planning.estimate {
            out.push_str(&format!(" ~{}", format_estimate(estimate)));
        }
        if let Some(day) = chunk.planning.scheduled {
            out.push_str(&format!(" @{day}"));
        }
        out.push('\n');
    }
    if !done.is_empty() {
        out.push_str("\n# Done:\n");
        for chunk in done {
            out.push_str(&format!(
                "#   {}\n",
                chunk_text(&parent.reference, &chunk.title)
            ));
        }
    }
    out
}

/// One chunk line, as written.
#[derive(Debug, PartialEq)]
struct Line {
    number: usize,
    id: Option<String>,
    text: String,
    estimate: Option<Duration>,
    date: Option<DateSpec>,
}

fn parse_line(number: usize, raw: &str) -> Result<Line, LineError> {
    let fail = |message: String| LineError {
        line: number,
        message,
    };
    let mut rest = raw.trim();
    let id = match rest.strip_prefix('[') {
        Some(after) => {
            let (id, tail) = after
                .split_once(']')
                .ok_or_else(|| fail("an [id] that never closes".into()))?;
            rest = tail.trim_start();
            Some(id.trim().to_lowercase())
        }
        None => None,
    };
    let mut words: Vec<&str> = rest.split_whitespace().collect();
    let (mut estimate, mut date) = (None, None);
    while let Some(last) = words.last() {
        if let Some(raw) = last.strip_prefix('~') {
            if estimate.is_some() {
                return Err(fail("two ~estimates".into()));
            }
            estimate = Some(
                parse_estimate(raw)
                    .ok_or_else(|| fail(format!("~{raw} isn't an estimate like ~2h or ~90m")))?,
            );
        } else if let Some(raw) = last.strip_prefix('@') {
            if date.is_some() {
                return Err(fail("two @dates".into()));
            }
            if raw.is_empty() {
                return Err(fail("an @ with no date after it".into()));
            }
            date = Some(DateSpec::parse(raw));
        } else {
            break;
        }
        words.pop();
    }
    if words.is_empty() {
        return Err(fail("a chunk needs some text".into()));
    }
    Ok(Line {
        number,
        id,
        text: words.join(" "),
        estimate,
        date,
    })
}

/// Turn the saved file into changes against `chunks`, `parent`'s tasks as rendered. `None`
/// means the file had no chunk lines, so nothing should change. Every bad line is reported at
/// once, so they can all be fixed in one go. Texts come back without the parent's reference;
/// whoever writes them adds it with `chunk_description`.
pub fn read(
    parent: &WorkItem,
    chunks: &[&WorkItem],
    text: &str,
) -> Result<Option<Changes>, Vec<LineError>> {
    let mut lines = vec![];
    let mut errors = vec![];
    for (i, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match parse_line(i + 1, trimmed) {
            Ok(line) => lines.push(line),
            Err(e) => errors.push(e),
        }
    }
    if lines.is_empty() && errors.is_empty() {
        debug!("no chunk lines, so backing out without changes");
        return Ok(None);
    }

    let open: HashMap<String, &WorkItem> = chunks
        .iter()
        .filter(|c| !c.is_done())
        .filter_map(|c| Some((short_id(c.task_uuid()?), *c)))
        .collect();
    let mut seen = HashSet::new();
    let mut changes = Changes::default();
    for line in lines {
        let Some(id) = line.id else {
            trace!(line = line.number, text = %line.text, "no [id], so a new chunk");
            changes.create.push(NewChunk {
                text: line.text,
                estimate: line.estimate,
                date: line.date,
            });
            continue;
        };
        let Some(chunk) = open.get(&id) else {
            errors.push(LineError {
                line: line.number,
                message: format!("[{id}] isn't an open chunk of this item"),
            });
            continue;
        };
        if !seen.insert(id.clone()) {
            errors.push(LineError {
                line: line.number,
                message: format!("[{id}] is listed twice"),
            });
            continue;
        }
        let scheduled = chunk.planning.scheduled;
        let edit = Edit {
            uuid: chunk
                .task_uuid()
                .expect("only chunks with a uuid are listed"),
            text: (line.text != chunk_text(&parent.reference, &chunk.title)).then_some(line.text),
            estimate: (line.estimate != chunk.planning.estimate).then_some(line.estimate),
            date: match (&line.date, scheduled) {
                (Some(DateSpec::Day(day)), Some(old)) if *day == old => None,
                (None, None) => None,
                (date, _) => Some(date.clone()),
            },
        };
        if edit.text.is_some() || edit.estimate.is_some() || edit.date.is_some() {
            trace!(line = line.number, ?edit, "changed");
            changes.edit.push(edit);
        }
    }
    if !errors.is_empty() {
        debug!(
            errors = errors.len(),
            "the breakdown has lines that can't be read"
        );
        return Err(errors);
    }
    let mut removed: Vec<(&String, Uuid)> = open
        .iter()
        .filter(|(id, _)| !seen.contains(*id))
        .filter_map(|(id, c)| Some((id, c.task_uuid()?)))
        .collect();
    removed.sort();
    changes.delete = removed.into_iter().map(|(_, uuid)| uuid).collect();
    debug!(
        create = changes.create.len(),
        edit = changes.edit.len(),
        delete = changes.delete.len(),
        "read the breakdown"
    );
    Ok(Some(changes))
}

const ERRORS_HEADER: &str = "# Couldn't read these lines – fix them and save again:\n";

/// Put the errors at the top of the file, so a reopened editor shows what to fix.
pub fn with_errors(text: &str, errors: &[LineError]) -> String {
    let mut out = String::from(ERRORS_HEADER);
    for e in errors {
        out.push_str(&format!(
            "#   line {}: {}\n",
            e.line + errors.len() + 2,
            e.message
        ));
    }
    out.push_str("#\n");
    out.push_str(text);
    out
}

/// The file without the block `with_errors` put on top, so a second round of errors replaces
/// the first instead of stacking on it, and line numbers count from the user's own text.
pub fn without_errors(text: &str) -> &str {
    let Some(rest) = text.strip_prefix(ERRORS_HEADER) else {
        return text;
    };
    // The block ends at its lone `#` line.
    match rest.find("\n#\n") {
        Some(end) if rest[..end].lines().all(|l| l.starts_with("#   line ")) => &rest[end + 3..],
        _ => text,
    }
}

/// How a breakdown in the editor ended.
#[derive(Debug)]
pub enum Outcome {
    /// The editor exited with an error.
    Cancelled,
    /// The file was saved with no chunk lines.
    BackedOut,
    Apply(Changes),
}

/// Run a breakdown: `edit` shows the text in an editor and returns what was saved (`None` if
/// the editor failed). A file with mistakes goes back with them listed on top, as many times
/// as it takes to read cleanly or be backed out of.
pub fn session(
    parent: &WorkItem,
    chunks: &[&WorkItem],
    mut edit: impl FnMut(&str) -> anyhow::Result<Option<String>>,
) -> anyhow::Result<Outcome> {
    let mut text = render(parent, chunks);
    for attempt in 1.. {
        let Some(saved) = edit(&text)? else {
            return Ok(Outcome::Cancelled);
        };
        let saved = without_errors(&saved);
        match read(parent, chunks, saved) {
            Ok(None) => return Ok(Outcome::BackedOut),
            Ok(Some(changes)) => return Ok(Outcome::Apply(changes)),
            Err(errors) => {
                tracing::info!(
                    attempt,
                    errors = errors.len(),
                    "the breakdown has mistakes, reopening it"
                );
                text = with_errors(saved, &errors);
            }
        }
    }
    unreachable!("the loop only ends by returning")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ItemKind, TASK_URL, sample};

    const A: &str = "3f2a1b9c-0000-4000-8000-000000000001";
    const B: &str = "a1b2c3d4-0000-4000-8000-000000000002";

    fn parent() -> WorkItem {
        let mut item = sample("https://x/issues/12");
        item.kind = ItemKind::Issue;
        item.reference = "infra#12".into();
        item.title = "Move the queue".into();
        item
    }

    fn chunk(uuid: &str, title: &str) -> WorkItem {
        let mut item = sample(&format!("{TASK_URL}{uuid}"));
        item.kind = ItemKind::Task;
        item.title = title.into();
        item.planning.parent = Some("https://x/issues/12".into());
        item
    }

    fn chunks() -> Vec<WorkItem> {
        let mut a = chunk(A, "infra#12 write the migration");
        a.planning.estimate = Some(Duration::hours(2));
        a.planning.scheduled = Some("2026-12-16".parse().unwrap());
        let b = chunk(B, "docs");
        let mut done = chunk("ffffffff-0000-4000-8000-000000000003", "infra#12 spike");
        done.planning.completed = Some("2026-12-14".parse().unwrap());
        vec![a, b, done]
    }

    fn uuid(s: &str) -> Uuid {
        s.parse().unwrap()
    }

    fn read_edited(edit: impl Fn(String) -> String) -> Result<Option<Changes>, Vec<LineError>> {
        let chunks = chunks();
        let refs: Vec<&WorkItem> = chunks.iter().collect();
        read(&parent(), &refs, &edit(render(&parent(), &refs)))
    }

    #[test]
    fn a_session_reopens_until_the_file_reads_cleanly() {
        let mut shown = vec![];
        let mut saves = vec![Some("first ~2x\n".to_string()), None].into_iter();
        let outcome = session(&parent(), &[], |text| {
            shown.push(text.to_string());
            Ok(saves.next().unwrap())
        })
        .unwrap();
        assert!(matches!(outcome, Outcome::Cancelled));
        assert!(shown[1].starts_with(ERRORS_HEADER), "{}", shown[1]);

        let mut saves = vec!["a ~2x\n", "a ~2y\n", "a ~2h\n"].into_iter();
        let mut shown = vec![];
        let outcome = session(&parent(), &[], |text| {
            shown.push(text.to_string());
            // Edit what was shown, the way a person would: keep the header, fix the line.
            let fixed = saves.next().unwrap();
            Ok(Some(match text.find("a ~") {
                Some(at) => format!("{}{fixed}", &text[..at]),
                None => fixed.to_string(),
            }))
        })
        .unwrap();
        let Outcome::Apply(changes) = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(changes.create.len(), 1);
        assert_eq!(changes.create[0].estimate, Some(Duration::hours(2)));
        assert_eq!(shown.len(), 3);
        assert_eq!(shown[2].matches("Couldn't read").count(), 1, "{}", shown[2]);

        let outcome = session(&parent(), &[], |_| Ok(Some("# nothing\n".into()))).unwrap();
        assert!(matches!(outcome, Outcome::BackedOut));
    }

    #[test]
    fn a_second_round_of_errors_replaces_the_first() {
        let text = "[3f2a1b9c] write ~2x\nnew ~3q\n";
        let errors = |t: &str| read(&parent(), &[], t).unwrap_err();
        let once = with_errors(text, &errors(text));
        assert_eq!(without_errors(&once), text);
        let fixed_one = without_errors(&once).replace("~2x", "~2h");
        let twice = with_errors(&fixed_one, &errors(&fixed_one));
        assert_eq!(twice.matches("Couldn't read").count(), 1);
        assert!(twice.contains("line 5: "), "{twice}");
        assert_eq!(
            without_errors("# my own comment\nx\n"),
            "# my own comment\nx\n"
        );
    }

    #[test]
    fn renders_open_chunks_scheduled_first_and_done_ones_as_comments() {
        let chunks = chunks();
        let refs: Vec<&WorkItem> = chunks.iter().collect();
        let text = render(&parent(), &refs);
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(
            lines,
            [
                "",
                "[3f2a1b9c] write the migration ~2h @2026-12-16",
                "[a1b2c3d4] docs",
                ""
            ]
        );
        assert!(text.starts_with("# Break down infra#12 – Move the queue"));
        assert!(text.contains("#   spike\n"));
    }

    #[test]
    fn saving_it_unchanged_changes_nothing() {
        assert_eq!(read_edited(|t| t), Ok(Some(Changes::default())));
    }

    #[test]
    fn edits_new_lines_and_removals_become_changes() {
        let changes = read_edited(|t| {
            t.replace(
                "[3f2a1b9c] write the migration ~2h @2026-12-16",
                "[3f2a1b9c] write and test the migration ~90m @fri",
            )
            .replace("[a1b2c3d4] docs\n", "")
                + "email the team about it ~15m @2026-12-17\nfollow up\n"
        })
        .unwrap()
        .unwrap();
        assert_eq!(
            changes.edit,
            [Edit {
                uuid: uuid(A),
                text: Some("write and test the migration".into()),
                estimate: Some(Some(Duration::minutes(90))),
                date: Some(Some(DateSpec::Expr("fri".into()))),
            }]
        );
        assert_eq!(changes.delete, [uuid(B)]);
        assert_eq!(
            changes.create,
            [
                NewChunk {
                    text: "email the team about it".into(),
                    estimate: Some(Duration::minutes(15)),
                    date: Some(DateSpec::Day("2026-12-17".parse().unwrap())),
                },
                NewChunk {
                    text: "follow up".into(),
                    estimate: None,
                    date: None,
                },
            ]
        );
    }

    #[test]
    fn a_new_date_on_an_existing_chunk_is_an_edit() {
        let changes = read_edited(|t| t.replace("@2026-12-16", "@2026-12-18"))
            .unwrap()
            .unwrap();
        assert_eq!(
            changes.edit,
            [Edit {
                uuid: uuid(A),
                text: None,
                estimate: None,
                date: Some(Some(DateSpec::Day("2026-12-18".parse().unwrap()))),
            }]
        );
    }

    #[test]
    fn dropping_a_token_clears_it() {
        let changes = read_edited(|t| t.replace(" ~2h @2026-12-16", ""))
            .unwrap()
            .unwrap();
        assert_eq!(
            changes.edit,
            [Edit {
                uuid: uuid(A),
                text: None,
                estimate: Some(None),
                date: Some(None),
            }]
        );
    }

    #[test]
    fn a_file_without_chunk_lines_backs_out() {
        let backed_out = read_edited(|t| {
            t.lines()
                .filter(|l| l.starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n")
        });
        assert_eq!(backed_out, Ok(None));
    }

    #[test]
    fn tokens_only_count_at_the_end_of_a_line() {
        let changes = read_edited(|t| t + "ping @alice about ~things today ~30m\n")
            .unwrap()
            .unwrap();
        assert_eq!(changes.create[0].text, "ping @alice about ~things today");
        assert_eq!(changes.create[0].estimate, Some(Duration::minutes(30)));
    }

    #[test]
    fn every_bad_line_is_reported() {
        let errors = read_edited(|t| {
            t + "[deadbeef] not mine\n[3f2a1b9c] again\n~2h\nbad ~2x\ntwo ~1h ~2h\n[a1b2 oops\n"
        })
        .unwrap_err();
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "a chunk needs some text",
                "~2x isn't an estimate like ~2h or ~90m",
                "two ~estimates",
                "an [id] that never closes",
                "[deadbeef] isn't an open chunk of this item",
                "[3f2a1b9c] is listed twice",
            ]
        );
        assert!(
            errors.iter().all(|e| e.line > 9),
            "line numbers point into the file"
        );
    }

    #[test]
    fn the_parent_reference_is_hidden_in_the_file_and_kept_in_taskwarrior() {
        assert_eq!(chunk_description("infra#12", "docs"), "infra#12 docs");
        assert_eq!(chunk_text("infra#12", "infra#12 docs"), "docs");
        assert_eq!(
            chunk_text("infra#12", "docs"),
            "docs",
            "made by hand, no prefix"
        );
        assert_eq!(
            chunk_text("infra#1", "infra#12 docs"),
            "infra#12 docs",
            "not a prefix of a longer ref"
        );
        // `B` was made by hand without the prefix and `A` with it; both read back unchanged.
        assert_eq!(read_edited(|t| t), Ok(Some(Changes::default())));
    }

    #[test]
    fn estimates_read_and_write_back() {
        assert_eq!(parse_estimate("2h"), Some(Duration::hours(2)));
        assert_eq!(parse_estimate("1h30m"), Some(Duration::minutes(90)));
        assert_eq!(parse_estimate("90m"), Some(Duration::minutes(90)));
        assert_eq!(parse_estimate("1.5h"), Some(Duration::minutes(90)));
        for bad in ["", "2", "h", "0m", "2x", "1h30"] {
            assert_eq!(parse_estimate(bad), None, "{bad:?}");
        }
        for minutes in [15, 60, 90, 150] {
            let d = Duration::minutes(minutes);
            assert_eq!(parse_estimate(&format_estimate(d)), Some(d));
        }
    }

    #[test]
    fn errors_go_on_top_with_shifted_line_numbers() {
        let errors = [LineError {
            line: 3,
            message: "two @dates".into(),
        }];
        let text = with_errors("a\nb\nc @x @y\n", &errors);
        assert_eq!(
            text.lines().nth(5),
            Some("c @x @y"),
            "line 6, as the editor counts"
        );
        assert!(text.contains("line 6: two @dates"));
    }
}
