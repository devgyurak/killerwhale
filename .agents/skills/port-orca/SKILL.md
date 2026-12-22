---
name: port-orca
description: Orca(stablyai/orca, TypeScript)의 기능을 killerwhale 의 Rust 로 이식하는 절차. 고정 커밋의 원본에서 동작 명세를 뽑고, 범위를 정하고, 원본 테스트로 동등성을 확인한다. "Orca 의 X 를 옮겨줘", "Orca 는 이걸 어떻게 해?", 이식 상태 갱신, 기준 커밋을 올릴 때 쓴다.
---

# Orca 기능 이식

파일을 번역하지 않는다. 동작을 확인하고 Rust 로 다시 설계한다.

## 1. 범위

`docs/orca-parity.md` 에서 기능의 상태와 원본 위치를 찾는다. 표에 없거나 `제외` 면 옮기기 전에 사용자에게 확인한다. 한 번에 사용자가 관찰할 수 있는 동작 하나만 옮긴다.

## 2. 원본 받기

```bash
scripts/agentic/orca_ref.sh ls src/main/agent-launch    # 목록만
scripts/agentic/orca_ref.sh get src/main/agent-launch src/shared/worktree
rg --no-ignore '<찾을 것>' .upstream/orca/src/main/agent-launch
```

커밋은 `docs/orca-upstream.toml` 에 고정돼 있다. GitHub 의 최신 `main` 이나 기억에 기대지 않는다.

## 3. 동작 명세

원본이 파일 서너 개를 넘으면 `orca-scout` 서브에이전트에 맡긴다. 기능 이름, 받아 둔 디렉터리, 알고 싶은 것을 적는다. Pi 는 새 세션에서 `/orca-scout <범위>` 를 쓴다. 작으면 직접 읽는다.

명세의 핵심 항목은 원본 코드를 열어 확인한다. 특히 데이터 손실, 프로세스 종료, 파일 · 소켓 형식.

## 4. 결정

| 원본의 것 | 처리 |
| --- | --- |
| 사용자가 관찰하는 동작, 외부 형식 | 같게 만든다 |
| 주석이나 테스트로 남은 함정 | 같은 실패를 막는 테스트를 만든다 |
| cwd → 작업 공간 판정 | 옮기지 않는다. `docs/orca-parity.md#하위-폴더-인식` 대로 만든다 |
| Electron IPC, React 상태, Node 우회 코드 | 옮기지 않는다 |
| 옛 버전 호환 · 마이그레이션 | 옮기지 않는다. Orca 데이터를 읽기로 한 경우만 예외 |
| 이미 Rust 인 것(`native/`) | 그대로 쓸지 먼저 검토한다 |

같은 기능은 Orca 와 같게 동작시킨다. 예외는 하위 폴더 인식이다. 다르게 만들었으면 `docs/orca-parity.md#의도적으로-다른-점` 에, Orca 에 없는 기능을 더했으면 `#더한-기능` 에 이유와 함께 적는다. Orca 의 설정 · 데이터 · 소켓을 함께 쓰는 연동은 만들지 않는다.

## 5. 구현

`feature` 스킬 2단계부터 이어 간다. 원본 테스트의 입력과 기대값을 옮기면 동등성을 가장 싸게 확인할 수 있다.

## 6. 라이선스

Orca 는 MIT(Copyright (c) 2026 Lovecast Inc.)다. 코드, 테스트, fixture 를 상당 부분 옮기면 파일 머리에 원본 경로와 커밋을 적고, 루트 `THIRD_PARTY_NOTICES.md` 에 Orca 의 저작권 표시와 MIT 전문을 넣는다. 원본은 `.upstream/orca/LICENSE`.

## 7. 상태 갱신

`docs/orca-parity.md` 의 상태, 크레이트, 남은 차이를 고친다. 명세를 모두 확인했을 때만 `완료` 로 바꾼다.
