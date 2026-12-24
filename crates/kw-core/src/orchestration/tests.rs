use std::sync::atomic::{AtomicU32, Ordering};

use rstest::rstest;

use super::*;
use crate::orchestration::Unread;

struct Setup {
    board: Board,
    run: RunId,
}

fn ses(name: &str) -> SessionId {
    SessionId::new(format!("ses_{name}"))
}

fn fresh() -> String {
    static LAST: AtomicU32 = AtomicU32::new(0);
    format!("{:06}", LAST.fetch_add(1, Ordering::Relaxed))
}

fn at(time: Millis) -> Now<'static> {
    Now { time, fresh: &fresh }
}

fn setup() -> Setup {
    let mut s = Setup { board: Board::default(), run: RunId::new("none") };
    s.run = s.board.create_run("ship it".into(), Some(ses("boss")), None, at(1)).unwrap();
    s
}

fn hired(terminal: &str) -> Hired {
    Hired {
        kind: AgentKind::Claude,
        session: ses(terminal),
        own_terminal: true,
        by: Some(ses("boss")),
        workspace: None,
        retry: false,
    }
}

impl Setup {
    fn task(&mut self, spec: &str, after: &[&TaskId]) -> TaskId {
        let new =
            NewTask { spec: spec.into(), after: after.iter().map(|id| (*id).clone()).collect(), ..NewTask::default() };
        self.board.add_task(&self.run.clone(), new, at(2)).unwrap()
    }

    /// A worker that works in a terminal of this name.
    fn worker(&mut self, task: &TaskId, terminal: &str) -> WorkerId {
        let id = self.board.hire(task, hired(terminal), at(3)).unwrap();
        self.board.opened(&id, None, 3);
        self.board.confirmed(&id);
        id
    }

    fn state(&self, task: &TaskId) -> TaskState {
        self.board.task(task).unwrap().state
    }

    fn worker_state(&self, worker: &WorkerId) -> WorkerState {
        self.board.worker(worker).unwrap().state
    }

    /// Kinds of the mail the coordinator has not read.
    fn mail(&self) -> Vec<MailKind> {
        self.board.unread(&self.board.mailboxes(&ses("boss"))).iter().map(|mail| mail.kind).collect()
    }

    fn vanish(&mut self, worker: &WorkerId) {
        self.board.vanished(worker, at(9)).unwrap();
    }

    /// Three workers in a row take the task and are gone.
    fn lose_three(&mut self, task: &TaskId) {
        for name in ["a", "b", "c"] {
            let worker = self.worker(task, name);
            self.vanish(&worker);
        }
    }

    fn report(&mut self, terminal: &str, succeeded: bool) -> Result<Reported, BoardError> {
        self.board.report(&ses(terminal), None, succeeded, "the report".into(), at(5)).map(|(_, reported)| reported)
    }
}

#[test]
fn given_task_that_waits_for_two_when_both_complete_then_it_is_ready() {
    // Given
    let mut s = setup();
    let (a, b) = (s.task("a", &[]), s.task("b", &[]));
    let last = s.task("last", &[&a, &b]);
    s.worker(&a, "a");
    s.worker(&b, "b");

    // When
    let before = s.state(&last);
    s.report("a", true).unwrap();
    let between = s.state(&last);
    s.report("b", true).unwrap();

    // Then
    assert_eq!((before, between, s.state(&last)), (TaskState::Pending, TaskState::Pending, TaskState::Ready));
}

#[test]
fn given_failed_task_when_another_waits_for_it_then_it_keeps_waiting() {
    // Given
    let mut s = setup();
    let first = s.task("first", &[]);
    let next = s.task("next", &[&first]);
    s.worker(&first, "a");

    // When
    s.report("a", false).unwrap();

    // Then
    assert_eq!((s.state(&first), s.state(&next)), (TaskState::Failed, TaskState::Pending));
    assert_eq!(s.mail(), [MailKind::Report]);
}

