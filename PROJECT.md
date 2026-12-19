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

INTENT D1의 구조(커널 프로세스와 앱별 격리 칸)를 이 순서로 만든다. 위험 1~5와 먼저 잴 것은 설계 문서(2026-12-13, RESEARCH R80~R102)의 것이다. 단계마다 "넘어가는 조건"을 채운 뒤에 다음 단계를 시작한다. 수치는 RESEARCH에 적고, 목표를 넘으면 SPEC 항목에 적는다.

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
| 0 | 기준선 재기 | 세 값은 Windows `arch/`를 만들기 전에 지금 DSA에서 먼저 잴 수 있다. 쉬는 Android가 건드리는 메모리, 초당 시스템 콜 수, CTS 기준 통과율이다. 여기에 WHP exit 왕복 시간을 더한다. 지금 VM 구조의 값(앱 없음 292~422 MiB, FLO 하나 1,220 MiB, 쉬는 동안 초당 시스템 콜 113번, binder 트랜잭션 초당 약 61번)은 RESEARCH R81, R100에 있다 | 네 값이 측정 환경과 함께 RESEARCH에 있다. FLO를 쓸 때의 초당 시스템 콜 수와 WHP exit 왕복 시간으로 시스템 콜 비용을 계산해 RESEARCH에 적는다 | INTENT D1, D8, SPEC NFR-1, FR-48 |
| 1 | 정책을 core로 모으기 | 끝났다(2026-12-14 확인). ARCHITECTURE §4의 20단계 가운데 19개가 끝났고, 남은 단계 4는 VM 구조만의 일이라 `preview`의 몫이다 | 끝남 | INTENT D13, ARCHITECTURE §4 |
| 2 | 코드를 `dsx/`와 `subsystems/dsa/`로 옮기기 | 아래 "작업 계획"의 트랙 A(A0~A8) | `dsx/`가 DSA 없이 빌드되고, `dsa/`에 VM 구조의 코드만 남는다 | INTENT D34, SPEC NFR-12, ARCHITECTURE §1 |
| 3 | 커널 `arch/` | 커널 소스에서 `arch/` 하나만 새로 만들고 나머지(VFS, binder, SELinux, 네트워크, 스케줄러, 메모리 관리)는 진짜를 그대로 쓴다. UML 방식을 따르고, 페이지 표 대신 WHP 격리 칸에 메모리를 붙이는 호출로 바꾼다. 커널은 SMP로 모든 CPU에서 동시에 돈다. | `dsa-kernel.exe`가 커널을 시작하고, 커널 프로세스가 둘 이상의 CPU에서 동시에 시스템 콜을 처리한다 | INTENT D1, D2, SPEC FR-48 |
| 4 | 격리 칸과 시스템 콜 전달 | `dsx/syscall/`을 처음부터 여기에 만든다. Android 프로세스마다 호스트 프로세스 하나와 WHP 격리 칸 하나. `syscall` 명령이 그대로 걸려 커널 프로세스로 간다. vDSO의 시간은 격리 칸 안에서 끝낸다 | 고치지 않은 x86_64 바이너리의 `syscall`이 빠짐없이 커널 프로세스에 닿고, 격리 칸 밖 메모리와 Windows API에 닿지 못한다. WHP exit 왕복 시간을 이 구현으로 다시 잰다 | INTENT D1, D12, SPEC FR-48, FR-52 |
| 5 | fork (위험 1) | 진짜 커널이 COW를 결정하고, `arch/`는 공유 메모리 구역을 두 격리 칸에 읽기 전용으로 붙였다가 쓰기가 일어난 페이지만 나눈다. zygote는 fork를 자주 하므로, 격리 칸에 메모리를 붙이고 떼는 비용이 충분히 빠른지가 핵심 질문이다 | COW 정확성 시험이 통과하고, fork 한 번의 시간과 나뉘는 페이지 수, 앱 시작 시간을 기록한다 | INTENT D1, SPEC FR-48 |
| 6 | binder와 커널 정확성 (위험 2, 3) | binder의 메모리 매핑, 시그널, `futex`, `ptrace` | binder 왕복 지연과 `mmap` 비용을 기록하고, 시그널, `futex`, `ptrace`의 동작 시험이 통과한다 | INTENT D1 |
| 7 | 파일 (위험 4) | 커널의 파일 시스템이 호스트 파일 위에서 호스트의 캐시를 쓴다. 캐시는 하나. 시스템 이미지와 `/data`의 모양(Q21)을 정한다 | `/data`의 쓰기 순서, `fsync`, 갑작스러운 종료 뒤 상태의 시험이 통과하고, 큰 파일을 읽어도 익명 메모리가 늘지 않는다 | INTENT D11, SPEC FR-51, NFR-9 |
| 8 | 서비스 | Android의 `init`이 서비스를 켜고 끈다. Windows 서비스는 `dsa-hostd` 하나이고 Android 프로세스는 그 잡 오브젝트 안에 있다. 프로세스 상태를 Windows 우선순위로 잇고, lazy HAL과 lazy binder 서비스를 늘린다 | 작업 관리자에 서비스와 앱마다 프로세스가 보이고, `dsa-hostd`를 끝내면 남는 프로세스가 없으며, 우선순위가 상태 바뀜 이벤트로 바뀐다 | INTENT D9, D10, SPEC FR-2, FR-44 |
| 9 | HAL과 장치 | 장치 일은 커널 프로세스가 호스트 API로 직접 한다. 가상 장치와 VM 소켓이 없다. 네트워크, 파일 공유, USB, 소리, 카메라, 위치, 동영상 코덱을 지금 구현에서 바꾼다(SPEC 각 항목의 "지금 구현과의 차이") | SPEC FR-26, FR-28, FR-29, PR-4의 수용 기준이 새 구조에서 통과하고, 장치는 앱이 열 때 열고 닫을 때 놓는다 | INTENT D5, SPEC FR-26, FR-28, FR-29, PR-4, PR-7 |
| 10 | 창과 그래픽 | 앱마다 호스트 창 하나. 합성기와 렌더러가 제어와 그래픽 스트림을 커널 프로세스와 직접 잇는다. Vulkan 원격의 전송을 커널 프로세스 안의 연결에 맞춘다 | SPEC FR-3, FR-4, PR-1, PR-3의 수용 기준이 통과하고, 창 동작을 1.0.0과 비교한 캡처가 있다 | INTENT D3, D4, D23, SPEC FR-3, PR-1, PR-3 |
| 11 | 메모리 확인 (위험 5) | 앱이 없을 때와 FLO를 띄웠을 때의 실제 RAM을 잰다. 남은 측정: 커널 프로세스의 실제 크기, 호스트가 건드리지 않은 페이지를 내보내는 속도, 앱이 떠 있을 때의 값 | 앱이 없을 때 100 MiB 미만(NFR-1). 아니면 깨어남과 건드리는 범위를 줄이는 일(INTENT D8의 방법)을 이 단계에서 한다 | INTENT D8, SPEC NFR-1, NFR-2 |
| 12 | 다른 호스트 | macOS(Hypervisor.framework 격리 칸), Linux와 Android(통과), WebAssembly(wasm 커널). Windows의 구현에서 OS 중립 부분을 core로 옮긴 뒤 부른다 | SPEC FR-49, FR-50의 수용 기준 | INTENT D1, D13, SPEC FR-49, FR-50 |

단계를 막는 질문: 단계 7은 Q21, 단계 12는 Q17~Q20과 Q25다. 질문은 아래 "정해 주셔야 할 것"에 있다.

같은 단계 안에서도 시험 순서는 위험 1부터 5까지의 순서를 지킨다. AI 에이전트(FR-45)는 아래 트랙 B의 B9다. 터미널(FR-46), 서명할 수 있는 배포물(NFR-11)은 단계 8 이후 어느 때든 할 수 있고, NFR-11의 규칙은 단계 3부터 모든 코드가 지킨다.

### 작업 계획: `dsx/` 코어로 나누기와 새 구조 쓰기 (2026-12-14 시작)

소유자 지시(2026-12-14): 지금의 DSA 코드를 DSX 코어(`dsx/`)와 DSA(`subsystems/dsa/`)로 나누며 리팩토링하고, 그러면서 새 구조의 코드를 쓰기 시작한다. 목표는 DSA를 완성하는 것이지만 DSA만을 위한 코드로 쓰지 않는다. 모든 코드는 DSL, DSW, DSG가 그대로 쓸 DSX 코어로 쓴다. 작업은 주 세션이 직접 한다.

세션이 압축된 뒤에는 이 절의 "지금 위치"부터 읽고 이어 간다.

#### 지금 위치

