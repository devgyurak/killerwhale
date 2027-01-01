<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/svg/horizontal-reversed.svg" />
    <img src="assets/logo/svg/horizontal.svg" alt="Seiren" width="300" />
  </picture>
</h1>

<p align="center">
  <strong>여러 목소리, 하나의 화음.</strong>
</p>

<p align="center">
  여러 코딩 에이전트에게 저마다의 git 워크트리에서 작업을 나눠 맡기고 잠시 자리를 비워 보세요. 돌아오면 어디서 코드가 충돌했는지, 누가 답을 기다리는지 한 줄로 알려드립니다.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-MIT-23201B?style=flat" alt="라이선스: MIT" />
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux-23201B?style=flat" alt="플랫폼: macOS와 Linux" />
  <img src="https://img.shields.io/badge/built%20with-Rust-23201B?style=flat" alt="Rust로 작성" />
</p>

<p align="center">
  <a href="#시작하기">시작하기</a> · <a href="#기능">기능</a> · <a href="#명령줄">명령줄</a> · <a href="docs/architecture.md">아키텍처</a>
</p>

<p align="center">
  <a href="README.md">English</a> · 한국어
</p>

<p align="center">
  <a href="assets/readme/film.mp4">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="assets/readme/film.jpg" />
      <img src="assets/readme/film.webp" alt="에이전트 셋에게 일을 맡기고 창을 닫습니다. 그동안 두 에이전트의 변경이 충돌하고 테스트 하나가 실패합니다. 돌아오면 그동안 있었던 일이 한 줄로 보입니다. 주황색 에이전트에게 답하고, 모든 워크트리의 클래스 다이어그램을 보고, 코드에 메모를 남긴 뒤 머지 순서를 확인합니다." width="960" />
    </picture>
  </a>
</p>

