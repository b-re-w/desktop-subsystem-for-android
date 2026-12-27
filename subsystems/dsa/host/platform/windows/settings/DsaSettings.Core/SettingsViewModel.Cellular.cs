using System.Net.NetworkInformation;

namespace Dsa.Settings.Core;

/// <summary>The Network page's switch that lends this computer's SIM to Android for text
/// messages. <c>dsa settings set cellular</c> changes the same setting.</summary>
public sealed partial class SettingsViewModel
{
    /// <summary>Whether this computer has a cellular adapter, from Windows' list of adapters. The
    /// modem is not asked. A test says it itself.</summary>
    public Func<bool> FindsModem { get; init; } = () =>
    {
        try
        {
            return NetworkInterface.GetAllNetworkInterfaces().Any(it =>
                it.NetworkInterfaceType is NetworkInterfaceType.Wwanpp or NetworkInterfaceType.Wwanpp2);
        }
        catch (NetworkInformationException)
        {
            return false;
        }
    };

    /// <summary>Whether the switch is shown: only on a computer with a cellular modem, as it does
    /// nothing on any other.</summary>
    public bool ShowsCellular { get; private set; }

    /// <summary>Whether Android has the SIM of this computer. On by default.</summary>
    public bool Cellular => _settings?.Cellular ?? true;

    /// <summary>Looks whether there is a modem, as the page opens.</summary>
    public void LookForModem()
    {
        ShowsCellular = FindsModem();
        ChangedAll();
    }

    public Task SetCellularAsync(bool on) =>
        on == Cellular && Loaded
            ? Task.CompletedTask
            : ChangeAsync(() => _service.SetCellularAsync(on));
}
