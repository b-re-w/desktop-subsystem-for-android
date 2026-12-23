using System.Text.RegularExpressions;
using System.Xml.Linq;
using Xunit;

namespace Dsa.Settings.Core.Tests;

/// <summary>Android has no memory limit unless the user sets one, and nothing is reserved for it.
/// The Memory page has to say so: a size named there reads as a ceiling the user would then raise
/// by hand, and a limit reads as memory that is taken.</summary>
public class MemoryLimitTextTests
{
    private static string Description(string file)
    {
        // The tests run from subsystems/dsa/target/settings/..., outside the source tree, so each folder
        // above is tried both as the settings folder and as the repository's dsa folder.
        string[] relative = { Path.Combine("DsaSettings", file),
            Path.Combine("host", "platform", "windows", "settings", "DsaSettings", file) };
        string? found = null;
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null && found is null; dir = dir.Parent)
        {
            found = relative.Select(r => Path.Combine(dir.FullName, r)).FirstOrDefault(File.Exists);
        }
        Assert.True(found is not null, file + " was not found above " + AppContext.BaseDirectory);
        return XDocument.Load(found!).Descendants("data")
            .Single(d => (string?)d.Attribute("name") == "MemoryLimitCard.Description")
            .Element("value")!.Value;
    }

    [Theory]
    [MemberData(nameof(StringTables.Files), MemberType = typeof(StringTables))]
    public void Fr32_no_memory_limit_names_no_fixed_size_and_no_vm(string file)
    {
        var text = Description(file);
        Assert.False(Regex.IsMatch(text, @"\d\s*(GB|GiB)", RegexOptions.IgnoreCase),
            $"{file} names a size, which reads as a limit: {text}");
        Assert.False(Regex.IsMatch(text, @"\bVM\b"), $"{file} speaks of a VM, and there is none: {text}");
    }

    [Fact]
    public void Fr32_the_memory_limit_says_that_nothing_is_reserved()
    {
        Assert.Contains("Nothing is reserved", Description("Strings.resx"));
        Assert.Equal("No limit", StringTables.Load("Strings.resx")["MemoryLimit_Auto"]);
    }
}
