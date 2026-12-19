namespace Dsa.Settings.Core;

/// <summary>What <c>dsa files winfsp</c> says: whether WinFsp, which shows Android's files at
/// \\dsx\Android, is installed, and whether its package is beside DSA to install it from.</summary>
public sealed record WinFspInfo(bool Installed, bool PackageBeside);

/// <summary>What installing WinFsp from the Android files button asks of the screen and of
/// Windows. The page answers with a dialog and the administrator prompt; a test answers on its
/// own.</summary>
public interface IWinFspUi
{
    /// <summary>Says what is missing and asks. True only when the user chose
    /// <paramref name="action"/>.</summary>
    Task<bool> ConfirmAsync(string title, string text, string action);

    /// <summary>Runs the dsa command with <paramref name="args"/> as an administrator: Windows
    /// asks the user to allow it.</summary>
    Task<ElevatedRun> RunElevatedAsync(IReadOnlyList<string> args);
}
