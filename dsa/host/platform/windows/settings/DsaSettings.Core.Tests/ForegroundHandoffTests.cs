using Dsa.Settings.Core;
using Xunit;

namespace Dsa.Settings.Core.Tests;

public sealed class ForegroundHandoffTests
{
    [Theory]
    [InlineData("launch", "com.example.app")]
    [InlineData("apps", "settings")]
    [InlineData("apps", "settings", "com.example.app")]
    [InlineData("background", "open", "com.example.app")]
    [InlineData("widgets", "add", "com.example.app/.Widget")]
    [InlineData("files", "open")]
    public void Fr3_commands_that_open_a_window_pass_foreground_permission(params string[] args)
    {
        Assert.True(ForegroundHandoff.OpensWindow(args));
    }

    [Theory]
    [InlineData("status")]
    [InlineData("start", "--wait")]
    [InlineData("stop", "--wait")]
    [InlineData("apps", "list")]
    [InlineData("apps", "uninstall", "com.example.app")]
    [InlineData("background", "list")]
    [InlineData("background", "stop", "com.example.app")]
    [InlineData("widgets", "list", "--by-app")]
    [InlineData("widgets", "remove", "1")]
    [InlineData("settings")]
    [InlineData("memory")]
    public void Fr3_commands_that_do_not_open_a_window_leave_foreground_alone(params string[] args)
    {
        Assert.False(ForegroundHandoff.OpensWindow(args));
    }

    [Fact]
    public void Fr3_empty_arguments_do_not_open_a_window()
    {
        Assert.False(ForegroundHandoff.OpensWindow(Array.Empty<string>()));
    }
}