#[test]
fn given_task_with_a_worker_when_hiring_another_then_it_is_refused() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");

    // When
    let refused = s.board.hire(&task, hired("next"), at(4));

    // Then
    assert_eq!(refused, Err(BoardError::HasWorker { task, worker }));
}

#[test]
fn given_agent_with_a_task_when_giving_it_another_then_it_is_refused() {
    // Given
    let mut s = setup();
    let (a, b) = (s.task("a", &[]), s.task("b", &[]));
    let worker = s.worker(&a, "a");

    // When
    let refused = s.board.hire(&b, hired("a"), at(4));

    // Then
    assert_eq!(refused, Err(BoardError::Busy(worker)));
    assert_eq!(s.state(&b), TaskState::Ready);
}

#[test]
fn given_coordinator_when_it_hires_itself_then_it_is_refused() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);

    // When / Then
    let itself = hired("boss");
    assert_eq!(s.board.hire(&task, itself, at(4)), Err(BoardError::OwnWorker));
}

// Source: Orca O/db/dispatch-context/worker-report-settlement.ts
#[test]
fn given_report_when_it_is_sent_again_then_the_first_one_stays() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");
    s.report("a", true).unwrap();

    // When
    let again = s.report("a", true);
    let other = s.report("a", false);

    // Then
    assert_eq!((again, other), (Ok(Reported::Again), Err(BoardError::Reported(worker))));
    assert_eq!((s.state(&task), s.mail().len()), (TaskState::Completed, 1));
}

#[test]
fn given_terminal_without_a_task_when_it_reports_then_nobody_elses_task_ends() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    s.worker(&task, "a");

    // When
    let refused = s.report("stranger", true);

    // Then
    assert!(matches!(refused, Err(BoardError::NotFound(_))));
    assert_eq!(s.state(&task), TaskState::Running);
}

#[test]
fn given_worker_that_vanished_when_its_report_arrives_late_then_it_counts() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");
    s.vanish(&worker);

    // When
    let late = s.report("a", true);

    // Then
    assert_eq!(late, Ok(Reported::Accepted));
    assert_eq!((s.state(&task), s.worker_state(&worker)), (TaskState::Completed, WorkerState::Succeeded));
}

#[test]
fn given_task_with_a_new_worker_when_the_lost_one_reports_then_it_is_only_a_message() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let lost = s.worker(&task, "a");
    s.vanish(&lost);
    s.worker(&task, "b");

    // When
    let late = s.report("a", true);

    // Then
    assert_eq!((late, s.state(&task)), (Ok(Reported::TooLate), TaskState::Running));
    assert_eq!(s.mail(), [MailKind::Alert, MailKind::Note]);
}

// Source: Orca O/db/dispatch-context/dispatch-circuit-breaker.ts
#[test]
fn given_workers_that_vanish_when_it_is_the_third_in_a_row_then_the_task_fails() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);

    // When
    s.lose_three(&task);

    // Then
    assert_eq!(s.state(&task), TaskState::Failed);
    assert_eq!(s.mail(), [MailKind::Alert, MailKind::Alert, MailKind::Alert]);
}

#[test]
fn given_failed_task_when_retrying_then_only_an_explicit_retry_starts_a_worker() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    s.lose_three(&task);

    // When
    let refused = s.board.hire(&task, hired("next"), at(10));
    let retried = s.board.hire(&task, Hired { retry: true, ..hired("next") }, at(10)).unwrap();
    s.vanish(&retried);

    // Then
    assert_eq!(refused, Err(BoardError::NotReady { task: task.clone(), state: TaskState::Failed }));
    assert_eq!(s.state(&task), TaskState::Ready);
}

#[test]
fn given_worker_that_is_being_stopped_when_it_is_gone_then_nobody_is_alarmed() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");

    // When
    let terminal = s.board.stop(&worker).unwrap().session;
    s.vanish(&worker);

    // Then
    assert_eq!(terminal, ses("a"));
    assert_eq!((s.worker_state(&worker), s.state(&task)), (WorkerState::Stopped, TaskState::Ready));
    assert_eq!(s.mail(), []);
}

