using System.Windows;
using Dsa.Settings.Core;
using Dsa.Settings.Pages;
using Dsx.Settings.Core;
using Wpf.Ui.Controls;

namespace Dsa.Settings;

public partial class MainWindow : FluentWindow
{
    private static readonly Dictionary<string, Type> Pages = new(StringComparer.OrdinalIgnoreCase)
    {
        ["general"] = typeof(GeneralPage),
        ["memory"] = typeof(MemoryPage),
        ["apps"] = typeof(AppsPage),
        ["background"] = typeof(BackgroundPage),
        ["display"] = typeof(DisplayPage),
        ["updates"] = typeof(UpdatesPage),
        // The Android page is part of Updates now; its old name still opens it.
        ["android"] = typeof(UpdatesPage),
        ["network"] = typeof(NetworkPage),
        ["advanced"] = typeof(AdvancedPage),
        ["device"] = typeof(DeviceIdentityPage),
        ["about"] = typeof(AboutPage),
        ["widgets"] = typeof(WidgetsPage),
        ["games"] = typeof(GamesPage),
        ["logs"] = typeof(LogsPage),
    };

    public MainWindow()
    {
        App.Settings.IsAdministrator = Shell.IsAdministrator();
        InitializeComponent();
        WindowLook.Attach(this);
        InstallBar.DataContext = App.Install;
        App.Install.PropertyChanged += (_, _) => InstallBar.Severity = App.Install.Severity switch
        {
            Dsa.Settings.Core.InstallSeverity.Success => InfoBarSeverity.Success,
            Dsa.Settings.Core.InstallSeverity.Error => InfoBarSeverity.Error,
            _ => InfoBarSeverity.Informational,
        };
        // The heap is compacted after each page change, once the page left has let go of its controls.
        Navigation.Navigated += (_, _) => WorkingSetTrim.PageLeft(this);
        Loaded += (_, _) =>
        {
            // A task window's App info names its app: the Apps page opens at that app's row.
            if (Dsa.Settings.Core.StartArguments.AppOf(Environment.GetCommandLineArgs()) is { } app)
            {
                App.Apps.Highlight(app);
            }
            // A widget's Create widget stack: the Widgets page is the picker of a widget that
            // joins that widget's stack.
            if (Dsa.Settings.Core.StartArguments.StackWithOf(Environment.GetCommandLineArgs()) is { } stackWith)
            {
                App.Widgets.StackWith = stackWith;
            }
            Navigation.Navigate(StartPage());
            PaneKeys.Attach(Navigation);
            App.Settings.PropertyChanged += OfferFirstSetup;
            _ = App.Settings.LoadAsync();
        };
    }

    /// <summary>Shows the first setup once by itself, after a new installation: as soon as the
    /// settings were read, while the rest of the pages is still being asked for.</summary>
    private async void OfferFirstSetup(object? sender, System.ComponentModel.PropertyChangedEventArgs e)
    {
        if (!App.Settings.Loaded)
        {
            return;
        }
        App.Settings.PropertyChanged -= OfferFirstSetup;
        if (App.Settings.FirstSetupDue)
        {
            await OpenFirstSetupAsync(this);
        }
    }

    /// <summary>Opens the first setup over <paramref name="owner"/>, from what the user has now.</summary>
    internal static async Task OpenFirstSetupAsync(Window owner)
    {
        SetupGuide? guide;
        try
        {
            guide = await FirstSetup.OpenAsync(App.Service, App.Cli, App.Text);
        }
        catch (DsaException e)
        {
            await Shell.Tell(FirstSetup.Title(App.Text), Format.Problem(App.Text, e));
            return;
        }
        // The window may have been closed while dsa answered.
        if (!owner.IsLoaded || guide is null)
        {
            return;
        }
        GuideWindow.Open(owner, guide);
        // The pages behind show what the first setup changed.
        await App.Settings.LoadAsync();
    }

    private static string[]? DroppedFiles(System.Windows.DragEventArgs e) =>
        e.Data.GetDataPresent(System.Windows.DataFormats.FileDrop)
            ? e.Data.GetData(System.Windows.DataFormats.FileDrop) as string[]
            : null;

    /// <summary>Shows a drop is welcome only while it holds an APK and no install runs.</summary>
    private void OnDragOver(object sender, System.Windows.DragEventArgs e)
    {
        e.Effects = App.Install.Accepts(DroppedFiles(e))
            ? System.Windows.DragDropEffects.Copy
            : System.Windows.DragDropEffects.None;
        e.Handled = true;
    }

    private async void OnDrop(object sender, System.Windows.DragEventArgs e)
    {
        if (DroppedFiles(e) is { } files)
        {
            e.Handled = true;
            // Each APK opens in the APK Installer, as it does from Explorer; the bar names any
            // other file, which is not installed.
            foreach (var apk in files.Where(Dsa.Settings.Core.InstallViewModel.IsApk))
            {
                if (Shell.OpenApkInstaller(apk) is { } why)
                {
                    await Shell.Tell(App.Text.Get("ApkWindow_Caption"), why);
                }
            }
            var others = files.Where(f => !Dsa.Settings.Core.InstallViewModel.IsApk(f)).ToList();
            if (others.Count > 0)
            {
                await App.Install.DropAsync(others);
            }
        }
    }

    /// <summary>The page to open with: <c>--page memory</c> (general, memory, apps, background,
    /// display, updates, network, advanced, device, about, widgets, games or logs) opens another than
    /// General, and <c>--app com.example.notes</c> alone opens Apps, where that app's row is.</summary>
    private static Type StartPage()
    {
        var args = Environment.GetCommandLineArgs();
        for (var i = 1; i + 1 < args.Length; i++)
        {
            if (args[i] == "--page" && Pages.TryGetValue(args[i + 1], out var page))
            {
                return page;
            }
        }
        return Dsa.Settings.Core.StartArguments.AppOf(args) is null ? typeof(GeneralPage) : typeof(AppsPage);
    }
}
