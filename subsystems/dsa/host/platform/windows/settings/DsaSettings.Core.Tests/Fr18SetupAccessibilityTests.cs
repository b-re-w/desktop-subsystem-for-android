using System.Text.RegularExpressions;
using System.Xml.Linq;
using Dsx.Setup.Tests;
using Xunit;
using SetupScreenReader = Dsx.Setup.ScreenReader;
using SetupText = Dsx.Setup.Text;

namespace Dsa.Settings.Core.Tests;

/// <summary>DSA's own parts of the setup window with a screen reader and the keyboard alone: the
/// folders page behind Change, DSA's logo, and its sentences. The window itself is tested with the
/// shared files.</summary>
[Collection(nameof(SetupLanguage))]
public class Fr18SetupAccessibilityTests
{
    private static readonly XNamespace Wpf = "http://schemas.microsoft.com/winfx/2006/xaml/presentation";
    private static readonly XNamespace X = "http://schemas.microsoft.com/winfx/2006/xaml";

    private static string Find(string file)
    {
        // The tests run from subsystems/dsa/target/settings/..., outside the source tree, so each folder
        // above is tried both as the settings folder and as the repository's dsa folder.
        string[] relative = { Path.Combine("..", "installer", "setup-ui", file),
            Path.Combine("host", "platform", "windows", "installer", "setup-ui", file) };
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            var found = relative.Select(r => Path.Combine(dir.FullName, r)).FirstOrDefault(File.Exists);
            if (found is not null)
            {
                return found;
            }
        }
        throw new FileNotFoundException(file + " was not found above " + AppContext.BaseDirectory);
    }

    private static XDocument Folders() => XDocument.Load(Find("FoldersPage.xaml"));

    private static string FoldersCode() => File.ReadAllText(Find("FoldersPage.xaml.cs"));

    private static string? Name(XElement e) => (string?)e.Attribute(X + "Name");

    private static bool IsNamed(XElement control, string code) =>
        control.Attribute(XName.Get("AutomationProperties.Name")) is not null
        || (Name(control) is { } name && code.Contains($"AutomationProperties.SetName(this.{name},"));

    [Fact]
    public void Fr18_setup_controls_and_images_have_names()
    {
        var code = FoldersCode();
        var doc = Folders();
        // Every button shows words the code puts in it.
        foreach (var button in doc.Descendants(Wpf + "Button"))
        {
            var name = Name(button)!;
            Assert.True(code.Contains($"this.{name}.Content =") || IsNamed(button, code), name + " shows no words and has no name");
        }
        // The folder boxes are named by their labels.
        Assert.Equal(3, doc.Descendants(Wpf + "TextBox").Count());
        foreach (var box in doc.Descendants(Wpf + "TextBox"))
        {
            Assert.True(IsNamed(box, code), Name(box) + " has no UI Automation name");
        }
        // The logo's name is in every interface language: English first, then Korean.
        var names = UiLanguage.All.Select(LogoIn).ToList();
        Assert.Equal(14, names.Count);
        Assert.Equal("Desktop Subsystem for Android™ logo", names[0]);
        Assert.Equal("Desktop Subsystem for Android™ 로고", names[1]);
        Assert.All(names, name => Assert.Contains("Desktop Subsystem for Android™", name));
        // The Browse buttons say which folder each one picks.
        Assert.Contains("AutomationProperties.SetHelpText(this.BrowseProgram, Text.BrowseProgramTitle)", code);
        Assert.Contains("AutomationProperties.SetHelpText(this.BrowseData, Text.BrowseDataTitle)", code);
    }

    private static string LogoIn(UiLanguage language)
    {
        var before = SetupText.Language;
        try
        {
            SetupText.Language = language;
            return SetupText.Logo;
        }
        finally
        {
            SetupText.Language = before;
        }
    }

    [Fact]
    public void Fr18_the_folders_page_puts_the_focus_on_the_program_folder()
    {
        Assert.Contains("IOptionsPage.FirstField => this.ProgramFolderBox;", FoldersCode());
    }

    [Fact]
    public void Fr1_every_button_press_on_the_folders_page_is_logged()
    {
        var handlers = Folders().Descendants().Select(e => (string?)e.Attribute("Click")).Where(h => h is not null).ToList();
        Assert.Equal(3, handlers.Count);
        foreach (var handler in handlers)
        {
            var body = Regex.Match(FoldersCode(), @"private void " + handler + @"\(object sender, RoutedEventArgs e\)\s*\{\s*(?<first>[^\r\n]*)");
            Assert.True(body.Success, handler + " was not found");
            Assert.Equal("this.window.Pressed(sender);", body.Groups["first"].Value.Trim());
        }
    }

    [Fact]
    public void Fr18_completion_and_failure_are_announced_as_sentences_in_both_languages()
    {
        Assert.Equal("Installed. The DSA service is running. Type dsa status in a terminal to see your Android.",
            SetupScreenReader.Announcement("Installed", "The DSA service is running. Type dsa status in a terminal to see your Android."));
        Assert.Equal("설치됨. DSA 서비스가 실행 중입니다. 마치려면 컴퓨터를 다시 시작하세요.",
            SetupScreenReader.Announcement("설치됨", "DSA 서비스가 실행 중입니다.", "마치려면 컴퓨터를 다시 시작하세요."));
        // A failure: the title, the engine's message, then where the log is; an empty message
        // and no restart leave nothing behind.
        Assert.Equal("Setup did not finish. Error 0x80070005. The log file says what went wrong.",
            SetupScreenReader.Announcement("Setup did not finish", " Error 0x80070005 ", "The log file says what went wrong.", null));
        Assert.Equal("제거를 마치지 못했습니다. 로그 파일에서 무엇이 잘못됐는지 볼 수 있습니다.",
            SetupScreenReader.Announcement("제거를 마치지 못했습니다", null, "로그 파일에서 무엇이 잘못됐는지 볼 수 있습니다."));
        Assert.Equal("Cancelling…", SetupScreenReader.Announcement("Cancelling…"));
    }
}
