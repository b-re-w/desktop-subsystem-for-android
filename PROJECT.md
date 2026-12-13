# PROJECT

DSA의 로드맵이다. 앞으로 할 일과 아직 정하지 않은 것만 적는다.

- 왜 이렇게 만드는지와 결정: [docs/INTENT.md](docs/INTENT.md)
- 무엇을 약속하는지(요구사항과 수용 기준): [docs/SPEC.md](docs/SPEC.md)
- 조사와 측정: [docs/RESEARCH.md](docs/RESEARCH.md)
- 이미 나온 것: [CHANGELOG.md](CHANGELOG.md)

## 이 문서를 고치는 때

1. 릴리스할 때마다 고친다. 그 릴리스로 끝난 항목은 지우고 CHANGELOG에 남긴다.
2. 소유자가 답한 질문은 지우고, 답은 INTENT와 SPEC에 결정으로 적는다.
3. 새로 미루는 일이나 새로 생긴 질문은 생긴 그 변경에서 여기에 더한다. 다른 문서에는 이 문서의 항목을 가리키기만 한다.

## 다음 릴리스 후보

순서와 묶음은 소유자가 정한다.

| 항목 | 내용 | 근거 |
|---|---|---|
| 메모리 | 1.0 뒤로 미룬 줄이기 작업. 진단 1, 3, 6, 7부터 | RESEARCH R55 |
| 대기 CPU | 남은 주기 타이머를 이벤트로 바꾼다. 창 관리자의 500 ms 최소 간격은 PC 확인 뒤 | NFR-3 |
| YouTube | 1.0 뒤로 미룬 8개 문제. 6은 소유자 지시를 기다린다 | RESEARCH R58 |
| 플랫폼 정책을 core로 | 플랫폼마다 따로 있는 정책을 core로 옮기는 20단계, 단계마다 PR 하나 | ARCHITECTURE |
| 1.2.0 | 지금 코드로 `preview`에서 준비한다. 버그 수정은 `preview`로 보낸다 | INTENT D16 |
| 중립 코드를 `dsx/`로 | 합성기, 창 규칙, 전원, 메모리, 디스크, 업데이트를 떼어 `dsx/`의 층 폴더로 옮긴다. Core sync가 DSX로 가져간다. `session.rs`가 안드로이드 프로토콜에 묶여 있는 것이 걸림돌이다 | INTENT D34 |
| 1.3.0 새 구조 | 커널 프로세스와 격리 칸(`develop`). fork 비용과 COW 정확성, WHP exit 왕복과 앱을 쓸 때의 초당 시스템 콜 수, 시그널과 `futex`와 `ptrace`, 호스트 캐시 위 파일 일관성, 커널 프로세스의 실제 메모리를 먼저 잰다. 앱이 없을 때 실제 RAM 100 MiB 미만이 목표다 | INTENT D1 |

## 새 구조의 측정 (1.3.0)

INTENT D1과 D8이 먼저 재라고 한 것이다. 수치는 RESEARCH에, 목표를 넘으면 SPEC 항목에 적는다.

| 측정 | 무엇을 | 근거 |
|---|---|---|
| 지금 DSA의 기준값 | 새 구조를 만들기 전에 VM 구조에서 앱 없이 쉴 때, FLO를 연 때, Play 서비스가 깨어날 때의 실제 RAM(private와 PSS, 익명과 파일) | INTENT D1, D8, SPEC NFR-1 |
| zygote fork | fork 한 번의 시간과 COW로 나뉘는 페이지 수, 앱 시작 시간 | INTENT D1 |
| 시스템 콜 비용 | WHP exit 한 번의 왕복 시간, FLO를 쓸 때의 초당 시스템 콜 수, binder `mmap`의 비용 | INTENT D1 |
| 커널 정확성 | 시그널, `futex`, `ptrace`의 동작 | INTENT D1 |
| 파일 일관성 | 호스트 캐시 위 `/data`의 쓰기 순서, `fsync`, 갑작스러운 종료 뒤 상태 | INTENT D11 |
| 쉴 때 RAM | 앱 없이 100 MiB 미만인지, FLO를 연 때의 값 | SPEC NFR-1 |
| 백그라운드 깨어남 | 쉬는 동안 깨어나는 프로세스와 횟수, 그 CPU와 메모리 비용 | INTENT D7, D9 |
| 호환성 | CTS 통과율을 VM 구조와 견준다 | INTENT D1 |

