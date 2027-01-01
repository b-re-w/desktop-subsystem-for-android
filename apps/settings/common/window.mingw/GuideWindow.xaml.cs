using System.ComponentModel;
using System.Diagnostics;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Threading;
using Dsx.Settings.Core;
using Wpf.Ui.Appearance;
using Wpf.Ui.Controls;
using TextBlock = System.Windows.Controls.TextBlock;

namespace Dsx.Settings;

/// <summary>Shows a <see cref="SetupGuide"/> over the settings window, and the one that follows it. Closing it
/// leaves tasks that are done one after the other to go on, and stops what is done in one go.</summary>
public partial class GuideWindow : FluentWindow
{
    private SetupGuide _guide;
    private GuideStep? _drawn;

    private GuideWindow(Window owner, SetupGuide guide)
    {
        _guide = guide;
        DataContext = guide;
        InitializeComponent();
        Owner = owner;
        TitleBarActivation.Attach(this);
        SystemThemeWatcher.Watch(this, WindowBackdropType.Mica, true);
        guide.PropertyChanged += OnChanged;
        Loaded += (_, _) => Draw();
        Closed += (_, _) =>
        {
            _guide.PropertyChanged -= OnChanged;
            _guide.Leave();
        };
    }

    /// <summary>Opens <paramref name="guide"/>, unless one is open there already.</summary>
    public static void Open(Window owner, SetupGuide guide)
    {
        if (owner.OwnedWindows.OfType<GuideWindow>().FirstOrDefault() is { } open)
        {
            open.Activate();
            return;
        }
        new GuideWindow(owner, guide).ShowDialog();
    }

    private void OnChanged(object? sender, PropertyChangedEventArgs e) => Draw();

    /// <summary>What a step asks for is drawn once as it opens, so that the keyboard's focus stays while a
    /// choice changes.</summary>
    private void Draw()
    {
        if (_drawn == _guide.Current)
        {
            return;
        }
        _drawn = _guide.Current;
        Scroller.ScrollToTop();
        Choices.ItemsSource = _drawn.Choices.Select(Choice).ToList();
        AutomationProperties.SetName(Choices, _drawn.Title);
        Fields.ItemsSource = _drawn.Fields.Select(Field).ToList();
        // The page changed under whoever does not see it; and the first thing to answer has the focus.
        Announce.Say(this, AccessibleText.Notice(Look.Text, _drawn.Title, _drawn.Text));
        Dispatcher.BeginInvoke(() =>
        {
            var first = WindowLook.Descendants<Control>(Fields).Concat(WindowLook.Descendants<Control>(Choices))
                .FirstOrDefault(control => control.Focusable && control.IsTabStop && control.IsEnabled && control.IsVisible);
            (first ?? NextButton).Focus();
        }, DispatcherPriority.Input);
    }

    private TextBlock Described(string text)
    {
        var block = new TextBlock { Style = (Style)FindResource("CardDescription") };
        Words.Show(block, text);
        return block;
    }

    private UIElement Choice(GuideChoice choice)
    {
        var step = _guide.Current;
        var title = new TextBlock { Style = (Style)FindResource("CardTitle") };
        Words.Show(title, choice.Title);
        var mark = Described(Look.Text.Get("Guide_Recommended"));
        mark.Margin = new Thickness(8, 2, 0, 0);
        var head = new StackPanel { Orientation = Orientation.Horizontal };
        head.Children.Add(title);
        head.Children.Add(mark);
        var words = new StackPanel { Margin = new Thickness(4, 0, 0, 0) };
        words.Children.Add(head);
        if (choice.HasText)
        {
            words.Children.Add(Described(choice.Text));
        }
        if (choice.HasNote)
        {
            words.Children.Add(Described(choice.Note));
        }
        var folder = Described("");
        words.Children.Add(folder);

        System.Windows.Controls.Primitives.ToggleButton button = step.IsSingle
            ? new SettingRadioButton { GroupName = "Guide" }
            : new SettingCheckBox();
        button.Content = words;
        button.IsEnabled = choice.CanChange;
        button.VerticalContentAlignment = VerticalAlignment.Top;
        void Show()
        {
            var place = choice.IsChosen ? choice.Folder ?? "" : "";
            button.IsChecked = choice.IsChosen;
            mark.Visibility = choice.IsRecommended ? Visibility.Visible : Visibility.Collapsed;
            Words.Show(folder, place);
            folder.Visibility = place.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
            AutomationProperties.SetName(button, choice.IsRecommended
                ? AccessibleText.ItemName(Look.Text, choice.Title, Look.Text.Get("Guide_Recommended"))
                : choice.Title);
            AutomationProperties.SetHelpText(button,
                string.Join(" ", new[] { choice.Text, choice.Note, place }.Where(part => part.Length > 0)));
        }
        button.Click += (_, _) =>
        {
            step.Choose(choice, button.IsChecked == true);
            if (choice is { TakesFolder: true, IsChosen: true } && FolderPicker.Pick(this) is { } picked)
            {
                choice.Take(picked);
            }
            Show();
        };
        choice.PropertyChanged += (_, _) => Show();
        Show();
        return new Border
        {
            Padding = new Thickness(12, 10, 12, 10),
            Margin = new Thickness(0, 0, 0, 4),
            CornerRadius = (CornerRadius)FindResource("CardCornerRadius"),
            BorderThickness = new Thickness(1),
            Child = button,
            Style = CardStyle,
        };
    }