**당신이 지휘하고, 에이전트가 연주하고, Seiren이 귀 기울입니다.** 여러 코딩 에이전트와 동시에 일하기 위한 개발 환경입니다. 무엇을 만들지 정하면 에이전트가 일하고, 당신이 필요한 순간은 Seiren이 알려 줍니다. Rust로 작성했고, 터미널은 [Ghostty](https://ghostty.org)의 라이브러리를 바탕으로 합니다. [Orca](https://github.com/stablyai/orca)의 기능을 따르지만 별개의 프로그램이며, 한 컴퓨터에서 둘을 함께 실행할 수 있습니다. Seiren도 코딩 에이전트로 만들고 있으며, 변경할 때마다 [이런 검사](docs/agentic-workflow.md)를 거칩니다.

> [!NOTE]
> Seiren은 0.2.0 전까지 killerwhale이라는 이름이었습니다. [업데이트하면 달라지는 점](#killerwhale을-쓰고-있었다면)을 확인하세요.
>
> 아직 초기 단계이며 개발이 진행 중입니다. 제대로 동작하지 않는 것이 있으면 [이슈를 남겨 주세요](https://github.com/devgyurak/seiren/issues). 한국어로 쓰셔도 됩니다.

이 문서는 [영어 README](README.md)를 번역한 것입니다. 둘의 내용이 다르면 영어 문서가 맞습니다. 여기서 링크하는 `docs/`의 문서는 영어로만 제공합니다.

## 자리를 비운 동안

- **에이전트는 계속 일합니다.** 에이전트는 창이 아니라 백그라운드에서 돌아갑니다. 창을 닫거나 창이 비정상 종료되어도 작업은 이어집니다.
- **되돌릴 수 있습니다.** 에이전트가 턴의 시작과 끝을 알려 주면 그 전후의 파일을 남겨 둡니다. 되돌린 것도 취소할 수 있습니다. [되돌리기의 한계](docs/design/conflicts.md#going-back)를 참고하세요.
- **충돌을 일찍 알 수 있습니다.** 머지하기 전에 워크트리끼리 미리 합쳐 봅니다. 커밋하지 않은 변경도 포함합니다.
- **"테스트 통과"라는 말을 확인합니다.** 테스트 명령을 한 번 정해 두면, 요청할 때 Seiren이 에이전트를 거치지 않고 직접 돌립니다. 워크트리의 에이전트가 모두 끝났을 때 알아서 돌릴지는 창에서 물어봅니다. 새 테스트가 기존 코드에서 실패하는지도 확인할 수 있습니다.

테스트는 저장소의 코드를 실행하므로 프로젝트마다 먼저 동의해야 합니다.

## 돌아왔을 때

- **한 줄만 읽으면 됩니다.** 누가 답을 기다리는지, 무엇이 실패하고 충돌했는지, 무엇이 끝났는지 알려 줍니다. 누르면 목록이 열리고, 항목마다 해당하는 곳으로 이동할 수 있습니다.
- **누가 나를 기다리는지 보입니다.** 에이전트가 주황색이면 답을 기다리고 있다는 뜻입니다. Seiren의 터미널에서 직접 실행한 에이전트도 찾아냅니다. 모노레포의 아무리 깊은 폴더에서 실행해도 알맞은 워크트리 아래에 표시합니다.
- **변경의 구조를 먼저 봅니다.** 어떤 클래스와 멤버, 관계가 새로 생기거나 없어졌는지 클래스 다이어그램으로 보여 줍니다.
- **모든 에이전트의 작업을 한눈에 봅니다.** 모든 워크트리의 변경을 파일별로, 또는 클래스별로 겹쳐서 보여 주고, 누가 무엇을 바꿨는지 알려 줍니다.
- **diff에서 바로 답합니다.** 줄에 메모를 남기고 에이전트에게 곧바로 보낼 수 있습니다.
- **무엇부터 머지할지 알 수 있습니다.** 준비된 워크트리를 먼저 시험해 보고, 그다음에는 다른 워크트리와 가장 적게 충돌하는 것을 시험합니다. 충돌하는 것은 맨 뒤로 미룹니다.

## 시작하기

### 내려받기

[최신 릴리스](https://github.com/devgyurak/seiren/releases/latest)에 다음 시스템용 패키지가 있습니다.

| 시스템 | 최소 버전 | 패키지 |
| --- | --- | --- |
| macOS | 15 (Sequoia) | Apple 실리콘은 `arm64`, 인텔은 `x86_64` |
| Linux | glibc 2.35: Ubuntu 22.04, Debian 12, Fedora, openSUSE Tumbleweed나 Leap 16, 또는 그 이후 버전 | `x86_64`와 `aarch64` |

- **macOS**: 디스크 이미지를 열어 앱을 응용 프로그램 폴더로 옮긴 뒤 거기서 실행하세요. 서명되어 있고 Apple의 공증도 받았습니다. [Homebrew](https://brew.sh)로도 설치할 수 있으며, 이때는 `sr`도 `PATH`에 추가됩니다.

  ```bash
  brew install --cask devgyurak/tap/seiren
  ```

- **Linux**: 시스템의 패키지 관리자로 설치하세요. 새 버전도 다른 패키지와 함께 업데이트됩니다.

  Debian과 Ubuntu:

  ```bash
  sudo wget -qO /etc/apt/sources.list.d/seiren.sources https://seiren.dev/apt/seiren.sources
  sudo apt update && sudo apt install seiren
  ```

  Fedora:

  ```bash
  sudo curl -fsSLo /etc/yum.repos.d/seiren.repo https://seiren.dev/rpm/seiren.repo
  sudo dnf install seiren
  ```

  openSUSE:

  ```bash
  sudo zypper addrepo https://seiren.dev/rpm/seiren.repo
  sudo zypper install seiren
  ```

  실행 중인 터미널과 에이전트는 업데이트하는 동안에도, Seiren을 제거한 뒤에도 계속 돌아갑니다. 프로젝트와 설정은 `~/.seiren`에 그대로 남습니다.

  Arch Linux 같은 다른 시스템을 쓰거나 관리자 권한이 없다면 압축 파일을 `~/.local`에 푸세요. 아래 명령은 폴더에 압축 파일이 하나만 있다고 가정합니다. 여러 개라면 원하는 파일의 이름을 적으세요. 창을 띄우려면 Vulkan, `libxkbcommon-x11`, `fontconfig`가 필요합니다.

  ```bash
  mkdir -p ~/.local && tar -xzf seiren-*-linux-$(uname -m).tar.gz -C ~/.local
  ```

  `~/.local/bin/seiren`로 실행합니다. `~/.local/bin`이 `PATH`에 있으면 다시 로그인한 뒤부터 데스크톱 메뉴에도 나타납니다. Debian과 Ubuntu에서는 `PATH`가 자동으로 설정됩니다.

  Arch Linux에서는 필요한 패키지를 먼저 설치하고, 그래픽 카드에 맞는 Vulkan 드라이버도 함께 설치하세요. 메뉴에 나타나게 하려면 데스크톱이 읽는 파일(예: `~/.bash_profile`)에서 `~/.local/bin`을 `PATH`에 추가하세요.

  ```bash
  sudo pacman -S --needed git fontconfig libxkbcommon-x11 vulkan-icd-loader
  ```

  AUR에는 아직 저희 패키지가 없습니다. AUR에 있는 것은 저희가 올린 것이 아닙니다.

  그래픽 카드가 없는 환경에서는 Debian 12의 드라이버(Mesa 22.3)로는 창이 검게만 나왔고, Debian 13의 드라이버(Mesa 25.0)로는 제대로 동작했습니다.

git 2.34 이상과 코딩 에이전트도 하나 이상 필요합니다. 머지하기 전에 충돌을 보려면 git 2.38 이상이 필요합니다.

### killerwhale을 쓰고 있었다면

Homebrew, apt, dnf, zypper로 설치했다면 평소처럼 업데이트하세요. killerwhale 대신 Seiren이 설치됩니다. 디스크 이미지로 설치했다면 killerwhale을 종료하고 Seiren을 응용 프로그램 폴더로 옮긴 뒤 `killerwhale.app`을 지우세요. 압축 파일은 이전 버전 위에 그대로 풀면 됩니다.

- 실행 중인 터미널과 에이전트는 계속 돌아갑니다. 다만 macOS에서는 창의 안내에 따라 데몬을 다시 시작할 때까지 이전 버전에서 실행한 에이전트의 상태가 갱신되지 않습니다.
- 프로젝트, 설정, 워크트리는 이전 버전이 하나도 실행되고 있지 않을 때 Seiren을 처음 시작하면 `~/.killerwhale`에서 `~/.seiren`으로 옮겨집니다. 이전 위치에는 링크가 남습니다.
- 명령은 이제 `sr`입니다. `kw`와 `KILLERWHALE_`로 시작하는 환경 변수도 0.3.0 전까지는 쓸 수 있습니다. 새 변수는 `SEIREN_`으로 시작합니다. 다만 터미널 안에는 `KILLERWHALE_HOME`이 더 이상 없으니 `SEIREN_HOME`을 쓰세요.
- Linux의 `surfraw` 패키지에도 `sr` 명령이 있어서 둘을 함께 설치할 수 없습니다. `surfraw`를 먼저 지우지 않으면 이전 버전에 머뭅니다. macOS에서 Homebrew로 `surfraw`를 설치했다면 `sr`은 계속 그 명령입니다. `brew unlink surfraw`를 실행한 뒤 `brew reinstall --cask seiren`을 실행하세요.
- 설정 백업은 전과 똑같이 복원할 수 있습니다.

### 직접 빌드하기

git, [Rust](https://rustup.rs)(버전은 `rust-toolchain.toml`에서 정합니다), Python 3.11 이상, 그리고 코딩 에이전트가 하나 이상 필요합니다.

macOS에서는 `xcode-select --install`로 Xcode 명령줄 도구를 설치하세요. 여기에 포함된 Python은 버전이 너무 낮습니다. Debian과 Ubuntu에서는 다음을 설치하세요.

```bash
sudo apt-get install build-essential pkg-config libxkbcommon-x11-dev libfontconfig-dev mesa-vulkan-drivers
```

그런 다음 패키지를 빌드합니다.

```bash
git clone https://github.com/devgyurak/seiren.git
cd seiren
scripts/setup_zig.sh          # 한 번만: 터미널 라이브러리를 빌드하는 Zig를 내려받습니다
python3 scripts/package.py    # 패키지가 있는 위치를 출력합니다
```

- **macOS**: `target/package/Seiren.app`을 응용 프로그램 폴더로 옮겨 실행하세요. 빌드한 컴퓨터용으로만 서명되므로 다른 컴퓨터에서는 macOS가 실행을 막습니다.
- **Linux**: `tar -xzf <archive> -C ~/.local`로 압축을 푸세요. Vulkan, `libxkbcommon-x11`, `fontconfig`가 필요합니다.

### 처음 실행할 때

창에서 가장 자주 쓰는 에이전트, 에이전트 설정에 훅을 추가해도 되는지, 터미널의 모양, 첫 프로젝트를 차례로 물어봅니다. 프로젝트가 git 저장소라면 테스트를 알아서 돌릴지도 물어봅니다. 그다음에는 버튼을 하나씩 가리키며 무슨 일을 하는지 짧게 안내합니다. 명령 목록의 "Show me around"(둘러보기)로 이 안내를 다시 볼 수 있습니다. 위쪽의 **Agent** 버튼을 누르면 선택한 워크트리에서 에이전트가 시작됩니다.

## 기능

<table>
<tr>
<td width="45%" valign="middle">

### 돌아오면 한 줄로

창을 닫았거나, 화면을 잠갔거나, 10분 동안 창에서 입력도 클릭도 스크롤도 하지 않으면 자리를 비운 것으로 봅니다. 목록에는 급한 것부터 나옵니다.

아직 보지 않은 것은 다음에 돌아왔을 때도, 다시 시작한 뒤에도 남아 있습니다.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/news-dark.png" />
  <img src="assets/readme/news.png" alt="42분 동안 있었던 일을 알려 주는 창 위쪽의 한 줄과 그 목록. Codex가 권한을 요청했고, 테스트가 하나 실패했고, 새 충돌이 생겼고, 에이전트 둘이 작업을 마쳤습니다" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### 머지하기 전에 보는 충돌

Seiren은 머지하기 전에 모든 머지를 미리 시험해 봅니다. 파일을 누르면 양쪽에서 무엇을 바꿨는지 볼 수 있고, 둘을 합치는 일을 에이전트에게 맡길 수도 있습니다. 에이전트에게 줄 지시는 먼저 읽어 볼 수 있습니다.

그 워크트리에서 일하는 에이전트에게 충돌을 알릴 수도 있습니다. Claude Code, Codex, Gemini, OpenCode, Pi를 지원합니다.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/conflict-dark.png" />
  <img src="assets/readme/conflict.png" alt="두 워크트리에서 바꾼 파일 하나와 나란히 놓인 양쪽의 변경" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### 에이전트와 서브에이전트

누가 일하고 있고, 누가 끝났고, 누가 나를 기다리는지 볼 수 있습니다. macOS에서는 창을 닫아도 메뉴 막대에 표시됩니다. Agents 탭은 누가 누구를 시작했는지 서브에이전트까지 그림으로 보여 줍니다.

에이전트가 다른 에이전트를 지휘할 수도 있습니다. 목표를 여러 작업으로 나누고, 저마다 워크트리를 가진 작업자에게 하나씩 맡깁니다.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/agents-dark.png" />
  <img src="assets/readme/agents.png" alt="에이전트 트리: 서브에이전트를 시작한 Claude Code와 사용자를 기다리는 Codex" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### 모든 워크트리를 한 화면에

"Worktrees"(워크트리) 화면은 모든 워크트리의 변경을 파일별로, 또는 클래스별로 겹쳐서 보여 줍니다. 변경마다 워크트리 이름이 붙어 있고, 충돌하는 파일이 맨 앞에 나옵니다.

누르면 그 코드로 이동하고, 메모를 남기면 그 워크트리의 에이전트에게 전달됩니다.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/worktrees-dark.png" />
  <img src="assets/readme/worktrees.png" alt="워크트리 두 개의 변경을 함께 그린 클래스 다이어그램. 두 워크트리가 모두 Login 클래스의 redirect 메서드를 바꿨습니다" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### 클래스 단위로 보는 변경

어떤 클래스와 멤버, 관계가 새로 생기거나 없어졌는지 보여 주는 클래스 다이어그램부터 보세요. 그다음 코드를 읽고 메모를 남겨 에이전트에게 돌려보냅니다.

클래스 다이어그램은 Java, Kotlin, C#, TypeScript, JavaScript, Python, C++, Rust, Go, Swift, PHP, Ruby를 지원합니다.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/classes-dark.png" />
  <img src="assets/readme/classes.png" alt="새 멤버는 초록색, 없어진 멤버는 빨간색으로 표시한 변경의 클래스 다이어그램" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### 머지 순서

"Merges"(병합) 화면은 준비된 워크트리를 먼저 시험해 보고, 그다음에는 다른 워크트리와 가장 적게 충돌하는 것을 시험합니다. 충돌하는 것은 맨 뒤로 미룹니다. 순서만 제안하며, 머지는 직접 하시면 됩니다.

워크트리마다 지금 파일 그대로 테스트를 통과했는지도 보여 줍니다.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/merges-dark.png" />
  <img src="assets/readme/merges.png" alt="워크트리 두 개의 머지 순서와 첫 번째 워크트리에서 통과한 테스트, 두 번째 워크트리에서 충돌하는 파일" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### 워크트리에서 풀 리퀘스트까지

워크트리마다 그 아래에 결과가 표시됩니다. 바뀐 줄 수, 푸시할 커밋, 충돌, 그리고 풀 리퀘스트와 검사 상태를 볼 수 있습니다.

커밋하고 푸시하고 풀 리퀘스트를 여는 일까지 창에서 할 수 있습니다. 사용자의 `gh`를 그대로 쓰며, 내용을 확인한 뒤에만 풀 리퀘스트를 만듭니다.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/pull-request-dark.png" />
  <img src="assets/readme/pull-request.png" alt="제목과 설명, 머지할 대상 브랜치를 입력하는 새 풀 리퀘스트 대화 상자" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### 언어 서버를 쓰는 편집기

터미널 옆에서 파일을 열고, 검색하고, 편집할 수 있습니다. 검사와 자동 완성, 서식 정리에는 이미 설치된 언어 서버를 쓰며, 아무것도 내려받지 않습니다. Markdown 파일은 목차와 검색, Mermaid 다이어그램을 갖춘 미리 보기로 열리고, 키 하나로 원문을 볼 수 있습니다.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/editor-dark.png" />
  <img src="assets/readme/editor.png" alt="Rust 파일과 그 아래에 rust-analyzer가 알려 준 오류가 보이는 편집기" width="100%" />
</picture>
</td>
</tr>
</table>

이런 기능도 있습니다.

- **워크트리**마다 포트를 10개씩 나눠 주므로 개발 서버의 포트가 겹치지 않습니다. 워크트리를 제거하면 커밋하지 않은 것까지 함께 보관합니다. git이 무시하는 캐시는 제외합니다.
- **터미널**을 탭과 분할 화면으로 쓸 수 있습니다. 색상, 글꼴, 단축키는 사용자의 Ghostty 설정을 따릅니다.
- **복원.** 비정상 종료되거나 다시 시작한 뒤에도 탭, 폴더, 이전 출력을 되살립니다. 어떤 대화를 하고 있었는지 알려 준 에이전트는 그 대화를 이어 갑니다.
- **다른 터미널의 에이전트도 찾습니다.** `sr agent list`로 에이전트와 실행 중인 폴더를 볼 수 있습니다.
- **컴퓨터 사용.** 허용하면 에이전트가 다른 앱의 창을 읽고 조작할 수 있습니다.
- **되돌리기.** 파일을 에이전트의 턴이 시작되기 전 상태로 되돌립니다.
- **도중에 에이전트 바꾸기.** Claude Code가 시작한 일을 Codex가 이어받을 수 있습니다. 그때까지 나눈 대화도 함께 넘어갑니다.
- **요금제 한도**를 상태 표시줄에서 볼 수 있습니다. 프로젝트에서 쓰는 에이전트가 한도를 얼마나 썼는지 보여 주고, 누르면 모든 한도와 초기화되는 때가 보입니다. 허용하면 Claude Code는 한도가 초기화된 뒤 스스로 이어서 일합니다.
- **비용과 성적.** 작업마다 든 비용, 첫 테스트를 얼마나 자주 통과했는지, 리뷰 뒤에 얼마나 고쳤는지를 에이전트별로 보여 줍니다.
- **단축키와 설정**을 검색할 수 있는 한 화면과 `~/.seiren/settings.toml` 파일 하나에 모았습니다. 어떤 알림을 받을지, 창을 한국어로 볼지 영어로 볼지도 고를 수 있습니다.
- **설정 백업.** 설정을 암호화해 내 git 저장소에 백업합니다. 그 저장소에 접근할 수 있는 컴퓨터라면 어디서든 암호로 복원할 수 있습니다.
- **잠자기 방지.** 에이전트가 일하는 동안에는 컴퓨터가 도중에 잠들지 않게 합니다.

## 지원하는 에이전트

Claude Code, Codex, Grok, Pi, Gemini, OpenCode, GitHub Copilot을 지원합니다. <!-- sync: crates/kw-core/src/agent/catalog.rs::AgentKind -->

에이전트는 사용자의 계정으로 실제 터미널에서 실행됩니다. 다른 명령줄 프로그램도 모두 터미널에서 실행할 수 있지만 에이전트로 표시되지는 않습니다.

에이전트가 일하는 중인지, 사용자가 필요한지, 끝났는지 알릴 수 있도록 Seiren은 설치된 에이전트의 설정에 훅을 추가합니다. 대상은 Claude Code, Codex, Grok, Gemini, Copilot, Pi, OpenCode입니다. 추가하기 전에 알려 주며, 거절할 수 있습니다. 설정 파일의 나머지 내용은 그대로 둡니다. 나중에 정해도 됩니다.

```bash
sr hooks status           # 훅이 어디에 있는지 봅니다
sr hooks remove codex     # 추가한 항목만 정확히 빼고, 다시 넣지 않습니다
sr hooks install codex    # 다시 넣습니다
sr hooks off              # 앞으로 스스로 추가하지 않고, 이미 추가한 것도 뺍니다
```

`~/.seiren/settings.toml`의 `[agents]` 아래에 `add_hooks = false`를 적거나 명령 팔레트의 "Hooks of agents"(에이전트 훅)에서 끄면 훅을 스스로 추가하지 않습니다.

Codex는 `/hooks`에서 훅을 신뢰한다고 승인해야 실행합니다.

## 명령줄

`sr`는 창과 똑같은 프로젝트, 워크트리, 터미널, 에이전트를 다룹니다. 에이전트도 `sr`를 씁니다. macOS에서는 앱 안의 `Seiren.app/Contents/MacOS/sr`에 있습니다. Linux에서는 `/usr/bin`에 있고, 압축 파일을 풀어 설치했다면 `~/.local/bin`에 있습니다.

```bash
sr project add .                          # 이 폴더가 들어 있는 저장소를 추가합니다
sr worktree create fix-login              # 자기 브랜치를 가진 워크트리를 만듭니다
sr agent start claude "Fix the login" --worktree fix-login
sr status                                 # 프로젝트, 워크트리, 터미널
sr agent tree                             # 누가 누구의 일을 하는지
sr changes fix-login                      # 무엇이 바뀌었는지
sr changes --all                          # 모든 워크트리에서 누가 무엇을 바꿨는지
sr conflicts --all                        # 어느 워크트리의 어떤 파일이 충돌할지
sr merge-order                            # 무엇부터 머지할지
sr check set "cargo test"                 # 이 프로젝트를 테스트하는 명령을 정합니다
sr check run fix-login                    # 에이전트가 뭐라고 하든 직접 돌립니다
sr rewind                                 # 에이전트의 턴마다 그 전후의 파일
sr settings backup --to <repository>      # 설정을 암호화해 내 git 저장소에 백업합니다
sr worktree rm fix-login                  # 실행 중인 것이 없으면 보관합니다
```

`sr --help`는 모든 명령을 보여 주고, `--json`은 스크립트에서 쓸 JSON을 출력합니다. `sr guide`는 에이전트에게 함께 일하는 방법을, `sr computer guide`는 다른 앱을 조작하는 방법을 알려 줍니다.

## 키보드 단축키

| 동작 | macOS | Linux |
| --- | --- | --- |
| 명령 팔레트 | <kbd>⌘ K</kbd> | <kbd>Ctrl Shift K</kbd> |
| 나를 기다리는 다음 에이전트로 이동 | <kbd>⌘ ⇧ U</kbd> | <kbd>Ctrl Shift U</kbd> |
| 새 워크트리 | <kbd>⌘ N</kbd> | <kbd>Ctrl Shift N</kbd> |
| 에이전트 시작 | <kbd>⌘ ⌥ T</kbd> | <kbd>Ctrl Alt T</kbd> |
| 새 터미널 | <kbd>⌘ T</kbd> | <kbd>Ctrl Shift T</kbd> |
| 닫은 탭 다시 열기 | <kbd>⌘ ⇧ T</kbd> | <kbd>Ctrl Alt Shift T</kbd> |
| 오른쪽으로 나누기, 아래로 나누기 | <kbd>⌘ D</kbd>, <kbd>⌘ ⇧ D</kbd> | <kbd>Ctrl Shift D</kbd>, <kbd>Ctrl Alt D</kbd> |
| 변경 사항 리뷰 | <kbd>⌘ ⌥ G</kbd> | <kbd>Ctrl Alt G</kbd> |
| 이름으로 파일 열기 | <kbd>⌘ P</kbd> | <kbd>Ctrl Shift P</kbd> |

설정(<kbd>⌘ ,</kbd> 또는 <kbd>Ctrl ,</kbd>)에서 모든 단축키를 보고 바꿀 수 있습니다. 바꾼 내용은 다른 설정과 함께 `~/.seiren/settings.toml`에 저장됩니다. 이 파일을 직접 편집해도 되며, 저장하면 바로 적용됩니다.

## 내 데이터

모든 데이터는 내 컴퓨터의 `~/.seiren` 또는 `SEIREN_HOME`으로 지정한 폴더에 있습니다. Seiren은 에이전트의 토큰을 읽거나 보내지 않으며, 터미널 출력이나 프롬프트를 로그에 남기지 않습니다.

Seiren이 스스로 네트워크를 쓰는 경우는 네 가지이고, 직접 켜면 하나가 더 있습니다.

- GitHub에 있는 Seiren의 릴리스 목록. 새 버전을 알려 주려고 하루에 한 번, 시작할 때 마지막으로 확인한 지 몇 시간이 지났으면, 또는 직접 확인할 때 살펴봅니다. 사용자에 관한 정보는 보내지 않고, 아무것도 내려받지 않습니다. 설정 파일의 `[window]` 아래에 `new_versions = false`를 적으면 자동으로 묻는 것을 끕니다
- GitHub에 있는 저장소 소유자의 사진
- 풀 리퀘스트의 상태. 창이 앞에 있는 동안 사용자의 `gh`로 확인합니다
- 요금제 한도. 에이전트 프로그램이 각자의 제공업체에 물어봅니다
- 설정 백업. 나만 아는 암호로 암호화해 직접 고른 git 저장소에 올립니다

Markdown 파일에 있는 웹 이미지는 "Load"(불러오기)를 누르거나 설정에서 켰을 때만 불러옵니다.

컴퓨터 사용 기능에는 사용자의 허락이 필요합니다. macOS에서는 명령 팔레트의 "Permissions for computer use"(컴퓨터 사용 권한)에서 권한을 요청합니다. Seiren은 암호 관리자를 조작하지 않으며, 암호 입력란은 절대 읽지 않습니다.

## 개발

```bash
cargo build -p kw && cargo run -p kw-gui    # 디버그 빌드로 창을 실행합니다
cargo nextest run --workspace               # 모든 테스트
cargo clippy --workspace --all-targets -- -D warnings
```

- [아키텍처](docs/architecture.md): 전체 구조를 한 페이지에 담았고, 더 읽을 곳을 알려 줍니다
- [확정 전 결정](docs/decisions.md): 만들면서 무엇을 왜 골랐는지
- [Orca와의 비교](docs/orca-parity.md): 무엇을 옮겼고, 무엇이 왜 다른지
- [에이전트 작업 방식](docs/agentic-workflow.md): 모든 변경에 실행되는 검사
- [기여하기](CONTRIBUTING.ko.md): 이슈는 환영하지만 외부 풀 리퀘스트는 받지 않습니다
- [릴리스](docs/releasing.md): 릴리스를 내는 방법
- [AGENTS.md](AGENTS.md): 사람이든 에이전트든 여기서 코드를 바꾸는 모두가 지킬 규칙

## 라이선스

[MIT](LICENSE)입니다. 다른 사람의 저작물은 [NOTICE.md](NOTICE.md)에 정리되어 있습니다.
