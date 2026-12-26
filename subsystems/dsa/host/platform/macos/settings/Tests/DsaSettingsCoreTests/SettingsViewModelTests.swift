import XCTest
@testable import DsaSettingsCore

/// The General, Display, Updates, Network, Advanced and Memory pages, through the dsa command
/// the Windows settings app runs as well.
@MainActor
final class SettingsViewModelTests: XCTestCase {
    private func make() -> (FakeCli, DsaService) {
        let cli = FakeCli()
        return (cli, DsaService(cli: cli))
    }

    func test_fr17_general_page_shows_the_state_the_service_reports() async {
        let (cli, service) = make()
        cli.answer("status --json", #"{"state":"Active","last_reason":"stopped by the user"}"#)
        let general = GeneralViewModel(service: service, text: KeyText())
        await general.refresh()
        XCTAssertEqual(general.state, .active)
        XCTAssertEqual(general.stateText, "State_Active")
        XCTAssertTrue(general.canStop)
        XCTAssertFalse(general.canStart)
        XCTAssertTrue(general.canFreeze)
        XCTAssertEqual(general.lastReason, "stopped by the user")
        XCTAssertNil(general.error)
    }

    func test_fr14_a_start_the_host_refused_reads_as_a_host_problem() async throws {
        let (cli, service) = make()
        cli.answer("status --json", #"{"state":"Stopped","last_reason":"this computer could not run Android (a problem with the host, not with Android's image): HcsCreateComputeSystem failed (HRESULT 0x803b0014)\nconsole tail"}"#)
        let general = GeneralViewModel(service: service, text: try LanguageText("ko"))
        await general.refresh()
        XCTAssertTrue(general.lastReason.hasPrefix("이 컴퓨터에서 Android를 실행하지 못했습니다"), general.lastReason)
        XCTAssertTrue(general.lastReason.hasSuffix("HcsCreateComputeSystem failed (HRESULT 0x803b0014)"), general.lastReason)
    }

    func test_fr17_start_and_stop_wait_for_the_service() async {
        let (cli, service) = make()
        cli.answer("start --wait --timeout 360 --json", #"{"state":"Active"}"#)
        cli.answer("stop --wait --timeout 120 --json", #"{"state":"Stopped","start_button":"start"}"#)
        let general = GeneralViewModel(service: service, text: KeyText())
        await general.start()
        XCTAssertEqual(general.state, .active)
        await general.stop()
        XCTAssertEqual(general.state, .stopped)
        XCTAssertTrue(general.canStart)
    }

    func test_fr17_a_service_that_is_not_running_is_said_in_the_users_language() async {
        let (cli, service) = make()
        cli.fail("status --json", "dsa: cannot reach the DSA service: no socket")
        let general = GeneralViewModel(service: service, text: KeyText())
        await general.refresh()
        XCTAssertEqual(general.error, "Problem_ServiceUnreachable (cannot reach the DSA service: no socket)")
    }

    func test_fr17_choosing_a_render_gpu_goes_through_the_local_api() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"render_gpu":"display","version":"0.1.0"}"#)
        cli.answer("arm-translation status --json", #"{"supported":false}"#)
        cli.answer("gpus --json", #"{"gpus":[{"name":"Apple M2","luid":"1","primary_display":true}]}"#)
        cli.answer("settings set render-gpu discrete --json", #"{"render_gpu":"discrete"}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertEqual(settings.gpuChoices.map(\.value), ["display", "integrated", "discrete", "Apple M2"])
        XCTAssertEqual(settings.displayGpuName, "Apple M2")
        await settings.setRenderGpu("discrete")
        XCTAssertTrue(cli.called("settings set render-gpu discrete --json"))
        XCTAssertEqual(settings.renderGpu, "discrete")
        XCTAssertEqual(settings.selectedGpu, "discrete")
    }

    func test_fr14_image_auto_restart_is_on_by_default_and_turned_off_through_the_service() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"render_gpu":"display"}"#)
        cli.answer("settings set image-auto-restart off --json", #"{"render_gpu":"display","image_auto_restart":false}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertTrue(settings.imageAutoRestart, "on when the service does not say")
        await settings.setImageAutoRestart(false)
        XCTAssertTrue(cli.called("settings set image-auto-restart off --json"))
        XCTAssertFalse(settings.imageAutoRestart)
    }

    func test_fr2_start_at_sign_in_is_on_by_default_and_turned_off_through_the_service() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"render_gpu":"display"}"#)
        cli.answer("settings set start-at-sign-in off --json", #"{"render_gpu":"display","start_at_sign_in":false}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertTrue(settings.startAtSignIn, "on when the service does not say")
        await settings.setStartAtSignIn(false)
        XCTAssertTrue(cli.called("settings set start-at-sign-in off --json"))
        XCTAssertFalse(settings.startAtSignIn)
    }

    func test_fr17_a_gpu_name_chosen_before_still_shows_as_chosen() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"render_gpu":"Radeon"}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertEqual(settings.gpuChoices.last, GpuChoice(label: "Radeon", value: "Radeon"))
        XCTAssertEqual(settings.selectedGpu, "Radeon")
    }

    func test_fr17_a_refused_change_leaves_the_switch_as_the_service_keeps_it() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"freeze":false}"#)
        cli.fail("settings set freeze on --json", "dsa: the service said no")
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        await settings.setFreeze(true)
        XCTAssertFalse(settings.freeze)
        XCTAssertEqual(settings.error, "Problem_Refused (the service said no)")
    }

    func test_fr17_clearing_a_shared_folder_keeps_the_other_choices() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"file_sharing":true,"shared_folders":["Documents","Pictures"]}"#)
        cli.answer("settings set shared-folders Documents --json", #"{"shared_folders":["Documents"]}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertTrue(settings.isFolderShared("Pictures"))
        XCTAssertFalse(settings.isFolderShared("Music"))
        await settings.setFolderShared("Pictures", false)
        XCTAssertTrue(cli.called("settings set shared-folders Documents --json"))
        XCTAssertFalse(settings.isFolderShared("Pictures"))
    }

    func test_fr29_a_shared_folder_macos_refused_is_named_until_it_is_allowed() async throws {
        let (cli, service) = make()
        cli.answer("settings --json", #"""
            {"file_sharing":true,"shared_folders":["Documents","Downloads","Music"],"shared_folder_states":[
            {"folder":"Documents","state":"refused"},{"folder":"Downloads","state":"waiting"},
            {"folder":"Music","state":"shared"}]}
            """#)
        let settings = SettingsViewModel(service: service, text: try LanguageText("en"))
        await settings.load()
        XCTAssertEqual(settings.refusedFoldersTitle, "macOS blocked access: Documents")
        XCTAssertEqual(settings.waitingFoldersTitle, "Waiting for access: Downloads")
        // The choice stays the user's: a folder that is refused is still ticked.
        XCTAssertTrue(settings.isFolderShared("Documents"))
        // They allow both, and the watch says that the settings changed.
        cli.answer("settings --json", #"""
            {"file_sharing":true,"shared_folders":["Documents","Downloads","Music"],"shared_folder_states":[
            {"folder":"Documents","state":"shared"},{"folder":"Downloads","state":"shared"},
            {"folder":"Music","state":"shared"}]}
            """#)
        await settings.followSettings()
        XCTAssertNil(settings.refusedFoldersTitle)
        XCTAssertNil(settings.waitingFoldersTitle)
    }

    func test_fr17_a_switch_missing_from_an_older_service_reads_as_its_default() async {
        let (cli, service) = make()
        cli.answer("settings --json", "{}")
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertTrue(settings.clipboard)
        XCTAssertTrue(settings.fileSharing)
        XCTAssertTrue(settings.armTranslation)
        XCTAssertEqual(settings.adbPort, 58526)
        XCTAssertEqual(settings.adbConnect, "adb connect 127.0.0.1:58526")
        XCTAssertEqual(settings.armStatus, "Arm_NotSupported")
        XCTAssertEqual(settings.armAbis, "Arm_NotRunning")
    }

    func test_fr17_an_adb_port_out_of_range_sends_nothing() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"developer_mode":true,"adb_port":58526}"#)
        cli.answer("settings set adb-port 5555 --json", #"{"developer_mode":true,"adb_port":5555}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        await settings.setAdbPort("70000")
        await settings.setAdbPort("port")
        XCTAssertFalse(cli.calls.contains { $0.contains("adb-port") })
        await settings.setAdbPort(" 5555 ")
        XCTAssertEqual(settings.adbConnect, "adb connect 127.0.0.1:5555")
    }

    func test_fr17_memory_limit_offers_none_the_sizes_and_one_set_elsewhere() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"memory_limit_mb":5000}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertEqual(settings.memoryLimitChoices.map(\.mb), [0, 2048, 3072, 4096, 5000, 6144, 8192, 12288, 16384])
        XCTAssertEqual(settings.memoryLimitChoices[0].label, "MemoryLimit_Auto")
        XCTAssertEqual(settings.memoryLimitText, "5000 MB")
        await settings.setMemoryLimit(1024)
        XCTAssertFalse(cli.calls.contains { $0.contains("memory-limit") })
        cli.answer("settings set memory-limit auto --json", "{}")
        await settings.setMemoryLimit(0)
        XCTAssertEqual(settings.memoryLimitMb, 0)
    }

    func test_fr17_update_switches_are_changed_only_by_an_administrator() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"program_updates_available":true,"image_updates_available":false}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertTrue(settings.needsAdministrator)
        XCTAssertTrue(settings.programUpdatesNeedAdministrator)
        XCTAssertFalse(settings.canChangeProgramUpdates)
        XCTAssertFalse(settings.imageUpdatesNeedAdministrator)
        XCTAssertTrue(settings.canUpdateNow)
        XCTAssertTrue(settings.tracesNeedAdministrator)
        settings.isAdministrator = true
        XCTAssertTrue(settings.canChangeProgramUpdates)
        XCTAssertTrue(settings.canChangeTraces)
        XCTAssertFalse(settings.needsAdministrator)
    }

    func test_fr15_the_release_channel_is_chosen_only_by_an_administrator() async {
        let (cli, service) = make()
        cli.answer("settings --json", #"{"update_channel_available":true,"prerelease_updates":true}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertTrue(settings.prereleaseUpdates)
        XCTAssertTrue(settings.prereleaseUpdatesNeedAdministrator)
        XCTAssertFalse(settings.canChangePrereleaseUpdates)
        XCTAssertTrue(settings.needsAdministrator)
        settings.isAdministrator = true
        XCTAssertTrue(settings.canChangePrereleaseUpdates)
        cli.answer("settings set prerelease-updates off --json", #"{"update_channel_available":true,"prerelease_updates":false}"#)
        await settings.setPrereleaseUpdates(false)
        XCTAssertFalse(settings.prereleaseUpdates)
        XCTAssertTrue(cli.calls.contains(["settings", "set", "prerelease-updates", "off", "--json"]))
    }

    private func onNetwork(_ network: String) async -> SettingsViewModel {
        let (cli, service) = make()
        cli.answer("settings --json", "{\"network\":\(network)}")
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        return settings
    }

    func test_fr28_the_network_page_shows_what_connects_this_mac() async {
        for (connection, text) in [("ethernet", "Network_ConnectionWired"), ("wifi", "Network_ConnectionWifi"),
                                   ("cellular", "Network_ConnectionCellular"), ("none", "Network_ConnectionNone")] {
            let settings = await onNetwork("{\"mode\":\"host\",\"connection\":\"\(connection)\"}")
            XCTAssertEqual(settings.networkConnectionText, text)
            XCTAssertTrue(settings.hasNetworkDetails)
        }
    }

    func test_fr28_the_network_page_shows_the_dns_servers() async {
        let settings = await onNetwork(#"{"mode":"host","connection":"wifi","dns_servers":["192.168.0.1","2001:db8::53"]}"#)
        XCTAssertEqual(settings.networkDns, "192.168.0.1, 2001:db8::53")
        let none = await onNetwork(#"{"mode":"host","connection":"none","dns_servers":[]}"#)
        XCTAssertEqual(none.networkDns, "Network_None")
    }

    private func port(_ port: Int, owner: String = "com.example.notes", listening: Bool = true, open: Bool = false,
                      hostPort: Int? = nil, taken: Bool = false, changeable: Bool = true, shared: Bool = false,
                      udp: Bool = false) -> String {
        "{\"port\":\(port),\"udp\":\(udp),\"owner\":\"\(owner)\",\"name\":\"\(owner.isEmpty ? "" : "Notes")\",\"listening\":\(listening),"
            + "\"open\":\(open),\"host_port\":\(hostPort ?? port),\"taken\":\(taken),\"changeable\":\(changeable),\"shared\":\(shared)}"
    }

    private func ports(_ ports: String..., mode: String = "host") -> String {
        "{\"mode\":\"\(mode)\",\"connection\":\"wifi\",\"ports\":[\(ports.joined(separator: ","))]}"
    }

    func test_fr28_the_network_page_lists_each_port_with_its_app_and_says_where_it_is_reached() async {
        let settings = await onNetwork(ports(
            port(8080), port(8081, open: true), port(8082, open: true, hostPort: 9090, taken: true),
            port(8083, listening: false, open: true), port(8084, changeable: false),
            port(8085, owner: "", changeable: false), port(8086, shared: true)))
        XCTAssertTrue(settings.showsNetworkPorts)
        XCTAssertEqual(settings.networkPorts.map { settings.portState($0) }, [
            "Network_PortClosed", "Network_PortOpen", "Network_PortTaken", "Network_PortWaiting",
            "Network_PortElsewhere", "Network_PortNoApp", "Network_PortClosed\nNetwork_PortShared",
        ])
        XCTAssertEqual(settings.networkPorts[2].hostPort, 9090)
        let none = await onNetwork(ports())
        XCTAssertTrue(none.showsNetworkPorts)
        XCTAssertTrue(none.networkPorts.isEmpty)
        // Android does not run: only what the user changed is listed.
        let off = await onNetwork(ports(mode: "off"))
        XCTAssertFalse(off.showsNetworkPorts)
        let kept = await onNetwork(ports(port(8080, listening: false, open: true), mode: "off"))
        XCTAssertTrue(kept.showsNetworkPorts)
    }

    func test_fr28_a_port_of_udp_is_one_by_itself_and_goes_to_the_service_as_that() async {
        let (cli, service) = make()
        cli.answer("settings --json", "{\"network\":\(ports(port(8080), port(8080, udp: true)))}")
        cli.answer("settings set localhost-port com.example.notes:8080/udp=on:8080 --json",
                   "{\"network\":\(ports(port(8080), port(8080, open: true, udp: true)))}")
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertEqual(settings.networkPorts.map { $0.udp }, [false, true])
        XCTAssertNotEqual(settings.networkPorts[0].id, settings.networkPorts[1].id)
        await settings.setPortOpen(settings.networkPorts[1], true)
        XCTAssertEqual(settings.networkPorts.map { $0.open }, [false, true])
    }

    func test_fr28_a_ports_switch_and_its_field_go_to_the_service_and_apply_at_once() async {
        let (cli, service) = make()
        cli.answer("settings --json", "{\"network\":\(ports(port(8080)))}")
        cli.answer("settings set localhost-port com.example.notes:8080=on:8080 --json",
                   "{\"network\":\(ports(port(8080, open: true, taken: true)))}")
        cli.answer("settings set localhost-port com.example.notes:8080=on:9090 --json",
                   "{\"network\":\(ports(port(8080, open: true, hostPort: 9090)))}")
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        await settings.setPortOpen(settings.networkPorts[0], true)
        XCTAssertTrue(settings.networkPorts[0].taken)
        await settings.setHostPort(settings.networkPorts[0], " 9090 ")
        XCTAssertEqual(settings.portState(settings.networkPorts[0]), "Network_PortOpen")
        XCTAssertEqual(settings.networkPorts[0].hostPort, 9090)
        let calls = cli.calls.count
        for typed in ["9090", "", "0", "65536", "http"] {
            await settings.setHostPort(settings.networkPorts[0], typed)
        }
        XCTAssertEqual(cli.calls.count, calls)
    }

    func test_fr28_without_a_network_the_page_says_why_and_shows_no_empty_rows() async {
        let off = await onNetwork(#"{"mode":"off"}"#)
        XCTAssertEqual(off.networkConnectionText, "Network_ModeOff")
        XCTAssertFalse(off.hasNetworkDetails)
        let old = await onNetwork("null")
        XCTAssertEqual(old.networkConnectionText, "Network_ModeUnknown")
        XCTAssertFalse(old.hasNetworkDetails)
    }

    func test_fr17_arm_translation_status_names_the_package() async {
        let (cli, service) = make()
        cli.answer("settings --json", "{}")
        cli.answer("arm-translation status --json",
                   #"{"enabled":true,"supported":true,"package":{"name":"libndk","version":"1.0","library":"x","license":"Apache-2.0"},"android":{"installed":true,"active":true,"abilist":"x86_64,arm64-v8a"},"restart_needed":true}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        await settings.load()
        XCTAssertEqual(settings.armStatus, "Arm_Supported")
        XCTAssertTrue(settings.armRestartNeeded)
        XCTAssertTrue(settings.canRemoveArmTranslation)
    }

    func test_fr17_resetting_data_goes_through_the_service() async {
        let (cli, service) = make()
        cli.answer("reset-data --yes --json", #"{"reset":true}"#)
        let settings = SettingsViewModel(service: service, text: KeyText())
        XCTAssertEqual(settings.resetWarning, "ResetData_Warning")
        await settings.resetData()
        XCTAssertTrue(settings.resetDone)
        XCTAssertFalse(settings.isResetting)
    }

    /// A report of 700 MiB: 300 private and 400 shared, with 50 of files beside it.
    private static let memoryReport = """
        {"breakdown":{"total_kb":716800,"private_kb":307200,"shared_kb":409600,"files_kb":51200,"free_kb":10240,"parts":[
         {"part":"apps","size_kb":204800,"rows":[
          {"about":"","title":"Maps","text":"","package_name":"org.maps","presence":"front","pids":[1,2],"size_kb":102400},
          {"about":"","title":"Mail","text":"","package_name":"org.mail","presence":"cached","pids":[3],"size_kb":51200},
          {"about":"google_play","title":"Google Play services","text":"What Google apps need","package_name":"","presence":"","pids":[4,5],"size_kb":40960},
          {"about":"","title":"Clock","text":"","package_name":"org.clock","presence":"background","pids":[6],"size_kb":10240}]},
         {"part":"system","size_kb":102400,"rows":[
          {"about":"a_word_added_later","title":"Something new","text":"What it is for","package_name":"","presence":"","pids":[7],"size_kb":81920},
          {"about":"","title":"vendor.example.thing","text":"","package_name":"","presence":"","pids":[8],"size_kb":20480}]},
         {"part":"kernel","size_kb":358400,"rows":[
          {"about":"held_free","title":"Held, not in use","text":"Free pieces","package_name":"","presence":"","pids":[],"size_kb":358400}]},
         {"part":"programs","size_kb":51200,"rows":[
          {"about":"service","title":"DSA service","text":"Starts and stops Android","package_name":"","presence":"","pids":[9],"size_kb":51200}]}]}}
        """

    func test_nfr1_the_memory_page_shows_private_and_shared_memory() async throws {
        let (cli, service) = make()
        cli.answer("memory --json", Self.memoryReport)
        let memory = MemoryViewModel(service: service, text: try LanguageText("en"))
        await memory.refresh()
        XCTAssertEqual(memory.total, Format.size(716800))
        XCTAssertEqual(memory.split, "\(Format.size(307200)) private + \(Format.size(409600)) shared")
        XCTAssertFalse(memory.notRunning)
        // The parts are the total once more, not a sum of its own.
        XCTAssertEqual(memory.report?.parts.reduce(UInt64(0)) { $0 + $1.sizeKb }, memory.report?.totalKb)

        cli.answer("memory --json", #"{"breakdown":{"total_kb":1024,"private_kb":1024,"shared_kb":null,"parts":[]}}"#)
        await memory.refresh()
        XCTAssertEqual(memory.split, "\(Format.size(1024)) private. What processes share could not be counted.")
    }

    func test_fr17_each_memory_row_says_what_it_is_and_what_it_is_for() async throws {
        let (cli, service) = make()
        cli.answer("memory --json", Self.memoryReport)
        let memory = MemoryViewModel(service: service, text: try LanguageText("en"))
        await memory.refresh()
        XCTAssertEqual(memory.parts.map(\.title),
                       ["Apps", "Android's system", "Android's kernel", "DSA's programs on this computer"])
        let apps = memory.parts[0].rows
        XCTAssertEqual(apps.map(\.label), ["Maps", "Mail", "Google Play services"])
        XCTAssertEqual(apps[0].detail, "In front · 2 processes")
        XCTAssertEqual(apps[1].detail, "Cached")
        let system = memory.parts[1].rows
        // A thing this app does not know has the words dsa sends; one nobody described has its
        // name in Android, never only a number.
        XCTAssertEqual(system[0].label, "Something new")
        XCTAssertEqual(system[0].detail, "What it is for")
        XCTAssertEqual(system[1].label, "vendor.example.thing")
    }

    func test_fr17_a_part_shows_its_largest_rows_until_the_others_are_asked_for() async throws {
        let (cli, service) = make()
        cli.answer("memory --json", Self.memoryReport)
        let memory = MemoryViewModel(service: service, text: try LanguageText("en"))
        await memory.refresh()
        XCTAssertEqual(memory.parts[0].moreText, "Show 1 more")
        XCTAssertNil(memory.parts[1].moreText)
        memory.toggle("apps")
        XCTAssertEqual(memory.parts[0].rows.count, 4)
        XCTAssertEqual(memory.parts[0].moreText, "Show fewer")
        // A refresh leaves the part as the user set it.
        await memory.refresh()
        XCTAssertEqual(memory.parts[0].rows.count, 4)
        memory.toggle("apps")
        XCTAssertEqual(memory.parts[0].rows.count, 3)
    }

    func test_fr17_an_app_on_the_memory_page_has_its_icon() async {
        let (cli, service) = make()
        cli.answer("memory --json", Self.memoryReport)
        cli.answer("apps list --if-running --json",
                   #"{"running":true,"apps":[{"package":"org.maps","label":"Maps","icon_png":"AQID"}]}"#)
        let memory = MemoryViewModel(service: service, text: KeyText())
        await memory.refresh()
        XCTAssertEqual(memory.parts[0].rows[0].icon, Data([1, 2, 3]))
        XCTAssertNil(memory.parts[0].rows[1].icon)
        // The list is read again only for an app that was not asked for yet.
        await memory.refresh()
        XCTAssertEqual(cli.calls.filter { $0.starts(with: ["apps", "list"]) }.count, 1)
    }

    func test_fr17_memory_page_shows_the_service_alone_while_android_is_not_running() async {
        let (cli, service) = make()
        cli.answer("memory --json", """
        {"breakdown":{"total_kb":10240,"private_kb":10240,"shared_kb":0,"files_kb":0,"parts":[
         {"part":"programs","size_kb":10240,"rows":[
          {"about":"service","title":"DSA service","text":"","package_name":"","presence":"","pids":[2],"size_kb":10240}]}]}}
        """)
        let memory = MemoryViewModel(service: service, text: KeyText())
        await memory.refresh()
        XCTAssertTrue(memory.notRunning, "the service runs for the whole Mac, Android does not")
        XCTAssertEqual(memory.parts.map(\.part), ["programs"])
    }

    func test_fr17_sizes_follow_the_users_number_format() {
        XCTAssertEqual(Format.size(512, locale: Locale(identifier: "en_US")), "0.5 MB")
        XCTAssertEqual(Format.size(3 * 1024 * 1024 / 2, locale: Locale(identifier: "de_DE")), "1,50 GB")
        XCTAssertEqual(Format.fill("{0} of {1}", ["3", "7"]), "3 of 7")
    }

    // The card once showed "dsa status | dsa settings | dsa memory" on one line, which reads as
    // a shell pipeline and could not be copied. Each command is its own row with a copy button.
    func test_fr17_the_command_line_card_offers_one_copy_button_per_command() throws {
        XCTAssertEqual(SettingsViewModel.commandLineCommands, ["dsa status", "dsa settings", "dsa memory"])
        for command in SettingsViewModel.commandLineCommands {
            XCTAssertFalse(command.contains(" | "), "\(command) reads as a pipeline")
        }
        let package = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let page = try String(contentsOf: package.appendingPathComponent("Sources/DsaSettings/AndroidPages.swift"), encoding: .utf8)
        XCTAssertFalse(page.contains(" | dsa "), "the Advanced page still shows the commands as one line")
        XCTAssertTrue(page.contains("ForEach(SettingsViewModel.commandLineCommands, id: \\.self) { command in"))
        XCTAssertTrue(page.contains("CommandRow(command: command)"))
        XCTAssertTrue(page.contains("CopyButton(text: vm.adbConnect, item:"))
        let components = try String(contentsOf: package.appendingPathComponent("Sources/DsaSettings/Components.swift"), encoding: .utf8)
        XCTAssertTrue(components.contains("CopyButton(text: command, item: command)"))
        XCTAssertTrue(components.contains(".help(T(\"CopyButton.ToolTip\"))"))
        XCTAssertTrue(components.contains("copied ? \"checkmark\" : \"doc.on.doc\""))
    }
}
