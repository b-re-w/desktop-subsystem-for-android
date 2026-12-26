using System.Collections.ObjectModel;
using System.Globalization;

namespace Dsa.Settings.Core;

/// <summary>The Network page: what connects this computer, its DNS servers and the ports
/// Android's apps listen on, each with a switch that opens it at localhost, and the root certificates added to this computer that Android
/// trusts. Android's apps reach the network as this computer's own programs, so there is no
/// network of Android's own to show or choose.</summary>
public sealed partial class SettingsViewModel
{
    /// <summary>What connects this computer, in words, or why there is nothing to say.</summary>
    public string NetworkConnectionText => _settings?.Network switch
    {
        { Off: true } => _text.Get("Network_ModeOff"),
        { Connection: NetworkConnection.None } => _text.Get("Network_ConnectionNone"),
        { Connection: NetworkConnection.Wired } => _text.Get("Network_ConnectionWired"),
        { Connection: NetworkConnection.Wifi } => _text.Get("Network_ConnectionWifi"),
        { Connection: NetworkConnection.Cellular } => _text.Get("Network_ConnectionCellular"),
        _ => Loaded ? _text.Get("Network_ModeUnknown") : "",
    };

    /// <summary>Whether the service told a network, so the DNS servers are shown.</summary>
    public bool HasNetworkDetails => _settings?.Network is { Off: false, Connection: not NetworkConnection.Unknown };

    /// <summary>The DNS servers this computer asks, which answer Android's apps too.</summary>
    public string NetworkDnsText => ListOrNone(_settings?.Network?.DnsServers);

    private readonly ObservableCollection<PortRow> _ports = new();

    /// <summary>The ports of Android's apps. A row stays the same object while its port is listed,
    /// so a change of one port leaves the others alone, with what is typed in them and the
    /// keyboard's place.</summary>
    public ReadOnlyObservableCollection<PortRow> NetworkPorts
    {
        get
        {
            var now = _settings?.Network?.Ports ?? Array.Empty<PortInfo>();
            for (var at = 0; at < now.Count; at++)
            {
                var port = now[at];
                var row = _ports.Skip(at).FirstOrDefault(each => each.Info.Owner == port.Owner
                    && each.Info.Port == port.Port && each.Info.Udp == port.Udp);
                if (row is null)
                {
                    _ports.Insert(at, new PortRow(_text, port));
                    continue;
                }
                if (_ports.IndexOf(row) is var was && was != at)
                {
                    _ports.Move(was, at);
                }
                row.Show(port);
            }
            while (_ports.Count > now.Count)
            {
                _ports.RemoveAt(now.Count);
            }
            return _networkPorts ??= new ReadOnlyObservableCollection<PortRow>(_ports);
        }
    }

    private ReadOnlyObservableCollection<PortRow>? _networkPorts;

    /// <summary>Whether the ports are shown: with the network, and while one the user changed is
    /// still listed though Android does not run.</summary>
    public bool ShowsNetworkPorts => HasNetworkDetails || _settings?.Network is { Ports.Count: > 0 };

    /// <summary>Whether no app listens, so the page says so.</summary>
    public bool HasNoNetworkPorts => ShowsNetworkPorts && _settings?.Network is { Ports.Count: 0 };

    /// <summary>Opens or closes a port at localhost.</summary>
    public Task SetPortOpenAsync(PortRow row, bool open) => ChangePortAsync(row, open, null);

    /// <summary>Has an open port reached at the typed port of this PC. Text that is no port puts
    /// the field back.</summary>
    public Task SetHostPortAsync(PortRow row, string typed)
    {
        if (!int.TryParse(typed.Trim(), NumberStyles.None, CultureInfo.InvariantCulture, out var port) || port is < 1 or > 65535)
        {
            row.Refresh();
            return Task.CompletedTask;
        }
        return ChangePortAsync(row, null, port);
    }

    // One change at a time: a port typed and then its switch pressed are two, and the second is
    // made of what the first left.
    private readonly SemaphoreSlim _portTurn = new(1, 1);

    private async Task ChangePortAsync(PortRow row, bool? open, int? hostPort)
    {
        await _portTurn.WaitAsync().ConfigureAwait(true);
        try
        {
            var (wantedOpen, wantedPort) = (open ?? row.Info.Open, hostPort ?? row.Info.HostPort);
            if (wantedOpen != row.Info.Open || wantedPort != row.Info.HostPort)
            {
                await ChangeAsync(() => _service.SetLocalhostPortAsync(row.Info, wantedOpen, wantedPort)).ConfigureAwait(true);
            }
        }
        finally
        {
            _portTurn.Release();
            // One that was refused goes back to what the service has.
            row.Refresh();
        }
    }

    private string ListOrNone(IReadOnlyList<string>? items) =>
        items is { Count: > 0 } ? string.Join(", ", items) : _text.Get("Network_None");

