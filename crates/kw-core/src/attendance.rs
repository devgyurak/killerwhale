//! What the user is told when they come back, and what they have looked at since then.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use crate::absence::{Event, LookedAt, Presence, Sign, Subject};
use crate::id::WorkspaceId;
use crate::project::Millis;

/// The user was away, and is there again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Homecoming {
    since: Millis,
    back: Millis,
    /// GitHub is asked only while the user is there, so what it tells the first time has happened before.
    heard: BTreeMap<WorkspaceId, Millis>,
}

impl Homecoming {
    fn is_about(&self, event: &Event) -> bool {
        let is_late = || self.heard.get(&event.workspace).is_none_or(|heard| event.at <= *heard);
        event.at <= self.back || (matches!(event.subject, Subject::Pull(_)) && is_late())
    }
}

/// The user at their window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attendance {
    presence: Presence,
    home: Option<Homecoming>,
    /// Of the worktree that was in the window when the user came back. It stays until they open it by themselves. The daemon
    /// hears of it only then, so that it is still told when the window ends before.
    kept: Vec<Event>,
    /// What they have looked at without opening the worktree it belongs to.
    known: Vec<Event>,
    /// Until when they have looked at each worktree.
    seen: BTreeMap<WorkspaceId, Millis>,
}

impl Attendance {
    /// `last_input` is from before the window was started. Says whether the user comes back with that.
    pub fn resume(&mut self, last_input: Option<Millis>, now: Millis) -> bool {
        let since = self.presence.resume(last_input, now);
        self.come_home(since, now)
    }

    pub fn last_input(&self) -> Option<Millis> {
        self.presence.last_input()
    }

    pub fn is_there(&self, now: Millis) -> bool {
        self.presence.is_there(now)
    }

    /// Says whether the user comes back with that.
    pub fn note(&mut self, sign: Sign, now: Millis) -> bool {
        let since = self.presence.note(sign, now);
        self.forget_later_than(now);
        self.come_home(since, now)
    }

    /// The clock was set back since then, and that says nothing about what happens from now on.
    fn forget_later_than(&mut self, now: Millis) {
        self.seen.retain(|_, seen| *seen <= now);
    }

    fn come_home(&mut self, since: Option<Millis>, now: Millis) -> bool {
        let Some(since) = since else { return false };
        self.home = Some(Homecoming { since, back: now, heard: BTreeMap::new() });
        true
    }

    /// How long the user was away, as long as they want to be told.
    pub fn time_away(&self) -> Option<Millis> {
        self.home.as_ref().map(|home| home.back.saturating_sub(home.since))
    }

    /// When the user came back, as long as they want to be told.
    pub fn back(&self) -> Option<Millis> {
        self.home.as_ref().map(|home| home.back)
    }

    fn is_unseen(&self, event: &Event) -> bool {
        self.seen.get(&event.workspace).is_none_or(|seen| event.at > *seen) && !self.known.contains(event)
    }

    /// The user does something with a worktree before them. Gives what the daemon has to hear of: only what is there, because
    /// something from the absence may be told only later.
    pub fn look(&mut self, workspace: &WorkspaceId, events: &[Event], until: Millis) -> Option<LookedAt> {
        // An answered question, and a check that has passed since then, are no news any more.
        self.kept.retain(|event| events.contains(event));
        self.known.retain(|event| events.contains(event));
        let is_new = |event: &&Event| {
            let is_own = event.workspace == *workspace && event.at <= until;
            is_own && self.is_unseen(event) && !self.kept.contains(event)
        };
        let is_told = |event: &Event| self.home.as_ref().is_some_and(|home| home.is_about(event));
        let (kept, over): (Vec<_>, Vec<_>) = events.iter().filter(is_new).cloned().partition(is_told);
        self.kept.extend(kept);
        self.know(over)
    }

    /// The user has opened a worktree.
    pub fn open(&mut self, workspace: &WorkspaceId, now: Millis) {
        self.kept.retain(|event| event.workspace != *workspace);
        self.seen.insert(workspace.clone(), now);
    }

    /// The user has gone to this one, wherever it is shown. Gives what the daemon has to hear of.
    pub fn look_at(&mut self, subject: &Subject, events: &[Event]) -> Option<LookedAt> {
        let is_it = |event: &&Event| event.subject == *subject && (self.is_unseen(event) || self.kept.contains(event));
        self.know(events.iter().filter(is_it).cloned().collect())
    }

