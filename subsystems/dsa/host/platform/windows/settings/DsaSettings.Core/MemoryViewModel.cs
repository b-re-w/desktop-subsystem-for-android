using System.Globalization;

namespace Dsa.Settings.Core;

/// <summary>One line of the memory page: what it is, what it is for, its size, and an app's
/// icon.</summary>
public sealed record MemoryRow(string Label, string Detail, string Size, byte[]? Icon = null);

/// <summary>A part of the memory on the page: its sum, its largest rows, and the others once the
/// user asks for them.</summary>
public sealed class MemoryPartView : ObservableObject
{
    /// <summary>How many rows show until the user asks for the others.</summary>
    public const int Largest = 3;

    private readonly ITextSource _text;
    private IReadOnlyList<MemoryRow> _all = Array.Empty<MemoryRow>();
    private bool _open;

    internal MemoryPartView(string part, ITextSource text)
    {
        Part = part;
        _text = text;
    }

    public string Part { get; }
    public string Title => _text.Get($"MemoryPart_{Part}");
    public string Size { get; private set; } = "";
    public bool IsApps => Part == "apps";
    public bool IsShown => _all.Count > 0;
    public bool HasMore => _all.Count > Largest;

    public string MoreText => _open
        ? _text.Get("Memory_Fewer")
        : string.Format(CultureInfo.CurrentCulture, _text.Get("Memory_More"), _all.Count - Largest);

    /// <summary>The rows that show, the same list for the page's life.</summary>
    public LiveRows Rows { get; } = new();

    /// <summary>Shows the other rows, or only the largest again.</summary>
    public void Toggle()
    {
        _open = !_open;
        Show();
    }

    internal void Update(ulong sizeKb, IReadOnlyList<MemoryRow> rows)
    {
        _all = rows;
        Size = Format.Size(sizeKb);
        Show();
    }

    private void Show()
    {
        Rows.Update(_open ? _all : _all.Take(Largest).ToList());
        ChangedAll();
    }
}

/// <summary>The Memory page: what Android and DSA hold of this PC's memory, each page once, by
/// app, by service of Android's, by what the kernel uses it for and by program.</summary>
public sealed class MemoryViewModel : ObservableObject
{
    private readonly DsaService _service;
    private readonly AppsService _apps;
    private readonly ITextSource _text;
    private MemoryReport? _report;
    private string? _error;

    /// <summary>The icon of each app on the page, null for one that has none. An app is asked for
    /// once, when it first shows.</summary>
    private readonly Dictionary<string, byte[]?> _icons = new();

    public MemoryViewModel(DsaService service, AppsService apps, ITextSource text)
    {
        _apps = apps;
        _service = service;
        _text = text;
        Parts = new[] { "apps", "system", "kernel", "programs" }
            .Select(part => new MemoryPartView(part, text))
            .ToList();
    }

    public MemoryReport? Report => _report;
    public string Error => _error ?? "";
    public bool HasError => _error is not null;

    public string Total => Format.Size(_report?.TotalKb ?? 0);

    /// <summary>What the total is made of: the part Task Manager shows, and the part it leaves
    /// out.</summary>
    public string Split => _report switch
    {
        null => "",
        { SharedKb: { } shared } => string.Format(CultureInfo.CurrentCulture, _text.Get("Memory_Split"),
            Format.Size(_report.PrivateKb), Format.Size(shared)),
        _ => string.Format(CultureInfo.CurrentCulture, _text.Get("Memory_SplitUnknown"),
            Format.Size(_report.PrivateKb)),
    };

    public bool HasFiles => _report is { FilesKb: > 0 };
    public string Files => Format.Size(_report?.FilesKb ?? 0);

    /// <summary>Whether the report says nothing of the user's Android runs: the service, which runs
    /// for the whole PC, does not count.</summary>
    public bool NotRunning => _report is { } report
        && report.Parts.SelectMany(part => part.Rows).All(row => row.About == "service");

    /// <summary>The parts, the same four for the page's life.</summary>
    public IReadOnlyList<MemoryPartView> Parts { get; }

