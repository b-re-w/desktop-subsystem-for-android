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
| 메모리 (1.2.x) | 1.0 뒤로 미룬 줄이기 작업. 진단 1, 3, 6, 7부터 | RESEARCH R55 |
| 대기 CPU | 남은 주기 타이머를 이벤트로 바꾼다. 창 관리자의 500 ms 최소 간격은 PC 확인 뒤 | NFR-3 |
| YouTube | 1.0 뒤로 미룬 8개 문제. 6은 소유자 지시를 기다린다 | RESEARCH R58 |
| 1.2.0 | 지금 코드로 `preview`에서 준비한다. 버그 수정은 `preview`로 보낸다 | INTENT D16 |
| 1.3.0 새 구조 | 커널 프로세스와 격리 칸(`develop`). 아래 "새 구조를 만드는 순서"의 단계 0부터 | INTENT D1 |

## 새 구조를 만드는 순서 (1.3.0, `develop`)

INTENT D1의 구조(커널 프로세스와 앱별 격리 칸)를 이 순서로 만든다. 순서는 설계 문서(2026-12-13, RESEARCH R80~R102)를 따른다. 단계마다 "넘어가는 조건"을 채운 뒤에 다음 단계를 시작한다. 수치는 RESEARCH에 적고, 목표를 넘으면 SPEC 항목에 적는다.

### 왜 재는 것부터 하는가

가장 큰 위험은 Windows `arch/`의 메모리 관리가 진짜 커널의 기대를 정확히, 빠르게 따르느냐다. 여기서 막히면 구조 전체가 막히므로 이것부터 시험한다.

1. zygote의 fork: 격리 칸에 메모리를 붙이고 떼는 비용과 COW 정확성
2. binder의 메모리 매핑
3. 시그널, `futex`, `ptrace`
4. 커널 파일 시스템이 Windows 캐시를 쓸 때 `/data`의 쓰기와 일관성
5. 앱이 없을 때와 FLO를 띄웠을 때의 실제 RAM

이 구조에서는 앱의 시스템 콜 하나가 격리 칸을 나갔다 오는 일(exit) 한 번이 된다. 2026-12-06에 이 비용이 성패를 가른다고 봤고, 아직 재지 않았다(RESEARCH R101). 줄일 방법의 후보(모두 미확인): 커널 없이 처리할 수 있는 가벼운 호출(`clock_gettime` 같은 vDSO)은 격리 칸 안에서 끝내고, binder처럼 자주 도는 경로는 한 번의 exit에 여러 일을 묶는다. 첫 시험은 **WHP exit 왕복 시간과, FLO를 쓸 때 Android의 초당 시스템 콜 수**를 재는 것이다.

### 단계