#[test]
fn given_agent_of_the_user_when_stopping_the_worker_then_it_is_not_ended() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.board.hire(&task, Hired { own_terminal: false, ..hired("theirs") }, at(3)).unwrap();

    // When
    let refused = s.board.stop(&worker);
    s.board.abandon(&worker, at(4)).unwrap();

    // Then
    assert_eq!(refused, Err(BoardError::NotOurs(worker.clone())));
    assert_eq!((s.worker_state(&worker), s.state(&task)), (WorkerState::Abandoned, TaskState::Ready));
}

// Source: Orca O/db/decision-gates/decision-gate-resolution.test.ts
#[test]
fn given_two_questions_to_the_user_when_one_is_answered_then_the_task_still_waits() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let first = s.board.ask_user(&task, "which?".into(), Vec::new(), at(3)).unwrap();
    let second = s.board.ask_user(&task, "when?".into(), Vec::new(), at(3)).unwrap();

    // When
    s.board.decide(&first, "this".into(), at(4)).unwrap();
    let changed = s.board.decide(&first, "that".into(), at(5));
    let between = s.state(&task);
    let hire = s.board.hire(&task, hired("next"), at(5));
    s.board.decide(&second, "now".into(), at(6)).unwrap();

    // Then
    assert_eq!(changed, Err(BoardError::Answered(first.to_string())));
    assert_eq!(hire, Err(BoardError::NotReady { task: task.clone(), state: TaskState::Blocked }));
    assert_eq!((between, s.state(&task)), (TaskState::Blocked, TaskState::Ready));
    assert_eq!(s.mail(), [MailKind::Answer, MailKind::Answer]);
}

#[test]
fn given_question_of_a_worker_when_it_is_answered_twice_then_the_first_answer_stays() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");
    let question = s.board.ask(&worker, "tabs?".into(), at(4)).unwrap();
    let by = Address::Run(s.run.clone());

    // When
    let waiting = s.board.is_asking(&worker);
    s.board.answer(&question, by.clone(), "spaces".into(), at(5)).unwrap();
    let again = s.board.answer(&question, by, "tabs".into(), at(6));

    // Then
    assert_eq!(again, Err(BoardError::Answered(question.to_string())));
    assert_eq!((waiting, s.board.is_asking(&worker)), (true, false));
    let mail = s.board.next_mail(&[Address::Worker(worker)]);
    assert_eq!(mail.iter().map(|mail| mail.body.as_str()).collect::<Vec<_>>(), ["spaces"]);
}

#[test]
fn given_mail_when_it_was_read_then_it_came_in_order_and_does_not_come_again() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");
    let letter = |body: &str| Letter {
        from: Address::Worker(worker.clone()),
        to: Address::Run(s.run.clone()),
        kind: MailKind::Note,
        body: body.into(),
        reply_to: None,
    };
    s.board.send(letter("one"), at(4)).unwrap();
    s.board.send(letter("two"), at(4)).unwrap();
    let boxes = s.board.mailboxes(&ses("boss"));

    // When
    let first = s.board.next_mail(&boxes);
    let not_read = s.board.next_mail(&boxes);
    let ids: Vec<_> = first.iter().map(|mail| mail.id.clone()).collect();
    s.board.mark_read(&ids, &[Address::User], 5);
    let of_others = s.board.next_mail(&boxes);
    s.board.mark_read(&ids, &boxes, 5);
    let read = s.board.next_mail(&boxes);

    // Then
    assert_eq!(first.iter().map(|mail| mail.body.as_str()).collect::<Vec<_>>(), ["one", "two"]);
    assert_eq!([not_read.len(), of_others.len(), read.len()], [2, 2, 0]);
}