| 트랙 | 지금 하는 작업 | 다음 |
|---|---|---|
| A (옮기기) | A0부터 A3까지와 A6이 끝났고, A4는 `dsa/graphics/`의 호스트 쪽만 남아 A8로 넘겼다: `dsx/`에 `dsx-base`(`color`, `hex`, `percent`, Windows 사용자 토큰 `user.mingw.rs`)와 `dsx/protocol/`(정의, 생성기 `dsx-protocol-codegen`, `dsx-protocol`과 `queue`, `dsx-transport`와 `accept_wait`, `dsx-protocol-schema`, 벡터, 생성된 Java와 C++)이 있다. A3으로 `dsx-files`(`paths`, `file_write`, `file_share`와 `ninep`, 호스트마다의 `file_share.{mingw,linux,macos}.rs`, `safe_fs.mingw.rs`, `safe_paths`), `dsx-memory`의 `host_facts`(호스트마다의 `host_facts.{mingw,linux,macos}.rs`), `dsx-process`의 `follower`와 `awake`(`awake.mingw.rs`)가 옮겨 갔다. `follower::follow_status`는 로컬 API 클라이언트라 A7까지 `dsa-host-core`에 남고, `HostPaths`의 호스트 구현은 DSA의 폴더 배치라 호스트에 남는다. DSA 작업 공간은 이것들을 옛 이름과 옛 경로(`dsa-protocol`, `dsa-transport`, `dsa-protocol-schema`, `dsa_host_core::host_paths` 등)로 부르고, 부르는 코드가 옮겨 갈 때 새 이름으로 바꾼다. `png`는 `apk_info`를 부르므로 A2 뒤에 옮긴다. A2에서 `ui_text`, `org_policy`, `settings`는 방향을 뒤집었다: 안드로이드 모듈을 부르지 않고, 안드로이드 쪽이 채운다. 루트 승인과 설치 정책의 문구는 그 모듈의 `ui_text`로, 조직 정책의 값 일곱 개는 `android_policy`의 `PolicyEntry` 표로, 설정의 안드로이드 부분(설치 정책, ARM 번역, 게임, Google 앱, Widevine, 루트 앱과 승인)은 `android_settings`의 섹션으로 갔다. `settings`는 섹션을 글로만 맡고, `org_policy`는 정책이 정한 값을 `settings::Decided`로 건넨다. 설정의 안드로이드 값(`links_in_android`, `developer_mode`, `adb_port`, `adb_auto_connect`, `arm_translation`, `root_elevation`)도 안드로이드 쪽으로 갔다: 게스트가 파일에서 제 키가 놓일 자리(`settings::GuestLayout`)와 로컬 API 메시지에서 제 값이 오가는 필드(`host_api::GuestSettingsWire`)를 내놓고, 공용 `settings`, `host_api`, `host_api_conformance`는 그 이름을 모른다. 파일과 `get-settings` 답은 바이트까지 그대로다. `ui_language`, `app_windows`, `update::program`은 게스트를 모르므로 그대로 둔다(`file_share`는 A3으로 `dsx-files`에 있다). A4로 `dsx-hal`이 생겼고 창 코드 없이 빌드된다. `dsx/`는 게스트도 서브시스템도 이름으로 부르지 않는다: 사람이 보는 글과 로그에 들어가는 이름은 서브시스템이 채우는 `dsx_base::identity::Identity`(DSA는 `dsa_host_core::IDENTITY`)나 인자로 받으므로, DSA가 내는 글과 선 위, 디스크 위의 값은 그대로다. 옮겨 간 것: 장치 정책(`app_audio`, `audio`, `bluetooth`와 `relay`, `camera`, `dns`, `gamepads`, `geocode`, `boundaries`와 `geodata/`, `graphics_memory`, `graphics_state`, `host_certificates`, `location`, `power`, `print`, `print_job`, `print_region`, `render_gpu`, `sensors`, `video`와 `video_*`), 세 호스트의 장치 어댑터(소리, 카메라, 동영상, 센서, 위치, 블루투스, 게임패드, 인쇄, 전원, GPU 고르기, DNS, 인증서. 호스트마다 `.mingw.rs`, `.linux.rs`, `.macos.rs`), 그것들이 쓰던 도우미(`dsx-base`의 `dbus.linux.rs`, `objc.macos.rs`, `permissions.macos.rs`, `child_probe`, `background_process`, `com_apartment.mingw.rs`, `loaded_modules`, `dsx-transport`의 `listen_wake.linux.rs`). Android만의 사실에 기대는 `power_hints`(android.hardware.power의 값)와 Linux 메모리 압력 트리거의 값(lmkd의 선)은 DSA에 있다. 호스트 crate는 옛 경로로 다시 내보낸다. 뒤 단계가 가져갈 것: 로컬 API를 쓰는 루프와 포트 보고(`location::follow`, `geocode::serve`, `bluetooth::server`, `print_follower`, `app_audio::follow`, 호스트마다의 `serve`와 `follow`, Linux의 `iio_buffer`와 `sensor_buffers`, 장치 대여 프로그램의 `report_device_port`)는 A7, 짝짓기 대화 상자(`ask_to_pair`, `fluent_dialog`)와 게임패드의 창 쪽(`hosts::pads_changed`, `xinput_rumble`, 키 매핑에 닿는 `gamepads::PadChanges`)은 A5, `Session`을 붙들던 `PowerHub`와 `MemoryMoment`, macOS `display_power`는 A6이 가져갔다(아래). 렌더러 클라이언트(호스트마다의 `renderer/`, core `renderer`)는 `android_presence`가 로컬 API(A7)에, 클라이언트가 창 쪽 `DisplayPresenter`(A5)에 닿아 그 단계들과 함께 옮긴다(`SessionState`는 A6으로 `dsx-process`에 있다). 옛 구조의 VM에 묶인 것(Windows의 VM 그림 구역 `vm_picture_region`과 인쇄 구역 `print_section`, `print_regions`, macOS `print_region`, Linux `devices/relay`, 렌더러 프로세스의 hvsocket 리스너)은 새 구조에 없으므로 옮기지 않는다. 열린 것: `dsa/graphics/`의 호스트 쪽(C++ 백엔드)은 게스트 드라이버와 한 gfxstream 체크아웃, 한 패치 묶음(59개)으로 빌드되므로, 패치를 게스트 몫과 호스트 몫으로 나눠야 옮길 수 있다. 소유자가 2026-12-15에 정했다: 지금 나누지 않고, A8에서 패치를 `patches/gfxstream/`으로 옮길 때 나눈다(같은 파일을 두 번 옮기지 않고, 그래픽 전체 빌드로 확인하는 일을 한 번에 한다). 그때까지 `dsa/`에 있다. A6으로 세션의 상태 기계가 `dsx-process`의 `session`(`SessionState`, `GuestStall`, `Lifecycle`, `Timing`)으로 갔다: 세션의 상태, 창이 보이는지, 게스트 화면, Doze와 깊은 유휴, 얼리기, 부팅과 에이전트의 기한, 호스트의 잠을 정하고, 할 일(`Act`)을 쌓으면 DSA의 일꾼이 순서대로 한다. 그 시험(`dsx/process/tests/session.rs`)은 안드로이드 메시지 없이 돈다. `PowerHub`, `MemoryMoment`, `MemoryMomentHook`은 `dsx-hal`의 `power`로 가서 세션을 `PowerFollower`로 보고, 로그의 게스트 이름은 `PowerHub::new(guest)`로 받는다. macOS `display_power`의 Core Graphics 읽기(`display_refresh.macos.rs`)와 모니터 따라가기(`fastest`, `follow_monitors`, `MONITOR_POLL`, `hz_from_mode_rate`, `dpi_from_mode`)는 `dsx-hal`의 `display_refresh`로 가서 세션을 `MonitorRefresh`로 본다. 옛 경로(`dsa_host_core::session`, `power`, `guest_refresh`, macOS `display_power`)는 다시 내보낸다. DSA에 남는 것: `Session`과 그 일꾼과 명령(모두 안드로이드 메시지를 주고받는다), `StopReason`, `BootProblem`, `SessionEvent`(글이 안드로이드와 `dsa update`를 부르고 실행기의 진단을 싣는다)는 A8이 `subsystems/dsa/`로 가져간다. 상태를 알리는 `Shared`(로컬 API가 읽는다)는 A7, VM을 띄우고 부팅을 지켜보는 일은 VM 구조의 것이라 `dsa/`에 남는다. 게스트 화면 빈도의 규칙(`GUEST_RATES_HZ`, `refresh_rate`, `LiveResizes`: 안드로이드 hwcomposer의 값)과 안드로이드가 시작하는 밀도는 안드로이드의 것이라 A8이 가져간다 A5는 코어 쪽이 끝났고(다섯 조각. PC 캡처 비교 전이라 확인 안 됨) 플랫폼 쪽은 표면 연결(`SurfaceLink`, `dsx/window/compositor/surface_calls.rs`와 macOS의 표면 포트)만 옮겼다: `dsx-window`에 창 자료, 크기 규칙, 끌기, 제목 표시줄(`caption`), 입력과 IME, 키, 앱별 창 설정 규칙(`app_windows`), 모니터와 오버레이 기록, 접근성, 창 호스트 관리(`window_hosts`), 재연결, 창 메뉴가 있고, 게스트의 것은 값으로 받는다(`Identity`, `DisplayModel`, `GuestModel`과 `AppModel`, `RecordStore`, `TaskEvent<A, P>`, `AppLook`, `HostedApp`, `MediaLook`). `task_windows`(`TaskWindows<A, P>`), 키 맵 네 모듈, 공용 문구 표도 `dsx-window`에 있다. A7은 `dsx-api`를 만들어 `update`의 게스트를 모르는 부분(서명 확인, 프로그램 목록, 판과 채널)과 로컬 API 클라이언트의 게스트를 모르는 부분(`dsx/api/client.rs`: 연결과 호출의 틀, 오류 타입, 창과 작업, 그래픽, 인쇄 요청과 감시 여섯)을 옮겼다. `dsx-window`가 `dsx-api`에 의존하고 그 반대는 아니며, 오류 글의 제품 이름은 클라이언트의 타입 인자(`Subsystem::IDENTITY`)로 들어간다. 남은 플랫폼 창 코드(합성기 기록, 트레이, 위젯 창, 키 맵 따라가기)는 설정, 상태, 작업 목록, 위젯 목록 같은 안드로이드의 타입을 쓰는 클라이언트 호출에 묶여 있어서, 그 타입을 값이나 trait으로 받게 바꾸는 일이 먼저다. 창 관리자 루프(게스트의 작업과 창 프로그램을 잇는 규칙)는 Windows와 macOS에 한 벌씩 있었는데, 소유자가 2026-12-14에 하나로 합치기로 정했다: 동작은 Windows가 기준이고, 규칙은 `Platform` trait 뒤에 한 벌만 둔다. 최소화한 창의 화면은 호스트마다 지금대로다(Windows는 유지, macOS는 거둔다. `Platform::minimized_keeps_frames`). 1단계가 병합됐다(PC 캡처 비교 전이라 확인 안 됨): 규칙이 `dsa/host/core/src/compositor/window_manager.rs`의 `Manager<P: Platform>`으로 옮겨 갔고 Windows 호스트가 그것을 쓴다. 2단계도 병합됐다(CI의 macOS 러너에서 컴파일과 시험만 통과했고, 실제 Mac에서는 확인 안 됨): macOS 창 관리자가 같은 `Manager` 위에서 돌고(`wm/run.rs`의 `MacPlatform`), 자기 규칙을 담던 `wm/manager.rs`는 없어졌다. 루프는 소식이 올 때만 깨어나고, 창 프로그램의 충돌 재시작, 닫은 크기와 연 모니터의 기억, 가려진 창 알림(`WindowCovered`), 한 색 창 감시, 연결 전 첫 화면 보관이 macOS에도 생겼다. Mac에서 볼 것: 창 프로그램의 종료 상태를 `kqueue`의 `NOTE_EXITSTATUS`로 읽는데, 자식이 아닌 프로세스에 대해 커널이 이를 주는지 모른다(안 주면 끝난 까닭을 모르는 것으로 적고 다시 띄우지 않는다). 공용 관리자는 아직 `dsx/`가 아니라 `dsa-host-core`에 있다: `TaskWindows`와 `WindowHosts`의 별칭(`AppInfo`에 묶임), `gpu_reset`, `frame_stall`, `program_exit`, `window_monitor`의 감싼 함수, `tasks`, `app_windows`, `background::MediaCommand`가 먼저 게스트 이름 없이 `dsx/`로 가야 한다. | A5, 창 관리자의 PC와 Mac 확인. A4의 그래픽 호스트 쪽은 A8에서 |
| B (새 구조) | B3 앞의 준비. 한 것: 격리 칸과 채널(`dsx/syscall/`), 풀, 주소 공간, 변경 큐(`dsx/memory/`), 게스트 프로세스를 호스트 프로세스로 띄우는 틀(`dsx/process/`: 커널 쪽과 게스트 쪽이 다른 프로세스로 돌고, 시스템 콜과 폴트가 커널 쪽에 닿고, 두 프로세스가 한 쪽을 공유하다 쓰면 나뉜다). 스레드의 프레임에 FS와 GS 바탕 레지스터(TLS)가 있고, 격리 칸은 스레드를 4096개까지 받는다. 가상 프로세서는 스레드들이 돌려 쓴다(하나에 램 약 450 KiB, WHP의 한도는 240개. RESEARCH R103, R135). 끝난 스레드의 자리를 다음 스레드가 물려받는다. 게스트 프로세스는 스레드를 여럿 돌린다(커널 쪽이 스레드의 채널을 만들어 넘기고, 스레드 하나가 끝나도 프로세스는 남고, 커널이 프로세스를 끝내면 다른 스레드가 무엇을 하든 끝난다). 풀과 채널의 핸들은 상속되지 않고, 커널 쪽이 게스트 프로세스에 하나씩 넘긴다. 커널 쪽은 돌고 있는 스레드를 멈출 수 있다(`Guest::stop`: 프로세스마다 하나인 멈춤 선에 스레드의 자리를 표시하면, 게스트 프로세스의 스레드 하나가 그 선에서 자다 깨어 격리 칸에서 스레드를 꺼내고, 스레드는 자기 채널에 `Stopped`를 말한다. 시그널을 넘기는 일과, 한 스레드가 주소 공간을 바꿨을 때 다른 스레드가 그 변경을 받게 하는 일에 쓴다). 게스트 프로세스는 커널 쪽에 묶여 있어서, 커널 쪽이 놓거나 커널 프로세스가 어떻게 끝나든 호스트가 같이 끝낸다. 스레드의 코드는 호스트의 하이퍼바이저가 지켜 주는 확장 상태(부동 소수점, 벡터 레지스터)를 쓰고, 커널 쪽은 그것을 표준 형식의 XSAVE 영역으로 읽고 쓴다(`Thread::extended`, `Thread::set_extended`: `clone`, 시그널 프레임에 쓴다. 자리를 물려받는 스레드는 확장 상태가 비워진 채 시작한다). 남은 것: 확장 상태를 채널로 커널 쪽에 넘기는 일(B3에서 시그널 프레임을 만들 때), 풀의 놓은 페이지를 호스트에 돌려주는 호출은 있고(`Pool::discard`, RESEARCH R108) 격리 칸에 붙었던 페이지에서의 효과와 풀의 커밋 양은 재지 않았다, B3 조사는 RESEARCH R107에 있고 커널 판과 라이선스는 INTENT D2, 컨테이너(`dsx/process/contain.rs`: `hypervisorPlatform` 권한의 AppContainer를 만들고 그 안에서 프로그램을 띄운다. 그 안의 게스트 프로세스가 코드를 돌리고 사용자 폴더를 읽지 못하는 시험이 있다)는 했다. 남은 것: 서비스가 커널 프로세스를 이 컨테이너로 띄우는 것(커널 프로세스가 생긴 뒤), 설치기가 프로그램 폴더를 컨테이너에 열어 주는 것, 커널 프로세스가 그 안에서 소켓과 파일에 닿는 것(재지 않았다. 그때 넘길 핸들 목록도 OS에 명시한다. 지금은 커널 프로세스가 상속 가능한 핸들을 만들지 않는 것에 기댄다), `gettid`와 `getuid`를 격리 칸 안에서 끝내기(소유자가 2026-12-16에 지금은 하지 않기로 정했다. Android가 뜨면 잰다: 아래 "먼저 잴 것과 남은 측정") B3은 K0(RESEARCH R107)에 닿았다: `dsx/kernel/linux/`에 고정한 커널 판(ACK android17-6.18-2026-12), 받아서 짓는 `build.sh`, 새 아키텍처 `arch/hosted/`의 헤더, 링커 스크립트, 진입점(`hosted_start`)과 호스트가 넘기는 표(`asm/host.h`)가 있고, CI의 "Core kernel test"가 `tinyconfig`로 커널을 링크해 그 ELF가 위치 독립 x86-64이고 정의되지 않은 심벌이 없는지 본다(Checks에서 기본으로 돈다). B3은 K2에 닿았다: 호스트 프로세스(`dsx-kernel`: 이미지 적재 `image`, 호스트 메모리 `room`, 진입과 호스트 표 `start`, 폴트 보고 `fault`, 시계와 타이머 `time`)가 이 ELF를 자기 메모리에 놓고 재배치를 적용해 `hosted_start`를 부르면, 커널이 CPU 하나에서 `start_kernel`을 끝까지 지나 커널 스레드를 만들고 서로 전환하며 호스트의 시계와 타이머로 시간을 재고, 실행할 프로그램이 없어 "No working init found"로 panic한 뒤 끝난다. CI의 같은 시험이 그 panic을 요구한다. 커널 코드 안의 폴트는 프로세스를 죽이지 않고 이미지 안의 위치로 보고된다. 게스트 프로세스의 스레드, 호스트 쪽 주소 공간, 사용자 메모리 복사는 불리면 이름을 찍고 멈추는 자리(`hosted_not_yet`)이고 K3에서 채운다. 커널은 진입하자마자 첫 작업의 자기 스택으로 옮겨 간다. 남은 것 하나: 커널은 인터럽트를 허용하는 순간에만 인터럽트를 받는다(돌고 있는 코드에 끼어드는 방법은 RESEARCH R107의 첫 실험). 게스트 프로그램이 보는 사용자 API 헤더 가운데 x86-64의 것으로 바꾸지 않은 것이 남아 있다(`dsx/kernel/linux/README.md`). K2는 Linux와 Windows 러너에서 확인됐다. K3(initramfs의 정적 x86-64 `/init` 하나를 격리 칸에서 돌리는 것, B1, B2와 만난다)을 하는 중이다. 한 것: 커널의 메모리가 풀이다(`Pool::allow_code`, Linux의 풀 `pool.linux.rs`), 시험용 `/init`이 커널 이미지에 들어가고 커널이 그것을 실행하러 간다(`start_thread`, `flush_thread`), 커널이 주소 공간마다 호스트에 공간을 열고 쪽 표의 내용을 알린다(호스트 표의 `space_open`, `space_close`, `space_map`, `space_unmap`과 `dsx_kernel::spaces::Spaces`. 쪽은 커널이 본 사용과 쓰기만큼만 붙으므로 첫 사용과 첫 쓰기가 폴트로 온다), 커널이 프로세스의 메모리를 쪽 표를 따라 읽고 쓴다. 게스트 프로세스인 작업은 `hosted_guest()`에 머물며 호스트에 스레드를 돌리게 하고(호스트 표의 `guest_open`, `guest_close`, `guest_run`, `guest_registers`), 나온 이유(시스템 콜, 메모리 접근, 예외, 인터럽트)를 처리한다. 시스템 콜은 번호와 인자만 넘어오고 나머지 레지스터는 읽는 쪽이 있을 때만 가져온다. Windows에서는 `dsx-process`의 `Guests`가 그 호출에 답해 주소 공간마다 게스트 호스트 프로세스를 띄우고, 커널의 쪽 변경을 그 프로세스의 변경 큐로 보내고, 스레드를 격리 칸에서 돌린다. 게스트 코드가 도는 동안 온 인터럽트는 호스트가 스레드를 꺼내 커널로 돌려보내므로, K2에 남았던 "인터럽트를 허용하는 순간에만 받는다"는 게스트 코드에 대해서는 없어졌다(커널 자신의 코드에 끼어드는 것은 K4). 호스트 호출은 호스트 스레드의 스택에서 돈다(커널 작업의 스택은 16 KiB라 호스트 호출을 담지 못한다). K3의 통과 조건에 닿았다: 시험용 `/init`이 격리 칸에서 돌아 `write`와 `exit_group(7)`이 커널에 닿고, 커널이 첫 프로그램이 상태 7로 끝났다고 보고한다(Windows 러너의 시험 단계가 요구한다. `write`의 글은 `/dev/console` 뒤의 터미널을 거쳐 호스트 프로세스의 출력으로 나오고, 시험이 그 줄도 요구한다. 호스트 프로세스가 표준 입력으로 받은 바이트는 `give_input`이 큐에 넣고 첫 프로세서에 입력 인터럽트를 보내며, 커널이 호스트 표의 `input`으로 받아 터미널에 넣는다(PR 1623). 시험용 `/init`의 여덟째 확인이 콘솔에서 한 줄을 읽는다. 셸이 돌 가상 터미널(`/dev/pts`)도 커널에 있고, 아홉째 확인이 한 줄을 주고받는다(PR 1625)). 시그널 처리기는 x86-64의 프레임으로 들어간다: 레지스터는 커널이, 스레드의 확장 상태(XSAVE 영역)는 호스트가 커널의 쪽에 써 주고(`guest_extended`, `guest_set_extended`), `rt_sigreturn`이 프레임의 것을 되돌린다. 시험용 `/init`이 자신에게 시그널을 보내 처리기가 돌았는지와 벡터 레지스터, 일반 레지스터가 그대로 돌아왔는지를 확인한 뒤 상태 7로 끝난다. 커널 자신의 매핑(`vmalloc`)은 호스트에 알려 같은 쪽을 호스트 프로세스의 같은 주소에 보이게 한다(`dsx-memory`의 `Window`, 커널의 `mm/vmap.c`, RESEARCH R112). K4(SMP)는 커널이 여러 프로세서로 돈다: 프로세서 하나가 호스트 스레드 하나이고, 첫 스레드가 커널에 들어온 뒤 커널이 나머지를 호스트에 띄우게 한다(호스트 표의 `processors`, `processor_start`, `processor_stop`, `interrupt_send`). 프로세서마다의 값(돌리는 태스크, 인터럽트 허용 여부, 프로세서 번호)은 프로세서 전용 레지스터가 아니라 커널 스택 끝의 칸에 있다(`asm/stack.h`: 호스트 스레드의 전용 레지스터는 호스트의 것이라 쓸 수 없다). 호스트는 프로세서마다 걸린 인터럽트 단어, 타이머, 깨우는 조건을 따로 두고(`dsx/kernel/time.rs`), 호스트 호출은 자기 호스트 스레드의 스택에서 돈다. 커널은 프로세서마다 타이머를 두고, 다시 스케줄하기, 함수 실행, 멈추기를 프로세서 사이의 인터럽트로 보내며, 멈출 때 다른 프로세서를 먼저 세운다(호스트는 모든 프로세서의 스레드가 떠나야 돌아온다). CI의 커널 시험이 Linux와 Windows 러너에서 러너의 프로세서(4개)가 모두 올라오고(`smp: Brought up 1 node, 4 CPUs`) 멈출 때 모두 떠나는지 본다. R107의 통과 조건에 닿았다: 시험용 `/init`이 프로세서마다 스레드를 띄워 시스템 콜 없이 토큰을 1만 바퀴 돌리고, 10초 안에 끝나야 상태 7로 끝난다(Windows 러너, 프로세서 4개). 게스트 프로세스의 새 스레드는 프로세스마다 하나인 제어 채널로 띄운다(`Start::control`): 다른 스레드의 채널로 띄우던 방식은 그 스레드를 다른 프로세서가 돌리고 있으면 메시지가 엇갈렸다. 게스트가 보는 것은 호스트 자체다(FR-54): 격리 칸의 `cpuid`가 칸을 나와 그 스레드가 도는 호스트 프로세서의 값을 받고(PR 1619), 커널에 `/proc`가 생겨 `cpuinfo`가 호스트 프로세서의 이름, 기능, 수를 x86 형식으로 보인다(PR 1620, 기능 이름은 고정한 커널의 `mkcapflags.sh`로 빌드 때 만든다). 시험용 `/init`의 일곱째 확인이 프로세서 수와 이름을 본다. FR-54에 남은 것: 가상 장치의 흔적(B6). B4의 첫 조각으로 커널에 `futex`가 있다(PR 1626): 프로세스의 값을 원자 명령 하나로 바꾸고, 열째 확인이 대기와 깨우기, 모든 프로세서의 동시 더하기, 스레드 종료 대기를 본다. 같은 PR에서 커널이 프로세스의 페이지를 복사하는 동안 그 페이지 표의 잠금을 쥐게 했다(다른 스레드가 그 사이 페이지를 뗄 수 있었다). `fork`한 자식과 새 스레드는 부모의 확장 상태까지 물려받고, 열한째 확인이 레지스터와 메모리의 분리, 종료 상태를 본다(PR 1629). 디버거는 `ptrace`로 멈춘 프로세스의 레지스터를 읽고 쓰고, 명령을 하나씩 실행하고, 코드에 중단점을 놓는다(PR 1630, 열두째 확인). 스택 추적, 커널 이벤트(tracefs), 소켓이 들어갔다(PR 1637, 열셋째와 열넷째 확인). binder가 돈다(PR 1639): Android만의 커널 설정은 `dsa/kernel/hosted.config`에 있고, 시험용 프로그램이 두 게스트 프로세스 사이를 5,000번 왕복하며 호출 도중 상대가 끝나는 경우를 본다. 시스템 콜, 쪽 하나, 프로세스 하나, `exec`의 비용은 RESEARCH R114에 있다. 새 스레드가 처음 돌기 전에 만든 스레드가 끝나면 프로세스가 죽던 결함을 고쳤다(PR 1641, 열다섯째 확인). 호스트 프로세스는 이미 그대로 붙어 있는 쪽을 건드리지 않고(PR 1643), `exec`는 그 프로세스의 호스트 프로세스와 격리 칸을 비워 그대로 쓴다(PR 1644, 이 PC에서 `exec`가 더하는 시간이 약 25 ms에서 2~5 ms로 줄었다). 쪽을 붙일 때 하이퍼바이저가 한 번에 채우게 해, 코드가 처음 닿을 때마다 멈추던 것을 없앴다(PR 1646). 커널이 거둔 쪽을 다른 프로세서에서 도는 같은 프로세스의 스레드가 계속 쓰던 결함을 고쳤다(PR 1649): 커널이 쪽을 거두면 돌고 있는 스레드에서도 사라질 때까지 기다린다. `fork`한 자식은 물려받은 쪽을 64 KB씩 함께 붙여 폴트가 준다(PR 1651, 열일곱째 확인). binder로 연 파일을 넘긴다(PR 1650). binder로 객체를 넘기고, 받은 쪽이 답하기 전에 그 객체를 되부르며, 답을 기다리지 않는 호출도 된다(PR 1653). 한 프로세스가 두 스레드로 동시에 답한다(PR 1655). B5의 첫 실험: 호스트 파일의 쪽을 격리 칸에 바로 붙일 수 있고(RESEARCH R115), 커널의 보통 쪽 밑을 호스트 파일의 view로 바꿔 끼우는 길로 시작한다(R116). 게스트 프로세스는 변경 큐로 받은 호스트 파일의 쪽을 격리 칸에 붙인다(`Change::MapFile`). 커널 쪽의 파일용 자리는 장치 메모리(`ZONE_DEVICE`)로 두고, 그 첫 단계로 커널의 메모리 모델을 `SPARSEMEM_VMEMMAP`으로 바꿨다(PR 1659). 호스트 쪽에는 그 자리가 있다(`Pool::with_room`: 커널 메모리 바로 뒤의 주소에 파일을 64 KiB씩 보인다). 호스트 폴더를 보이는 커널의 파일 시스템(`mount -t hosted`)은 이름 찾기, 목록, 읽기까지 되고 낮은 권한 컨테이너 안에서도 된다(FR-29, PR 1661부터 1663, 커널 시험 49543550905). 파일 하나를 볼 때 호스트에 한 번만 묻는다(PR 1665, R117). 만들기, 쓰기, 크기와 시각 바꾸기, 이름 바꾸기, 지우기가 되고 컨테이너 안에서도 된다(PR 1666, 커널 시험 49549112379). 폴더의 파일을 `mmap`할 수 있다: 쪽은 호스트 캐시 그 자체이고, 여러 프로세스와 `read`, `write`가 같은 내용을 본다(PR 1670, 1671, 열아홉째 확인, 커널 시험 49559108454, 비용은 R118). 폴더에 남은 것: 매핑된 파일의 디스크가 도중에 빠지면 시스템 콜의 복사는 오류로 끝나지만, 프로그램이 그 쪽을 직접 건드릴 때와 `process_vm_readv`처럼 커널이 쪽을 바로 읽을 때는 처리하지 않았다. 같은 폴더를 두 번 마운트해도 파일 시스템은 하나라서, 한쪽에서 매핑한 파일을 다른 쪽에서 줄일 수 있다(PR 1707, 커널 시험 49643061018). 두 마운트의 `uid=`나 `gid=`가 다르거나 같은 폴더를 두 이름으로 넘기면 파일 시스템이 따로라서 전처럼 `EBUSY`다. 커널이 놓은 메모리는 호스트로 돌아간다(PR 1673, 커널 시험 49569209153, RESEARCH R119). 놓는 비용은 풀의 크기와 상관없이 64 KiB에 약 22 µs다(PR 1701, R127). 앱만 쓰는 새 쪽은 풀이 아니라 그 앱의 호스트 프로세스에 있고, 커널이 만지거나 다른 프로세스와 나눠 쓸 때 풀로 온다(PR 1699, 1700, 1702, FR-44, R127). 풀은 시작할 때 전부가 아니라 만질 때 64 KiB씩 커밋한다(PR 1704, R128. Android를 띄우면 그때 남는 커널 스택을 다시 잰다): 커널이 64 KiB 이상의 빈 덩어리를 알리고, 게스트 프로세스는 뗀 쪽을 놓는다. B5의 조건 가운데 큰 파일을 읽어도 익명 메모리가 늘지 않는 것은 R119에서 확인했고, `/data` 일관성 시험은 Q21 뒤다. 매핑한 파일의 디스크가 도중에 사라지면 그 쪽을 만진 프로세스가 `SIGBUS`를 받는다(PR 1676, RESEARCH R120). 커널 프로세스와 게스트 프로세스를 `hypervisorPlatform` 권한을 준 AppContainer 안에서 돌릴 수 있다(`dsx-process-kernel --inside`, PR 1640, FR-52). `dsa-kernel.exe`가 아직 없어 배포물에는 쓰이지 않는다(B6). Android의 `init`을 띄우는 준비를 시작했다(RESEARCH R130): Android가 커널에 요구하는 옵션 가운데 없던 약 250개를 네 묶음으로 켠다. 첫 묶음은 끝났다(PR 1711, 1713, 커널 시험 49658775943, 스물넷째와 스물다섯째 확인): seccomp 필터, `epoll`과 `timerfd` 같은 기다리는 호출, 공유 메모리(`memfd`, tmpfs), `madvise`, cgroup, 네임스페이스, 해석해서 돌리는 BPF. 나머지 묶음도 들어갔다: 호스트 파일을 디스크로 보이는 블록 장치(PR 1716, 쓰기 1722, 지운 블록 돌려주기 1727), 네트워크(1717), SELinux(1721), BPF 컴파일러(1724). Android 17 이미지를 이 커널에 띄우면 부팅을 끝까지 마친다(`sys.boot_completed=1`이 37초, 화면은 아직 없다. RESEARCH R131. 이미지를 조금 바꾼 시험이고 제품의 모양이 아니다). 게스트 프로그램은 이름이 붙은 장치(`/dev/host-<이름>`)로 호스트 프로그램에 닿고, 커널 프로세스는 이 사용자나 호스트 서비스의 것으로 OS가 확인한 파이프에만 연결한다(PR 1734, SPEC PR-1). 게스트의 시각은 호스트의 시각에서 시작한다(PR 1732). 프로세스의 쪽은 격리 칸 안의 페이지 표로 보이고(PR 1733, R132), 게스트 프로세스 하나를 기다리는 동안 다른 프로세스가 멈추지 않는다(PR 1734). 프로그램의 명령과 커널 이벤트에 탐침을 놓을 수 있다(PR 1734). 서비스(`dsa-hostd`)가 커널 프로세스를 사용자의 권한으로 컨테이너 안에 띄우고, 그 프로세스의 연결만 받는다(PR 1738). 이미지의 프로그램들은 vsock 대신 새 장치로 렌더러, 센서, 소리, 영상, 카메라 포트에 닿고, adb도 이어진다(PR 1740, FR-20). Android를 끄면 커널이 전원을 끄고 프로세스가 끝난다. ART가 쓰는 `userfaultfd`가 있어(PR 1739) 이미지에 미리 컴파일된 코드를 그대로 쓴다: 첫 부팅 약 144초가 87초로 줄었고, 그다음 부팅은 약 30초다(RESEARCH R134). Android에 남은 것: 앱 창을 열어 확인하기, 네트워크(FR-28: 앱의 TCP와 UDP를 호스트의 소켓으로 내보내고, 밖에서 들어오는 연결과 데이터그램을 받는 것은 커널 시험으로 확인했다. Android에서는 아직 확인하지 않았다. 앱은 호스트의 주소와 네트워크 이름을 장치 없이 듣고(PR 1758), 멀티캐스트 그룹에 들어가며(PR 1760), 호스트의 연결 종류를 Android의 네트워크로 본다(PR 1764. 첫 이미지에서는 에이전트가 Android에 네트워크를 알리다 실패해 기본 네트워크가 없었고, PR 1775로 고쳤다. 새 이미지로 다시 확인한다). 게스트에 자기 길이 있으면 커널이 그 길을 먼저 따르므로 VPN 앱이 맡은 앱의 통신은 TUN으로 가고, 전에 열린 TCP 연결은 Android가 찾아서 끊을 수 있다(PR 1767, 커널 시험 49929888489. 실제 VPN 앱으로는 아직 확인하지 않았다). 한 번에 묻는 주소 목록(`SIOCGIFCONF`)에도 호스트의 IPv4 주소가 있다(PR 1769). 이름 풀이는 앱의 호스트 프로세스가 호스트에 묻는다(PR 1770). 호스트 소켓으로 오가는 통신도 게스트의 netfilter와 cgroup BPF 규칙을 지나고 앱별 통신량으로 세어진다(PR 1772). 호스트 사용자가 프록시를 쓰면 Android에 게스트 자신의 프록시를 알리고, 그리로 온 연결은 앱의 호스트 프로세스가 목적지마다 호스트의 프록시와 PAC를 따라 잇는다(PR 1773, R142. Windows 로그인으로 인증하는 프록시(407)는 아직 따르지 않는다). 이 넷은 커널 시험으로 확인했고 Android에서는 아직 확인하지 않았다), 루트 승인을 지키는 커널 모듈(FR-35, 지금은 VM의 커널에만 있다), 프로세스별 우선순위(FR-44의 `UCLAMP_TASK`), 공유 그래픽 메모리, 첫 부팅에서 남은 컴파일과 복사(R134), 게스트 프로세스마다 드는 호스트의 램과 커밋(앱이 없을 때 모두 합쳐 램 약 1.5~1.7 GiB, 그중 약 360 MiB는 호스트의 파일 캐시다. 목표는 100 MiB 미만이다. 30초 쉰 프로세스는 격리 칸과 풀의 뷰를 놓는다. 커널은 램을 1 GiB로 시작해 모자랄 때 128 MiB씩 더 받으므로, 쓰지 않는 램의 쪽 목록을 만들지 않는다. 다음은 렌더러와 게스트 프로세스의 개인 메모리를 줄이는 것과, 한 번 늘어난 쪽 목록을 다시 줄이는 것이다. R134, R135, R136, R137). 렌더러는 그릴 GPU의 드라이버 하나만 한 번 시작해 약 0.86초에 뜬다. 오래 쉬는 게스트 프로세스는 페이지 표를 항목만 남기고 놓는다(RESEARCH R139). 쉬던 프로세스를 깨울 때 스택이 넘쳐 커널이 그 프로세스를 끝없이 기다리던 결함을 고쳤다(R139). 쉬다가 멈추라는 말을 들은 프로세스가 끝나 버리던 결함(PR 1762)과, 렌더러가 끝난 뒤 SurfaceFlinger가 그것을 알아차리지 못하거나(PR 1759) 다시 그리지 못하던 결함(PR 1763)을 고쳤다. 쉬는 동안 렌더러가 끝나고, 앱을 열거나 게스트 프로그램이 그래픽에 연결하면 1초 안에 다시 뜨며 SurfaceFlinger가 다시 그린다(PR 1774, 이미지로 두 번 확인했다. R143). 커널 프로세스는 시작할 때 읽은 파일을 게스트의 메모리에 옮긴 뒤 놓는다(PR 1750, 개인 메모리 64 MiB에서 9 MiB, R139). 남은 것: 부팅 중 코어 하나가 게스트 코드에서 나오지 않아 멈춘 일(한 번 봄, R139)의 원인, Intel 드라이버가 렌더러 안에 풀어 두는 셰이더 캐시(이 PC에서 56 MiB)를 줄일 길 찾기(RESEARCH R138), 연결 정보 가운데 아직 답하지 않는 질문(`RTM_GETLINK`, `/sys/class/net`, IPv4만 묻는 `RTM_GETADDR`. R140), VPN의 남은 일(실제 VPN 앱으로 확인하기, 호스트의 UDP 소켓을 `sock_diag`에 보이기, `unreachable` 규칙을 "길 없음"과 구분하기. R140, FR-28. TUN 말고 다른 가상 네트워크 장치는 커널에서 뺐다, PR 1761), 호스트 프로그램이 다시 시작했을 때 게스트에 알리기, 호스트가 Android 파일을 보는 길(`\\dsx`, Q32), 커널 BTF, 게스트가 도는 동안 호스트 시계가 바뀌거나 PC가 잠들었다 깰 때 게스트 시각을 맞추기(지금은 시작할 때 한 번만 맞춘다), 프로파일러가 읽는 레지스터(`HAVE_PERF_REGS`). B4에 남은 것: 익명 메모리의 쪽을 폴트 하나에 여러 개 주기(mTHP, 이득은 R114, 메모리를 얼마나 더 쓰는지는 아직 재지 않았다), zygote, 하드웨어 중단점과 감시점(디버그 레지스터를 쓰면 `EIO`), 추적하지 않는 프로세스의 `/proc/<pid>/syscall`(스택과 명령 위치가 커널이 마지막으로 받은 값이다). K4에 남은 것: 커널 자신의 코드에 끼어드는 선점(지금은 인터럽트를 허용하는 순간과 게스트 코드가 도는 동안에만 받는다). `flush_tlb_all`은 지금 설정에서 부르는 코드가 없어(큰 페이지 기능만 부른다) 이름을 대고 멈추는 채로 둔다. 게스트 프로세스는 x86-64 호스트 프로그램과 같은 47비트 주소를 갖는다(RESEARCH R122). 프로그램의 주소는 x86-64와 같은 28~32비트만큼 무작위로 놓이고, 커널의 난수는 호스트의 난수에서 시작한다. 남은 것: `vfork`로 만든 프로세스의 `exec`(지금도 호스트 프로세스를 새로 띄운다), Linux와 macOS 호스트의 격리 칸. | B3 |

