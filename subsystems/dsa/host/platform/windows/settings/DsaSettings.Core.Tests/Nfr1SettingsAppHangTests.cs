using System.Collections.Specialized;
using System.ComponentModel;
using Xunit;

namespace Dsa.Settings.Core.Tests;

/// <summary>The settings app hung the desktop with its Memory page open: every refresh handed
/// the page new row lists, the window rebuilt every row's controls, and with a UI Automation
/// client attached (Task Manager, a screen reader) it raised an automation event for each
/// rebuilt control through the system's window event hooks, which every other window waits
/// on. Refreshes that came while one ran piled up behind it. These tests hold the fixes: the
/// rows stay the same objects, refreshes do not overlap, and window changes queue at most one
/// trim.</summary>
public class Nfr1SettingsAppHangTests
{
    private static string Report(ulong kernelKb, int services)
    {
        var rows = string.Join(",", Enumerable.Range(0, services)
            .Select(i => $"{{\"about\":\"\",\"title\":\"p{i}\",\"pids\":[{100 + i}],\"size_kb\":{1024 * (10 - i)}}}"));
        return "{\"breakdown\":{\"total_kb\":2097152,\"private_kb\":1048576,\"shared_kb\":1048576,\"parts\":[" +
            "{\"part\":\"system\",\"size_kb\":51200,\"rows\":[" + rows + "]}," +
            "{\"part\":\"kernel\",\"size_kb\":" + kernelKb + ",\"rows\":[" +
            "{\"about\":\"shared_memory\",\"title\":\"Shared\",\"pids\":[],\"size_kb\":" + kernelKb + "}]}]}}";
    }

    [Fact]
    public async Task Nfr1_memory_page_keeps_its_rows_across_refreshes()
    {
        var cli = new FakeCli().Answer("memory --json", Report(921600, 3));
        var vm = new MemoryViewModel(new DsaService(cli), new AppsService(cli), new KeyText());
        await vm.RefreshAsync();
        var parts = vm.Parts;
        var kernel = vm.Parts[2].Rows;
        var system = vm.Parts[1].Rows;
        var kernelRow = kernel[0];
        var systemRows = system.ToList();
        var reset = 0;
        var replaced = 0;
        NotifyCollectionChangedEventHandler count = (_, e) =>
        {
            if (e.Action == NotifyCollectionChangedAction.Reset)
            {
                reset++;
            }
            if (e.Action == NotifyCollectionChangedAction.Replace)
            {
                replaced++;
            }
        };
        ((INotifyCollectionChanged)kernel).CollectionChanged += count;
        ((INotifyCollectionChanged)system).CollectionChanged += count;
        var told = new List<string?>();
        kernelRow.PropertyChanged += (_, e) => told.Add(e.PropertyName);

        // What programs share grows by 100 MiB: one size changes, nothing else.
        cli.Answer("memory --json", Report(1024000, 3));
        await vm.RefreshAsync();

        Assert.Same(parts, vm.Parts);
        Assert.Same(kernel, vm.Parts[2].Rows);
        Assert.Same(system, vm.Parts[1].Rows);
        Assert.Same(kernelRow, kernel[0]);
        Assert.Equal(systemRows, system.ToList());
        Assert.Equal(0, reset);
        Assert.Equal(0, replaced);
        Assert.Equal(new[] { nameof(LiveRow.Size) }, told);
        Assert.Equal("1000.0 MB", kernelRow.Size);

        // Two processes more and then fewer: rows come and go at the end, the rest stay.
        vm.Parts[1].Toggle();
        var first = system[0];
        cli.Answer("memory --json", Report(1024000, 5));
        await vm.RefreshAsync();
        Assert.Equal(5, system.Count);
        Assert.Same(first, system[0]);
        cli.Answer("memory --json", Report(1024000, 1));
        await vm.RefreshAsync();
        Assert.Single(system);
        Assert.Same(first, system[0]);
    }

