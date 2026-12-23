using System.Text.RegularExpressions;
using Xunit;

namespace Dsa.Settings.Core.Tests;

/// <summary>The Memory page: one total that counts each page of memory once, what it is made of,
/// and each thing that holds memory with what it is for.</summary>
public class MemoryPageTests
{
    private static string Row(string about, string title, int sizeKb, string text = "", string package = "",
        string presence = "", int processes = 1)
    {
        var pids = string.Join(",", Enumerable.Range(1, processes));
        return $"{{\"about\":\"{about}\",\"title\":\"{title}\",\"text\":\"{text}\",\"package_name\":\"{package}\"," +
            $"\"presence\":\"{presence}\",\"pids\":[{pids}],\"size_kb\":{sizeKb}}}";
    }

    private static string Part(string part, int sizeKb, params string[] rows) =>
        $"{{\"part\":\"{part}\",\"size_kb\":{sizeKb},\"rows\":[{string.Join(",", rows)}]}}";

    /// <summary>A report of 700 MiB: 300 private and 400 shared, with 50 of files beside it.</summary>
    private static readonly string Report =
        "{\"breakdown\":{\"total_kb\":716800,\"private_kb\":307200,\"shared_kb\":409600,\"files_kb\":51200," +
        "\"free_kb\":10240,\"parts\":[" + string.Join(",",
            Part("apps", 204800, Row("", "Maps", 102400, package: "org.maps", presence: "front", processes: 2),
                Row("", "Mail", 51200, package: "org.mail", presence: "cached"),
                Row("google_play", "Google Play services", 40960, "What Google apps need", processes: 3),
                Row("", "Clock", 10240, package: "org.clock", presence: "background")),
            Part("system", 102400, Row("system_server", "Android system", 81920, "Keeps apps running"),
                Row("", "vendor.example.thing", 20480)),
            Part("kernel", 358400, Row("shared_memory", "Memory that programs share", 348160, "Pictures", processes: 0),
                Row("held_free", "Held, not in use", 10240, "Free pieces", processes: 0)),
            Part("programs", 51200, Row("window_manager", "Window manager", 40960, "Shows each app"),
                Row("service", "DSA service", 10240, "Starts and stops Android"))) + "]}}";

    private static async Task<MemoryViewModel> Shown(string report, ITextSource? text = null)
    {
        var cli = new FakeCli().Answer("memory --json", report);
        var vm = new MemoryViewModel(new DsaService(cli), new AppsService(cli), text ?? new KeyText());
        await vm.RefreshAsync();
        Assert.Equal("", vm.Error);
        return vm;
    }

    [Fact]
    public async Task Nfr1_the_memory_page_shows_private_and_shared_memory_counted_once()
    {
        var vm = await Shown(Report);
        Assert.Equal("700.0 MB", vm.Total);
        Assert.Equal("300.0 MB private + 400.0 MB shared", vm.Split);
        Assert.True(vm.HasFiles);
        Assert.Equal("50.0 MB", vm.Files);
        Assert.False(vm.NotRunning);
        // The parts are the total once more, not a sum of its own.
        Assert.Equal(vm.Report!.TotalKb, vm.Report.Parts.Aggregate(0UL, (sum, part) => sum + part.SizeKb));
        Assert.Equal(new[] { "200.0 MB", "100.0 MB", "350.0 MB", "50.0 MB" }, vm.Parts.Select(part => part.Size));
    }

    [Fact]
    public async Task Nfr1_the_memory_page_says_when_shared_memory_could_not_be_counted()
    {
        var vm = await Shown("{\"breakdown\":{\"total_kb\":1024,\"private_kb\":1024,\"shared_kb\":null,\"parts\":[]}}");
        Assert.Equal("1.0 MB private, shared unknown", vm.Split);
        Assert.False(vm.HasFiles);
    }

    [Fact]
    public async Task Fr17_each_memory_row_says_what_it_is_and_what_it_is_for()
    {
        var vm = await Shown(Report);
        var apps = vm.Parts[0].Rows;
        Assert.Equal(new[] { "Maps", "Mail", "Google Play services" }, apps.Select(row => row.Label));
        Assert.Equal("Memory_Front · 2 processes", apps[0].Detail);
        Assert.Equal("Memory_Cached", apps[1].Detail);
        Assert.Equal("What Google apps need · 3 processes", apps[2].Detail);
        var system = vm.Parts[1].Rows;
        Assert.Equal("Android system", system[0].Label);
        Assert.Equal("Keeps apps running", system[0].Detail);
        // Nobody described it: its name in Android, never only a number.
        Assert.Equal("vendor.example.thing", system[1].Label);
    }