작업 하나가 병합될 때마다 그 PR이 이 표를 고친다.

#### 2026-12-14에 확인한 출발점

- 정책을 core로 모으는 20단계(ARCHITECTURE §4)는 19개가 끝났다. 남은 단계 4(메모리 증가 실패 정책)는 VM 구조에만 있는 일이라 `preview`의 몫이다. 위 표의 단계 1은 끝난 것으로 본다.
- 크기: `dsa/host/core` 25만 줄, Windows 18만 줄, 게스트 17만 줄, 프로토콜 13만 줄, Linux 9만 줄, macOS 6만 줄, 그래픽 6만 줄. CI와 스크립트 80개 파일이 `dsa/` 경로를 쓴다.
- core는 crate 하나이고 층 사이가 서로 물려 있다. 공용 모듈(`host_api`, `settings`, `update`, `org_policy`, `ui_text`)이 안드로이드 모듈을 149번, 창 모듈을 111번 부른다. `session.rs`(9,736줄)는 안드로이드 모듈 15개를 부른다. 층마다 crate로 나누려면 이 방향을 먼저 뒤집어야 한다.
- 다른 층에 거의 기대지 않는 것은 files, process, memory다. 이것부터 뗀다.
- Windows 어댑터 18만 줄 가운데 VM 구조에만 있는 것은 27개 파일 약 1만 5천 줄이다(HCS, hvsocket, VM 메모리, 디스크). 창과 합성기가 7만 줄로 가장 크다.
- Cargo는 작업 공간 밖의 폴더를 멤버로 받지 않는다(실험으로 확인). 그래서 작업 공간을 둘로 한다. `dsx/Cargo.toml`은 코어의 작업 공간이고 두 저장소에 같다. DSA의 작업 공간은 옮기는 동안 `dsa/Cargo.toml`, 끝나면 `subsystems/dsa/Cargo.toml`이며 `dsx/<층>`을 경로로 의존한다. 루트에 `Cargo.toml`을 두지 않는다.
- `window.mingw.rs` 같은 접미사 파일은 `#[cfg]`와 `#[path]`로 고를 수 있다(실험으로 확인).
- DSX 저장소에는 아직 코드가 없다. `dsx/`의 첫 코드는 여기서 만들고 Core sync가 가져간다.

