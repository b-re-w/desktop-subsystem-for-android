using System.Globalization;
using System.Xml.Linq;
using Xunit;

namespace Dsa.Settings.Core.Tests;

/// <summary>The Network page: this PC's connection, its DNS servers and the ports apps listen on,
/// the root certificates Android trusts, and nothing of a network of
/// Android's own, which the VM had.</summary>
public class NetworkViewModelTests
{
    private const string Nat =
        "{\"mode\":\"nat\",\"addresses\":[\"172.28.16.2\",\"fd5a:d5a:0:1::2\"]," +
        "\"dns_servers\":[\"172.28.16.1\"],\"gateway\":\"172.28.16.1\",\"problem\":null}";

    private static string Settings(bool advanced, string network) =>
        "{\"render_gpu\":\"display\",\"freeze\":false,\"program_updates\":true,\"image_updates\":true," +
        "\"program_updates_available\":true,\"image_updates_available\":false,\"version\":\"0.0.9\"," +
        $"\"advanced_networking\":{(advanced ? "true" : "false")},\"network\":{network}}}";

    public NetworkViewModelTests()
    {
        CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
    }

    private static FakeCli Cli(string settings) => new FakeCli()
        .Answer("settings --json", settings)
        .Fail("arm-translation status --json", "dsa: no ARM translation")
        .Fail("gpus --json", "dsa: no GPU list");

    [Fact]
    public async Task Fr28_the_network_page_asks_nothing_about_a_network_of_androids_own()
    {
        // The settings of a service from the VM era still carry the VM's network: nothing of it
        // is read, and the page has no NAT, address, gateway or advanced networking to show.
        var vm = new SettingsViewModel(new DsaService(Cli(Settings(true, Nat))), new KeyText());
        await vm.LoadAsync();
        foreach (var gone in new[] { "Network", "AdvancedNetworking", "NetworkModeText", "NetworkAddresses",
            "NetworkGateway", "NetworkRestartNeeded" })
        {
            Assert.Null(typeof(SettingsViewModel).GetProperty(gone));
        }
        Assert.Null(typeof(SettingsViewModel).GetMethod("SetAdvancedNetworkingAsync"));
        Assert.Null(typeof(SettingsViewModel).GetMethod("RefreshNetworkAsync"));
    }

    [Fact]
    public async Task Fr62_the_sim_is_lent_by_default_and_turned_off_through_the_service()
    {
        var settings = Settings(false, "null");
        var cli = Cli(settings).Answer("settings set cellular off --json",
            settings.Replace("\"freeze\":false", "\"freeze\":false,\"cellular\":false"));
        var vm = new SettingsViewModel(new DsaService(cli), new KeyText()) { FindsModem = () => true };
        await vm.LoadAsync();
        Assert.True(vm.Cellular, "on when the service does not say");
        await vm.SetCellularAsync(false);
        Assert.Contains("settings set cellular off --json", cli.Calls);
        Assert.False(vm.Cellular);
    }

    [Fact]
    public void Fr62_a_computer_without_a_modem_is_shown_no_switch_for_one()
    {
        foreach (var there in new[] { false, true })
        {
            var vm = new SettingsViewModel(new DsaService(Cli("{}")), new KeyText()) { FindsModem = () => there };
            Assert.False(vm.ShowsCellular);
            vm.LookForModem();
            Assert.Equal(there, vm.ShowsCellular);
        }
    }

    [Theory]
    [MemberData(nameof(StringTables.Files), MemberType = typeof(StringTables))]
    public void Fr28_no_language_names_androids_own_network(string file)
    {
        var names = Strings(file).Descendants("data")
            .Select(d => (string?)d.Attribute("name"))
            .ToHashSet();
        foreach (var key in new[]
        {
            "NetworkStatusCard.Header", "Network_ModeNat", "Network_ModeAdvanced", "NetworkGatewayLabel.Text",
            "NetworkAdvancedHeader.Text", "AdvancedNetworkingCard.Header", "NetworkRestartBar.Title",
        })
        {
            Assert.DoesNotContain(key, names);
        }
        // The adb port box stays: adb reaches Android through this PC's loopback address.
        Assert.Contains("AdbPortLabel.Text", names);
    }

