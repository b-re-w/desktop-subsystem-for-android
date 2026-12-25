namespace Dsx.Setup
{
    using System.Collections.Generic;
    using System.Windows.Media;

    /// <summary>DSA's green in the light and the dark theme: the main button, the progress bar,
    /// the badge of a finished installation, and the links.</summary>
    internal static class Accent
    {
        internal static readonly Dictionary<string, Color> Light = new Dictionary<string, Color>
        {
            ["Accent"] = Palette.Rgb(0x0F, 0x7B, 0x4A),
            ["AccentHover"] = Palette.Argb(0xE6, 0x0F, 0x7B, 0x4A),
            ["AccentPressed"] = Palette.Argb(0xCC, 0x0F, 0x7B, 0x4A),
            ["AccentText"] = Colors.White,
            ["AccentTextPressed"] = Palette.Argb(0xB3, 0xFF, 0xFF, 0xFF),
            ["Link"] = Palette.Rgb(0x0F, 0x6B, 0x42),
            ["LinkHover"] = Palette.Rgb(0x0B, 0x52, 0x33),
        };

        internal static readonly Dictionary<string, Color> Dark = new Dictionary<string, Color>
        {
            ["Accent"] = Palette.Rgb(0x3D, 0xDC, 0x84),
            ["AccentHover"] = Palette.Argb(0xE6, 0x3D, 0xDC, 0x84),
            ["AccentPressed"] = Palette.Argb(0xCC, 0x3D, 0xDC, 0x84),
            ["AccentText"] = Palette.Rgb(0x06, 0x30, 0x1F),
            ["AccentTextPressed"] = Palette.Argb(0xCC, 0x06, 0x30, 0x1F),
            ["Link"] = Palette.Rgb(0x5F, 0xE3, 0x9A),
            ["LinkHover"] = Palette.Rgb(0x8C, 0xEB, 0xB6),
        };
    }
}
