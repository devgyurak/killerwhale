---
name: doc-sync
description: 코드 변경에 맞춰 docs/ 를 갱신하는 방법. doc-map.toml 매핑, sync 마커, ack, Docs-Ack 커밋 트레일러를 다룬다. 게이트가 "관련 문서가 갱신되지 않았다", "매핑이 없는 파일", "값 불일치" 를 보고했을 때나 새 크레이트를 만들 때 쓴다.
---

# 문서 동기화

```bash
python3 scripts/agentic/doc_sync.py check --working     # 남은 문제
python3 scripts/agentic/doc_sync.py related <파일> ...   # 매핑된 문서
```

| 보고 | 할 일 |
| --- | --- |
| 관련 문서가 갱신되지 않았다 | diff 에서 바뀐 동작 · 값 · 이름 · 형식을 찾아 그 문장만 고친다 |
| 매핑이 없는 파일 | `docs/doc-map.toml` 에 `[[rule]]` 을 추가한다. 설명할 문서가 없으면 만든다 |
| 값 불일치, 심볼 없음 | 코드와 문서 중 무엇이 의도인지 확인하고 틀린 쪽을 고친다 |
| 깨진 링크 | 실제 파일로 고친다 |

값과 이름은 마커로 묶어 두면 다음부터 기계가 잡는다. 문법은 `docs/agentic-workflow.md#문서-동기화`.

문서가 설명하는 내용이 정말 그대로일 때만 ack 한다. 코드를 다시 고치면 무효가 된다.

```bash
python3 scripts/agentic/doc_sync.py ack docs/architecture.md --reason "내부 함수 추출, 동작 동일"
```

커밋할 때는 메시지 끝에 같은 내용을 `Docs-Ack: docs/architecture.md: 내부 함수 추출, 동작 동일` 로 적는다.

코드 변경이 문서의 기존 결정과 충돌하면 문서를 고쳐 맞추지 말고 사용자에게 묻는다.