#### 큰 그림: `dsx/`의 모양

| 패키지 | 폴더 | 담는 것 | 기대는 것 |
|---|---|---|---|
| `dsx-base` | `dsx/base/` | 어느 층에도 속하지 않는 작은 도구(`hex`, `percent`, `png`, `queue`, `color`, 로그 파일, 추적) | 없음 |
| `dsx-protocol` | `dsx/protocol/` | 프로토콜 정의, 생성기, 전송, 벡터 | base |
| `dsx-files` | `dsx/files/` | 경로 규칙, 파일 공유, 볼륨 값, 호스트 파일 캐시 | base |
| `dsx-memory` | `dsx/memory/` | 메모리 정책과 기록, 공유 메모리 규칙, 새 구조의 주소 공간(호스트 메모리를 격리 칸에 붙이기, COW) | base |
| `dsx-syscall` | `dsx/syscall/` | 격리 칸(WHP, Hypervisor.framework)과 시스템 콜 전달. 새로 쓴다 | base, memory |
| `dsx-process` | `dsx/process/` | 게스트 프로세스마다의 호스트 프로세스, 수명, 우선순위, 세션 상태 기계, 전원 정책 | base, memory, syscall |
| `dsx-hal` | `dsx/hal/` | 장치 정책과 어댑터, GPU 고르기, Vulkan 원격의 호스트 쪽 | base, protocol, files, memory |
| `dsx-window` | `dsx/window/` | 합성기, 캡션, 입력, IME, 접근성 | base, protocol, hal |
| `dsx-api` | `dsx/api/` | 로컬 API 틀, 설정 저장소, 업데이트 | 위 전부 |