    private static string HostNetwork(string connection, string dns, string ports) =>
        $"{{\"mode\":\"host\",\"connection\":\"{connection}\",\"dns_servers\":[{dns}],\"listening_ports\":[{ports}]}}";

    private static async Task<SettingsViewModel> OnNetwork(string network)
    {
        var vm = new SettingsViewModel(new DsaService(Cli(Settings(false, network))), new KeyText());
        await vm.LoadAsync();
        return vm;
    }

    [Theory]
    [InlineData("ethernet", "Network_ConnectionWired")]
    [InlineData("wifi", "Network_ConnectionWifi")]
    [InlineData("cellular", "Network_ConnectionCellular")]
    [InlineData("none", "Network_ConnectionNone")]
    public async Task Fr28_the_network_page_shows_what_connects_this_pc(string connection, string text)
    {
        var vm = await OnNetwork(HostNetwork(connection, "", ""));
        Assert.Equal(text, vm.NetworkConnectionText);
        Assert.True(vm.HasNetworkDetails);
    }

    [Fact]
    public async Task Fr28_the_network_page_shows_the_dns_servers()
    {
        var vm = await OnNetwork(HostNetwork("wifi", "\"192.168.0.1\",\"2001:db8::53\"", ""));
        Assert.Equal("192.168.0.1, 2001:db8::53", vm.NetworkDnsText);
        Assert.Equal("Network_None", (await OnNetwork(HostNetwork("none", "", ""))).NetworkDnsText);
    }

    private static string Port(int port, string owner = "com.example.notes", string name = "Notes", bool listening = true,
        bool open = false, int hostPort = 0, bool taken = false, bool changeable = true, bool shared = false, bool udp = false)
    {
        string Is(bool value) => value ? "true" : "false";
        return $"{{\"port\":{port},\"udp\":{Is(udp)},\"owner\":\"{owner}\",\"name\":\"{name}\",\"listening\":{Is(listening)},\"open\":{Is(open)}," +
            $"\"host_port\":{(hostPort == 0 ? port : hostPort)},\"taken\":{Is(taken)},\"changeable\":{Is(changeable)},\"shared\":{Is(shared)}}}";
    }

    private static string WithPorts(params string[] ports) =>
        Settings(false, $"{{\"mode\":\"host\",\"connection\":\"wifi\",\"ports\":[{string.Join(",", ports)}]}}");

    [Fact]
    public async Task Fr28_the_network_page_lists_each_port_with_its_app_and_says_where_it_is_reached()
    {
        var vm = new SettingsViewModel(new DsaService(Cli(WithPorts(
            Port(8080),
            Port(8081, open: true),
            Port(8082, open: true, hostPort: 9090, taken: true),
            Port(8083, open: true, listening: false),
            Port(8084, changeable: false),
            Port(8085, owner: "", name: "", changeable: false),
            Port(8086, name: "One, Two", shared: true)))), new KeyText());
        await vm.LoadAsync();
        Assert.True(vm.ShowsNetworkPorts);
        Assert.False(vm.HasNoNetworkPorts);
        Assert.Equal(new[]
        {
            "Network_PortClosed", "Network_PortOpen", "Network_PortTaken", "Network_PortWaiting", "Network_PortElsewhere",
            "Network_PortNoApp", "Network_PortClosed\nNetwork_PortShared",
        }, vm.NetworkPorts.Select(row => row.StateText));
        Assert.Equal(new[] { true, true, true, true, false, false, true }, vm.NetworkPorts.Select(row => row.Changeable));
        Assert.Equal("9090", vm.NetworkPorts[2].HostPort);

        var none = await OnNetwork(HostNetwork("wifi", "", ""));
        Assert.True(none.HasNoNetworkPorts);
        // Android does not run: only what the user changed is listed.
        Assert.False((await OnNetwork("{\"mode\":\"off\",\"ports\":[]}")).ShowsNetworkPorts);
        Assert.True((await OnNetwork($"{{\"mode\":\"off\",\"ports\":[{Port(8080, open: true, listening: false)}]}}")).ShowsNetworkPorts);
    }