    private UIElement Field(GuideField field)
    {
        var label = new TextBlock { Style = (Style)FindResource("CardTitle"), Margin = new Thickness(0, 0, 0, 4) };
        Words.Show(label, field.Title);
        Control box;
        if (field.IsSecret)
        {
            var secret = new System.Windows.Controls.PasswordBox { Password = field.Value };
            secret.PasswordChanged += (_, _) => field.Value = secret.Password;
            box = secret;
        }
        else
        {
            var plain = new Wpf.Ui.Controls.TextBox { Text = field.Value, ClearButtonEnabled = false };
            plain.TextChanged += (_, _) => field.Value = plain.Text;
            box = plain;
        }
        box.HorizontalAlignment = HorizontalAlignment.Left;
        box.Width = 280;
        AutomationProperties.SetName(box, field.Title);
        var both = new StackPanel { Margin = new Thickness(0, 0, 0, 12) };
        both.Children.Add(label);
        both.Children.Add(box);
        return both;
    }

    /// <summary>The colours of a card, which follow the theme.</summary>
    private static Style CardStyle
    {
        get
        {
            var style = new Style(typeof(Border));
            style.Setters.Add(new Setter(Border.BackgroundProperty, new DynamicResourceExtension("CardBackgroundFillColorDefaultBrush")));
            style.Setters.Add(new Setter(Border.BorderBrushProperty, new DynamicResourceExtension("CardStrokeColorDefaultBrush")));
            return style;
        }
    }

    private async void OnStep(object sender, RoutedEventArgs e)
    {
        if (sender is FrameworkElement { DataContext: SetupGuide.Entry entry })
        {
            await _guide.OpenAsync(entry.Step);
        }
    }

    private async void OnBack(object sender, RoutedEventArgs e) => await _guide.BackAsync();

    /// <summary>The button stops what can be stopped, and the window stays to show how it ended.</summary>
    private void OnLeave(object sender, RoutedEventArgs e)
    {
        if (_guide.CanStop)
        {
            _guide.Stop();
        }
        else
        {
            Close();
        }
    }

    private void OnTerms(object sender, RoutedEventArgs e)
    {
        if (sender is FrameworkElement { Tag: string { Length: > 0 } page })
        {
            try
            {
                Process.Start(new ProcessStartInfo(page) { UseShellExecute = true })?.Dispose();
            }
            catch (Win32Exception)
            {
                // No program opens web pages on this computer, so nothing opens.
            }
        }
    }

    private async void OnNext(object sender, RoutedEventArgs e)
    {
        var guide = _guide;
        await guide.NextAsync();
        if (!guide.IsDone || guide != _guide || !IsLoaded)
        {
            return;
        }
        if (guide.Following?.Invoke() is { } next)
        {
            guide.PropertyChanged -= OnChanged;
            _guide = next;
            _drawn = null;
            DataContext = next;
            next.PropertyChanged += OnChanged;
            Draw();
        }
        else if (guide.Tasks.Count == 0)
        {
            Close();
        }
    }
}