| 순서 | 단계 | 하는 일 | 넘어가는 조건 | 근거 |
|---|---|---|---|---|
| 0 | 기준선 재기 | 세 값은 Windows `arch/`를 만들기 전에 지금 DSA에서 먼저 잴 수 있다. 쉬는 Android가 건드리는 메모리, 초당 시스템 콜 수, CTS 기준 통과율이다. 여기에 WHP exit 왕복 시간을 더한다. 지금 VM 구조의 값(앱 없음 292~422 MiB, FLO 하나 1,220 MiB, 쉬는 동안 초당 시스템 콜 113번, binder 트랜잭션 초당 약 61번)은 RESEARCH R81, R100에 있다 | 네 값이 측정 환경과 함께 RESEARCH에 있다. FLO를 쓸 때의 초당 시스템 콜 수와 WHP exit 왕복 시간으로 시스템 콜 비용을 계산해, 소유자가 다음 단계로 갈지 정한다 | INTENT D1, D8, SPEC NFR-1, FR-48 |
| 1 | 정책을 core로 모으기 | 플랫폼마다 따로 있는 정책을 지금의 `dsa/host/core`로 모은다(ARCHITECTURE §4의 20단계, 단계마다 PR 하나). "VM 구조만" 단계(4, 9, 10, 11)는 `preview`의 1.2.x 일이다 | 단계마다 core 시험이 지금 Windows가 내는 값을 그대로 기대값으로 삼아 통과하고, macOS와 Linux의 사본이 없어진다 | INTENT D13, ARCHITECTURE §4 |
| 2 | 코드를 `dsx/`와 `subsystems/dsa/`로 옮기기 | ARCHITECTURE §1.4의 순서: 프로토콜과 로컬 API 틀을 `dsx/` 바로 아래로, `dsx/window/`(합성기와 캡션), `dsx/process/`(세션 상태 기계와 전원 정책, `session.rs`에서 안드로이드 메시지 해석을 `subsystems/dsa/`로 먼저 뗀다), `dsx/memory/`와 `dsx/files/`, `dsx/hal/`. 남은 `dsa/` 코드(안드로이드 쪽, 커널, 이미지)를 `subsystems/dsa/`로 옮기고 `dsa/`를 없앤다. VM 구조에만 있는 코드는 옮기지 않는다 | 각 단계는 PR 하나이고, 옮긴 뒤 Windows의 동작이 같음을 시험이 보인다. 단계마다 Core sync가 DSX로 가져간다. `dsx/`의 공통 파일은 OS API를 부르지 않는다 | INTENT D34, SPEC NFR-12, ARCHITECTURE §1.4 |
| 3 | 커널 `arch/` | 커널 소스에서 `arch/` 하나만 새로 만들고 나머지(VFS, binder, SELinux, 네트워크, 스케줄러, 메모리 관리)는 진짜를 그대로 쓴다. UML 방식을 따르고, 페이지 표 대신 WHP 격리 칸에 메모리를 붙이는 호출로 바꾼다. 커널은 SMP로 모든 CPU에서 동시에 돈다. 커널의 바탕(WSL 태그나 안드로이드 공통 커널)은 이 단계를 시작할 때 정한다 | `dsa-kernel.exe`가 커널을 시작하고, 커널 프로세스가 둘 이상의 CPU에서 동시에 시스템 콜을 처리한다 | INTENT D1, D2, SPEC FR-48 |
| 4 | 격리 칸과 시스템 콜 전달 | `dsx/syscall/`을 처음부터 여기에 만든다. Android 프로세스마다 호스트 프로세스 하나와 WHP 격리 칸 하나. `syscall` 명령이 그대로 걸려 커널 프로세스로 간다. vDSO의 시간은 격리 칸 안에서 끝낸다 | 고치지 않은 x86_64 바이너리의 `syscall`이 빠짐없이 커널 프로세스에 닿고, 격리 칸 밖 메모리와 Windows API에 닿지 못한다. WHP exit 왕복 시간을 이 구현으로 다시 잰다 | INTENT D1, D12, SPEC FR-48, FR-52 |
| 5 | fork (위험 1) | 진짜 커널이 COW를 결정하고, `arch/`는 공유 메모리 구역을 두 격리 칸에 읽기 전용으로 붙였다가 쓰기가 일어난 페이지만 나눈다. zygote는 fork를 자주 하므로, 격리 칸에 메모리를 붙이고 떼는 비용이 충분히 빠른지가 핵심 질문이다 | COW 정확성 시험이 통과하고, fork 한 번의 시간과 나뉘는 페이지 수, 앱 시작 시간을 기록한다 | INTENT D1, SPEC FR-48 |
| 6 | binder와 커널 정확성 (위험 2, 3) | binder의 메모리 매핑, 시그널, `futex`, `ptrace` | binder 왕복 지연과 `mmap` 비용을 기록하고, 시그널, `futex`, `ptrace`의 동작 시험이 통과한다 | INTENT D1 |
| 7 | 파일 (위험 4) | 커널의 파일 시스템이 호스트 파일 위에서 호스트의 캐시를 쓴다. 캐시는 하나. 시스템 이미지와 `/data`의 모양(Q21)을 정한다 | `/data`의 쓰기 순서, `fsync`, 갑작스러운 종료 뒤 상태의 시험이 통과하고, 큰 파일을 읽어도 익명 메모리가 늘지 않는다 | INTENT D11, SPEC FR-51, NFR-9 |
| 8 | 서비스 | Android의 `init`이 서비스를 켜고 끈다. Windows 서비스는 `dsa-hostd` 하나이고 Android 프로세스는 그 잡 오브젝트 안에 있다. 프로세스 상태를 Windows 우선순위로 잇고, lazy HAL과 lazy binder 서비스를 늘린다 | 작업 관리자에 서비스와 앱마다 프로세스가 보이고, `dsa-hostd`를 끝내면 남는 프로세스가 없으며, 우선순위가 상태 바뀜 이벤트로 바뀐다 | INTENT D9, D10, SPEC FR-2, FR-44 |
| 9 | HAL과 장치 | 장치 일은 커널 프로세스가 호스트 API로 직접 한다. 가상 장치와 VM 소켓이 없다. 네트워크, 파일 공유, USB, 소리, 카메라, 위치, 동영상 코덱을 지금 구현에서 바꾼다(SPEC 각 항목의 "지금 구현과의 차이") | SPEC FR-26, FR-28, FR-29, PR-4의 수용 기준이 새 구조에서 통과하고, 장치는 앱이 열 때 열고 닫을 때 놓는다 | INTENT D5, SPEC FR-26, FR-28, FR-29, PR-4, PR-7 |
| 10 | 창과 그래픽 | 앱마다 호스트 창 하나. 합성기와 렌더러가 제어와 그래픽 스트림을 커널 프로세스와 직접 잇는다. Vulkan 원격의 전송을 커널 프로세스 안의 연결에 맞춘다 | SPEC FR-3, FR-4, PR-1, PR-3의 수용 기준이 통과하고, 창 동작을 1.0.0과 비교한 캡처가 있다 | INTENT D3, D4, D23, SPEC FR-3, PR-1, PR-3 |
| 11 | 메모리 확인 (위험 5) | 앱이 없을 때와 FLO를 띄웠을 때의 실제 RAM을 잰다. 남은 측정: 커널 프로세스의 실제 크기, 호스트가 건드리지 않은 페이지를 내보내는 속도, 앱이 떠 있을 때의 값 | 앱 없이 10분 쉰 뒤 100 MiB 미만(NFR-1). 아니면 깨어남과 건드리는 범위를 줄이는 일(INTENT D8의 방법)을 이 단계에서 한다 | INTENT D8, SPEC NFR-1, NFR-2 |
| 12 | 다른 호스트 | macOS(Hypervisor.framework 격리 칸), Linux와 Android(통과), WebAssembly(wasm 커널). Windows의 구현에서 OS 중립 부분을 core로 옮긴 뒤 부른다 | SPEC FR-49, FR-50의 수용 기준 | INTENT D1, D13, SPEC FR-49, FR-50 |