    /// <summary>Answers <c>memory --json</c> only when the test lets it, counting the calls.</summary>
    private sealed class HeldCli : IDsaCli
    {
        public TaskCompletionSource<CliResult> Answer { get; private set; } = new();
        public int Calls { get; private set; }

        public Task<CliResult> RunAsync(IReadOnlyList<string> args, CancellationToken cancel = default)
        {
            Calls++;
            return Answer.Task;
        }

        public void Release(string json)
        {
            var answer = Answer;
            Answer = new TaskCompletionSource<CliResult>();
            answer.SetResult(new CliResult(0, json, ""));
        }
    }

    [Fact]
    public async Task Nfr1_a_memory_refresh_asked_for_while_one_runs_joins_it()
    {
        var cli = new HeldCli();
        var vm = new MemoryViewModel(new DsaService(cli), new AppsService(cli), new KeyText());
        // The page's first showing, its timer and its Refresh button, all before the answer.
        var refreshes = Enumerable.Range(0, 24).Select(_ => vm.RefreshAsync()).ToList();
        Assert.Equal(1, cli.Calls);
        cli.Release(Report(921600, 2));
        await Task.WhenAll(refreshes);
        Assert.Equal(2, vm.Parts[1].Rows.Count);
        // Once it is done, the next refresh asks again.
        var next = vm.RefreshAsync();
        Assert.Equal(2, cli.Calls);
        cli.Release(Report(921600, 2));
        await next;
    }

    [Fact]
    public async Task Nfr1_single_flight_runs_one_poll_at_a_time()
    {
        var flight = new SingleFlight();
        var runs = 0;
        var held = new TaskCompletionSource<bool>();
        Task Poll()
        {
            runs++;
            return held.Task;
        }
        var first = flight.RunAsync(Poll);
        Assert.True(flight.Running);
        Assert.Same(first, flight.RunAsync(Poll));
        Assert.Equal(1, runs);
        held.SetResult(true);
        await first;
        Assert.False(flight.Running);
        held = new TaskCompletionSource<bool>();
        _ = flight.RunAsync(Poll);
        Assert.Equal(2, runs);
        held.SetResult(true);
    }

    [Fact]
    public void Nfr1_window_changes_queue_at_most_one_memory_trim()
    {
        var queue = new TrimQueue();
        Assert.True(queue.Request(WindowChange.PageLeft));
        // A burst of changes while that one waits folds into it.
        Assert.False(queue.Request(WindowChange.Minimized));
        Assert.False(queue.Request(WindowChange.Hidden));
        Assert.False(queue.Request(WindowChange.PageLeft));
        Assert.Equal(new MemoryTrim(true, true), queue.Take());
        // A change that asks for nothing queues nothing.
        Assert.False(queue.Request(WindowChange.Restored));
        Assert.Equal(new MemoryTrim(false, false), queue.Take());
        Assert.True(queue.Request(WindowChange.PageLeft));
        Assert.Equal(new MemoryTrim(true, false), queue.Take());
    }

    [Fact]
    public void Fr17_page_margins_change_only_at_the_wide_breakpoint()
    {
        Assert.Equal(36, Dsx.Settings.Core.PageMargins.Side(640));
        Assert.Equal(36, Dsx.Settings.Core.PageMargins.Side(1007.9));
        Assert.Equal(56, Dsx.Settings.Core.PageMargins.Side(1008));
        Assert.Equal(56, Dsx.Settings.Core.PageMargins.Side(1600));
    }

    [Fact]
    public async Task Nfr1_the_memory_page_lets_go_of_its_report_when_left()
    {
        var cli = new FakeCli().Answer("memory --json", Report(921600, 3));
        var vm = new MemoryViewModel(new DsaService(cli), new AppsService(cli), new KeyText());
        await vm.RefreshAsync();
        var rows = vm.Parts[1].Rows;
        vm.Release();
        Assert.Null(vm.Report);
        Assert.All(vm.Parts, part => Assert.Empty(part.Rows));
        await vm.RefreshAsync();
        Assert.Same(rows, vm.Parts[1].Rows);
        Assert.Equal(3, rows.Count);
    }

