//! What an agent needs to know that goes on in the place of another one.

use std::collections::VecDeque;
use std::fmt::Write as _;

use crate::agent::AgentKind;
use crate::transcript::{Record, shortened};

/// Turns that are told at most, the first one not counted.
const TURNS: usize = 12;
/// What was said since the last request may not be finished, so more of it is told.
const LAST_WORDS: usize = 5;
/// A command line must hold it: Linux takes 128 KiB in one argument.
const MOST: usize = 24_000;
/// For a conversation that begins with a handover, this has the request at the start of everything.
const FIRST: usize = 6000;
const EACH: usize = 3000;

#[derive(Debug, Default, PartialEq, Eq)]
struct Turn {
    asked: String,
    said: VecDeque<(Option<String>, String)>,
}

/// The part of a conversation that is worth telling.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Talk {
    first: Option<String>,
    turns: VecDeque<Turn>,
}

impl Talk {
    pub fn add(&mut self, entry: Record) {
        match entry {
            Record::Asked(asked) => {
                if let Some(last) = self.turns.back_mut() {
                    // Its last words are the answer.
                    let surplus = last.said.len().saturating_sub(1);
                    last.said.drain(..surplus);
                }
                if self.first.is_none() {
                    self.first = Some(asked.clone());
                }
                self.turns.push_back(Turn { asked, said: VecDeque::new() });
                if self.turns.len() > TURNS {
                    self.turns.pop_front();
                }
            }
            Record::Said { id, text } => {
                let Some(turn) = self.turns.back_mut() else { return };
                match turn.said.back_mut().filter(|(last, _)| id.is_some() && *last == id) {
                    Some(last) => last.1 = text,
                    None => turn.said.push_back((id, text)),
                }
                if turn.said.len() > LAST_WORDS {
                    turn.said.pop_front();
                }
            }
            Record::Spent(_) | Record::Opened => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    /// The first prompt of an agent that takes over from one of another kind. `more` is what the user adds.
    pub fn brief(&self, from: AgentKind, more: Option<&str>) -> String {
        let mut latest = VecDeque::new();
        let mut left = MOST - FIRST;
        let parts = self.turns.iter().rev().flat_map(|turn| {
            let said = turn.said.iter().rev().map(|(_, text)| (from.label(), text.as_str()));
            said.chain([("User", turn.asked.as_str())])
        });
        for (who, text) in parts {
            let part = format!("### {who}\n\n{}\n\n", shortened(text, EACH));
            // Without the ones in between the older ones could be misunderstood.
            let Some(rest) = left.checked_sub(part.chars().count()) else { break };
            left = rest;
            latest.push_front(part);
        }
        let first = self.first.as_deref().map(|first| shortened(first, FIRST)).unwrap_or_default();
        let latest: String = latest.into_iter().collect();
        let own = format!("## The request it began with\n\n{first}\n\n## The latest messages\n\n{latest}");
        introduced(from, "What was said is below, long messages without their middle.", &own, more)
    }
}

/// For an agent whose conversation cannot be read.
pub fn brief_of_screen(from: AgentKind, screen: &str, more: Option<&str>) -> String {
    let screen = screen.trim_end();
    let count = screen.chars().count();
    let end: String = screen.chars().skip(count.saturating_sub(MOST / 2)).collect();
    let how = "Its conversation could not be read, so the end of its terminal is below.";
    introduced(from, how, &format!("## Its terminal\n\n{end}\n"), more)
}

fn introduced(from: AgentKind, how: &str, body: &str, more: Option<&str>) -> String {
    let from = from.label();
    let mut text = format!(
        "[killerwhale] You take over from {from} in the middle of its work, in the same folder. {how} The files are as \
         it left them: look at their state first, for example with git status and git diff. Then go on with what was \
         asked last. When that is done already, say so and wait.\n\n{body}"
    );
    if let Some(more) = more.map(str::trim).filter(|more| !more.is_empty()) {
        // Writing to a string does not fail.
        let _ = write!(text, "\n## What the user adds now\n\n{more}\n");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(text: &str) -> Record {
        Record::Asked(text.into())
    }

    fn said(id: Option<&str>, text: &str) -> Record {
        Record::Said { id: id.map(str::to_owned), text: text.into() }
    }

    fn talk(records: impl IntoIterator<Item = Record>) -> Talk {
        let mut talk = Talk::default();
        records.into_iter().for_each(|record| talk.add(record));
        talk
    }

    #[test]
    fn given_screen_that_ends_with_blank_space_when_handing_it_over_then_its_text_is_there() {
        // Given
        let screen = format!("the last words{}", "\n".repeat(MOST));

        // When
        let brief = brief_of_screen(AgentKind::Claude, &screen, None);

        // Then
        assert!(brief.contains("## Its terminal\n\nthe last words\n"), "{brief}");
    }

    #[test]
    fn given_talk_with_several_turns_when_handing_it_over_then_old_steps_are_left_out_and_the_last_ones_are_not() {
        // Given
        let talk = talk([
            asked("build a shop"),
            said(None, "I look around"),
            said(None, "It is built"),
            asked("now the basket"),
            said(None, "I read the basket"),
            said(None, "The tests fail"),
        ]);

        // When
        let brief = talk.brief(AgentKind::Claude, Some("Be quick"));

        // Then
        let latest = brief.split_once("## The latest messages\n\n").unwrap().1;
        assert_eq!(
            latest,
            "### User\n\nbuild a shop\n\n### Claude Code\n\nIt is built\n\n### User\n\nnow the basket\n\n### Claude \
             Code\n\nI read the basket\n\n### Claude Code\n\nThe tests fail\n\n\n## What the user adds now\n\nBe quick\n"
        );
        assert!(brief.starts_with("[killerwhale] You take over from Claude Code"));
    }

    #[test]
    fn given_long_talk_when_handing_it_over_then_it_fits_and_has_the_first_request_and_the_newest_words() {
        // Given
        let turns = (0..200).flat_map(|at| [asked(&format!("request {at} ")), said(None, &"\u{ac00}".repeat(9000))]);

        // When
        let brief = talk(turns).brief(AgentKind::Codex, None);

        // Then
        assert!(brief.contains("## The request it began with\n\nrequest 0 "), "{}", &brief[..600]);
        assert!(brief.contains("request 199 ") && !brief.contains("request 150 "));
        assert!(brief.chars().count() < 26_000 && brief.len() < 100_000, "{}", brief.len());
    }

    #[test]
    fn given_answer_that_was_written_down_while_it_grew_when_handing_it_over_then_it_is_there_once() {
        // Given
        let talk = talk([asked("a"), said(Some("1"), "It"), said(Some("1"), "It works")]);

        // When
        let brief = talk.brief(AgentKind::Gemini, None);

        // Then
        assert!(brief.ends_with("### User\n\na\n\n### Gemini\n\nIt works\n\n"), "{brief}");
    }
}
