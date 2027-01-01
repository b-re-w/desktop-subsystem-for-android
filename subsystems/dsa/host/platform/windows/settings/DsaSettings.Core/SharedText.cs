using System.Globalization;

namespace Dsa.Settings.Core;

/// <summary>DSA's words for the parts that the settings apps of every subsystem share, which ask for
/// some of them by other names.</summary>
public sealed class SharedText : Dsx.Settings.Core.ITextSource
{
    public SharedText(ITextSource own) => Own = own;

    /// <summary>The words by DSA's own names.</summary>
    public ITextSource Own { get; }

    public string Get(string key) => Own.Get(key switch
    {
        "Notice" => "A11y_Notice",
        "Item_Name" => "A11y_ItemName",
        "Close" => "A11y_Close",
        "Minimize" => "A11y_Minimize",
        "Maximize" => "A11y_Maximize",
        "Restore" => "A11y_Restore",
        "Pane_Toggle" => "A11y_NavToggle",
        "Toggle_On" => "Toggle.On",
        "Toggle_Off" => "Toggle.Off",
        "Cancel" => "CancelButton",
        _ => key,
    });

    public string Language => UiLanguage.Resolve(CultureInfo.CurrentUICulture).Tag;
}
