using Dsx.Setup;
using Xunit;
using SetupText = Dsx.Setup.Text;

namespace Dsx.Setup.Tests;

/// <summary>Setup and virtualization being off: setup offers to turn on only what it read as off
/// (or will check before changing), and changes nothing in an unattended installation whose command
/// line does not say so.</summary>
[Collection(nameof(SetupLanguage))]
public class Fr1SetupVirtualizationOfferTests
{
    private static VirtualizationReading Reading(bool? feature, bool? launchOff, bool? running = false,
        bool? firmware = true, bool restartPending = false) => new()
    {
        FeatureOn = feature,
        LaunchOff = launchOff,
        HypervisorRunning = running,
        FirmwareOn = firmware,
        RestartPending = restartPending,
    };

    [Fact]
    public void Fr1_setup_offers_only_what_it_read_as_off_or_will_check()
    {
        const string feature = VirtualizationOffer.FeatureCause;
        const string launch = VirtualizationOffer.LaunchCause;
        // Windows Hypervisor Platform off (a clean Windows 11).
        Assert.Equal(new[] { feature }, VirtualizationOffer.Causes(Reading(false, null)));
        // #1065, with setup started as an administrator: the boot configuration read as Off.
        Assert.Equal(new[] { launch }, VirtualizationOffer.Causes(Reading(true, true)));
        // #1065 as setup usually runs, unable to read the boot configuration: nothing else
        // explains the hypervisor not running, so setup says it will check it.
        Assert.Equal(new[] { launch }, VirtualizationOffer.Causes(Reading(true, null)));
        Assert.Equal(new[] { feature, launch }, VirtualizationOffer.Causes(Reading(false, true)));

        // Nothing to offer: the hypervisor runs, the boot configuration reads as not Off, the
        // firmware reads off (software cannot change it), a restart is pending, or nothing read.
        Assert.Empty(VirtualizationOffer.Causes(Reading(true, null, running: true)));
        Assert.Empty(VirtualizationOffer.Causes(Reading(true, false)));
        Assert.Empty(VirtualizationOffer.Causes(Reading(true, null, firmware: false)));
        Assert.Empty(VirtualizationOffer.Causes(Reading(true, null, restartPending: true)));
        Assert.Empty(VirtualizationOffer.Causes(Reading(null, null, running: null, firmware: null)));
        // The feature read as off and the boot configuration not read: only the feature, since
        // the feature alone explains it.
        Assert.False(VirtualizationOffer.LaunchSuspected(Reading(false, null)));
    }

    [Fact]
    public void Fr1_a_quiet_install_changes_nothing_without_the_property()
    {
        var offered = new[] { VirtualizationOffer.FeatureCause, VirtualizationOffer.LaunchCause };
        // Quiet or passive: nothing is asked, so nothing is agreed, whatever was found.
        foreach (var commandLine in new[] { null, "", " ", "0" })
        {
            Assert.Equal("0", VirtualizationOffer.PropertyValue(false, commandLine, offered, agreed: false));
            Assert.Equal("0", VirtualizationOffer.PropertyValue(false, commandLine, offered, agreed: true));
            Assert.False(VirtualizationOffer.IsYes(commandLine));
        }
        // The variable set to 1 on the command line says yes, quiet or not.
        Assert.Equal("1", VirtualizationOffer.PropertyValue(false, "1", Array.Empty<string>(), agreed: false));
        Assert.Equal("hypervisor_launch_off",
            VirtualizationOffer.PropertyValue(false, " hypervisor_launch_off ", Array.Empty<string>(), agreed: false));
        Assert.Equal("1", VirtualizationOffer.PropertyValue(true, "1", offered, agreed: false));

        // On the screens: only a yes to the question turns anything on, and only what it named.
        Assert.Equal("0", VirtualizationOffer.PropertyValue(true, "0", offered, agreed: false));
        Assert.Equal("hypervisor_platform_feature_off,hypervisor_launch_off",
            VirtualizationOffer.PropertyValue(true, "0", offered, agreed: true));
        Assert.Equal("0", VirtualizationOffer.PropertyValue(true, null, Array.Empty<string>(), agreed: true));
    }

    [Theory]
    [MemberData(nameof(SetupSource.Languages), MemberType = typeof(SetupSource))]
    public void Fr1_setup_names_only_what_it_found_in_every_language(string tag)
    {
        var before = SetupText.Language;
        try
        {
            SetupText.Language = UiLanguage.FromTag(tag)!;
            var featureOnly = VirtualizationOffer.Question(Reading(false, null), new[] { VirtualizationOffer.FeatureCause });
            Assert.Contains(SetupText.VirtualizationFeatureOff, featureOnly);
            Assert.DoesNotContain("hypervisorlaunchtype", featureOnly);
            Assert.EndsWith(SetupText.VirtualizationAsk, featureOnly);

            var read = VirtualizationOffer.Question(Reading(true, true), new[] { VirtualizationOffer.LaunchCause });
            Assert.Contains(SetupText.VirtualizationLaunchOff, read);
            Assert.DoesNotContain(SetupText.VirtualizationFeatureOff, read);

            var unread = VirtualizationOffer.Question(Reading(true, null), new[] { VirtualizationOffer.LaunchCause });
            Assert.Contains(SetupText.VirtualizationLaunchUnread, unread);
            Assert.Contains("hypervisorlaunchtype Off", SetupText.VirtualizationLaunchUnread);
            Assert.Contains("Auto", SetupText.VirtualizationLaunchUnread);
            Assert.DoesNotContain(SetupText.VirtualizationLaunchOff, unread);
        }
        finally
        {
            SetupText.Language = before;
        }
    }

    /// <summary>Setup reads the feature the service reads, Windows Hypervisor Platform, and only
    /// that feature's state decides. Virtual Machine Platform or Hyper-V on does not let
    /// the kernel use the hypervisor.</summary>
    [Fact]
    public void Fr1_setup_reads_windows_hypervisor_platform_and_nothing_in_its_place()
    {
        static KeyValuePair<string, uint> Row(string name, uint state) => new(name, state);
        Assert.Equal("HypervisorPlatform", VirtualizationOffer.FeatureName);
        Assert.True(VirtualizationOffer.FeatureFrom(new[] { Row("HypervisorPlatform", VirtualizationOffer.FeatureEnabled) }));
        Assert.False(VirtualizationOffer.FeatureFrom(new[] { Row("HypervisorPlatform", VirtualizationOffer.FeatureDisabled) }));
        Assert.False(VirtualizationOffer.FeatureFrom(new[] { Row("HypervisorPlatform", VirtualizationOffer.FeatureAbsent) }));
        Assert.False(VirtualizationOffer.FeatureFrom(new[]
        {
            Row("HypervisorPlatform", VirtualizationOffer.FeatureDisabled),
            Row("VirtualMachinePlatform", VirtualizationOffer.FeatureEnabled),
            Row("Microsoft-Hyper-V-Hypervisor", VirtualizationOffer.FeatureEnabled),
        }));
        Assert.Null(VirtualizationOffer.FeatureFrom(new[] { Row("VirtualMachinePlatform", VirtualizationOffer.FeatureDisabled) }));
        Assert.Null(VirtualizationOffer.FeatureFrom(new[] { Row("HypervisorPlatform", 4) }));
        Assert.Null(VirtualizationOffer.FeatureFrom(Array.Empty<KeyValuePair<string, uint>>()));
    }
}