- 화살표는 한 방향이다. 아래 줄의 패키지는 윗줄만 부른다. Cargo가 순환을 거절하므로 이 방향은 빌드가 지킨다.
- 패키지 안에서 모든 호스트에 공통인 코드는 접미사 없는 파일, 한 호스트의 코드는 `.mingw.rs`, `.macos.rs`, `.linux.rs`다. 지금의 플랫폼 crate 셋은 이 접미사 파일이 되어 없어진다.
- 게스트가 무엇인지(안드로이드, Linux 배포판, Windows, macOS)는 `dsx/`가 모른다. 게스트마다 다른 것은 trait이나 데이터로 받는다. 안드로이드의 것(APK, adb, Play, 번역, verified boot, 루트 승인, 이미지)은 `subsystems/dsa/`가 그 trait을 채운다. DSL, DSW, DSG도 같은 자리를 채운다.
- VM 구조에만 있는 코드는 `dsx/`로 가지 않는다. `develop`이 PC에서 계속 돌아야 창과 장치를 확인할 수 있으므로, 커널 프로세스가 같은 일을 맡을 때(B6)까지 `dsa/`에 두고 그때 지운다. `dsa/` 폴더는 그때 없어진다.

#### 트랙 A: 있는 코드를 옮기기

모든 작업에 공통인 규칙이다.