    private MemoryRow Row(MemoryUse use)
    {
        // An app and a process nobody described have a name of their own.
        var described = use.About.Length > 0;
        var details = new List<string>();
        if (use.Presence.Length > 0)
        {
            details.Add(_text.Get(use.Presence switch
            {
                "front" => "Memory_Front",
                "background" => "Memory_Background",
                _ => "Memory_Cached",
            }));
        }
        if (described)
        {
            details.Add(Word($"MemoryRow_{use.About}_Text", use.Text));
        }
        if (use.Processes > 1)
        {
            details.Add(string.Format(CultureInfo.CurrentCulture, _text.Get("Memory_Processes"), use.Processes));
        }
        var icon = use.Package.Length > 0 && _icons.TryGetValue(use.Package, out var png) ? png : null;
        return new MemoryRow(described ? Word($"MemoryRow_{use.About}", use.Title) : use.Title,
            string.Join(" · ", details), Format.Size(use.SizeKb), icon);
    }

    /// <summary>The text of <paramref name="key"/>, or what dsa calls it for a thing this app does
    /// not know.</summary>
    private string Word(string key, string english)
    {
        var word = _text.Get(key);
        return word == key || word.Length == 0 ? english : word;
    }

    private readonly SingleFlight _refresh = new();
    private readonly SingleFlight _iconsRead = new();

    /// <summary>Asks for a new report, for the page's Refresh button. A refresh asked for while
    /// one runs joins the one that runs.</summary>
    public Task RefreshAsync() => _refresh.RunAsync(RefreshOnceAsync);

    /// <summary>Shows each report <c>dsa memory --watch</c> says through
    /// <paramref name="stream"/> until <paramref name="cancel"/> ends it, calling
    /// <paramref name="shown"/> after each (<see cref="MemoryWatch"/>). The page runs it while it
    /// is seen.</summary>
    public Task FollowAsync(ILogStream stream, Action shown, CancellationToken cancel) =>
        MemoryWatch.FollowAsync(stream, news =>
        {
            switch (news.Kind)
            {
                case MemoryNewsKind.Memory:
                    _report = news.Report;
                    _error = null;
                    break;
                case MemoryNewsKind.Error:
                    _error = Format.Problem(_text,
                        new DsaException(Problem.Refused, news.Reason ?? ""));
                    break;
                default:
                    _error = Format.Problem(_text,
                        new DsaException(Problem.ServiceUnreachable, news.Reason ?? ""));
                    break;
            }
            Show();
            shown();
            _ = _iconsRead.RunAsync(ReadIconsAsync);
        }, cancel);

    /// <summary>Lets go of the report, its rows and the icons, for a page that is left: the page
    /// asks for a new report each time it is shown. A refresh in progress keeps what it
    /// brings.</summary>
    public void Release()
    {
        if (_refresh.Running)
        {
            return;
        }
        _report = null;
        _error = null;
        _icons.Clear();
        Show();
    }

    private void Show()
    {
        foreach (var view in Parts)
        {
            var part = _report?.Parts.FirstOrDefault(part => part.Part == view.Part);
            view.Update(part?.SizeKb ?? 0,
                part?.Rows.Select(Row).ToList() ?? (IReadOnlyList<MemoryRow>)Array.Empty<MemoryRow>());
        }
        ChangedAll();
    }

    private async Task RefreshOnceAsync()
    {
        try
        {
            _report = await _service.MemoryAsync().ConfigureAwait(true);
            _error = null;
        }
        catch (Exception e)
        {
            _error = Format.Problem(_text, e);
        }
        Show();
        await _iconsRead.RunAsync(ReadIconsAsync).ConfigureAwait(true);
    }

    /// <summary>Reads the icons of the apps on the page that were not asked for yet, from the list
    /// the Apps page shows.</summary>
    private async Task ReadIconsAsync()
    {
        var missing = (_report?.Parts ?? Array.Empty<MemoryPart>())
            .SelectMany(part => part.Rows)
            .Select(row => row.Package)
            .Where(package => package.Length > 0 && !_icons.ContainsKey(package))
            .Distinct()
            .ToList();
        if (missing.Count == 0)
        {
            return;
        }
        foreach (var package in missing)
        {
            _icons[package] = null;
        }
        try
        {
            foreach (var app in (await _apps.ListIfRunningAsync().ConfigureAwait(true)).Apps)
            {
                // The page may have been left meanwhile, and then keeps none.
                if (app.IconPng.Length > 0 && _icons.ContainsKey(app.Package))
                {
                    _icons[app.Package] = app.IconPng;
                }
            }
        }
        catch (DsaException)
        {
            // The rows stand without their icons.
            return;
        }
        Show();
    }
}