#[test]
fn given_run_when_another_terminal_takes_it_over_then_the_mail_goes_there() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    s.worker(&task, "a");

    // When
    s.board.use_run(&s.run.clone(), &ses("new boss")).unwrap();
    s.report("a", true).unwrap();

    // Then
    assert_eq!(s.board.mailboxes(&ses("boss")), []);
    assert_eq!(s.board.unread(&s.board.mailboxes(&ses("new boss"))).len(), 1);
}

#[test]
fn given_workers_that_start_workers_when_it_goes_too_deep_then_it_is_refused() {
    // Given
    let mut s = setup();
    let tasks = [s.task("1", &[]), s.task("2", &[]), s.task("3", &[]), s.task("4", &[]), s.task("5", &[])];
    let mut hire = |task: usize, by: &str, terminal: &str| {
        let id = s.board.hire(&tasks[task], Hired { by: Some(ses(by)), ..hired(terminal) }, at(3))?;
        Ok(s.board.worker(&id)?.depth)
    };

    // When
    let depths = [hire(0, "boss", "w1"), hire(1, "w1", "w2"), hire(2, "w2", "w3"), hire(3, "w3", "w4")];
    let refused = hire(4, "w4", "w5");

    // Then
    assert_eq!(depths, [Ok(1), Ok(2), Ok(3), Ok(4)]);
    assert_eq!(refused, Err(BoardError::TooDeep));
}

#[test]
fn given_workers_when_the_daemon_starts_again_then_their_conversations_can_go_on() {
    // Given
    let mut s = setup();
    let tasks = [s.task("a", &[]), s.task("b", &[]), s.task("c", &[])];
    let working = s.worker(&tasks[0], "a");
    let stopping = s.worker(&tasks[1], "b");
    s.board.stop(&stopping).unwrap();
    let unborn = s.board.hire(&tasks[2], hired("unborn"), at(3)).unwrap();

    // When
    let is_known = |terminal: &SessionId| *terminal != ses("unborn");
    s.board.cut_off(is_known, at(20)).unwrap();
    s.board.cut_off(is_known, at(30)).unwrap();
    let states = [&working, &stopping, &unborn].map(|id| s.worker_state(id));
    s.board.confirmed(&working);

    // Then
    assert_eq!(states, [WorkerState::CutOff, WorkerState::Stopped, WorkerState::Abandoned]);
    assert_eq!(tasks.each_ref().map(|id| s.state(id)), [TaskState::Running, TaskState::Ready, TaskState::Ready]);
    assert_eq!(s.worker_state(&working), WorkerState::Working);
    assert_eq!(s.mail(), [MailKind::Alert]);
}

#[test]
fn given_resting_worker_when_it_is_noticed_again_then_the_coordinator_hears_it_once_per_rest() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");

    // When
    s.board.stalled(&worker, at(4)).unwrap();
    s.board.stalled(&worker, at(5)).unwrap();
    let once = s.mail().len();
    s.board.confirmed(&worker);
    s.board.stalled(&worker, at(6)).unwrap();

    // Then
    assert_eq!((once, s.mail().len()), (1, 2));
    assert_eq!(s.state(&task), TaskState::Running);
}

#[test]
fn given_run_with_a_worker_when_closing_or_forgetting_it_then_it_is_refused_until_the_worker_is_done() {
    // Given
    let mut s = setup();
    let (task, run) = (s.task("a", &[]), s.run.clone());
    let worker = s.worker(&task, "a");
    let busy = Err(BoardError::HasWorker { task, worker });

    // When
    let refused = [s.board.close_run(&run, 5), s.board.forget_run(&run)];
    s.report("a", true).unwrap();
    s.board.close_run(&run, 6).unwrap();
    let late = s.board.add_task(&run, NewTask { spec: "more".into(), ..NewTask::default() }, at(7));
    s.board.take_touched();
    s.board.forget_run(&run).unwrap();

    // Then
    assert_eq!(refused, [busy.clone(), busy]);
    assert_eq!(late, Err(BoardError::Closed(run)));
    assert_eq!(s.board.take_touched().len(), 4);
    assert_eq!((s.board.tasks().count(), s.board.workers().count()), (0, 0));
}