    [Fact]
    public async Task Fr17_a_part_shows_its_largest_rows_until_the_others_are_asked_for()
    {
        var vm = await Shown(Report);
        var apps = vm.Parts[0];
        Assert.True(apps.HasMore);
        Assert.Equal("1 more", apps.MoreText);
        Assert.False(vm.Parts[1].HasMore);
        var rows = apps.Rows;
        apps.Toggle();
        Assert.Same(rows, apps.Rows);
        Assert.Equal(4, rows.Count);
        Assert.Equal("Clock", rows[3].Label);
        Assert.Equal("Memory_Fewer", apps.MoreText);
        // A refresh leaves the part as the user set it.
        await vm.RefreshAsync();
        Assert.Equal(4, rows.Count);
        apps.Toggle();
        Assert.Equal(3, rows.Count);
    }

    [Fact]
    public async Task Fr17_an_app_on_the_memory_page_has_its_icon()
    {
        var png = Convert.ToBase64String(new byte[] { 1, 2, 3 });
        var cli = new FakeCli().Answer("memory --json", Report).Answer("apps list --if-running --json",
            $"{{\"running\":true,\"apps\":[{{\"package\":\"org.maps\",\"label\":\"Maps\",\"icon_png\":\"{png}\"}}]}}");
        var vm = new MemoryViewModel(new DsaService(cli), new AppsService(cli), new KeyText());
        await vm.RefreshAsync();
        Assert.Equal(new byte[] { 1, 2, 3 }, vm.Parts[0].Rows[0].Icon);
        Assert.True(vm.Parts[0].Rows[1].NoIcon);
        // The list is read again only for an app that was not asked for yet.
        await vm.RefreshAsync();
        Assert.Single(cli.Calls, call => call.StartsWith("apps list", StringComparison.Ordinal));
    }

    [Fact]
    public async Task Fr17_memory_page_shows_the_service_alone_while_android_is_not_running()
    {
        var vm = await Shown("{\"breakdown\":{\"total_kb\":10240,\"private_kb\":10240,\"shared_kb\":0,\"files_kb\":0,\"parts\":[" +
            Part("programs", 10240, Row("service", "DSA service", 10240, "Starts and stops Android")) + "]}}");
        Assert.True(vm.NotRunning, "the service runs for the whole PC; Android does not run");
        Assert.Equal(new[] { false, false, false, true }, vm.Parts.Select(part => part.IsShown));
        Assert.Equal("10.0 MB", vm.Total);
    }

    /// <summary>What core calls each thing it describes, from its own table: the word, the title and
    /// the description.</summary>
    private static List<(string about, string title, string text)> Described()
    {
        string? found = null;
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null && found is null; dir = dir.Parent)
        {
            string[] relative = { Path.Combine("host", "core"), Path.Combine("subsystems", "dsa", "host", "core") };
            found = relative.Select(r => Path.Combine(dir.FullName, r, "src", "memory", "breakdown.rs"))
                .FirstOrDefault(File.Exists);
        }
        Assert.True(found is not null, "breakdown.rs was not found above " + AppContext.BaseDirectory);
        var source = File.ReadAllText(found!);
        var table = source[source.IndexOf("= descriptions! {", StringComparison.Ordinal)..];
        table = table[..table.IndexOf("/// The description a row", StringComparison.Ordinal)];
        return Regex.Matches(table, "\"([a-z_]+)\",\\s*\"([^\"]*)\",\\s*\"([^\"]*)\";")
            .Select(m => (m.Groups[1].Value, m.Groups[2].Value, m.Groups[3].Value))
            .ToList();
    }

    [Theory]
    [MemberData(nameof(StringTables.Files), MemberType = typeof(StringTables))]
    public void Fr17_every_memory_row_has_a_name_and_a_description_in_every_language(string file)
    {
        var strings = StringTables.Load(file);
        var described = Described();
        Assert.Equal(30, described.Count);
        foreach (var (about, title, text) in described)
        {
            Assert.True(strings.TryGetValue($"MemoryRow_{about}", out var name) && name.Length > 0, $"{file}: {about} has no name");
            Assert.True(strings.TryGetValue($"MemoryRow_{about}_Text", out var says) && says.Length > 0, $"{file}: {about} has no description");
            if (file == "Strings.resx")
            {
                // dsa memory prints the same words.
                Assert.Equal(title, name);
                Assert.Equal(text, says);
            }
        }
    }
}
