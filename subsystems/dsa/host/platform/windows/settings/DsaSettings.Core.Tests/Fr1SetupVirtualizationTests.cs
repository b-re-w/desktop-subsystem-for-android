using System.Xml.Linq;
using Dsx.Setup;
using Xunit;

namespace Dsa.Settings.Core.Tests;

/// <summary>The package and virtualization being off: it does not stop, changes nothing in an
/// unattended installation without DSA_ENABLE_VIRTUALIZATION, and recommends a restart without
/// making one. What setup offers is tested with the shared window.</summary>
public class Fr1SetupVirtualizationTests
{
    [Fact]
    public void Fr1_the_variable_keeps_its_name()
    {
        Assert.Equal("DSA_ENABLE_VIRTUALIZATION", VirtualizationOffer.Variable);
    }

    private static readonly XNamespace Wix = "http://wixtoolset.org/schemas/v4/wxs";

    private static XDocument Wxs(string file)
    {
        string[] relative = { Path.Combine("..", "installer", file), Path.Combine("host", "platform", "windows", "installer", file) };
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            var found = relative.Select(r => Path.Combine(dir.FullName, r)).FirstOrDefault(File.Exists);
            if (found is not null)
            {
                return XDocument.Load(found);
            }
        }
        throw new FileNotFoundException(file + " was not found above " + AppContext.BaseDirectory);
    }

    [Fact]
    public void Fr1_the_package_does_not_stop_and_changes_virtualization_only_when_told()
    {
        var package = Wxs("dsa.wxs");
        var all = package.Descendants().ToList();
        // No hard stop on vmcompute.exe; the ARM64 package keeps its own condition.
        var launches = package.Descendants(Wix + "Launch").Select(l => (string?)l.Attribute("Condition") ?? "").ToList();
        Assert.DoesNotContain(launches, c => c.Contains("VMCOMPUTE", StringComparison.Ordinal));
        Assert.Contains(launches, c => c.Contains("NATIVEARCH", StringComparison.Ordinal));

        var property = all.Single(e => e.Name == Wix + "Property" && (string?)e.Attribute("Id") == VirtualizationOffer.Variable);
        Assert.Equal("yes", (string?)property.Attribute("Secure"));
        Assert.Null(property.Attribute("Value"));
        // A restart is recommended, never made.
        Assert.Equal("ReallySuppress",
            (string?)all.Single(e => e.Name == Wix + "Property" && (string?)e.Attribute("Id") == "REBOOT").Attribute("Value"));

        // A commit action, so a cancelled or failed installation turns nothing on; the deferred
        // twin runs only where Windows Installer runs no commit action (rollback disabled).
        const string told = "DSA_ENABLE_VIRTUALIZATION AND DSA_ENABLE_VIRTUALIZATION <> \"0\"";
        foreach (var (id, execute) in new[] { ("EnableVirtualization", "commit"), ("EnableVirtualizationNow", "deferred") })
        {
            var action = all.Single(e => e.Name == Wix + "CustomAction" && (string?)e.Attribute("Id") == id);
            Assert.Equal(execute, (string?)action.Attribute("Execute"));
            Assert.Equal("no", (string?)action.Attribute("Impersonate"));
            // It never fails the installation.
            Assert.Equal("ignore", (string?)action.Attribute("Return"));
            Assert.Equal("DsaExe", (string?)action.Attribute("FileRef"));
            Assert.Contains("virtualization fix --from-setup", (string?)action.Attribute("ExeCommand"));

            var run = all.Single(e => e.Name == Wix + "Custom" && (string?)e.Attribute("Action") == id);
            Assert.StartsWith(told, (string?)run.Attribute("Condition"));
        }
        var reboot = package.Descendants(Wix + "ScheduleReboot").Single();
        Assert.StartsWith(told, (string?)reboot.Attribute("Condition"));

        // setup.exe passes what the screens decided; without it the value is "0".
        var bundle = Wxs("bundle.wxs");
        var variable = bundle.Descendants(Wix + "Variable").Single(v => (string?)v.Attribute("Name") == VirtualizationOffer.Variable);
        Assert.Equal(VirtualizationOffer.No, (string?)variable.Attribute("Value"));
        Assert.Contains(bundle.Descendants(Wix + "MsiProperty"), p =>
            (string?)p.Attribute("Name") == VirtualizationOffer.Variable
            && (string?)p.Attribute("Value") == "[" + VirtualizationOffer.Variable + "]");
    }
}