#[rstest]
#[case::empty(" \n", BoardError::Empty)]
#[case::too_long(&"x".repeat(65_537), BoardError::TooLong { limit: 65_536 })]
fn given_text_that_cannot_be_used_when_adding_a_task_then_nothing_changes(
    #[case] spec: &str,
    #[case] expected: BoardError,
) {
    // Given
    let mut s = setup();
    s.board.take_touched();

    // When
    let refused = s.board.add_task(&s.run.clone(), NewTask { spec: spec.into(), ..NewTask::default() }, at(2));

    // Then
    assert_eq!(refused, Err(expected));
    assert!(s.board.take_touched().is_empty());
}

#[test]
fn given_long_text_without_a_title_when_adding_a_task_then_the_first_line_names_it() {
    // Given
    let mut s = setup();

    // When
    let task = s.task(&format!("  Fix\tthe {}\nmore", "가".repeat(100)), &[]); // lang-ok

    // Then
    let title = &s.board.task(&task).unwrap().title;
    assert!(title.starts_with("Fix the 가가"), "{title}"); // lang-ok
    assert_eq!(title.chars().count(), 80);
}

#[test]
fn given_question_when_it_is_answered_then_its_letter_is_found_before_and_after_it_was_read() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");
    let question = s.board.ask(&worker, "which?".into(), at(4)).unwrap();

    // When
    let early = s.board.answer_to(&question).unwrap().cloned();
    s.board.answer(&question, Address::User, "that one".into(), at(6)).unwrap();
    let letter = s.board.answer_to(&question).unwrap().unwrap().clone();
    s.board.mark_read(std::slice::from_ref(&letter.id), &s.board.mailboxes(&ses("a")), 7);

    // Then
    assert_eq!((early, letter.body.as_str()), (None, "that one"));
    assert_eq!(s.board.answer_to(&question).unwrap().unwrap().body, "that one");
    assert!(s.board.unread(&s.board.mailboxes(&ses("a"))).is_empty());
}

#[test]
fn given_agent_with_its_second_task_when_it_repeats_the_first_report_then_the_second_goes_on() {
    // Given
    let mut s = setup();
    let (a, b) = (s.task("a", &[]), s.task("b", &[]));
    let first = s.worker(&a, "a");
    s.report("a", true).unwrap();
    s.worker(&b, "a");

    // When
    let repeated = s.board.report(&ses("a"), Some(&first), true, "the report".into(), at(6)).unwrap();

    // Then
    assert_eq!(repeated, (first, Reported::Again));
    assert_eq!(s.state(&b), TaskState::Running);
}

/// A worker, a task it split off with a worker of its own, and a task of somebody else.
#[rstest]
#[case::the_run("a", "run", false)]
#[case::its_own_task("a", "own", false)]
#[case::a_part_of_its_task("a", "part", true)]
#[case::a_part_of_that_part("a", "part of part", true)]
#[case::a_task_of_another("a", "other", false)]
#[case::the_worker_it_started("a", "helper", true)]
#[case::another_worker("b", "helper", false)]
#[case::the_coordinator("boss", "other", true)]
#[case::the_coordinator_for_the_run("boss", "run", true)]
#[case::somebody_else("stranger", "other", true)]
fn given_nested_work_when_somebody_decides_about_it_then_a_worker_may_only_do_that_below_its_own(
    #[case] who: &str,
    #[case] what: &str,
    #[case] expected: bool,
) {
    // Given
    let mut s = setup();
    let (own, other) = (s.task("own", &[]), s.task("other", &[]));
    s.worker(&own, "a");
    s.worker(&other, "b");
    let run = s.run.clone();
    let under = |parent: &TaskId| NewTask { spec: "part".into(), parent: Some(parent.clone()), ..NewTask::default() };
    let part = s.board.add_task(&run, under(&own), at(4)).unwrap();
    let deep = s.board.add_task(&run, under(&part), at(4)).unwrap();
    let helper = s.board.hire(&part, Hired { by: Some(ses("a")), ..hired("c") }, at(5)).unwrap();
    let all = [
        ("run", Charge::Run),
        ("own", Charge::Task(&own)),
        ("other", Charge::Task(&other)),
        ("part", Charge::Task(&part)),
        ("part of part", Charge::Task(&deep)),
        ("helper", Charge::Worker(&helper)),
    ];

    // When
    let charge = all.iter().find(|(name, _)| *name == what).unwrap().1;
    let allowed = s.board.check_in_charge(Some(&ses(who)), &run, charge);

    // Then
    assert_eq!(allowed.is_ok(), expected, "{allowed:?}");
}