단계를 막는 질문: 단계 7은 Q21, 단계 8은 Q22와 Q23, 단계 9의 번역 묶음(FR-25)은 Q26, 단계 12는 Q17~Q20과 Q25다. 질문은 아래 "정해 주셔야 할 것"에 있다.

같은 단계 안에서도 시험 순서는 위험 1부터 5까지의 순서를 지킨다. AI 에이전트(FR-45), 터미널(FR-46), 서명할 수 있는 배포물(NFR-11)은 단계 8 이후 어느 때든 할 수 있고, NFR-11의 규칙은 단계 3부터 모든 코드가 지킨다.

### 먼저 잴 것과 남은 측정

| 측정 | 무엇을 | 단계 | 근거 |
|---|---|---|---|
| 지금 DSA의 기준값 | 새 구조를 만들기 전에 VM 구조에서 앱 없이 쉴 때, FLO를 연 때, Play 서비스가 깨어날 때의 실제 RAM(private와 PSS, 익명과 파일), 쉬는 Android가 건드리는 메모리 | 0 | INTENT D1, D8, SPEC NFR-1 |
| 시스템 콜 비용 | WHP exit 한 번의 왕복 시간, FLO를 쓸 때의 초당 시스템 콜 수, binder `mmap`의 비용 | 0, 4, 6 | INTENT D1, RESEARCH R101 |
| 호환성 | CTS 기준 통과율을 VM 구조와 견준다 | 0, 4 | INTENT D1, SPEC FR-48 |
| zygote fork | fork 한 번의 시간과 COW로 나뉘는 페이지 수, 앱 시작 시간 | 5 | INTENT D1 |
| 커널 정확성 | 시그널, `futex`, `ptrace`의 동작 | 6 | INTENT D1 |
| 파일 일관성 | 호스트 캐시 위 `/data`의 쓰기 순서, `fsync`, 갑작스러운 종료 뒤 상태 | 7 | INTENT D11 |
| 백그라운드 깨어남 | 쉬는 동안 깨어나는 프로세스와 횟수, 그 CPU와 메모리 비용 | 8, 11 | INTENT D7, D9 |
| 쉴 때 RAM | 앱 없이 100 MiB 미만인지, FLO를 연 때의 값, 커널 프로세스의 실제 크기(지금 VM 커널은 회수 불가 slab 77, 페이지 표 28, vmalloc 41 MiB), 건드리지 않은 페이지를 내보내는 속도 | 11 | SPEC NFR-1 |