1. 옮기는 PR은 옮기기만 한다. 파일은 `git mv`로 옮겨 이력을 잇고, 동작을 고치는 줄을 섞지 않는다. 경계를 뒤집는 PR은 옮기지 않는다.
2. 옮긴 코드의 시험이 같이 옮겨 가고, 옮기기 전과 같은 값으로 통과한다.
3. PR마다 트리가 빌드된다. `dsx/`를 건드린 PR이 병합되면 Core sync를 돌려 DSX로 보낸다.

| 작업 | 하는 일 | 끝난 조건 |
|---|---|---|
| A0 발판 | `dsx/Cargo.toml` 작업 공간과 `dsx-base`를 만든다. `hex`, `percent`, `png`, `queue`, `color`처럼 아무것도 부르지 않는 모듈을 옮긴다. `dsa/Cargo.toml`이 경로로 의존한다. CI(Test, Checks)와 `compile-check.ps1`이 `dsx/`를 안다. | 두 작업 공간이 빌드되고, Core sync가 DSX에 `dsx/`를 만든다 |
| A1 프로토콜 | `dsa/protocol/`을 `dsx/protocol/`로. 생성기, 전송, 벡터, 생성된 C++과 Java 출력의 경로, Protocol sync 워크플로 | 스키마 해시가 그대로이고 세 언어의 벡터 시험이 통과한다 |
| A2 방향 뒤집기 | 공용 모듈이 안드로이드 모듈을 부르는 곳을 trait과 데이터로 바꾼다. 모듈마다 PR 하나: `org_policy`, `ui_text`, `settings`, `update`, `host_api`, `host_api_conformance`. 옮기지는 않는다 | `host_api`, `settings`, `update`에 안드로이드 모듈 이름이 남지 않는다 |
| A3 files, memory, process | 다른 층에 기대지 않는 모듈을 옮기고, 세 플랫폼의 어댑터를 접미사 파일로 붙인다(`paths`, `safe_fs`, `file_share`, `host_memory`, `follower`, `accept_wait` 등) | 세 패키지가 `dsx/`에서 따로 빌드되고 시험이 통과한다 |
| A4 hal | 장치 정책(소리, 카메라, 센서, 위치, 블루투스, 게임패드, 인쇄, 전원, 동영상, DNS)과 그 어댑터. Windows `compositor/` 폴더에 섞여 있는 장치 어댑터를 여기서 갈라낸다. GPU 고르기와 렌더러 클라이언트, `dsa/graphics/`의 호스트 쪽 | `dsx-hal`이 창 코드 없이 빌드된다 |
| A5 window | core의 `compositor/`(3만 3천 줄)와 창 모듈, Windows의 `app_window/`와 `compositor/`(7만 줄), macOS와 Linux의 창 코드. 창 동작 규칙(AGENTS "Window behaviour changes")대로 한 번에 하나씩, 옮긴 뒤 PC에서 1.0.0과 캡처를 견준다 | SPEC FR-3, FR-4의 수용 기준과 캡처 비교 |
| A6 세션 나누기 | `session.rs`를 상태 기계(`dsx/process/`)와 안드로이드 메시지 해석(`subsystems/dsa/`)으로 나눈다. VM 시작과 부팅 감시는 VM 쪽에 남긴다 | 상태 기계의 시험이 안드로이드 메시지 없이 돈다 |
| A7 api | `host_api`, `settings`, `update`를 `dsx/api/`로. 진입점(`dsa-hostd`, `dsa-wm`, `dsa-gfx`, 앱 창 exe)은 `subsystems/dsa/`가 조립한다 | `dsx/`가 DSA 없이 빌드되고 시험이 통과한다 |
| A8 `subsystems/dsa/` | 남은 것: 안드로이드 모듈, 게스트(`dsa/guest/`), CLI, 설치 프로그램과 셸 통합, 설정 앱, 이미지 구성. 바깥 앱은 `apps/`, 커널과 gfxstream 패치는 `patches/<라이브러리>/`(업스트림 PR 문안이 든 `README.md`와 함께) | `dsa/`에 VM 구조의 코드만 남는다 |