#[test]
fn given_worker_that_is_stopped_before_it_has_a_terminal_when_that_opens_then_nobody_wants_it() {
    // Given
    let mut s = setup();
    let tasks = [s.task("a", &[]), s.task("b", &[]), s.task("c", &[])];
    let hire = |s: &mut Setup, at_task: usize, name: &str| s.board.hire(&tasks[at_task], hired(name), at(3)).unwrap();
    let (stopped, given_up, quick) = (hire(&mut s, 0, "a"), hire(&mut s, 1, "b"), hire(&mut s, 2, "c"));
    s.board.stop(&stopped).unwrap();
    s.board.abandon(&given_up, at(4)).unwrap();
    s.report("c", true).unwrap();

    // When
    let wanted = [&stopped, &given_up, &quick].map(|id| s.board.opened(id, None, 9));
    s.vanish(&stopped);

    // Then
    assert_eq!(wanted, [false, false, true]);
    assert_eq!(s.worker_state(&stopped), WorkerState::Stopped);
}

/// What happened to the task after its first worker vanished.
#[rstest]
#[case::nothing(|_: &mut Setup, _: &TaskId| (), TaskState::Completed)]
#[case::another_worker_failed(|s: &mut Setup, task: &TaskId| {
    s.worker(task, "b");
    s.report("b", false).unwrap();
}, TaskState::Failed)]
#[case::the_coordinator_gave_it_up(|s: &mut Setup, task: &TaskId| {
    s.board.settle_task(task, false, None, 10).unwrap();
}, TaskState::Failed)]
#[case::the_user_was_asked(|s: &mut Setup, task: &TaskId| {
    s.board.ask_user(task, "go on?".into(), Vec::new(), at(10)).unwrap();
}, TaskState::Blocked)]
fn given_lost_worker_when_its_report_comes_late_then_it_counts_only_if_nothing_was_decided_since(
    #[case] meanwhile: fn(&mut Setup, &TaskId),
    #[case] expected: TaskState,
) {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let lost = s.worker(&task, "a");
    s.vanish(&lost);
    meanwhile(&mut s, &task);

    // When
    let late = s.report("a", true).unwrap();

    // Then
    assert_eq!((late == Reported::Accepted, s.state(&task)), (expected == TaskState::Completed, expected));
}

#[test]
fn given_task_that_became_ready_when_the_one_before_it_is_opened_again_then_it_waits_again() {
    // Given
    let mut s = setup();
    let first = s.task("first", &[]);
    let next = s.task("next", &[&first]);
    s.worker(&first, "a");
    s.report("a", true).unwrap();
    let ready = s.state(&next);

    // When
    s.board.reopen_task(&first, 6).unwrap();
    let hire = s.board.hire(&next, hired("b"), at(7));

    // Then
    assert_eq!((ready, s.state(&next)), (TaskState::Ready, TaskState::Pending));
    assert!(matches!(hire, Err(BoardError::NotReady { .. })), "{hire:?}");
}

#[test]
fn given_stopped_worker_when_it_cannot_start_then_the_task_is_free_and_did_not_fail() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.board.hire(&task, hired("a"), at(3)).unwrap();
    s.board.stop(&worker).unwrap();

    // When
    s.board.start_failed(&worker, "no such branch", at(4)).unwrap();

    // Then
    assert_eq!((s.worker_state(&worker), s.state(&task)), (WorkerState::Stopped, TaskState::Ready));
}

