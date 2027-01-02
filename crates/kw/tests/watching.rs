//! What a subagent has done, read by the daemon from what its agent writes down.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{Caller, Reply, Request};
use kw_core::agent::Agent;
use kw_core::id::{AgentId, SessionId};
use kw_core::story::{Entry, Member, Place, Story};
use kw_ipc::{Client, Endpoint};
use support::World;

/// Starts one subagent, writes down what it does as Claude Code does, and waits.
const CLAUDE: &str = r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-1","agent_id":"a1","agent_type":"Explore"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
printf '{"hook_event_name":"UserPromptSubmit","session_id":"talk-1","prompt":"p"}' | "$KILLERWHALE_CLI" hook claude >/dev/null
tell SubagentStart
mkdir -p "$HOME/.claude/projects/-app/talk-1/subagents"
echo '{"type":"user","message":{"content":"Find the redirect"}}' > "$HOME/.claude/projects/-app/talk-1/subagents/agent-a1.jsonl"
echo written
while read -r line; do :; done
"#;

fn read(client: &mut Client, member: &Member, from: Option<Place>) -> Result<Story, String> {
    let request = Request::ReadSubagent { member: member.clone(), from, asks_end: false };
    match client.request(&request) {
        Ok(Reply::Story(story)) => Ok(story),
        other => Err(format!("{other:?}")),
    }
}

/// The only subagent, as the window knows it.
fn member(world: &World) -> Member {
    let Ok(Reply::State(state)) = world.client().request(&Request::State) else { panic!("no state") };
    // Agents of whoever runs the tests may have subagents, too.
    let of = |agent: &Agent| agent.crew.members().iter().find(|member| member.id == "a1").cloned();
    let (agent, subagent) = state.agents.iter().find_map(|agent| Some((agent, of(agent)?))).unwrap();
    let (agent, kind) = (agent.id.clone(), agent.kind);
    Member { agent, kind, conversation: subagent.conversation.clone(), id: subagent.id.clone() }
}

#[test]
fn given_subagent_of_an_agent_in_a_subfolder_when_the_user_asks_then_its_record_is_told_and_goes_on_from_there() {
    // Given
    let world = World::new();
    world.tool("claude", CLAUDE);
    world.kw("app", &["project", "add"]);
    let terminal = world.id("app/packages/web", &["agent", "start", "claude"]);
    world.until_shown(&terminal, "written");
    let member = member(&world);

    // When
    let first = read(&mut world.client(), &member, None).unwrap();
    let again = read(&mut world.client(), &member, first.place).unwrap();

    // Then
    assert_eq!((member.id.as_str(), member.conversation.as_deref()), ("a1", Some("talk-1")));
    assert_eq!(first.entries, [Entry::Asked("Find the redirect".into())]);
    assert_eq!((again.entries, again.place, again.is_anew), (vec![], first.place, false));
}

/// What others were told can be secret, and nobody has given it to this one.
#[test]
fn given_program_in_a_terminal_when_it_asks_what_a_subagent_does_then_it_is_refused() {
    // Given
    let world = World::new();
    world.tool("claude", CLAUDE);
    world.kw("app", &["project", "add"]);
    let terminal = world.id("app", &["agent", "start", "claude"]);
    world.until_shown(&terminal, "written");
    let member = Member { agent: AgentId::new("ag_other"), ..member(&world) };
    let caller = Caller { session: Some(SessionId::new(terminal)), cwd: None };
    let mut client = Client::connect(&Endpoint::new(world.path("kw")), caller).unwrap();

    // When
    let refused = read(&mut client, &member, None).unwrap_err();

    // Then
    assert!(refused.contains("only the user can see what a subagent does"), "{refused}");
}
