# Harbor SSH · Rust

**Windows에서 쓰는 네이티브 SSH 터미널과 SFTP 클라이언트**

서버에 접속하고 파일을 옮기고 여러 세션을 한 창에서 관리합니다. Rust와 Win32로 만들었으며, 포터블 EXE 하나로 SSH·SFTP와 로컬 CMD·PowerShell을 실행할 수 있습니다.

[빠른 시작](#빠른-시작) · [Windows EXE 빌드](#windows-exe-빌드) · [기존 세션 옮기기](#기존-세션-옮기기) · [원본 Harbor SSH](https://github.com/YunTaeIl/harbor-ssh)

![Harbor SSH에서 SSH 탭과 SFTP 원격 파일 목록을 함께 연 Windows 화면](docs/images/workspace.png)

*테스트용 세션으로 캡처한 Rust 작업공간입니다.*

- **지원 환경** Windows 10 버전 1809 이상 또는 Windows 11 x64
- **실행 파일** `Harbor-SSH-Rust-x64.exe` 또는 버전이 붙은 포터블 EXE

## 빠른 시작

1. [Windows EXE 빌드](#windows-exe-빌드)에서 실행 파일을 만들고 더블클릭합니다.
2. **세션 → + → 새 세션**에서 서버 주소, 포트, 사용자 이름, 인증 방식을 입력한 뒤 **저장 후 연결**을 누릅니다.
3. 처음 접속할 때 나타나는 SHA-256 서버 키 지문을 서버 관리자에게 받은 값과 비교하고 승인합니다. 연결 후 왼쪽의 **SFTP**에서 원격 파일을 엽니다.

## 주요 기능

| 기능 | 사용법 |
| --- | --- |
| **SSH와 로컬 터미널** | 탭을 끌어 순서를 바꾸거나 좌우·상하로 나눕니다. 탭을 별도 창으로 옮길 수 있고, 상단에서 로컬 CMD·PowerShell과 터미널 색상을 바꿀 수 있습니다. |
| **SFTP와 탐색기 연동** | 파일이나 폴더를 탐색기와 원격 파일 목록 사이에서 양방향으로 끌어 놓습니다. 이름 변경, 권한 편집, 다중 선택, 다운로드 이름 충돌 처리를 지원합니다. |
| **세션 보관함** | 폴더에 끌어 놓아 세션을 정리합니다. Shift와 Ctrl로 여러 개를 고른 뒤 함께 연결·삭제·Ping하거나 새 폴더로 묶을 수 있습니다. |
| **Tailscale 장치 가져오기** | Windows Tailscale이 연결된 상태에서 세션 상단의 로고를 누릅니다. 장치 IPv4는 `IPv4(hostname)` 이름과 SSH 포트 22로 저장됩니다. 폴더 우클릭에서 새 주소를 가져올 수 있습니다. |
| **작업공간 프리셋** | 탭과 분할 배치, 분리한 창, SFTP 위치를 이름·설명과 함께 저장합니다. 프리셋은 앱이나 Windows 바로가기에서 열 수 있습니다. |
| **동시 명령** | 현재 창의 연결을 격자로 펼치고 대상 탭에 키보드 입력을 함께 보냅니다. 입력을 받지 않을 탭에 **제외**를 체크합니다. |
| **서버 상태와 SSH 터널** | 연결된 서버의 CPU·메모리·디스크·네트워크를 확인합니다. **세션 편집 → SSH 터널**에서 세션별 로컬 포트 포워딩을 설정합니다. |

**빠른 전환**은 `Ctrl+P`입니다. **최근**에서는 마지막으로 사용한 세션과 프리셋을 각각 최대 5개 다시 열 수 있습니다. 세션 상단의 **Ping**은 한 번 검사하고, 응답한 세션의 아이콘에 작은 원을 표시합니다.

### 파일 관리 팁

- 원격 파일을 우클릭해 **다운로드**를 선택하면 Windows 저장 폴더를 고를 수 있습니다. 이름이 겹치는 파일은 **덮어쓰기**, **이름 변경**, **자동 번호 붙이기** 중에서 선택합니다.
- **터미널 경로 따라가기**를 켜면 셸이 보고한 현재 경로를 따라갑니다. OSC 7·1337을 우선 사용하며, 지원되는 Linux OpenSSH 셸의 작업 폴더도 확인할 수 있습니다.
- 탐색기로 끌어 내려받는 상대 경로가 259자를 넘으면 **다운로드** 메뉴를 사용하세요. 일반 폴더 전송은 최대 깊이 64단계와 100만 항목, 탐색기로 끌어 내려받기는 최대 10만 항목을 지원합니다.

<details>
<summary>Bash에서 터미널 현재 경로 보고 켜기</summary>

아래 한 줄은 현재 셸의 프롬프트에 적용됩니다.

```bash
__harbor_cwd() { printf '\033]1337;CurrentDir=%s\007' "$PWD"; }; [[ $PS1 == *'$(__harbor_cwd)'* ]] || PS1+='\[$(__harbor_cwd)\]'; __harbor_cwd
```

</details>

## 기존 세션 옮기기

### MobaXterm과 WindTerm

**세션 → + → 세션 가져오기**에서 MobaXterm의 `.mxtsessions`, `.moba`, `MobaXterm.ini` 또는 WindTerm의 `terminal/user.sessions`을 엽니다. 미리보기에서 가져올 항목과 저장할 폴더를 고릅니다. 비밀번호는 연결할 때 입력하며, 개인 키 경로는 **세션 편집**에서 확인할 수 있습니다.

### 기존 Harbor SSH

같은 Windows 계정에서 기존 Electron 버전과 Rust 버전이 `%APPDATA%\Harbor SSH`를 함께 사용합니다. 저장된 세션, 서버 키 지문과 프리셋을 그대로 열 수 있습니다. 저장된 비밀번호와 키 암호를 사용하려면 원래 Windows 계정과 저장 폴더의 `Local State`가 필요합니다.

호스트와 포트가 같은 세션은 서버 키 지문을 공유합니다. 지문이 바뀌면 연결이 중단됩니다. 키 교체를 관리자에게 확인한 뒤 **세션 편집 → 저장된 서버 키**에서 이전 지문을 지우고 다음 연결에서 새 지문을 검증합니다.

## Windows EXE 빌드

빌드 PC에 Rust stable `x86_64-pc-windows-msvc` 도구 체인과 Visual Studio Build Tools의 **C++를 사용한 데스크톱 개발**, Windows SDK가 필요합니다. PowerShell에서 실행합니다.

```powershell
git clone https://github.com/dovmfflem/harbor-ssh.git
cd harbor-ssh
.\scripts\build-portable.ps1 -Versioned
```

버전이 붙은 EXE가 `dist/rust/`에 생성됩니다. 기본 파일명인 `Harbor-SSH-Rust-x64.exe`로 빌드하려면 `-Versioned`를 생략하세요.

| 디렉터리 | 구성 |
| --- | --- |
| [native/desktop](native/desktop) | Windows 화면, 로컬 셸과 작업공간 |
| [native/ssh-transport](native/ssh-transport) | SSH 인증·채널, 포트 포워딩과 SFTP |
| [native/profile-store](native/profile-store) | 세션·프리셋 저장소와 Windows 인증 정보 호환 |
| [native/session-import](native/session-import) | MobaXterm·WindTerm 세션 가져오기 |

## 브랜치 안내

기본 브랜치 `rust_v1`은 Rust 1.12.15입니다. **동시 파일 배포**와 같은 이름의 탭에만 번호를 붙이는 변경은 [Rust 1.12.17 개발 브랜치](https://github.com/dovmfflem/harbor-ssh/tree/codex/harbor-rust-1.12.17)에서 확인할 수 있습니다.

<details>
<summary>기존 Electron 소스 빌드</summary>

Node.js 22.12 이상, Windows SDK를 포함한 Visual Studio C++ Build Tools와 Rust `x86_64-pc-windows-msvc` 도구 체인이 필요합니다.

```powershell
npm.cmd ci --omit=optional
npm.cmd run build:shell
npm.cmd run build:import
npm.cmd start
```

기존 Electron 배포 파일은 `npm.cmd run build`로 만듭니다.

</details>

## 라이선스

원본 Harbor SSH의 저작권은 YunTaeIl에게 있습니다. 프로젝트 코드와 문서는 [MIT 라이선스](LICENSE)를 따릅니다. 동봉한 Pretendard 글꼴은 Kil Hyung-jin의 [SIL Open Font License 1.1](app/fonts/OFL.txt)을 따릅니다.