#[test]
fn given_worker_with_unread_mail_when_it_ends_then_the_coordinator_hears_which() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");
    let (from, to) = (Address::Run(s.run.clone()), Address::Worker(worker));
    let letter = Letter { from, to: to.clone(), kind: MailKind::Note, body: "wait".into(), reply_to: None };
    let id = s.board.send(letter, at(4)).unwrap();

    // When
    s.report("a", true).unwrap();

    // Then
    let told = s.board.unread(&s.board.mailboxes(&ses("boss")));
    let alert = told.iter().find(|mail| mail.kind == MailKind::Alert).unwrap();
    assert!(alert.body.contains(&format!("before it read 1 of your messages: {id}")), "{}", alert.body);
    assert!(s.board.unread(&[to]).is_empty());
}

#[test]
fn given_mailbox_nobody_reads_when_it_is_full_then_notes_are_refused_and_reports_are_not() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    s.worker(&task, "a");
    let to = Address::Run(s.run.clone());
    let note =
        || Letter { from: Address::User, to: to.clone(), kind: MailKind::Note, body: "x".into(), reply_to: None };
    (0..1_000).for_each(|_| drop(s.board.send(note(), at(4)).unwrap()));

    // When
    let refused = s.board.send(note(), at(5));
    let report = s.report("a", true);

    // Then
    assert_eq!((refused, report), (Err(BoardError::Full(to.to_string())), Ok(Reported::Accepted)));
}

#[test]
fn given_longest_texts_when_asking_and_reporting_then_they_are_not_refused_for_what_is_added() {
    // Given
    let mut s = setup();
    let (a, b) = (s.task("a", &[]), s.task("b", &[]));
    s.worker(&a, "a");
    let long = "x".repeat(65_536);

    // When
    let question = s.board.ask_user(&b, long.clone(), Vec::new(), at(4)).unwrap();
    let decided = s.board.decide(&question, long.clone(), at(5));
    let reported = s.board.report(&ses("a"), None, true, long, at(6));

    // Then
    assert!(decided.is_ok() && reported.is_ok(), "{decided:?}, {reported:?}");
}

#[test]
fn given_completed_task_when_asking_the_user_about_it_then_its_result_stays() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    s.worker(&task, "a");
    s.report("a", true).unwrap();

    // When
    let refused = s.board.ask_user(&task, "sure?".into(), Vec::new(), at(6));
    let too_many = s.board.ask_user(&task, "which?".into(), vec!["x".into(); 21], at(6));

    // Then
    assert_eq!((refused, too_many), (Err(BoardError::Finished(task.clone())), Err(BoardError::TooManyOptions)));
    assert_eq!(s.board.task(&task).unwrap().result.as_deref(), Some("the report"));
}

#[test]
fn given_open_and_closed_runs_when_making_an_overview_then_only_open_ones_are_in_it_without_long_texts() {
    // Given
    let mut s = setup();
    let old = s.board.create_run("old".into(), None, None, at(1)).unwrap();
    s.board.close_run(&old, 2).unwrap();
    let task = s.task(&"word ".repeat(1000), &[]);
    let other = s.task("other", &[]);
    let worker = s.worker(&task, "a");
    s.board.ask_user(&other, "which?".into(), Vec::new(), at(3)).unwrap();
    s.board.ask(&worker, "how?".into(), at(4)).unwrap();

    // When
    let overview = s.board.overview();

    // Then
    assert_eq!(overview.runs.iter().map(|run| &run.id).collect::<Vec<_>>(), [&s.run]);
    assert_eq!(overview.tasks[0].spec.chars().count(), 200);
    assert_eq!((overview.workers.len(), overview.decisions.len()), (1, 1));
    assert_eq!(overview.unread, [Unread { to: Address::Run(s.run.clone()), count: 1 }]);
}

