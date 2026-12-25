using Dsx.Setup.Tests;
using Xunit;
using SetupText = Dsx.Setup.Text;

namespace Dsa.Settings.Core.Tests;

/// <summary>The setup screen's architecture chip names the package the bundle carries. The setup
/// program is x64 in both bundles (ARM64 Windows emulates it), so the chip cannot come from the
/// running process: the ARM64 setup once showed "x64".</summary>
public class Fr27SetupArchitectureChipTests
{
    [Theory]
    [InlineData("arm64", "ARM64")]
    [InlineData("ARM64", "ARM64")]
    [InlineData("x64", "x64")]
    public void Fr27_setup_architecture_chip_names_the_package_it_carries(string package, string chip)
    {
        Assert.Equal(chip, SetupText.Architecture(package));
    }

    [Fact]
    public void Fr27_setup_window_takes_the_chip_from_the_bundle_variable()
    {
        Assert.Contains("Text.Architecture(this.app.PackageArchitecture)", SetupSource.Read("MainWindow.xaml.cs"));
        Assert.Contains("this.PackageArchitecture = this.ReadVariable(\"PackageArchitecture\")", SetupSource.Read("SetupApplication.cs"));
    }
}