    private sealed class PortText : ITextSource
    {
        public string Get(string key) => key == "Network_PortTitle" ? "{0}, port {1}" : key;
    }

    [Fact]
    public async Task Fr28_a_port_of_udp_is_one_by_itself_and_goes_to_the_service_as_that()
    {
        const string set = "settings set localhost-port com.example.notes:8080/udp=on:8080 --json";
        var cli = Cli(WithPorts(Port(8080), Port(8080, udp: true)))
            .Answer(set, WithPorts(Port(8080), Port(8080, open: true, udp: true)));
        var vm = new SettingsViewModel(new DsaService(cli), new PortText());
        await vm.LoadAsync();
        var rows = vm.NetworkPorts.ToArray();
        Assert.Equal(new[] { "Notes, port 8080 (TCP)", "Notes, port 8080 (UDP)" }, rows.Select(row => row.Title));
        Assert.Equal(new[] { false, true }, rows.Select(row => row.Info.Udp));
        await vm.SetPortOpenAsync(rows[1], true);
        Assert.Contains(set, cli.Calls);
        Assert.Equal(rows, vm.NetworkPorts);
        Assert.Equal(new[] { false, true }, rows.Select(row => row.Open));
    }

    [Fact]
    public async Task Fr28_a_ports_switch_and_its_field_go_to_the_service_and_apply_at_once()
    {
        const string set = "settings set localhost-port com.example.notes:8080=";
        var cli = Cli(WithPorts(Port(7070, "com.example.maps", "Maps"), Port(8080)))
            .Answer(set + "on:8080 --json", WithPorts(Port(7070, "com.example.maps", "Maps"), Port(8080, open: true, taken: true)))
            .Answer(set + "on:9090 --json", WithPorts(Port(8080, open: true, hostPort: 9090)))
            .Fail(set + "off:9090 --json", "dsa: refused");
        var vm = new SettingsViewModel(new DsaService(cli), new KeyText());
        await vm.LoadAsync();
        var row = vm.NetworkPorts[1];

        await vm.SetPortOpenAsync(row, true);
        Assert.Contains(set + "on:8080 --json", cli.Calls);
        // The row is the same one, so the keyboard stays where it was.
        Assert.Same(row, vm.NetworkPorts[1]);
        Assert.Equal("Network_PortTaken", row.StateText);

        await vm.SetHostPortAsync(row, " 9090 ");
        Assert.Same(row, Assert.Single(vm.NetworkPorts));
        Assert.Equal("Network_PortOpen", row.StateText);
        Assert.Equal("9090", row.HostPort);

        var calls = cli.Calls.Count;
        foreach (var typed in new[] { "9090", "", "0", "65536", "http" })
        {
            await vm.SetHostPortAsync(row, typed);
        }
        Assert.Equal(calls, cli.Calls.Count);

        // Refused: the switch is told to go back.
        var told = 0;
        row.PropertyChanged += (_, _) => told++;
        await vm.SetPortOpenAsync(row, false);
        Assert.True(vm.HasError);
        Assert.True(row.Open);
        Assert.True(told > 0);
    }

    [Theory]
    [InlineData("{\"mode\":\"off\"}", "Network_ModeOff")]
    [InlineData("null", "Network_ModeUnknown")]
    public async Task Fr28_without_a_network_the_page_says_why_and_shows_no_empty_rows(string network, string text)
    {
        var vm = await OnNetwork(network);
        Assert.Equal(text, vm.NetworkConnectionText);
        Assert.False(vm.HasNetworkDetails);
    }

