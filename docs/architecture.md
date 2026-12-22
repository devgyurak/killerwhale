# 구조

아직 크레이트가 없다. 이 문서는 첫 코드를 넣을 때 지킬 계층과, 사람이 정해야 하는 결정을 담는다.

## 계층

안쪽은 바깥쪽을 모른다. 크레이트마다 `[package.metadata.killerwhale] layer` 로 계층을 선언하고 `scripts/agentic/lint_crates.py` 가 의존 방향을 검사한다.

| 계층 | 담는 것 | 의존할 수 있는 계층 |
| --- | --- | --- |
| `core` | 규칙, 상태 전이, 형식 파싱. I/O · 런타임 크레이트 금지 | core |
| `app` | 흐름, 포트(trait) | core, app |
| `adapter` | git, PTY, Ghostty, 저장소, 에이전트 CLI 연결. 어댑터끼리 의존 금지 | core, app |
| `bin` | CLI, 데몬, 조립 | 전부 |

## 크레이트

| 크레이트 | 계층 | 책임 |
| --- | --- | --- |
| (예정) | | 첫 기능을 이식할 때 정한다 |

## 워크스페이스 설정

첫 크레이트와 함께 만든다. `lint_crates.py` 가 아래 린트를 요구한다. 툴체인은 `rust-toolchain.toml` 의 1.99.1 이다.

```toml
# Cargo.toml
[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.package]
edition = "2024"
publish = false

[workspace.lints.rust]
unsafe_code = "deny"            # FFI 모듈만 #![allow(unsafe_code)] 로 연다

[workspace.lints.clippy]
undocumented_unsafe_blocks = "deny"
unwrap_used = "deny"
expect_used = "deny"
todo = "deny"
dbg_macro = "deny"
await_holding_lock = "deny"
```

```toml
# clippy.toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-dbg-in-tests = false
```

```toml
# crates/<이름>/Cargo.toml
[package.metadata.killerwhale]
layer = "core"

[lints]
workspace = true
```

## 결정

사용자가 정했다(2026-12-22). 바꾸려면 사용자에게 묻는다.

| 결정 | 내용 |
| --- | --- |
| 터미널 | `libghostty` 를 임베드한다. 설치된 Ghostty.app 을 조종하지 않는다 |
| 화면 | Orca 와 최대한 비슷한 구성에, 다른 ADE 를 참고해 독자적인 디자인을 입힌다 |
| 범위 | 오케스트레이션, 프로젝트 · 세션 관리, 에이전트(harness) 지원, 세션 한도 표시. 다른 ADE 의 좋은 기능도 넣는다 |
| 코드 편집기 | VSCode 스타일의 편집기를 반드시 넣는다. 린트는 지원할 언어를 추려 언어별 도구를 연결한다 |
| 플랫폼 | macOS 와 Linux |
| Orca 와의 관계 | 완전히 별개다. Orca 의 설정 · 데이터 · 소켓 · 환경변수 · 훅을 읽거나 쓰지 않고, Orca 가 바뀌거나 함께 켜져 있어도 서로 영향이 없어야 한다 |

## 열린 결정

에이전트가 권장안으로 먼저 구현하고 여기에 적는다. 프로젝트를 완성할 때 사용자에게 한꺼번에 보고한다.

| 결정 | 지금 구현한 권장안과 이유 |
| --- | --- |
| (없음) | |