    [Fact]
    public void Nfr1_pages_with_lists_let_go_of_them_when_left_and_the_app_ends_with_its_window()
    {
        foreach (var page in new[] { "AppsPage.xaml.cs", "BackgroundPage.xaml.cs", "MemoryPage.xaml.cs", "LogsPage.xaml.cs" })
        {
            var code = File.ReadAllText(SettingsSources.File("DsaSettings", "Pages", page));
            Assert.Matches(@"Unloaded \+= \(_, _\) =>\s*(\{[^}]*)?ViewModel\.Release\(\)", code);
        }
        var app = File.ReadAllText(SettingsSources.File("DsaSettings", "App.xaml"));
        Assert.Contains("ShutdownMode=\"OnLastWindowClose\"", app);
    }

    [Fact]
    public void Nfr3_pages_follow_the_status_watch_and_let_news_pass_while_their_last_run_goes()
    {
        var pages = Path.Combine(SettingsSources.Dir("DsaSettings", "Pages"));
        foreach (var file in Directory.GetFiles(pages, "*.xaml.cs"))
        {
            var code = File.ReadAllText(file);
            // No page asks on a timer: the only timer left is the deadline of an update of
            // DSA whose service has not come back.
            Assert.DoesNotContain("PollingTimers", code);
            Assert.DoesNotMatch(@"Interval = TimeSpan\.From(Milli)?Seconds", code);
        }
        // The memory page follows its own report as it changes instead (LivePage, which
        // LiveFollowTests checks).
        foreach (var page in new[] { "GeneralPage.xaml.cs", "NetworkPage.xaml.cs", "UpdatesPage.xaml.cs" })
        {
            Assert.Contains("StatusFollow.Attach(this", File.ReadAllText(SettingsSources.File("DsaSettings", "Pages", page)));
        }
        var follow = File.ReadAllText(SettingsSources.File("DsaSettings", "StatusFollow.cs"));
        Assert.Contains("if (!flight.Running)", follow);
        var window = File.ReadAllText(SettingsSources.Shared("WindowLook.cs"));
        Assert.Contains("if (side != before)", window);
        var trim = File.ReadAllText(SettingsSources.Shared("WorkingSetTrim.cs"));
        Assert.Contains("if (Queue.Request(change))", trim);
    }
}

/// <summary>Finds the settings apps' sources from the test's output folder.</summary>
internal static class SettingsSources
{
    public static string File(params string[] parts) => Find(Path.Combine(parts), System.IO.File.Exists);

    public static string Dir(params string[] parts) => Find(Path.Combine(parts), Directory.Exists);

    /// <summary>A file of the window that the settings apps of every subsystem share.</summary>
    public static string Shared(params string[] parts)
    {
        var inRepository = Path.Combine("apps", "settings", "common", "window.mingw", Path.Combine(parts));
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            if (System.IO.File.Exists(Path.Combine(dir.FullName, inRepository)))
            {
                return Path.Combine(dir.FullName, inRepository);
            }
        }
        throw new FileNotFoundException(inRepository);
    }

    /// <summary>How that window looks: the styles, and the templates of its navigation pane.</summary>
    public static System.Xml.Linq.XDocument Theme() => System.Xml.Linq.XDocument.Load(Shared("Theme.xaml"));

    /// <summary>The XAML of that window, which the app compiles in as its own.</summary>
    public static IEnumerable<string> SharedXaml() =>
        Directory.EnumerateFiles(Path.GetDirectoryName(Shared("Theme.xaml"))!, "*.xaml");

    private static string Find(string inSettings, Func<string, bool> exists)
    {
        string[] relative = { inSettings, Path.Combine("host", "platform", "windows", "settings", inSettings) };
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            var found = relative.Select(r => Path.Combine(dir.FullName, r)).FirstOrDefault(exists);
            if (found is not null)
            {
                return found;
            }
        }
        throw new FileNotFoundException(inSettings);
    }
}
