---
name: gwt-test
description: killerwhale 의 Rust 테스트를 Given-When-Then 형식으로 쓰는 방법과 예시. 순수 로직, 임시 git 저장소, PTY, 비동기 테스트를 다룬다. 테스트를 새로 쓰거나 고칠 때, lint_tests.py 가 위반을 보고했을 때 쓴다.
---

# GWT 테스트

규칙은 `testing.md`(`.claude/rules/` 또는 `.agents/rules/`)에 있다. 여기는 패턴이다. 예시의 타입은 설명용이다.

## 순수 로직

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_running_agent_when_permission_requested_then_it_needs_input() {
        // Given
        let state = AgentState::Running;

        // When
        let next = state.apply(AgentEvent::PermissionRequested);

        // Then
        assert_eq!(next, AgentState::NeedsInput);
    }
}
```

## 입력이 여러 개

반복문 대신 `rstest` 의 case 를 쓴다. 서로 다른 동작이면 테스트를 나눈다.

```rust
#[rstest]
#[case::leading_dash("-rf")]
#[case::parent_escape("../x")]
fn given_unsafe_name_when_parsing_branch_then_it_is_rejected(#[case] name: &str) {
    // Given
    let input = name;

    // When / Then
    assert_eq!(BranchName::parse(input), Err(BranchNameError::Unsafe));
}
```

## 임시 git 저장소

준비 코드는 `crates/<이름>/tests/support/` 에 둔다. 전역 설정이 새어 들지 않게 환경을 넘긴다.

```rust
pub fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null");
    cmd
}
```

## 기다려야 할 때

`sleep` 대신 이벤트를 받거나, 제한 시간이 있는 헬퍼로 조건을 기다린다. 반복은 헬퍼 안에 둔다.

```rust
// Then
let output = session.read_until(b"ready", Duration::from_secs(5))?;
assert!(output.ends_with(b"ready"));
```

시간이 규칙의 일부면(만료, 재시도) 시계를 포트로 주입하고 값을 앞으로 돌린다.

## 놓치기 쉬운 경계

- 바이트 스트림: 한 바이트씩 넣어도 한 번에 넣은 것과 결과가 같은가
- 경로: 공백, 한글(NFC/NFD), 심볼릭 링크, 이미 있는 디렉터리
- 작업 공간: 저장소 하위 폴더, 워크트리의 하위 폴더, 중첩 저장소, 앞부분만 같은 이름(`app` 과 `app-old`)
- git: 커밋 없는 저장소, detached HEAD, 다른 워크트리가 쓰는 브랜치
- 프로세스: 바로 끝나는 자식, 신호를 무시하는 자식, 손자 프로세스
- 저장: 쓰는 도중 중단, 빈 파일, 새 버전 형식

확인: `python3 scripts/agentic/lint_tests.py <파일>`
