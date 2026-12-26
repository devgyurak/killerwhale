//! A file that is being edited, and what others do to it meanwhile. Decides when the text may be replaced or written, so
//! that neither what the user typed nor what an agent wrote is lost without a question.

use crate::text::{Document, Form};
use crate::ui::Draft;

/// What was found in the place of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnDisk {
    Text(Box<Document>),
    /// Something that is no text any more, or too much of it.
    Unreadable(&'static str),
    Missing,
}

/// What the user has to know about the file on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    None,
    /// Somebody else wrote this while there was text that is not saved.
    Changed(Box<Document>),
    Unreadable(&'static str),
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Next {
    Nothing,
    /// The editor has to show the text of the file.
    Show,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveBy {
    User,
    /// Nobody asked for it, so it never brings back a file that somebody has deleted.
    Itself,
    /// The user has seen that the file is newer, and wants their text all the same.
    Force,
}

/// Which file a text may replace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permit {
    /// Only one with this content. None replaces any.
    pub over: Option<u64>,
    pub may_create: bool,
}

/// The version of the file that the text in the editor began with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Buffer {
    /// None after a restart, until the file was read again: only what was typed is kept.
    text: Option<String>,
    pub form: Form,
    stamp: u64,
    /// Writing the text would destroy what could not be shown.
    pub is_lossy: bool,
    pub news: News,
}

impl Buffer {
    pub fn new(document: Document) -> Self {
        let Document { text, form, stamp, is_lossy } = document;
        Self { text: Some(text), form, stamp, is_lossy, news: News::None }
    }

    /// Text from before the application was closed.
    pub fn restored(draft: &Draft) -> Self {
        Self { text: None, form: draft.form, stamp: draft.over, is_lossy: false, news: News::None }
    }

    /// The text of the file, as far as it is known.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    pub fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Is there something to save? `is_text` compares with what is in the editor.
    pub fn is_dirty(&self, is_text: impl Fn(&str) -> bool) -> bool {
        !self.text.as_deref().is_some_and(is_text)
    }

    /// Somebody has looked at the file.
    pub fn hear(&mut self, found: OnDisk, is_text: impl Fn(&str) -> bool) -> Next {
        let document = match found {
            OnDisk::Text(document) => *document,
            OnDisk::Unreadable(why) => {
                self.news = News::Unreadable(why);
                return Next::Nothing;
            }
            OnDisk::Missing => {
                self.news = News::Gone;
                return Next::Nothing;
            }
        };
        if document.stamp == self.stamp || is_text(&document.text) {
            *self = Self::new(document);
            return Next::Nothing;
        }
        if self.is_dirty(is_text) {
            self.news = News::Changed(Box::new(document));
            return Next::Nothing;
        }
        *self = Self::new(document);
        Next::Show
    }

    /// None when it must not be written.
    pub fn permit(&self, by: SaveBy) -> Option<Permit> {
        let over = Some(self.stamp);
        match by {
            SaveBy::Force => Some(Permit { over: None, may_create: true }),
            _ if self.is_lossy => None,
            SaveBy::User => Some(Permit { over, may_create: true }),
            SaveBy::Itself => (self.news == News::None).then_some(Permit { over, may_create: false }),
        }
    }

    /// This text is in the file now. More may have been typed since.
    pub fn saved(&mut self, text: String, stamp: u64) {
        *self = Self { text: Some(text), stamp, form: self.form, is_lossy: false, news: News::None };
    }

    /// The user keeps their text, having seen what is on the disk. The next save replaces that and nothing newer.
    pub fn keep_mine(&mut self) {
        if let News::Changed(document) = std::mem::replace(&mut self.news, News::None) {
            *self = Self { is_lossy: false, ..Self::new(*document) };
        }
    }