    /// The user does not want to look at any of what they are told. They do not know of anything else yet.
    pub fn see_all(&mut self, events: &[Event]) -> Option<LookedAt> {
        let all = self.news(events);
        self.home = None;
        self.know(all)
    }

    fn know(&mut self, events: Vec<Event>) -> Option<LookedAt> {
        self.kept.retain(|event| !events.contains(event));
        self.known.extend(events.iter().cloned());
        (!events.is_empty()).then_some(LookedAt::These(events))
    }

    /// What has happened in a worktree before it was opened, and was told only after that.
    pub fn late(&mut self, events: &[Event], now: Millis) -> Vec<LookedAt> {
        self.forget_later_than(now);
        let has_kept = |id: &WorkspaceId| self.kept.iter().any(|event| event.workspace == *id);
        let is_late = |id: &WorkspaceId, until: Millis| {
            events.iter().any(|event| event.workspace == *id && event.at <= until && !self.known.contains(event))
        };
        let late = self.seen.iter().filter(|(id, until)| !has_kept(id) && is_late(id, **until));
        late.map(|(id, until)| LookedAt::Worktree { workspace: id.clone(), until: *until }).collect()
    }

    /// Not now. What was not looked at comes again the next time.
    pub fn put_off(&mut self) {
        self.home = None;
    }

    /// GitHub has answered about a worktree.
    pub fn hear(&mut self, workspace: &WorkspaceId, now: Millis) {
        if let Some(home) = &mut self.home {
            home.heard.entry(workspace.clone()).or_insert(now);
        }
    }

    /// The daemon may not have heard what was told last.
    pub fn doubt(&mut self) {
        self.seen.clear();
        self.known.clear();
    }