    /// <summary>Whether Android trusts the root certificates a user or an administrator added to
    /// this computer, such as a company's or a security program's. On by default, and on for a
    /// service that does not report it.</summary>
    public bool HostCertificates => _settings?.HostCertificates ?? true;

    /// <summary>The root certificates a user or an administrator added to this computer, which
    /// Android trusts while the switch is on. Those Windows ships are not listed.</summary>
    public IReadOnlyList<CertificateRow> ImportedCertificates =>
        (_settings?.ImportedCertificates ?? Array.Empty<ImportedCertificate>())
            .Select(certificate => new CertificateRow(
                certificate.Subject,
                certificate.Issuer,
                CertificateSourceText(certificate.Source),
                string.Format(CultureInfo.CurrentCulture, _text.Get("Certificate_IssuedBy"), certificate.Issuer),
                certificate.Location is { Length: > 0 } location ? location : null,
                certificate.Sha256))
            .ToList();

    /// <summary>Whether the service found no added root certificate, so the page says so.</summary>
    public bool HasNoImportedCertificates => Loaded && ImportedCertificates.Count == 0;

    /// <summary>The store a certificate was found in, as the page names it. A name a newer
    /// service gives is shown as it is.</summary>
    public string CertificateSourceText(string source) => source switch
    {
        "machine" => _text.Get("Certificate_SourceMachine"),
        "machine_group_policy" => _text.Get("Certificate_SourceMachineGroupPolicy"),
        "machine_enterprise" => _text.Get("Certificate_SourceMachineEnterprise"),
        "user" => _text.Get("Certificate_SourceUser"),
        "user_group_policy" => _text.Get("Certificate_SourceUserGroupPolicy"),
        "admin" => _text.Get("Certificate_SourceAdmin"),
        "system" => _text.Get("Certificate_SourceSystem"),
        _ => source,
    };

    /// <summary>Lets Android trust the added root certificates, or stops it. It applies at once,
    /// so no restart is asked for.</summary>
    public Task SetHostCertificatesAsync(bool on) =>
        on == HostCertificates && Loaded ? Task.CompletedTask : ChangeAsync(() => _service.SetHostCertificatesAsync(on));
}

/// <summary>One port of an Android app as the Network page shows it.</summary>
public sealed class PortRow : ObservableObject
{
    private readonly ITextSource _text;

    public PortRow(ITextSource text, PortInfo info)
    {
        _text = text;
        Info = info;
    }

    /// <summary>The port as the service listed it last.</summary>
    public PortInfo Info { get; private set; }

    /// <summary>The app and the port, such as "Notes, port 8080 (TCP)". Apps that share an Android user
    /// are all named, as the port is open for all of them.</summary>
    public string Title => string.Format(CultureInfo.CurrentCulture, _text.Get("Network_PortTitle"),
        Info.Name.Length > 0 ? Info.Name : _text.Get("Network_PortUnknownApp"),
        Info.Port.ToString(CultureInfo.InvariantCulture) + (Info.Udp ? " (UDP)" : " (TCP)"));

    /// <summary>Where the port is reached, or why it is not, and whether the switch is for several
    /// apps.</summary>
    public string StateText => Info is { Changeable: true, Shared: true }
        ? State + "\n" + _text.Get("Network_PortShared")
        : State;

    private string State => Info switch
    {
        { Changeable: false, Owner: "" } => _text.Get("Network_PortNoApp"),
        { Changeable: false } => _text.Get("Network_PortElsewhere"),
        { Open: false } => _text.Get("Network_PortClosed"),
        { Taken: true } => At("Network_PortTaken"),
        { Listening: false } => At("Network_PortWaiting"),
        _ => At("Network_PortOpen"),
    };

    public bool Open => Info.Open;

    public bool Changeable => Info.Changeable;

    /// <summary>The port of this PC in the field, which shows while the port is open.</summary>
    public string HostPort => Info.HostPort.ToString(CultureInfo.InvariantCulture);

    private string At(string key) => string.Format(CultureInfo.CurrentCulture, _text.Get(key), "localhost:" + HostPort);

    /// <summary>Shows the port as <paramref name="now"/> has it, if that changes anything.</summary>
    internal void Show(PortInfo now)
    {
        if (now != Info)
        {
            Info = now;
            ChangedAll();
        }
    }

    /// <summary>Puts the switch and the field back to what the service has.</summary>
    internal void Refresh() => ChangedAll();
}

/// <summary>One added root certificate as the Network page shows it: who it is for, who signed
/// it, the store it was found in, the line naming the issuer, the store's registry path for its
/// tooltip (null when the service gave none), and the fingerprint.</summary>
public sealed record CertificateRow(string Subject, string Issuer, string SourceText, string IssuedByText,
    string? Location, string Sha256);