#### 트랙 B: 새 구조의 코드

새 파일만 만들므로 트랙 A와 파일이 겹치지 않는다. 위 "단계" 표의 3~12를 작업으로 푼 것이다.

| 작업 | 하는 일 | 끝난 조건 | 단계 |
|---|---|---|---|
| B0 재기 | WHP 격리 칸 하나에서 exit 한 번의 왕복 시간을 잰다. 이 재는 코드가 `dsx/syscall/`의 첫 코드다. CTS 기준 통과율과 쉬는 Android가 건드리는 메모리는 지금 VM 구조에서 잰다 | 수치가 RESEARCH에 있고, 시스템 콜 비용 예산이 숫자로 적힌다 | 0 |
| B1 격리 칸 | `dsx/syscall/`: 격리 칸을 만들고, 메모리를 붙이고, 코드를 돌리고, 나온 이유를 받는 공통 틀(`compartment.rs`)과 WHP 구현(`compartment.mingw.rs`). 고치지 않은 x86_64 코드의 `syscall`이 그대로 걸려 나온다. vDSO의 시간은 안에서 끝낸다 | 작은 x86_64 프로그램의 시스템 콜이 빠짐없이 호스트의 처리기에 닿고, 격리 칸 밖 메모리를 읽지 못한다 | 4 |
| B2 주소 공간과 fork | `dsx/memory/`: 호스트 메모리 구역을 격리 칸에 붙이고 떼기, 읽기 전용으로 둘에 붙였다가 쓰인 페이지만 나누기. 붙이고 떼는 비용을 잰다(위험 1) | COW 정확성 시험, fork 한 번의 시간과 나뉘는 페이지 수 | 5 |
| B3 커널 `arch/` | 진짜 커널(안드로이드 공통 커널)에 새 `arch/`를 `dsx/kernel/linux/`에 만든다. 커널 exe에 들어가는 파일은 "GPL-2.0-only OR Apache-2.0"이다(INTENT D2). UML 방식을 따르고 페이지 표 자리에 B2의 호출을 둔다. 빌드 방법(ELF로 빌드한 커널을 `dsa-kernel.exe`가 올리는지, PE로 바로 만드는지)은 조사해 RESEARCH에 적고 시작한다. SMP | `dsa-kernel.exe`가 VM 없이 커널을 시작해 `/init`을 실행한다 | 3 |
| B4 커널 정확성 | binder의 메모리 매핑, 시그널, `futex`, `ptrace`(위험 2, 3). zygote가 뜨고 앱 프로세스가 fork된다 | 동작 시험 통과, binder 왕복 지연과 `mmap` 비용 기록 | 6 |
| B5 파일 | 커널의 파일 시스템이 호스트 파일과 호스트 캐시를 쓴다(위험 4). 이미지와 `/data`의 모양은 Q21 | `/data` 일관성 시험, 큰 파일을 읽어도 익명 메모리가 늘지 않는다 | 7 |
| B6 서비스, 장치, 창 | `dsa-hostd`가 커널 프로세스와 Android 프로세스를 잡 오브젝트 안에서 시작한다. HAL이 `dsx/hal/`을 직접 부르고, 합성기와 렌더러가 커널 프로세스와 직접 이어진다. 여기서 VM 구조의 코드를 지운다 | SPEC FR-3, FR-4, FR-26, FR-28, FR-29, PR-1, PR-3, PR-4의 수용 기준이 VM 없이 통과한다 | 8, 9, 10 |
| B7 메모리 확인 | 앱이 없을 때와 FLO를 띄웠을 때의 실제 RAM(위험 5) | 앱이 없을 때 100 MiB 미만(NFR-1) | 11 |
| B8 다른 호스트 | macOS(`compartment.macos.rs`, Hypervisor.framework), Linux와 Android(통과), WebAssembly | SPEC FR-49, FR-50 | 12 |
| B9 AI 에이전트 | 앱 하나의 스크린샷(그 태스크의 버퍼만 읽는다. 가려진 창도 찍고, `FLAG_SECURE` 창은 검은 화면), 트리 읽기(같은 노드는 같은 id, 두 좌표계와 배율), 입력(끌기, 밀기, 여러 손가락, 마우스 이동·휠·오른쪽 클릭, 텍스트), 이것들을 로컬 API와 `dsa` 명령(`--json`)으로, MCP 서버, 안전(앱별 허락, 에이전트 입력의 표시와 기록, 소유자가 멈추기). 규칙은 `dsx/`에 두고 UIA(macOS는 AX) 연결만 플랫폼마다 둔다. 게스트 에이전트와 호스트 합성기를 지나는 경로라 두 구조에서 같으므로 B3~B8을 기다리지 않는다 | SPEC FR-45의 수용 기준 | A5, A7 뒤 |

B1과 B2는 커널 없이 시험할 수 있어서 트랙 A와 같이 간다. 게스트가 보는 것은 호스트 자체다(FR-54): 격리 칸의 `cpuid`와 `/proc/cpuinfo`는 B3에서, 장치는 B6에서 맞춘다. B3부터는 B1, B2가 있어야 한다. B6은 A4, A5, A6이 끝나 있어야 한다.

#### 속도를 올리는 방법

1. **두 트랙을 번갈아 한다.** A는 있는 파일을, B는 새 파일을 다루므로 겹치지 않는다. 한쪽이 CI나 PC 확인을 기다리는 동안 다른 쪽을 한다.
2. **옮기기는 스크립트로 한다.** 옮길 파일과 바뀔 경로를 표 하나로 적고, 그 표를 읽는 스크립트가 `git mv`와 `use` 경로, `Cargo.toml`, CI 경로를 한 번에 바꾼다. 손으로 파일을 하나씩 옮기지 않는다.
3. **컴파일 확인은 건드린 패키지만, 시험은 묶어서 한다.** PR마다 `scripts/compile-check.ps1`로 건드린 패키지만 확인하고 바로 병합한다("Branches" 10). 전체 시험은 PR 몇 개가 쌓였을 때 `develop`에서 Checks를 한 번 돌리고, 깨진 것을 그 자리에서 고친다.
4. **패키지를 쪼개면 다시 빌드할 것이 줄어든다.** 25만 줄짜리 crate 하나는 한 줄을 고쳐도 통째로 다시 빌드한다. A0부터 패키지가 나뉘는 만큼 확인이 빨라진다.
5. **서브에이전트는 읽기와 기계적인 일에만 쓴다.** 어디에 무엇이 있는지 찾는 조사, 경로를 바꾼 뒤 빠진 곳 찾기, 번역 같은 일이다. 설계와 코드는 주 세션이 쓴다.
6. **위험한 것부터 한다.** B0, B1, B2가 구조의 성패를 가르므로 옮기기가 끝나기를 기다리지 않고 지금 시작한다.

### 먼저 잴 것과 남은 측정

