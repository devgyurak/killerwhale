---
name: feature
description: killerwhale 에서 기능 추가·버그 수정·리팩터링을 할 때 따르는 순서. 명세 확인, 계층 배치, 실패하는 테스트, 구현, 문서 동기화, 검증, 적대적 리뷰. crates/ 코드를 바꾸는 요청이면 이 스킬로 시작한다.
---

# 기능 작업 순서

문서나 설정만 고칠 때는 1, 5, 6단계만 한다.

## 1. 명세

- `python3 scripts/agentic/doc_sync.py related <고칠 파일>` 이 알려 주는 문서를 읽는다.
- Orca 에 있는 기능이면 `port-orca` 스킬로 동작 명세를 먼저 만든다.
- 에이전트, cwd, 작업 공간을 다루면 `docs/orca-parity.md#하위-폴더-인식` 의 표를 완료 조건에 넣는다.
- 버그면 원인을 재현부터 한다.
- 완료 조건을 관찰할 수 있는 문장으로 적는다. 예: "데몬을 다시 시작해도 돌던 셸의 PID 가 같다."
- `docs/architecture.md#결정` 과 어긋나면 사용자에게 묻는다. 새로 정할 것은 권장안으로 구현하고 `#열린-결정` 에 이유와 함께 적는다.

## 2. 배치

`docs/architecture.md#계층` 으로 위치를 정한다. 새 크레이트는 다음을 같은 변경에 넣는다.

- `Cargo.toml` 의 `[package.metadata.killerwhale] layer` 와 `[lints] workspace = true`
- `docs/doc-map.toml` 매핑, `docs/architecture.md` 크레이트 표

첫 크레이트라면 `docs/architecture.md#워크스페이스-설정` 의 루트 `Cargo.toml` · `clippy.toml` 도 만든다.

## 3. 실패하는 테스트

`gwt-test` 스킬로 쓰고, 기대한 이유로 실패하는지 확인한다. 단순 전달 코드처럼 테스트 가치가 낮으면 쓰지 않은 이유를 보고한다.

## 4. 구현

core → app → adapter → bin 순서. 고치는 동안에는 `cargo nextest run -p <크레이트> <이름>` 만 돌린다.

## 5. 문서

바뀐 동작을 매핑 문서에 반영한다. 게이트가 막으면 `doc-sync` 스킬.

## 6. 검증

Stop 게이트가 돌리는 검사는 `AGENTS.md#완료-조건` 에 있다. 끝내기 전에 직접 돌려 결과를 확인한다. 실제로 실행해 볼 수 있는 변경이면 임시 `HOME` 과 임시 저장소에서 바이너리를 실행해 완료 조건을 확인한다.

## 7. 적대적 리뷰

코드 변경이면 `adversarial-review` 스킬. 확인된 지적을 고치고 6으로 돌아간다.

## 8. 보고

바꾼 것, 돌린 명령과 결과, 리뷰 지적과 처리, 확인하지 못한 것, 사용자가 정할 것.
