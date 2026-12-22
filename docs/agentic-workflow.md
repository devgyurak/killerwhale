# 에이전트 워크플로

Claude Code · Codex · Grok · Pi 가 같은 규칙, 스킬, 검사를 쓴다. 정본은 `AGENTS.md`, `.claude/`, `scripts/` 다. 지켜야 하는 것은 프롬프트가 아니라 결정적 검사(에이전트 훅 → git 훅 → CI)로 강제한다.

## 도구별 연결

| | Claude Code | Codex | Grok | Pi |
| --- | --- | --- | --- | --- |
| 지시문 | `CLAUDE.md` → `AGENTS.md` | `AGENTS.md` | `AGENTS.md`, `CLAUDE.md` | `AGENTS.md` |
| 경로별 규칙 | `.claude/rules/` 자동 | `.agents/rules/` 직접 읽음 | `.claude/rules/` | `.agents/rules/` 직접 읽음 |
| 스킬 | `.claude/skills/` | `.agents/skills/` | `.agents/skills/`, `.claude/skills/` (이름으로 중복 제거) | `.agents/skills/` |
| 서브에이전트 | `.claude/agents/` | `.codex/agents/*.toml` | `.claude/agents/` | 없음. `.pi/prompts/` 를 현재 세션에서 실행 |
| 훅 | `.claude/settings.json` | `.codex/hooks.json` | `.claude/settings.json` | `.pi/extensions/workflow.ts` |

`.agents/`, `.codex/agents/`, `.pi/` 는 `sync_agent_assets.py` 가 만드는 생성물이다. 생성기는 자기가 마지막에 쓴 내용이거나 커밋된 내용 그대로인 파일만 덮어쓰거나 지운다. 직접 고친 파일과 정본이 없는 `.agents/` 파일은 남기고 알린다. 직접 고치면 가드가 막고, 정본과 다르면 Stop 게이트 · pre-commit · CI 가 잡는다.

Grok 은 Claude 호환 기능으로 `.claude/` 를 직접 읽는다. `.grok/hooks/` 에 같은 훅을 또 두면 관리할 곳만 늘어나므로 두지 않는다. `~/.grok/config.toml` 에서 `[compat.claude]` 를 껐다면 훅이 돌지 않는다. `.grok/` 에는 교차 리뷰용 샌드박스만 있다.

## 처음 설정

```bash
pre-commit install                             # git 훅 (pre-commit, commit-msg)
python3 scripts/agentic/sync_agent_assets.py   # 생성물 확인
```