    [Theory]
    [MemberData(nameof(StringTables.Files), MemberType = typeof(StringTables))]
    public void Fr28_every_network_status_text_is_in_every_language(string file)
    {
        var names = Strings(file).Descendants("data")
            .Select(d => (string?)d.Attribute("name"))
            .ToHashSet();
        foreach (var key in new[]
        {
            "NetworkStatusHeader.Text", "NetworkConnectionCard.Header", "Network_ConnectionWired",
            "Network_ConnectionWifi", "Network_ConnectionCellular", "Network_ConnectionNone", "Network_ModeOff",
            "Network_ModeUnknown", "NetworkDnsCard.Header", "NetworkPortsCard.Header", "Network_None",
            "NetworkPortsNote.Text", "NetworkPortsEmpty.Text", "Network_PortTitle", "Network_PortUnknownApp",
            "Network_PortOpen", "Network_PortClosed", "Network_PortTaken", "Network_PortWaiting",
            "Network_PortElsewhere", "Network_PortNoApp", "Network_PortShared", "NetworkPortField.Text",
        })
        {
            Assert.Contains(key, names);
        }
    }

    private const string Certificates =
        "[{\"subject\":\"CN=Example Root, O=Example\",\"issuer\":\"CN=Example Root, O=Example\"," +
        "\"source\":\"machine\",\"location\":\"HKLM\\\\SOFTWARE\\\\Microsoft\\\\SystemCertificates\\\\ROOT\"," +
        "\"sha256\":\"0a1b2c\",\"not_after\":1893456000}," +
        "{\"subject\":\"CN=Proxy CA\",\"issuer\":\"CN=Corp Issuing CA\",\"source\":\"user_group_policy\"," +
        "\"location\":\"HKCU\\\\SOFTWARE\\\\Policies\\\\Microsoft\\\\SystemCertificates\\\\Root\"," +
        "\"sha256\":\"ffee\",\"not_after\":0}," +
        "{\"subject\":\"CN=Future\",\"issuer\":\"CN=Future\",\"source\":\"somewhere_new\",\"location\":\"\"," +
        "\"sha256\":\"00\",\"not_after\":0}]";

    private static string CertificateSettings(bool on, string list) =>
        Settings(false, Nat)[..^1] + $",\"host_certificates\":{(on ? "true" : "false")},\"imported_certificates\":{list}}}";

    [Fact]
    public async Task Fr28_host_certificates_switch_sends_the_setting_and_applies_at_once()
    {
        var cli = Cli(CertificateSettings(true, Certificates))
            .Answer("settings set host-certificates off --json", CertificateSettings(false, Certificates))
            .Answer("settings set host-certificates on --json", CertificateSettings(true, Certificates));
        var vm = new SettingsViewModel(new DsaService(cli), new KeyText());
        await vm.LoadAsync();
        Assert.True(vm.HostCertificates);

        await vm.SetHostCertificatesAsync(false);
        Assert.Contains("settings set host-certificates off --json", cli.Calls);
        Assert.False(vm.HostCertificates);
        Assert.False(vm.HasError);
        // The list stays: it says what Android would trust when the switch is on again.
        Assert.Equal(3, vm.ImportedCertificates.Count);

        await vm.SetHostCertificatesAsync(true);
        Assert.Contains("settings set host-certificates on --json", cli.Calls);
        Assert.True(vm.HostCertificates);

        // Setting what is already set sends nothing.
        await vm.SetHostCertificatesAsync(true);
        Assert.Equal(2, cli.Calls.Count(call => call.Contains("host-certificates")));
    }