    /// Those about which GitHub has not told anything since the user is back.
    pub fn unheard<'a>(&self, pulls: &'a [WorkspaceId]) -> Vec<&'a WorkspaceId> {
        let Some(home) = &self.home else { return Vec::new() };
        let is_open = |id: &WorkspaceId| self.seen.get(id).is_some_and(|seen| *seen >= home.back);
        let is_kept = |id: &WorkspaceId| self.kept.iter().any(|event| event.workspace == *id);
        pulls.iter().filter(|id| !home.heard.contains_key(*id) && (!is_open(id) || is_kept(id))).collect()
    }

    /// What the user has not looked at, and without a return all of that. What needs them comes first, and then the newest.
    pub fn news(&self, events: &[Event]) -> Vec<Event> {
        let is_told = |event: &Event| self.home.as_ref().is_none_or(|home| home.is_about(event));
        let is_new = |event: &Event| (self.is_unseen(event) && is_told(event)) || self.kept.contains(event);
        let mut news: Vec<_> = events.iter().filter(|event| is_new(event)).cloned().collect();
        news.sort_by_key(|event| (event.what.group(), Reverse(event.at)));
        news
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::absence::{PullNews, What};
    use crate::agent::AgentKind;
    use crate::id::{AgentId, DecisionId};

    const MINUTE: Millis = 60_000;
    const DONE: What = What::Done(AgentKind::Claude);

    fn event(workspace: &str, subject: Subject, what: What, minute: Millis) -> Event {
        Event { workspace: WorkspaceId::new(workspace), subject, what, at: minute * MINUTE }
    }

    fn check(workspace: &str, minute: Millis) -> Event {
        event(workspace, Subject::Check, What::CheckFailed, minute)
    }

    fn pull(workspace: &str, minute: Millis) -> Event {
        event(workspace, Subject::Pull(7), What::Pull(PullNews::Merged), minute)
    }

    /// Left in the first minute, and came back in the thirtieth.
    fn back() -> Attendance {
        let mut user = Attendance::default();
        user.note(Sign::Front, 0);
        user.note(Sign::Input, 0);
        user.note(Sign::Input, 30 * MINUTE);
        user
    }

    fn places(news: &[Event]) -> Vec<&str> {
        news.iter().map(|event| event.workspace.as_str()).collect()
    }

    #[test]
    fn given_worktree_that_was_opened_when_the_clock_is_set_back_then_what_happens_there_is_told() {
        // Given
        let mut user = back();
        user.open(&WorkspaceId::new("ws_1"), 700 * MINUTE);
        user.note(Sign::Input, 640 * MINUTE);
        user.note(Sign::Locked, 641 * MINUTE);
        let events = [check("ws_1", 645)];

        // When
        user.note(Sign::Unlocked, 650 * MINUTE);

        // Then
        assert_eq!(places(&user.news(&events)), ["ws_1"]);
        assert_eq!(user.late(&events, 651 * MINUTE), []);
    }

    #[test]
    fn given_clock_that_is_set_back_while_the_user_is_away_when_news_comes_then_it_waits_for_them() {
        // Given
        let mut user = back();
        user.open(&WorkspaceId::new("ws_1"), 700 * MINUTE);
        user.note(Sign::Locked, 701 * MINUTE);
        let events = [check("ws_1", 645)];

        // When
        let late = user.late(&events, 646 * MINUTE);

        // Then
        assert_eq!(late, []);
        user.note(Sign::Unlocked, 650 * MINUTE);
        assert_eq!(places(&user.news(&events)), ["ws_1"]);
    }

    #[test]
    fn given_news_of_an_absence_when_the_user_comes_back_then_what_came_later_is_not_among_it() {
        // Given
        let user = back();
        let events = [check("ws_1", 10), check("ws_2", 31)];

        // When
        let news = user.news(&events);

        // Then
        assert_eq!((user.time_away(), places(&news)), (Some(30 * MINUTE), vec!["ws_1"]));
    }

    #[test]
    fn given_worktree_that_was_open_all_the_time_when_the_user_goes_on_there_then_its_news_stays_until_opened() {
        // Given
        let mut user = back();
        let (own, events) = (WorkspaceId::new("ws_1"), [check("ws_1", 10), check("ws_2", 12)]);

        // When
        let is_told = user.look(&own, &events, 30 * MINUTE);
        let before = user.news(&events);
        user.open(&own, 31 * MINUTE);
        let after = user.news(&events);

        // Then
        assert_eq!(is_told, None);
        assert_eq!((places(&before), places(&after)), (vec!["ws_2", "ws_1"], vec!["ws_2"]));
    }

    #[test]
    fn given_news_from_before_their_eyes_when_going_on_then_the_daemon_hears_of_it_once() {
        // Given
        let mut user = back();
        let (own, events) = (WorkspaceId::new("ws_1"), [check("ws_1", 31)]);

        // When
        let first = user.look(&own, &events, 32 * MINUTE);
        let again = user.look(&own, &events, 33 * MINUTE);
        user.doubt();
        let after_a_new_daemon = user.look(&own, &events, 34 * MINUTE);

        // Then
        let told = Some(LookedAt::These(events.to_vec()));
        assert_eq!((first, again, after_a_new_daemon), (told.clone(), None, told));
    }

    #[test]
    fn given_worktree_that_was_open_all_the_time_when_its_news_comes_after_a_key_then_it_is_still_told() {
        // Given
        let mut user = back();
        let own = WorkspaceId::new("ws_1");
        let (late, after) = (event("ws_1", Subject::Agent(AgentId::new("ag_1")), DONE, 10), check("ws_1", 31));

        // When
        let first = user.look(&own, std::slice::from_ref(&after), 32 * MINUTE);
        let both = [late.clone(), after.clone()];
        let second = (user.late(&both, 33 * MINUTE), user.look(&own, &both, 33 * MINUTE));

        // Then
        assert_eq!((first, second), (Some(LookedAt::These(vec![after])), (vec![], None)));
        assert_eq!(user.news(&both), [late]);
    }

    #[test]
    fn given_news_nobody_has_opened_when_coming_back_twice_then_it_is_still_there() {
        // Given
        let mut user = back();
        let events = [check("ws_1", 10), check("ws_2", 12)];
        user.look(&WorkspaceId::new("ws_1"), &events, 30 * MINUTE);

        // When
        let is_back = user.note(Sign::Input, 45 * MINUTE);

        // Then
        let news = user.news(&events);
        assert_eq!((is_back, user.time_away(), news.len()), (true, Some(15 * MINUTE), 2));
    }

    #[rstest]
    #[case::first_answer(32, 32, 1)]
    #[case::while_the_user_was_there(32, 40, 0)]
    fn given_pull_request_when_github_answers_after_the_return_then_only_the_first_answer_belongs_to_it(
        #[case] heard: Millis,
        #[case] at: Millis,
        #[case] expected: usize,
    ) {
        // Given
        let mut user = back();
        user.hear(&WorkspaceId::new("ws_1"), heard * MINUTE);
        user.hear(&WorkspaceId::new("ws_1"), 50 * MINUTE);

        // When
        let news = user.news(&[pull("ws_1", at)]);

        // Then
        assert_eq!(news.len(), expected);
    }

    #[test]
    fn given_open_pull_requests_when_asking_which_are_not_known_then_those_with_an_answer_or_opened_are_left_out() {
        // Given
        let mut user = back();
        let pulls = ["ws_1", "ws_2", "ws_3"].map(WorkspaceId::new);
        user.hear(&pulls[0], 31 * MINUTE);
        user.open(&pulls[1], 31 * MINUTE);

        // When
        let unheard = user.unheard(&pulls);

        // Then
        assert_eq!(unheard, [&pulls[2]]);
    }

    #[test]
    fn given_news_of_the_open_worktree_when_it_is_over_then_it_is_told_no_more_and_the_daemon_hears_of_the_rest() {
        // Given
        let mut user = back();
        let own = WorkspaceId::new("ws_1");
        let question = event("ws_1", Subject::Decision(DecisionId::new("de_1")), What::Decision, 10);
        let done = event("ws_1", Subject::Agent(AgentId::new("ag_1")), DONE, 11);
        let is_told = user.look(&own, &[question, check("ws_1", 12), done.clone()], 30 * MINUTE);

        // When
        let passed = event("ws_1", Subject::Check, What::CheckPassed, 35);
        let events = [passed.clone(), done.clone()];
        let while_one_is_kept = (user.look(&own, &events, 36 * MINUTE), user.news(&events));
        let events = [passed.clone()];
        let without_it = (user.look(&own, &events, 37 * MINUTE), user.news(&events));

        // Then
        assert_eq!(is_told, None);
        assert_eq!(while_one_is_kept, (Some(LookedAt::These(vec![passed])), vec![done]));
        assert_eq!(without_it, (None, vec![]));
    }

    #[test]
    fn given_agent_of_another_worktree_when_going_to_it_then_only_its_own_news_is_known() {
        // Given
        let mut user = back();
        let own = Subject::Agent(AgentId::new("ag_1"));
        let events = [event("ws_1", own.clone(), DONE, 10), check("ws_1", 12)];

        // When
        let told = user.look_at(&own, &events);
        let again = user.look_at(&own, &events);

        // Then
        assert_eq!((told, again), (Some(LookedAt::These(events[..1].to_vec())), None));
        assert_eq!(user.news(&events), events[1..]);
        assert_eq!(user.news(&[event("ws_1", own, DONE, 20)]).len(), 1);
    }

    #[rstest]
    #[case::not_now(|user: &mut Attendance, _: &[Event]| user.put_off(), 1)]
    #[case::nothing_of_it(|user: &mut Attendance, events: &[Event]| drop(user.see_all(events)), 0)]
    fn given_news_when_the_user_does_not_want_it_then_it_comes_again_unless_all_was_seen(
        #[case] answer: fn(&mut Attendance, &[Event]),
        #[case] expected: usize,
    ) {
        // Given
        let (mut user, events) = (back(), [check("ws_1", 10)]);
        answer(&mut user, &events);
        let is_told = user.time_away().is_some();

        // When
        user.note(Sign::Locked, 40 * MINUTE);
        user.note(Sign::Unlocked, 41 * MINUTE);

        // Then
        assert_eq!((is_told, user.news(&events).len()), (false, expected));
    }

    #[test]
    fn given_news_from_after_the_return_when_all_is_marked_as_seen_then_what_was_not_listed_comes_the_next_time() {
        // Given
        let (mut user, events) = (back(), [check("ws_1", 10), check("ws_2", 31)]);

        // When
        let told = user.see_all(&events);
        user.note(Sign::Input, 50 * MINUTE);

        // Then
        assert_eq!(told, Some(LookedAt::These(events[..1].to_vec())));
        assert_eq!(user.news(&events), events[1..]);
    }

    #[test]
    fn given_worktree_that_was_opened_when_its_news_comes_only_then_then_the_daemon_hears_of_it() {
        // Given
        let mut user = back();
        let own = WorkspaceId::new("ws_1");
        user.open(&own, 31 * MINUTE);

        // When
        let before = user.late(&[check("ws_1", 32), check("ws_2", 10)], 32 * MINUTE);
        let after = user.late(&[check("ws_1", 30)], 32 * MINUTE);

        // Then
        assert_eq!((before, after), (vec![], vec![LookedAt::Worktree { workspace: own, until: 31 * MINUTE }]));
    }

    #[test]
    fn given_news_that_waits_to_be_opened_when_looking_for_late_ones_then_the_daemon_keeps_it() {
        // Given
        let (mut user, events) = (back(), [check("ws_1", 10)]);
        user.look(&WorkspaceId::new("ws_1"), &events, 30 * MINUTE);

        // When
        let late = user.late(&events, 30 * MINUTE);

        // Then
        assert_eq!(late, []);
    }
}