**에이전트는 저장소 루트에서 켠다.** Claude Code 와 Pi 는 하위 폴더에서 켜면 이 저장소의 훅을 읽지 않는다([확인 결과](orca-parity.md#하위-폴더-인식)). 그때도 pre-commit 과 CI 는 돈다.

네 도구 모두 프로젝트를 신뢰해야 프로젝트 훅이 돈다. Claude Code · Codex · Pi 는 처음 열 때 묻고, Codex 는 `/hooks` 에서 훅을 따로 승인한다. Grok 은 `grok --trust` 나 `/hooks-trust` 를 쓴다. Python 3.11 이상이 `python3` 로 잡혀야 하고, Pi 어댑터 테스트에는 Node 22.18 이상이 필요하다.

## 훅

| 시점 | 스크립트 | 하는 일 |
| --- | --- | --- |
| 세션 시작 | `session_start.py` | 작업 규약과 남은 문서 부채를 알려 준다 |
| 도구 실행 전 | `guard.py` | 비밀 · 자격 증명 접근, 생성물과 Orca 참조본 수정, 사용자의 실제 에이전트 · Ghostty 설정 수정, git 훅 우회, force push, 강제 워크트리 삭제, 이름으로 프로세스 종료, `cargo publish` 를 막는다 |
| 편집 후 | `post_edit.py` | 테스트 규칙, 크레이트 계층, 문서 마커를 검사하고 생성물을 다시 만든다. 편집한 파일을 고쳐 쓰거나 느린 검사를 하지는 않는다 |
| 종료 전 | `stop_gate.py` | 변경이 있으면 문서 · 테스트 규칙 · 계층 · 생성물을 검사한다. Rust 가 바뀌었으면 fmt, clippy, 테스트도 돌린다 |

- 가드는 실수를 막는 장치이지 보안 경계가 아니다. 셸로 우회할 수 있다. heredoc 으로 파일에 쓰는 본문은 명령으로 보지 않는다. 폴더 전체 검색은 막지 않고 `.gitignore` 가 `.env` 를 거르는 데 기댄다.
- 종료 게이트는 같은 문제로 3번 연속 막은 뒤에는 경고하고 놓아준다. 같은 문제는 pre-commit 과 CI 에서 다시 걸린다. clippy 와 테스트는 pre-commit 에 넣지 않았다.
- 에이전트가 같은 저장소의 다른 워크트리로 옮겨 가면 편집 · 종료 훅은 그 워크트리의 스크립트에 검사를 넘긴다. 그 브랜치에 훅이 없으면 검사하지 못했다고 알린다. 연속 차단 횟수는 세션마다 따로 센다.
- 훅 스크립트가 비정상 종료하면 Claude Code · Codex · Grok 은 도구를 그대로 실행하고 Pi 는 막는다.
- Pi 의 종료 게이트는 이미 끝난 답변을 취소하지 못하고 후속 메시지로 수정을 이어 간다. 사용자가 취소했거나 모델 오류로 끝나면 돌지 않는다.
- 훅을 고치면 `python3 -m unittest discover -s scripts/agentic/tests` 와 `node --test scripts/agentic/tests/pi-workflow.test.mjs` 를 돌린다.

## 서브에이전트

컨텍스트를 분리해야만 얻는 것이 있을 때만 둔다.

| 이름 | 얻는 것 | 권한 |
| --- | --- | --- |
| `orca-scout` | 큰 TypeScript 원본을 읽은 기록을 메인 컨텍스트에서 뺀다 | 읽기 |
| `adversarial-reviewer` | 작성자의 결론에 물들지 않은 판단 | 읽기 |

테스트 작성, 문서 갱신, `unsafe` 검토용은 두지 않았다. 앞의 둘은 구현 맥락이 있는 세션이 더 잘하고, `unsafe` 는 적대적 리뷰가 다룬다. 새로 추가하려면 여기에 분리해야 하는 이유를 적는다.

Codex 에서는 읽기 전용 샌드박스 때문에 `orca_scout` 가 원본을 새로 받을 수 없다. 메인 세션이 `orca_ref.sh get` 으로 먼저 받는다.

## 리뷰

순서는 `adversarial-review` 스킬에 있다. `cross_review.sh` 는 리뷰어를 별도 프로세스로 띄우고 `adversarial-reviewer.md` 본문을 지시문으로 준다.

| 리뷰어 | 격리 |
| --- | --- |
| `codex` | `--sandbox read-only`. 사용 한도에 걸리면 `grok` 으로 넘긴다 |
| `grok` | `.grok/sandbox.toml` 의 `killerwhale-review`. 저장소 쓰기와 비밀 읽기를 커널이 막는다 |
| `claude` | 편집 도구 없음, 허용한 명령만 실행 |
| `pi` | 셸 없이 읽기 도구만. 변경 내용은 diff 파일로 준다 |

`### 판정:` 줄이 없는 출력은 실패로 처리한다. 결과는 `.git/agentic/reviews/` 에 남는다. 각 CLI 는 사용자의 로그인과 사용량을 쓰고, 읽은 코드를 해당 모델 제공자에게 보낸다.

## 문서 동기화

- **매핑**: `docs/doc-map.toml` 이 코드와 문서를 잇는다. 매핑된 코드만 바뀌고 문서가 그대로면 위반이다. 감시 대상인데 매핑이 없어도 위반이다.
- **ack**: 문서에 바꿀 내용이 없을 때 `doc_sync.py ack <문서> --reason "…"`. 커밋에는 `Docs-Ack: <문서>: <이유>` 트레일러를 메시지 마지막 단락에 쓴다. CI 는 매핑 코드를 마지막으로 바꾼 커밋이나 그 뒤 커밋의 트레일러만 인정한다. 스쿼시 병합이면 트레일러를 마지막 단락에 남긴다.
- **sync 마커**: 문서의 값과 이름을 Rust 소스와 대조한다.

```markdown
패널은 최대 <!-- sync: crates/<크레이트>/src/limits.rs::MAX_PANES -->8<!-- /sync -->개다.
<!-- sync: crates/<크레이트>/src/session.rs::SessionState -->
```

닫는 태그가 있으면 `const` · `static` 의 리터럴 값이 같아야 한다. 없으면 그 이름의 항목이 있기만 하면 된다. 코드 블록과 인라인 코드 안의 마커는 검사하지 않는다.
