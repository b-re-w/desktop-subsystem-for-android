using System.Xml.Linq;
using Xunit;

namespace Dsa.Settings.Core.Tests;

/// <summary>Text in the settings app wraps as Fluent and the other design systems wrap it: by
/// the width of its container, flush left, no wider than a readable line, and in Korean only
/// between words, never inside one ("이미지" never ends a line with "이미").</summary>
public class Fr17TextWrapTests
{
    private static readonly XNamespace Wpf = "http://schemas.microsoft.com/winfx/2006/xaml/presentation";
    private static readonly XNamespace X = "http://schemas.microsoft.com/winfx/2006/xaml";

    private static string SettingsFolder()
    {
        string[] relative = { "DsaSettings", Path.Combine("host", "platform", "windows", "settings", "DsaSettings") };
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            var found = relative.Select(r => Path.Combine(dir.FullName, r))
                .FirstOrDefault(p => File.Exists(Path.Combine(p, "DsaSettings.csproj")));
            if (found is not null)
            {
                return found;
            }
        }
        throw new DirectoryNotFoundException("the settings app's source was not found above " + AppContext.BaseDirectory);
    }

    private static XDocument Xaml(string relative) => XDocument.Load(Path.Combine(SettingsFolder(), relative));

    private static string? Setter(XDocument app, string key, string property) => app.Descendants(Wpf + "Style")
        .Single(s => (string?)s.Attribute(X + "Key") == key)
        .Elements(Wpf + "Setter")
        .FirstOrDefault(s => (string?)s.Attribute("Property") == property)
        ?.Attribute("Value")?.Value;

    [Theory]
    [InlineData("CardDescription")]
    [InlineData("Note")]
    public void Fr17_descriptions_wrap_flush_left_and_no_wider_than_a_readable_line(string style)
    {
        var app = Xaml("App.xaml");
        Assert.Equal("Wrap", Setter(app, style, "TextWrapping"));
        Assert.Equal("Left", Setter(app, style, "TextAlignment"));
        Assert.Equal("{StaticResource DescriptionMaxWidth}", Setter(app, style, "MaxWidth"));
    }

    [Fact]
    public void Fr17_no_wrapping_text_of_a_page_is_aligned_right_or_centred()
    {
        var offenders = Directory.EnumerateFiles(Path.Combine(SettingsFolder(), "Pages"), "*.xaml")
            .SelectMany(f => XDocument.Load(f).Descendants(Wpf + "TextBlock")
                .Where(t => (string?)t.Attribute("TextWrapping") is "Wrap" or "WrapWithOverflow"
                    && (string?)t.Attribute("TextAlignment") is "Right" or "Center")
                .Select(t => $"{Path.GetFileName(f)}: {t.Attribute("Text")?.Value}"))
            .ToList();
        Assert.True(offenders.Count == 0, "wrapped lines of these texts do not start at one edge: " + string.Join("; ", offenders));
    }

    [Fact]
    public void Fr17_the_versions_android_follows_is_a_description_not_a_right_aligned_value()
    {
        // It is a sentence ("Android 17 only: its security and image updates, ..."), which a
        // right-aligned 320 px value broke into ragged right-aligned lines.
        var text = Xaml(Path.Combine("Pages", "UpdatesPage.xaml")).Descendants(Wpf + "TextBlock")
            .Single(t => (string?)t.Attribute("Text") == "{Binding ChannelText, Mode=OneWay}");
        Assert.Equal("{StaticResource CardDescription}", (string?)text.Attribute("Style"));
    }

    [Fact]
    public void Fr17_korean_words_stay_whole_when_a_text_wraps()
    {
        var j = KoreanWords.Joiner;
        var kept = KoreanWords.Keep("보안 업데이트와 이미지 업데이트만");
        Assert.Equal($"보{j}안 업{j}데{j}이{j}트{j}와 이{j}미{j}지 업{j}데{j}이{j}트{j}만", kept);
        // A Latin word glued to a Korean particle stays one word too; punctuation and spaces
        // stay places to break.
        Assert.Equal($"Android{j}에 고{j}정: {{0}}", KoreanWords.Keep("Android에 고정: {0}"));
        Assert.Equal("Android 17, version 2", KoreanWords.Keep("Android 17, version 2"));
        Assert.Equal("보안 업데이트와 이미지 업데이트만", KoreanWords.Strip(kept));
    }
}