설계 문서(2026-12-13)의 원문:

가장 큰 위험은 Windows `arch/`의 메모리 관리가 진짜 커널의 기대를 정확히, 빠르게 따르느냐다. 여기서 막히면 구조 전체가 막히므로 이것부터 시험한다.

1. zygote의 fork: 격리 칸에 메모리를 붙이고 떼는 비용과 COW 정확성
2. binder의 메모리 매핑
3. 시그널, `futex`, `ptrace`
4. 커널 파일 시스템이 Windows 캐시를 쓸 때 `/data`의 쓰기와 일관성
5. 앱이 없을 때와 FLO를 띄웠을 때의 실제 RAM

zygote는 fork를 자주 하므로, 격리 칸에 메모리를 붙이고 떼는 비용이 충분히 빠른지가 핵심 질문이다.

세 값은 Windows `arch/`를 만들기 전에 지금 DSA에서 먼저 잴 수 있다. 쉬는 Android가 건드리는 메모리, 초당 시스템 콜 수, CTS 기준 통과율이다.

남은 측정: 커널 프로세스의 실제 크기(지금 VM 커널은 회수 불가 slab 77, 페이지 표 28, vmalloc 41 MiB), 호스트가 건드리지 않은 페이지를 내보내는 속도, 앱이 떠 있을 때의 값.

이 구조에서는 앱의 시스템 콜 하나가 격리 칸을 나갔다 오는 일(VM exit) 한 번이 된다. 2026-12-06에 이 비용이 성패를 가른다고 봤고, 아직 재지 않았다. 아래 수치는 모두 추정이다.

줄일 방법의 후보(모두 미확인): 커널 없이 처리할 수 있는 가벼운 호출(`clock_gettime` 같은 vDSO)은 격리 칸 안에서 끝내고, binder처럼 자주 도는 경로는 한 번의 exit에 여러 일을 묶는다. 첫 시험은 **WHP exit 왕복 시간과, FLO를 쓸 때 Android의 초당 시스템 콜 수**를 재는 것이다.

다시 확인할 것:

Win32 API에는 fork가 없지만 NT 커널에는 있다. WSL1의 `lxcore.sys`는 NT 메모리 관리자에게 주소 공간을 copy-on-write로 복제하게 해서 fork를 처리했다. 사용자 모드에서도 `RtlCloneUserProcess`, `NtCreateProcessEx`로 부를 수 있다. (기억에 기대른 내용이며 문서를 다시 확인하지 않았다.)

- WSL은 Terminal에 들어 있는 동적 프로필 생성기로 등록된다. 제3자 프로그램은 **JSON 프래그먼트 확장**으로 등록한다. 설치 프로그램이 모든 사용자용은 `%ProgramData%\Microsoft\Windows Terminal\Fragments\DSA`, 사용자별은 `%LOCALAPPDATA%\Microsoft\Windows Terminal\Fragments\DSA`에 JSON 파일을 둔다. (경로는 기억에 기대른 것이며 문서를 다시 확인해야 한다.)

## VM 경계 목표 (1.2.x, `preview`)

1.2.x의 VM 구조에서 INTENT_legacy D33이 허물기로 한 경계를 하나씩 줄인다. 순서는 소유자가 정한다.