/// Its terminal stays open, and the agent in it is no user.
#[test]
fn given_worker_that_has_reported_when_its_terminal_decides_about_others_then_it_is_refused() {
    // Given
    let mut s = setup();
    let (own, other) = (s.task("own", &[]), s.task("other", &[]));
    s.worker(&own, "a");
    let working = s.worker(&other, "b");
    let run = s.run.clone();
    s.report("a", true).unwrap();

    // When
    let decided = [Charge::Run, Charge::Task(&other), Charge::Worker(&working)]
        .map(|of| s.board.check_in_charge(Some(&ses("a")), &run, of).is_ok());

    // Then
    assert_eq!(decided, [false, false, false]);
}

#[test]
fn given_worker_that_has_reported_when_it_takes_the_run_over_then_it_decides_about_all_of_it() {
    // Given
    let mut s = setup();
    let (own, other) = (s.task("own", &[]), s.task("other", &[]));
    s.worker(&own, "a");
    let working = s.worker(&other, "b");
    let run = s.run.clone();
    s.report("a", true).unwrap();

    // When
    s.board.use_run(&run, &ses("a")).unwrap();
    let decided = [Charge::Run, Charge::Task(&other), Charge::Worker(&working)]
        .map(|of| s.board.check_in_charge(Some(&ses("a")), &run, of).is_ok());

    // Then
    assert_eq!(decided, [true, true, true]);
}

#[test]
fn given_worker_that_was_given_up_when_it_reports_then_the_coordinator_hears_it_once_and_the_task_stays_free() {
    // Given
    let mut s = setup();
    let task = s.task("a", &[]);
    let worker = s.worker(&task, "a");
    s.board.abandon(&worker, at(4)).unwrap();

    // When
    let reports = [true, true, false].map(|succeeded| s.report("a", succeeded));

    // Then
    assert_eq!(reports, [Ok(Reported::TooLate), Ok(Reported::Again), Err(BoardError::Reported(worker))]);
    assert_eq!((s.state(&task), s.mail()), (TaskState::Ready, vec![MailKind::Note]));
}

/// The boss of the run, `a` who works for it, and `b` who works for `a`.
fn nested(s: &mut Setup) -> [WorkerId; 2] {
    let own = s.task("own", &[]);
    let above = s.worker(&own, "a");
    let part = NewTask { spec: "part".into(), parent: Some(own), ..NewTask::default() };
    let part = s.board.add_task(&s.run.clone(), part, at(4)).unwrap();
    let below = s.board.hire(&part, Hired { by: Some(ses("a")), ..hired("b") }, at(5)).unwrap();
    s.board.opened(&below, None, 5);
    s.board.confirmed(&below);
    [above, below]
}

#[test]
fn given_worker_with_a_helper_when_the_helper_asks_and_reports_then_only_the_worker_hears_it() {
    // Given
    let mut s = setup();
    let [above, below] = nested(&mut s);

    // When
    s.board.ask(&below, "which?".into(), at(6)).unwrap();
    let waits = s.board.is_waiting_for_workers(&above);
    s.report("b", true).unwrap();

    // Then
    let heard: Vec<_> = s.board.unread(&[Address::Worker(above.clone())]).iter().map(|mail| mail.kind).collect();
    assert_eq!(heard, [MailKind::Question, MailKind::Report]);
    assert_eq!((s.mail(), waits, s.board.is_waiting_for_workers(&above)), (vec![], true, false));
}

#[test]
fn given_question_of_a_helper_when_the_worker_above_it_ends_then_the_coordinator_gets_it() {
    // Given
    let mut s = setup();
    let [above, below] = nested(&mut s);
    let question = s.board.ask(&below, "which?".into(), at(6)).unwrap();
    s.board.mark_read(&[question], &[Address::Worker(above.clone())], 7);

    // When
    s.vanish(&above);
    s.report("b", true).unwrap();

    // Then
    assert_eq!(s.mail(), [MailKind::Question, MailKind::Alert, MailKind::Report]);
}
