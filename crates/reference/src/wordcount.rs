//! Word counts for writing notes in the vault: body prose only.
//!
//! Skipped: YAML frontmatter, code blocks, footnote definitions (and the `[^1]` markers),
//! images and embeds, raw HTML, and link targets. Counted: paragraphs, headings, list items,
//! table cells, callout text (but not the `[!Note]` marker), inline code, link text, and a
//! wikilink's alias, or its target when it has no alias, since that's the text that shows.
//!
//! A word is a whitespace-separated run with at least one letter or digit in it, so an en dash
//! standing between spaces isn't one.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use tracing::instrument;

/// Words of body prose in `markdown`.
pub fn count(markdown: &str) -> u32 {
    let options = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_WIKILINKS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let mut text = String::new();
    // How many skipped containers we're inside; text only counts at zero.
    let mut skip = 0usize;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(tag) => {
                if skipped(&tag) {
                    skip += 1;
                } else if block(&tag) {
                    text.push(' ');
                }
            }
            Event::End(end) => {
                if skipped_end(&end) {
                    skip = skip.saturating_sub(1);
                } else if block_end(&end) {
                    text.push(' ');
                }
            }
            Event::Text(t) | Event::Code(t) if skip == 0 => text.push_str(&t),
            Event::SoftBreak | Event::HardBreak if skip == 0 => text.push(' '),
            _ => {}
        }
    }
    text.split_whitespace()
        .filter(|w| !callout_marker(w))
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .count() as u32
}

fn skipped(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::CodeBlock(_)
            | Tag::MetadataBlock(_)
            | Tag::FootnoteDefinition(_)
            | Tag::Image { .. }
            | Tag::HtmlBlock
    )
}

fn skipped_end(end: &TagEnd) -> bool {
    matches!(
        end,
        TagEnd::CodeBlock
            | TagEnd::MetadataBlock(_)
            | TagEnd::FootnoteDefinition
            | TagEnd::Image
            | TagEnd::HtmlBlock
    )
}

fn block(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::Paragraph
            | Tag::Heading { .. }
            | Tag::BlockQuote(_)
            | Tag::Item
            | Tag::TableCell
            | Tag::List(_)
    )
}

fn block_end(end: &TagEnd) -> bool {
    matches!(
        end,
        TagEnd::Paragraph
            | TagEnd::Heading(_)
            | TagEnd::BlockQuote(_)
            | TagEnd::Item
            | TagEnd::TableCell
            | TagEnd::List(_)
    )
}

/// An Obsidian callout marker such as `[!Question]`, `[!note]-` or `[!tip]+`. GFM's five kinds
/// are removed by the parser; Obsidian's others arrive as text.
fn callout_marker(word: &str) -> bool {
    let word = word.trim_end_matches(['+', '-']);
    word.strip_prefix("[!")
        .and_then(|w| w.strip_suffix(']'))
        .is_some_and(|kind| {
            !kind.is_empty()
                && kind
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        })
}

/// Where a task's `note` points: relative to the vault, unless it's absolute.
pub fn resolve(vault: &Path, note: &str) -> PathBuf {
    let note = Path::new(note);
    if note.is_absolute() {
        note.to_path_buf()
    } else {
        vault.join(note)
    }
}

/// Read and count one note. Its span names the vault as a peer, so the flow view draws the
/// edge out to it.
#[instrument(name = "vault_read", level = "debug", fields(peer = "vault", path = %path.display()), ret, err)]
pub fn count_file(path: &Path) -> Result<u32> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(count(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_prose_counts_every_word() {
        assert_eq!(count("One two three.\n\nFour five – six."), 6);
    }

    #[test]
    fn frontmatter_is_skipped() {
        assert_eq!(
            count("---\ntags:\n  - a_b\ntitle: Not words here\n---\nOnly these three."),
            3
        );
    }

    #[test]
    fn code_blocks_are_skipped_but_inline_code_counts() {
        assert_eq!(
            count(
                "Run `cargo test` now.\n\n```sh\necho not counted at all\n```\n\n    indented code too\n"
            ),
            4
        );
    }

    #[test]
    fn footnote_definitions_and_markers_are_skipped() {
        assert_eq!(
            count("A claim here.[^1]\n\n[^1]: A long side fact that does not count.\n"),
            3
        );
    }

    #[test]
    fn link_text_counts_and_targets_dont() {
        assert_eq!(
            count("See [the docs](https://example.com/a/b/c) please."),
            4
        );
        assert_eq!(count("Similar to [[Concurrency is not parallelism]]."), 6);
        assert_eq!(
            count("Similar to [[Concurrency is not parallelism|that note]]."),
            4
        );
    }

    #[test]
    fn images_and_html_are_skipped() {
        assert_eq!(
            count("Before ![alt words here](x.png) after.\n\n<div>html block words</div>\n"),
            2
        );
    }

    #[test]
    fn headings_and_callout_text_count_without_the_marker() {
        assert_eq!(
            count(
                "# A heading\n\n> [!Question] Why does it persist?\n> Because the worker never releases it.\n"
            ),
            12
        );
        assert_eq!(count("> [!NOTE]\n> GFM kind.\n"), 2);
        assert_eq!(count("> [!tip]- Folded callout\n"), 2);
    }

    #[test]
    fn a_note_with_every_element_adds_up() {
        let note = "---\ntags: [x]\n---\n# Title words\n\nBody has five words here.[^n]\n\n```\nskip me\n```\n\n- item one\n- [[target|alias]]\n\n| a b | c |\n|---|---|\n| d | e f |\n\n[^n]: skipped footnote\n";
        // Title words (2) + Body has five words here. (5) + item one (2) + alias (1)
        // + table: a b, c, d, e f (6)
        assert_eq!(count(note), 16);
    }

    #[test]
    fn notes_resolve_against_the_vault_unless_absolute() {
        let vault = Path::new("/v");
        assert_eq!(
            resolve(vault, "Projects/x.md"),
            Path::new("/v/Projects/x.md")
        );
        assert_eq!(resolve(vault, "/abs/y.md"), Path::new("/abs/y.md"));
    }
}