| 경계 | 지금 | 다음 일 | 근거 |
|---|---|---|---|
| 시스템 이미지의 게스트 페이지 캐시 | DAX 구현됨, 기본 꺼짐(`direct_mapped_images`), PC에서 재지 않음 | 소유자 PC에서 켜고 끈 상태의 게스트 캐시, vmmem 상주, private를 견주고 기본값을 정한다(Q12) | RESEARCH R39, R61 |
| 그래픽 메모리 복사 | 장치 거부와 대체 경로 복사를 고치는 중(#1264, #1267) | PC에서 장치가 시작되는지, 대체 경로가 복사하지 않는지 확인 | SPEC_legacy PR-7 |
| 대기 중 백그라운드 | 재지 않음 | 모던 스탠바이 동안 VM이 멈추는지, 알람과 푸시가 오는지, 깨어난 뒤 시계를 소유자 PC에서 잰다 | INTENT_legacy D7, D33 |
| 이중 압축 | 조사 전 | 게스트 zram과 Windows 메모리 압축이 같은 페이지를 두 번 다루는지 잰다 | INTENT_legacy D33 |
| 장치 독점 | 조사 전 | 장치마다 호스트 앱과 동시에 쓸 수 있는지 표로 만든다 | INTENT_legacy D5, D33 |
| LAN 기기 찾기와 네트워크 전환 | NAT, 조사 전 | Cast, mDNS, 프린터 찾기와 Wi-Fi 전환 뒤 재연결을 잰다 | INTENT_legacy D33 |
| 공유 폴더 | 9P | 1.3.0의 새 구조에서 커널 프로세스가 호스트 파일을 직접 쓰면 이중 캐시가 사라진다 | SPEC_legacy FR-29, SPEC_legacy §7 |
| 앱별 자원 표시와 백그라운드 우선순위 | `dsa memory`가 일부를 보인다 | 백그라운드 cgroup을 호스트의 낮은 우선순위로 잇는 방법을 조사한다 | INTENT_legacy D8, D33 |

## 호스트 확장

| 항목 | 상태 | 근거 |
|---|---|---|
| macOS 호스트 | 개발 중, 출시 전. Windows 다음 대상이다 | INTENT D13, CHANGELOG 1.1.0 |
| Linux 호스트 | 개발 중, 출시 전. macOS 다음이다 | INTENT D13, CHANGELOG 1.1.0 |
| macOS와 Linux 패키징과 업데이트 | 명세는 있고 출시 전 | SPEC FR-15 |
| macOS에서 빠진 기능 | 별도 PR로 채운다 | ARCHITECTURE V7 |
| Android, WebAssembly 호스트 | 호스트로 정했다(2026-12-13). Android 호스트는 게스트 커널과 통과, WebAssembly는 wasm으로 빌드한 커널이다. 구현 전 | INTENT D1, D12 |
| iOS 호스트 | 조사 중(2026-12-07 소유자 요청). Q17 | RESEARCH R76 |

## 나중으로 미룬 일

| 항목 | 시작 조건 | 근거 |
|---|---|---|
| 폰 VM 백엔드 (옛 M10) | 1.0(옛 M9) 뒤. 폰 하나에서 USB 왕복 시간을 재는 것부터 | INTENT_legacy D26, SPEC_legacy FR-33, RESEARCH R21 |
| 네트워크, 파일 공유, USB, 호스트 HAL을 커널 프로세스의 호스트 호출로 바꾸기 | 1.3.0, `develop`의 새 구조 작업. 1.2.0(`preview`)은 지금 구현 그대로 | SPEC 각 항목의 "지금 구현과의 차이" |
| 공유 메모리의 다음 대상 | 카메라 프레임, 큰 클립보드와 끌어 놓기 파일, 오디오 버퍼. 소유자 합의 뒤 | SPEC PR-7 |
| dxg 그래픽 경로 | 연구만 한다. zero-copy 뒤에도 게임 측정 차이가 크게 남을 때 다시 본다 | INTENT D4, RESEARCH R57 |
| HWUI Skia 명령 원격 | 선택적 개선 | INTENT D4 |
| `dxil.dll` 배포 | 소유자가 오픈 소스 구성의 예외를 허락할 때 | INTENT D4, NFR-7 |
| winget과 Microsoft Store 배포, 릴리스 코드 서명 | 소유자가 다시 시작할 때. 서명 공급자(Q7)부터 정한다 | SPEC FR-37, RESEARCH R74 |
| Linux 패키지 저장소(apt, dnf) 공개 | 소유자가 다시 시작할 때. 서명 키 시크릿 `DSA_REPO_GPG_KEY`를 넣는 것부터 한다. GitHub Pages는 이미 https다. 그때까지 Linux 패키지는 저장소를 등록하지 않고, 새 버전은 릴리스에서 받는다 | INTENT D22, SPEC FR-15 |
| 옮긴 디스크의 `/data` 줄이기 | 볼륨 크기로 커진 1.1.0 이전 디스크의 그룹 메모리(약 1 MiB)와 비트맵 캐시가 문제로 재어질 때. 오프라인 `resize2fs`와 undo 파일 | INTENT_legacy D31, SPEC_legacy NFR-9, RESEARCH R78 |
| Linux와 macOS 호스트의 디스크 따라가기 | Windows의 대안 C가 PC에서 확인된 뒤. core의 볼륨 값과 bootconfig를 두 호스트가 넘기기만 하면 된다 | INTENT_legacy D31, D9, SPEC_legacy NFR-9 |

## 정해 주셔야 할 것

| ID | 질문 | 근거 |
|---|---|---|
| Q4 | Google 서비스 대안(microG)을 선택지로 줄지. Play 설치 도구(FR-32)와 대체 스토어(FR-41)는 이미 있다 | SPEC FR-32, FR-41 |
| Q7 | 창 프로그램의 코드 서명: 방식, 인증서 출처, 설치 위치 | SPEC FR-37 |
| Q8 | 파일 공유의 macOS와 Linux 수용 기준 | SPEC FR-29 |
| Q9 | 공유 메모리의 다음 대상과 순서 | SPEC PR-7 |
| Q10 | 이미지 설정 규칙, 메모리 최대치, 메모리 증가 실패, 업데이트 저장소가 열리지 않을 때 | ARCHITECTURE V2~V5 |
| Q11 | dxg: 사용자 PC에 이미 있는 바이너리를 C1 아래 불러도 되는지, glibc 렌더 서버를 받아들일지 | RESEARCH R57 |
| Q12 | 시스템 디스크에서 DAX를 유지할지 | RESEARCH R61 |
| Q13 | `rkp_only=0` 키 생성을 SPEC 항목으로 둘지 | RESEARCH R66 |
| Q14 | 프레임워크 소스 빌드를 CI로 하는 메모리 3단계 | RESEARCH R7 |
| Q15 | 포인터 입력 기준이 첫 화면 변화인지 새 화면인지 | RESEARCH (FR-5) |
| Q16 | Android 호스트에서 사용자가 `pm grant`(`USE_CUSTOM_VIRTUAL_MACHINE`)를 한 번 하는 것을 받아들일지 | RESEARCH R76 |
| Q17 | 게스트는 Mac, PC, 폰에서 돌고 iPad는 창만 맡는 원격 모양을 iOS 호스트로 인정할지 | RESEARCH R76 |
| Q18 | WebAssembly 호스트가 항상 켜져 있지 못하는 것을 받아들일지, 받아들이면 그 호스트의 목표는 무엇인지 | RESEARCH R76, INTENT D7 |
| Q19 | WebAssembly에서 Vulkan을 WebGPU 위에서 실행하는 것이 D4에 맞는지 | RESEARCH R76, INTENT D4 |
| Q20 | Android, iOS, WebAssembly 호스트와 폰 VM 백엔드(옛 D26)의 순서 | RESEARCH R76 |
| Q21 | 새 구조에서 안드로이드 시스템 이미지와 `/data`를 호스트에 어떤 모양으로 둘지(이미지 파일 하나, 호스트 폴더) | INTENT D11, SPEC FR-19, FR-31 |
| Q22 | 새 구조에서 안드로이드 로그(FR-21)를 어느 호스트 프로세스가 받을지 | SPEC FR-21 |
| Q23 | bootconfig 없이 제어 채널의 비밀값(PR-6)과 시작 값(FR-17의 정체성, FR-25의 번역)을 어떻게 넘길지 | SPEC PR-6, FR-17, FR-25 |
| Q24 | 새 구조에서 폰 VM 백엔드(INTENT_legacy D26, SPEC_legacy FR-33)를 어떻게 할지 | INTENT_legacy D26 |
| Q25 | macOS의 TCC 동의(파일, 카메라, 마이크)가 어느 프로세스에 붙을지 | SPEC FR-26, FR-29 |
| Q26 | x86 PC에서 arm64 앱의 네이티브 코드 번역은 이 구조에서도 따로 필요하다. | RESEARCH R87 |
| Q27 | DSX 저장소와 나눌 경계: 커널 exe와 격리 칸은 Linux 게스트에도 그대로 쓰일 수 있다. | RESEARCH R87 |

## 지난 마일스톤

M0부터 M9까지는 1.0.0(2026-11-16)으로 끝났다. 무엇이 들어갔는지는 CHANGELOG에 있다. M10(폰 VM 백엔드)은 위 "나중으로 미룬 일"로 옮겼다.