    /// The user wants what is on the disk.
    pub fn take_theirs(&mut self) -> Next {
        match std::mem::replace(&mut self.news, News::None) {
            News::Changed(document) => {
                *self = Self::new(*document);
                Next::Show
            }
            other => {
                self.news = other;
                Next::Nothing
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::path::FileName;

    fn document(text: &str) -> Document {
        Document::read(text.as_bytes()).unwrap()
    }

    fn found(text: &str) -> OnDisk {
        OnDisk::Text(Box::new(document(text)))
    }

    #[rstest]
    #[case::nobody_wrote("one", "one", found("one"), Next::Nothing, News::None)]
    #[case::changed_while_nothing_was_typed("one", "one", found("two"), Next::Show, News::None)]
    #[case::changed_while_typing("one", "mine", found("two"), Next::Nothing, News::Changed(Box::new(document("two"))))]
    #[case::changed_to_what_was_typed("one", "mine", found("mine"), Next::Nothing, News::None)]
    #[case::deleted("one", "one", OnDisk::Missing, Next::Nothing, News::Gone)]
    #[case::deleted_while_typing("one", "mine", OnDisk::Missing, Next::Nothing, News::Gone)]
    #[case::no_text_any_more("one", "mine", OnDisk::Unreadable("x"), Next::Nothing, News::Unreadable("x"))]
    fn given_open_file_when_somebody_looks_at_the_disk_then_only_untouched_text_is_replaced(
        #[case] file: &str,
        #[case] editor: &str,
        #[case] on_disk: OnDisk,
        #[case] next: Next,
        #[case] news: News,
    ) {
        // Given
        let mut buffer = Buffer::new(document(file));

        // When
        let heard = buffer.hear(on_disk, |text| text == editor);

        // Then
        assert_eq!((heard, buffer.news), (next, news));
    }

    #[test]
    fn given_deleted_file_when_it_comes_back_then_the_news_is_over() {
        // Given
        let mut buffer = Buffer::new(document("one"));
        let _ = buffer.hear(OnDisk::Missing, |text| text == "mine");

        // When
        let next = buffer.hear(found("one"), |text| text == "mine");

        // Then
        assert_eq!((next, &buffer.news), (Next::Nothing, &News::None));
        assert!(buffer.is_dirty(|text| text == "mine"));
    }

    #[rstest]
    #[case::same_file("one", News::None)]
    #[case::other_file("two", News::Changed(Box::new(document("two"))))]
    fn given_draft_from_before_a_restart_when_reading_the_file_then_a_newer_one_is_noticed(
        #[case] on_disk: &str,
        #[case] news: News,
    ) {
        // Given
        let path = FileName("a".into());
        let draft = Draft { path, text: "mine".into(), form: Form::default(), over: document("one").stamp };
        let mut buffer = Buffer::restored(&draft);
        let was_dirty = buffer.is_dirty(|text| text == "mine");

        // When
        let next = buffer.hear(found(on_disk), |text| text == "mine");

        // Then
        assert_eq!((was_dirty, next, &buffer.news), (true, Next::Nothing, &news));
        assert!(buffer.is_dirty(|text| text == "mine"));
    }

    #[rstest]
    #[case::user(SaveBy::User, OnDisk::Missing, Some((true, true)))]
    #[case::itself(SaveBy::Itself, found("one"), Some((true, false)))]
    #[case::itself_after_a_deletion(SaveBy::Itself, OnDisk::Missing, None)]
    #[case::itself_after_a_change(SaveBy::Itself, found("two"), None)]
    #[case::user_after_a_change(SaveBy::User, found("two"), Some((true, true)))]
    #[case::forced(SaveBy::Force, found("two"), Some((false, true)))]
    fn given_text_to_save_when_asking_then_it_replaces_only_what_the_user_has_seen(
        #[case] by: SaveBy,
        #[case] on_disk: OnDisk,
        #[case] expected: Option<(bool, bool)>,
    ) {
        // Given
        let mut buffer = Buffer::new(document("one"));
        let _ = buffer.hear(on_disk, |text| text == "mine");

        // When
        let permit = buffer.permit(by);

        // Then
        let first = document("one").stamp;
        assert_eq!(permit.map(|permit| (permit.over == Some(first), permit.may_create)), expected);
    }

    #[test]
    fn given_bytes_that_are_no_text_when_saving_then_only_the_user_can_insist() {
        // Given
        let buffer = Buffer::new(Document::read(b"a\xffb").unwrap());

        // When
        let permits = [SaveBy::User, SaveBy::Itself, SaveBy::Force].map(|by| buffer.permit(by).is_some());

        // Then
        assert_eq!(permits, [false, false, true]);
    }

    #[test]
    fn given_newer_file_when_keeping_the_own_text_then_the_next_save_replaces_that_version_only() {
        // Given
        let mut buffer = Buffer::new(document("one"));
        let _ = buffer.hear(found("two"), |text| text == "mine");

        // When
        buffer.keep_mine();

        // Then
        assert_eq!(buffer.permit(SaveBy::User).unwrap().over, Some(document("two").stamp));
        assert_eq!((&buffer.news, buffer.is_dirty(|text| text == "mine")), (&News::None, true));
    }

    #[test]
    fn given_newer_file_when_taking_it_then_there_is_nothing_to_save() {
        // Given
        let mut buffer = Buffer::new(document("one"));
        let _ = buffer.hear(found("two"), |text| text == "mine");

        // When
        let next = buffer.take_theirs();

        // Then
        assert_eq!((next, buffer.text()), (Next::Show, Some("two")));
        assert_eq!((&buffer.news, buffer.is_dirty(|text| text == "two")), (&News::None, false));
    }

    #[test]
    fn given_saved_text_when_more_was_typed_meanwhile_then_that_is_still_to_be_saved() {
        // Given
        let mut buffer = Buffer::new(document("one"));

        // When
        buffer.saved("mine".into(), document("mine").stamp);

        // Then
        assert!(buffer.is_dirty(|text| text == "mine and more"));
        assert!(!buffer.is_dirty(|text| text == "mine"));
    }
}
