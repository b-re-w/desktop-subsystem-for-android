using System.Runtime.InteropServices;

namespace Dsa.Settings.Core;

/// <summary>Passes Windows' foreground permission to the app window host that a dsa command is
/// about to open, so the newly launched Android window comes to the front instead of opening
/// behind Settings or the APK Installer.</summary>
public static class ForegroundHandoff
{
    private const uint AsfwAny = unchecked((uint)-1);

    /// <summary>Whether running <c>dsa</c> with <paramref name="args"/> asks DSA to open a
    /// window for the user.</summary>
    public static bool OpensWindow(IReadOnlyList<string> args)
    {
        if (args.Count == 0)
        {
            return false;
        }
        return args[0] switch
        {
            "launch" => true,
            "apps" => args.Count >= 2 && args[1] == "settings",
            "background" => args.Count >= 2 && args[1] == "open",
            "widgets" => args.Count >= 2 && args[1] == "add",
            "files" => args.Count >= 2 && args[1] == "open",
            _ => false,
        };
    }

    /// <summary>Allows another process to take the foreground when <paramref name="args"/> opens
    /// a window on Windows. Does nothing for non-window commands or on other platforms.</summary>
    public static void AllowIfOpeningWindow(IReadOnlyList<string> args)
    {
        if (!OpensWindow(args) || Environment.OSVersion.Platform != PlatformID.Win32NT)
        {
            return;
        }
        AllowSetForegroundWindow(AsfwAny);
    }

    [DllImport("user32.dll", SetLastError = false)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool AllowSetForegroundWindow(uint dwProcessId);
}