### 다시 확인할 것

설계 문서가 기억에 기대어 적어 문서로 다시 확인해야 하는 것이다.

- Win32 API에는 fork가 없지만 NT 커널에는 있다. WSL1의 `lxcore.sys`는 NT 메모리 관리자에게 주소 공간을 copy-on-write로 복제하게 해서 fork를 처리했다. 사용자 모드에서도 `RtlCloneUserProcess`, `NtCreateProcessEx`로 부를 수 있다. (단계 5 전에 확인한다.)
- Windows Terminal 프래그먼트의 경로: 모든 사용자용은 `%ProgramData%\Microsoft\Windows Terminal\Fragments\DSA`, 사용자별은 `%LOCALAPPDATA%\Microsoft\Windows Terminal\Fragments\DSA`. (FR-46을 만들기 전에 확인한다.)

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
| Android, WebAssembly 호스트 | 호스트로 정했다(2026-12-13). Android 호스트는 게스트 커널과 통과, WebAssembly는 wasm으로 빌드한 커널이다. 구현 전. 순서는 위 단계 12 | INTENT D1, D12, SPEC FR-49, FR-50 |
| iOS 호스트 | 조사 중(2026-12-07 소유자 요청). Q17 | RESEARCH R76 |

## 나중으로 미룬 일

| 항목 | 시작 조건 | 근거 |
|---|---|---|
| 폰 VM 백엔드 (옛 M10) | 1.0(옛 M9) 뒤. 폰 하나에서 USB 왕복 시간을 재는 것부터 | INTENT_legacy D26, SPEC_legacy FR-33, RESEARCH R21 |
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
| Q12 | 시스템 디스크에서 DAX를 유지할지(1.2.x VM 구조) | RESEARCH R61 |
| Q13 | `rkp_only=0` 키 생성을 SPEC 항목으로 둘지 | RESEARCH R66 |
| Q14 | 프레임워크 소스 빌드를 CI로 하는 메모리 3단계 | RESEARCH R7 |
| Q15 | 포인터 입력 기준이 첫 화면 변화인지 새 화면인지 | RESEARCH (FR-5) |
| Q17 | 게스트는 Mac, PC, 폰에서 돌고 iPad는 창만 맡는 원격 모양을 iOS 호스트로 인정할지 | RESEARCH R76 |
| Q18 | WebAssembly 호스트가 항상 켜져 있지 못하는 것을 받아들일지, 받아들이면 그 호스트의 목표는 무엇인지 | RESEARCH R76, INTENT D7 |
| Q19 | WebAssembly에서 Vulkan을 WebGPU 위에서 실행하는 것이 D4에 맞는지 | RESEARCH R76, INTENT D4 |
| Q20 | Android, iOS, WebAssembly 호스트와 폰 VM 백엔드(옛 D26)의 순서 | RESEARCH R76 |
| Q21 | 새 구조에서 안드로이드 시스템 이미지와 `/data`를 호스트에 어떤 모양으로 둘지(이미지 파일 하나, 호스트 폴더) | INTENT D11, SPEC FR-19, FR-31 |
| Q22 | 새 구조에서 안드로이드 로그(FR-21)를 어느 호스트 프로세스가 받을지 | SPEC FR-21 |
| Q23 | bootconfig 없이 제어 채널의 비밀값(PR-6)과 시작 값(FR-17의 정체성, FR-25의 번역)을 어떻게 넘길지 | SPEC PR-6, FR-17, FR-25 |
| Q24 | 새 구조에서 폰 VM 백엔드(INTENT_legacy D26, SPEC_legacy FR-33)를 어떻게 할지 | INTENT_legacy D26 |
| Q25 | macOS의 TCC 동의(파일, 카메라, 마이크)가 어느 프로세스에 붙을지 | SPEC FR-26, FR-29 |
| Q26 | x86 PC에서 arm64 앱의 네이티브 코드 번역은 이 구조에서도 따로 필요하다. | RESEARCH R87, SPEC FR-25 |

## 지난 마일스톤

M0부터 M9까지는 1.0.0(2026-11-16)으로 끝났다. 무엇이 들어갔는지는 CHANGELOG에 있다. M10(폰 VM 백엔드)은 위 "나중으로 미룬 일"로 옮겼다.
