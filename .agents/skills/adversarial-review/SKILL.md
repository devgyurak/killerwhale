---
name: adversarial-review
description: 코드 변경을 끝내기 전에 하는 적대적 리뷰. 새 컨텍스트의 리뷰어와 다른 모델의 교차 리뷰를 독립적으로 돌리고 지적을 검증해 고친다. crates/ 나 훅·게이트 스크립트를 바꾼 작업의 마무리, "리뷰해줘", PR 전에 쓴다.
---

# 적대적 리뷰

리뷰어에게는 범위만 준다. 구현 의도, 결론, "이건 괜찮다" 같은 말은 넣지 않는다.

## 1. 두 리뷰를 함께 돌린다

| 작성한 도구 | 새 컨텍스트 리뷰 | 다른 모델 리뷰 |
| --- | --- | --- |
| Claude Code | `adversarial-reviewer` 서브에이전트 | `scripts/agentic/cross_review.sh codex` |
| Codex | `adversarial_reviewer` 에이전트 | `scripts/agentic/cross_review.sh claude` |
| Grok | `adversarial-reviewer` 서브에이전트 | `scripts/agentic/cross_review.sh claude` |
| Pi | `scripts/agentic/cross_review.sh pi` | 작성 모델과 다른 회사의 `claude` 나 `codex` |

브랜치 전체를 볼 때는 끝에 기준을 붙인다: `cross_review.sh codex develop`. 교차 리뷰는 몇 분 걸리므로 백그라운드로 돌린다. 결과는 `.git/agentic/reviews/` 에 남는다. CLI 가 없거나 한도에 걸리면 한쪽만 했다고 보고한다.

작은 변경(한 파일, 동작 차이가 뻔한 수정)은 둘 중 하나만 해도 된다. 데이터 삭제, 프로세스 종료, 동시성, `unsafe`, 사용자 설정 수정이 있으면 둘 다 한다.

## 2. 지적을 검증한다

| 결과 | 처리 |
| --- | --- |
| 재현했거나 코드로 확인됨 | 고친다. 가능하면 실패하는 테스트로 먼저 만든다 |
| 근거는 있으나 재현 못 함 | 재현을 시도하고, 안 되면 그렇게 보고한다 |
| 반증됨 | 근거를 한 줄 남긴다 |
| 정책 · 범위 문제 | 고치지 말고 사용자에게 묻는다 |

## 3. 마무리

고친 뒤 검증을 다시 돌린다. `develop` 에 병합하려면 Fable(`adversarial-reviewer`)과 다른 모델의 마지막 판정이 모두 `SHIP` 이어야 한다. 하나라도 아니면 고친 부분을 다시 리뷰하게 한다. 판정을 받으려고 리뷰어에게 결론을 알려 주거나 범위를 줄이지 않는다. 보고에는 리뷰어별 판정, 고친 지적, 반증한 지적과 근거, 남은 것을 적는다.