| 측정 | 무엇을 | 단계 | 근거 |
|---|---|---|---|
| 지금 DSA의 기준값 | 새 구조를 만들기 전에 VM 구조에서 앱 없이 쉴 때, FLO를 연 때, Play 서비스가 깨어날 때의 실제 RAM(private와 PSS, 익명과 파일), 쉬는 Android가 건드리는 메모리 | 0 | INTENT D1, D8, SPEC NFR-1 |
| 시스템 콜 비용 | WHP exit 한 번의 왕복 시간, FLO를 쓸 때의 초당 시스템 콜 수, binder `mmap`의 비용 | 0, 4, 6 | INTENT D1, RESEARCH R101 |
| `getuid`와 `gettid` | 새 구조에서 Android와 실제 앱(FLO)을 띄워, 두 호출을 어느 프로세스와 코드가 초당 몇 번 부르는지와 CPU 몫을 잰다. 지금 값은 Android 전체의 합계뿐이다(`getuid` 초당 1,377번, `gettid` 1,134번, 계산으로 CPU 한 개의 약 1.3%). 잰 값을 소유자에게 보고하고, 격리 칸 안에서 바로 답할지 그때 다시 정한다(소유자, 2026-12-16). 바로 답하면 FR-48의 수용 기준에 예외가 생기고, 추적과 seccomp 필터가 있을 때 커널로 보내는 길이 필요하다 | 11 | RESEARCH R103, R129, SPEC FR-48 |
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
| HWUI Skia 명령 원격 | 선택적 개선 | INTENT D4 |
| `dxil.dll` 배포 | 소유자가 오픈 소스 구성의 예외를 허락할 때 | INTENT D4, NFR-7 |
| winget과 Microsoft Store 배포, 릴리스 코드 서명 | 소유자가 다시 시작할 때. 서명 공급자(Q7)부터 정한다 | SPEC FR-37, RESEARCH R74 |
| Linux 패키지 저장소(apt, dnf) 공개 | 소유자가 다시 시작할 때. 서명 키 시크릿 `DSA_REPO_GPG_KEY`를 넣는 것부터 한다. GitHub Pages는 이미 https다. 그때까지 Linux 패키지는 저장소를 등록하지 않고, 새 버전은 릴리스에서 받는다 | INTENT D22, SPEC FR-15 |
| 옮긴 디스크의 `/data` 줄이기 | 볼륨 크기로 커진 1.1.0 이전 디스크의 그룹 메모리(약 1 MiB)와 비트맵 캐시가 문제로 재어질 때. 오프라인 `resize2fs`와 undo 파일 | INTENT_legacy D31, SPEC_legacy NFR-9, RESEARCH R78 |
| 놓인 위젯의 앱을 Doze에서 계속 허용하기 | 새 구조에서 Doze를 어떻게 다룰지 정해진 뒤. 지금은 `Session::add_widget`이 Doze를 건드리지 않아 위젯을 둔 앱의 네트워크가 막힌다(이슈 1263의 남는 원인) | SPEC FR-12 |
| Linux와 macOS 호스트의 디스크 따라가기 | Windows의 대안 C가 PC에서 확인된 뒤. core의 볼륨 값과 bootconfig를 두 호스트가 넘기기만 하면 된다 | INTENT_legacy D31, D9, SPEC_legacy NFR-9 |

## 정해 주셔야 할 것

| ID | 질문 | 근거 |
|---|---|---|
| Q4 | Google 서비스 대안(microG)을 선택지로 줄지. Play 설치 도구(FR-32)와 대체 스토어(FR-41)는 이미 있다 | SPEC FR-32, FR-41 |
| Q7 | 창 프로그램의 코드 서명: 방식(후보 1, 2)과 설치 위치. 인증서는 SignPath Foundation으로 정했고 아직 신청하지 않았다. 신청 전에 할 일: 코드 서명 정책 페이지 | SPEC FR-37, RESEARCH R74 |
| Q8 | 파일 공유의 macOS와 Linux 수용 기준 | SPEC FR-29 |
| Q9 | 공유 메모리의 다음 대상과 순서 | SPEC PR-7 |
| Q10 | 이미지 설정 규칙, 메모리 최대치, 메모리 증가 실패, 업데이트 저장소가 열리지 않을 때 | ARCHITECTURE V2~V5 |
| Q12 | 시스템 디스크에서 DAX를 유지할지(1.2.x VM 구조) | RESEARCH R61 |
| Q13 | `rkp_only=0` 키 생성을 SPEC 항목으로 둘지 | RESEARCH R66 |
| Q14 | 프레임워크 소스 빌드를 CI로 하는 메모리 3단계 | RESEARCH R7 |
| Q15 | 포인터 입력 기준이 첫 화면 변화인지 새 화면인지 | RESEARCH (FR-5) |
| Q17 | 게스트는 Mac, PC, 폰에서 돌고 iPad는 창만 맡는 원격 모양을 iOS 호스트로 인정할지 | RESEARCH R76 |
| Q18 | WebAssembly 호스트가 항상 켜져 있지 못하는 것을 받아들일지, 받아들이면 그 호스트의 목표는 무엇인지 | RESEARCH R76, INTENT D7 |
| Q19 | WebAssembly에서 Vulkan을 WebGPU 위에서 실행하는 것이 D4에 맞는지 | RESEARCH R76, INTENT D4 |
| Q20 | Android, iOS, WebAssembly 호스트와 폰 VM 백엔드(옛 D26)의 순서 | RESEARCH R76 |
| Q21 | 새 구조에서 `/data`를 어떤 모양으로 둘지. 앱 데이터를 암호화된 채로 두는 것은 정해졌다(INTENT D11). 안드로이드의 파일 기반 암호화를 쓰고 호스트 캐시를 거르고 읽으면(`FILE_FLAG_NO_BUFFERING`) 푼 내용이 한 벌이다. 다만 그 한 벌은 호스트 캐시가 아니라 커널의 메모리에 있어 SPEC FR-51의 수용 기준과 어긋난다. 정할 것: `/data`에 한해 기준을 "커널 메모리에 한 벌, 호스트가 메모리를 필요로 하면 돌려준다"로 바꿀지. 모양(ext4 전체인지, RESEARCH R121처럼 나눌지)은 호스트 캐시를 거른 값을 다시 재고 정한다. | INTENT D11, SPEC FR-19, FR-31, FR-51 |
| Q24 | 새 구조에서 폰 VM 백엔드(INTENT_legacy D26, SPEC_legacy FR-33)를 어떻게 할지 | INTENT_legacy D26 |
| Q25 | macOS의 TCC 동의(파일, 카메라, 마이크)가 어느 프로세스에 붙을지 | SPEC FR-26, FR-29 |
| Q27 | 새 구조에서 Doze를 강제하지 않을지. 메모리를 돌려받는 이유는 사라지고, 창 없는 앱의 CPU와 네트워크를 묶는 이유만 남는다. 창 없이 30분씩 네 구간을 잰 값은 강제할 때 코어 하나의 2.1~2.9%와 받은 양 19~40 KiB, 강제하지 않을 때 5.9~7.3%와 4.5~8.8 MiB다(R105의 둘째 측정). 이 값은 VM 구조에서 잰 것이라, 새 구조가 돌 때 다시 재고 정한다(2026-12-14 소유자 결정). 그때까지는 강제한다. 강제하지 않기로 하면 INTENT D7과 SPEC FR-10을 고치고, FR-12의 놓인 위젯 문장은 저절로 충족된다 | RESEARCH R105, INTENT D7, SPEC FR-10, FR-12 |
| Q30 | GitHub의 Windows Server 2025 러너에서, 격리 칸에서 뗀 페이지가 그 뒤에 만든 가상 프로세서에 남는다(`fr48_a_write_to_a_shared_page_lands_in_a_private_copy`가 그 러너에서만 실패한다). 원인을 모른다. 격리 칸의 경계(FR-52)에 닿으므로 시험을 고치거나 건너뛰지 않고 실패로 둔다. 가상 머신이 아닌 Windows 11 24H2에서 일어나는지 재고, 일어나면 프로세서를 미리 만들어 두는 식으로 막는다. | RESEARCH R109 |
| Q32 | Linux 호스트에서 게스트 파일의 자리를 무엇으로 만들지(FUSE가 후보다). Windows는 WinFsp, macOS는 FSKit(macOS 26 이상)으로 정했다. 남은 확인: `\\dsx` 자체에서 설치한 운영체제의 목록이 보이게 하는 방법, 탐색기와 VS Code 창에서의 동작, FSKit의 속도 | SPEC FR-29, RESEARCH R123 |
| Q33 | 앱만 쓰는 메모리(힙, 암호를 푼 앱 데이터)를 앱 프로세스의 개인 메모리에 둘지. 지금의 풀은 공유 섹션이라 작업 관리자의 기본 열에 앱의 몫으로 보이지 않는다. 소유자는 푼 내용이 커널이 아니라 앱 쪽에 있기를 바란다(2026-12-16). 호스트 쪽은 된다: 격리 칸이 만진 개인 메모리는 앱의 몫으로 보이고, 커널이 만지는 비용은 4 KiB에 약 2 µs다. 앱이 새로 얻은 쪽은 앱 프로세스에 두게 만들었고 커널 시험이 통과한다(PR 1700, R127). 남은 것: 복사로 생긴 쪽과 커널이 만진 쪽은 풀에 남는다(실제 앱에서 얼마나 되는지 재야 한다), 푼 파일의 쪽(Q21). userfaultfd에서 쪽을 가져오는 길은 들어갔다(PR 1739) | RESEARCH R124, R125, R126, R127, R128, SPEC FR-44, FR-51 |
| Q34 | 새 구조에서 앱에 PC의 실제 연결(LAN 주소, 종류, SSID)을 보이는 일. 커널에 네트워크 장치를 두지 않고 질문에만 답하는 방법을 찾았다(RESEARCH R140). FR-28에 예외가 필요 없어 이 방법으로 만든다. 돌려 보았을 때 이 방법으로 되지 않는 앱이 있으면, 그때 표시용 장치를 둘지 묻는다 | SPEC FR-28 |

## 지난 마일스톤

M0부터 M9까지는 1.0.0(2026-11-16)으로 끝났다. 무엇이 들어갔는지는 CHANGELOG에 있다. M10(폰 VM 백엔드)은 위 "나중으로 미룬 일"로 옮겼다.