    [Fact]
    public async Task Fr28_imported_certificates_are_listed_with_their_subject_issuer_and_source()
    {
        var vm = new SettingsViewModel(new DsaService(Cli(CertificateSettings(true, Certificates))), new KeyText());
        await vm.LoadAsync();
        Assert.False(vm.HasNoImportedCertificates);
        var rows = vm.ImportedCertificates;
        Assert.Equal(3, rows.Count);

        Assert.Equal("CN=Example Root, O=Example", rows[0].Subject);
        Assert.Equal("CN=Example Root, O=Example", rows[0].Issuer);
        Assert.Equal("issued by CN=Example Root, O=Example", rows[0].IssuedByText);
        Assert.Equal("Certificate_SourceMachine", rows[0].SourceText);
        Assert.Equal("HKLM\\SOFTWARE\\Microsoft\\SystemCertificates\\ROOT", rows[0].Location);
        Assert.Equal("0a1b2c", rows[0].Sha256);

        Assert.Equal("CN=Proxy CA", rows[1].Subject);
        Assert.Equal("issued by CN=Corp Issuing CA", rows[1].IssuedByText);
        Assert.Equal("Certificate_SourceUserGroupPolicy", rows[1].SourceText);

        // A store a newer service names is shown as it is, and an empty location has no tooltip.
        Assert.Equal("somewhere_new", rows[2].SourceText);
        Assert.Null(rows[2].Location);
    }

    [Theory]
    [InlineData("machine", "Certificate_SourceMachine")]
    [InlineData("machine_group_policy", "Certificate_SourceMachineGroupPolicy")]
    [InlineData("machine_enterprise", "Certificate_SourceMachineEnterprise")]
    [InlineData("user", "Certificate_SourceUser")]
    [InlineData("user_group_policy", "Certificate_SourceUserGroupPolicy")]
    [InlineData("admin", "Certificate_SourceAdmin")]
    [InlineData("system", "Certificate_SourceSystem")]
    public void Fr28_every_certificate_source_the_service_names_has_a_localized_name(string source, string key)
    {
        var vm = new SettingsViewModel(new DsaService(new FakeCli()), new KeyText());
        Assert.Equal(key, vm.CertificateSourceText(source));
    }

    [Fact]
    public async Task Fr28_missing_certificate_keys_read_as_on_and_empty()
    {
        var vm = new SettingsViewModel(new DsaService(Cli(Settings(false, Nat))), new KeyText());
        Assert.True(vm.HostCertificates);
        await vm.LoadAsync();
        Assert.True(vm.HostCertificates);
        Assert.Empty(vm.ImportedCertificates);
        Assert.True(vm.HasNoImportedCertificates);
    }

    [Fact]
    public async Task Fr28_an_empty_certificate_list_says_none_were_found()
    {
        var vm = new SettingsViewModel(new DsaService(Cli(CertificateSettings(false, "[]"))), new KeyText());
        Assert.False(vm.HasNoImportedCertificates);
        await vm.LoadAsync();
        Assert.False(vm.HostCertificates);
        Assert.True(vm.HasNoImportedCertificates);
    }

    private static XDocument Strings(string file)
    {
        // The tests run from subsystems/dsa/target/settings/..., outside the source tree, so each folder
        // above is tried both as the settings folder and as the repository's dsa folder.
        string[] relative = { Path.Combine("DsaSettings", file),
            Path.Combine("host", "platform", "windows", "settings", "DsaSettings", file) };
        string? found = null;
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null && found is null; dir = dir.Parent)
        {
            found = relative.Select(r => Path.Combine(dir.FullName, r)).FirstOrDefault(File.Exists);
        }
        Assert.True(found is not null, file + " was not found above " + AppContext.BaseDirectory);
        return XDocument.Load(found!);
    }

    [Theory]
    [MemberData(nameof(StringTables.Files), MemberType = typeof(StringTables))]
    public void Fr28_every_trusted_certificate_text_is_in_every_language(string file)
    {
        var names = Strings(file).Descendants("data")
            .Select(d => (string?)d.Attribute("name"))
            .ToHashSet();
        foreach (var key in new[]
        {
            "NetworkCertificatesHeader.Text", "HostCertificatesCard.Header", "HostCertificatesCard.Description",
            "CertificatesNone.Text", "Certificate_IssuedBy", "Certificate_SourceMachine",
            "Certificate_SourceMachineGroupPolicy", "Certificate_SourceMachineEnterprise", "Certificate_SourceUser",
            "Certificate_SourceUserGroupPolicy", "Certificate_SourceAdmin", "Certificate_SourceSystem",
        })
        {
            Assert.Contains(key, names);
        }
    }
}
