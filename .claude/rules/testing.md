---
paths:
  - "crates/**/*.rs"
---

# 테스트 규칙 (예시: gwt-test 스킬, 기계 검사: scripts/agentic/lint_tests.py)

- 이름은 `given_<상황>_when_<행동>_then_<결과>`, 본문은 `// Given` → `// When` → `// Then`. 실패 검증은 `// When / Then` 으로 합쳐도 된다.
- 테스트 함수 안에서 `if` · `for` · `while` · `loop` · `match` 를 쓰지 않는다. 입력이 여러 개면 테스트를 나누거나 `rstest` 의 `#[case]` 를 쓴다.
- `sleep` 으로 기다리지 않는다. 조건을 기다리는 헬퍼(제한 시간 포함)나 가짜 시계를 쓴다.
- `#[ignore]` 금지. 실물 Ghostty · 에이전트 CLI 가 필요한 테스트는 `live-ghostty`, `live-agents` cargo feature 로 나누고, 돌렸는지 보고한다.
- 기대값은 리터럴로 적는다. 제품 코드로 기대값을 계산하지 않는다. 고친 코드를 되돌리면 실패해야 한다.
- core 단위 테스트는 모듈 안 `#[cfg(test)]`, adapter 는 `crates/<이름>/tests/` 에서 임시 git 저장소, 실제 PTY, 임시 소켓으로 검증한다. git 과 파일 시스템은 목으로 바꾸지 않는다.
- `HOME`, `XDG_*`, `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM` 은 자식 프로세스에 임시 값으로 넘긴다. 테스트 프로세스의 환경 변수는 바꾸지 않는다.
- cwd 나 작업 공간을 다루는 코드는 루트, 깊은 하위 폴더, 연결된 워크트리의 하위 폴더를 모두 테스트한다 (`docs/orca-parity.md#하위-폴더-인식`).
- 테스트할 가치가 큰 곳: 파서와 형식 왕복, 상태 전이, 동시성, 저장과 복구, 데이터 손실, 경로 · 인자 주입. 단순 전달 코드는 테스트하지 않아도 된다.
- Orca 의 테스트나 fixture 를 옮기면 원본 경로를 주석으로 남긴다.
