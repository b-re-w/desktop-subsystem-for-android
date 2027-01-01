using System.Collections.ObjectModel;
using System.Globalization;

namespace Dsx.Settings.Core;

/// <summary>The first settings of something, step by step: the last step sums up what was chosen, and then
/// all of it is done, one thing after the other. It opens once by itself, can be left at any time, and is
/// opened again from the settings. A settings app fills it with its own steps, and GuideWindow shows
/// it.</summary>
public sealed class SetupGuide : Shown
{
    private readonly ITextSource _text;
    private readonly IReadOnlyList<GuideStep> _all;
    private readonly Func<IReadOnlyList<GuideTask>> _tasks;
    private readonly string _finish;
    private readonly Action _left;
    private int _furthest;
    private bool _isLeft;
    private CancellationTokenSource? _stop;
    private GuideEnd? _end;

    /// <summary><paramref name="finish"/> is what the last button says, <paramref name="tasks"/> gives what
    /// is to be done by then, and <paramref name="left"/> hears once that the guide need not open by itself
    /// again.</summary>
    public SetupGuide(ITextSource text, string title, IReadOnlyList<GuideStep> steps, string finish,
        Func<IReadOnlyList<GuideTask>> tasks, Action left)
    {
        _text = text;
        _all = steps;
        _tasks = tasks;
        _finish = finish;
        _left = left;
        Title = title;
        Current = Steps[0];
        foreach (var step in steps)
        {
            step.PropertyChanged += (_, _) => Chosen();
        }
    }

    public string Title { get; }

    /// <summary>What is recommended can hang on what was chosen in any step, and a choice may have answered
    /// what was missing.</summary>
    private void Chosen()
    {
        foreach (var choice in Steps.SelectMany(step => step.Choices))
        {
            choice.Changed();
        }
        Problem = null;
        Changed();
    }

    /// <summary>The steps there are for what was chosen so far.</summary>
    public IReadOnlyList<GuideStep> Steps => _all.Where(step => step.IsNeeded()).ToList();
    public GuideStep Current { get; private set; }
    private int At => Steps.ToList().IndexOf(Current);
    public bool IsLast => At == Steps.Count - 1;

    /// <summary>The steps as the list beside them shows them. One that was not reached cannot be
    /// opened.</summary>
    public IReadOnlyList<Entry> Entries =>
        Steps.Select((step, at) => new Entry(step, step == Current, at <= _furthest && !HasBegun)).ToList();

    public sealed record Entry(GuideStep Step, bool IsCurrent, bool CanOpen)
    {
        public string Title => Step.Title;
    }

    /// <summary>What was chosen in each step before the last one.</summary>
    public IReadOnlyList<Line> Summary => IsLast && !HasBegun
        ? Steps.Take(At).Where(step => step.HasAnswer).Select(step => new Line(step.Title, step.Answer(_text))).ToList()
        : Array.Empty<Line>();

    public sealed record Line(string Title, string Value);

    /// <summary>Why the step cannot be left as it is, or null.</summary>
    public string? Problem { get; private set; }
    public bool HasProblem => Problem is not null;

    /// <summary>Says what would be downloaded for what was chosen. It is asked each time the last step opens;
    /// a guide without it downloads nothing that has to be named before.</summary>
    public Func<Task<GuideDownloads>>? Asks { get; init; }

    /// <summary>What the last step needs is being asked.</summary>
    public bool IsAsking { get; private set; }

    /// <summary>What is downloaded, from whom and how large, and whose terms apply; shown in the last step
    /// before anything is.</summary>
    public IReadOnlyList<GuideDownload> Downloads { get; private set; } = Array.Empty<GuideDownload>();
    public bool HasDownloads => IsLast && IsChoosing && Downloads.Count > 0;

    /// <summary>Going on accepts somebody's terms.</summary>
    public bool HasTerms => HasDownloads && Downloads.Any(download => download.HasTerms);
    public string DownloadsTitle => Asks is null ? "" : _text.Get("Guide_Downloads");
    public string TermsNotice => HasTerms ? _text.Get("Guide_Terms_Notice") : "";

    /// <summary>What the last button says while something is to be downloaded, where it says anything
    /// else then.</summary>
    public string? FinishWithDownloads { get; init; }

    /// <summary>Does all that was chosen in one go instead of task by task: it fills <see cref="Tasks"/>, says
    /// how each goes, and ends early once it is told to stop. It also sees to it that the guide does not open
    /// by itself again.</summary>
    public Func<ObservableCollection<GuideTask>, CancellationToken, Task<GuideEnd>>? InOneGo { get; init; }

    public ObservableCollection<GuideTask> Tasks { get; } = new();

    /// <summary>What was chosen is being done, or was.</summary>
    public bool HasBegun { get; private set; }
    public bool IsWorking { get; private set; }
    public bool IsStopping => IsWorking && _stop is { IsCancellationRequested: true };
    public bool IsDone => HasBegun && !IsWorking
        && (InOneGo is null ? Tasks.All(task => task.IsDone) : _end?.How == GuideEnding.Done);
    public bool HasFailed => HasBegun && !IsWorking && !IsDone;
    public bool IsChoosing => !HasBegun;

    /// <summary>How it ended, in a sentence. Empty until then, and where each task says it alone.</summary>
    public string Result => IsWorking ? "" : _end?.How switch
    {
        GuideEnding.Done => _text.Get("Guide_AllDone"),
        GuideEnding.SomeFailed => _text.Get("Guide_SomeFailed"),
        GuideEnding.Stopped => _text.Get("Guide_Stopped"),
        _ => "",
    };
    public bool HasResult => Result.Length > 0;
    public bool CanGoBack => IsChoosing && At > 0;
    public bool CanGoOn => !IsAsking && !IsWorking;
    public string NextText => HasFailed ? _text.Get("Guide_Retry")
        : !IsLast ? _text.Get("Guide_Next")
        : Downloads.Count > 0 && FinishWithDownloads is { } other ? other : _finish;
    public bool HasNext => IsChoosing || HasFailed;

    /// <summary>Leaving stops what is being done, and the guide stays to show how it ended.</summary>
    public bool CanStop => IsWorking && InOneGo is not null;
    public bool CanLeave => !IsStopping;
    public string LeaveText => _text.Get(
        IsStopping ? "Guide_Stopping" : CanStop ? "Cancel" : IsChoosing ? "Guide_Later" : "Guide_Close");

    /// <summary>What comes after it once all is done, or null.</summary>
    public Func<SetupGuide?>? Following { get; init; }

    public async Task OpenAsync(GuideStep step)
    {
        if (Entries.Any(entry => entry.Step == step && entry.CanOpen))
        {
            await ToAsync(step).ConfigureAwait(true);
        }
    }

    public async Task BackAsync()
    {
        if (CanGoBack)
        {
            await ToAsync(Steps[At - 1]).ConfigureAwait(true);
        }
    }

    private async Task ToAsync(GuideStep step)
    {
        Current = step;
        Problem = null;
        _furthest = Math.Max(_furthest, At);
        if (!IsLast || Asks is null)
        {
            Changed();
            return;
        }
        Downloads = Array.Empty<GuideDownload>();
        IsAsking = true;
        Changed();
        var answer = await Asks().ConfigureAwait(true);
        IsAsking = false;
        if (Current == step)
        {
            Downloads = answer.All;
            Problem = answer.Problem;
        }
        Changed();
    }

    /// <summary>Goes to the next step, or does what was chosen, or what of it failed.</summary>
    public async Task NextAsync()
    {
        if (!CanGoOn || IsDone)
        {
            return;
        }
        if (!HasBegun)
        {
            Problem = Current.Check();
            if (HasProblem)
            {
                Changed();
                return;
            }
            if (!IsLast)
            {
                await ToAsync(Steps[At + 1]).ConfigureAwait(true);
                return;
            }
            foreach (var task in _tasks())
            {
                Tasks.Add(task);
            }
            HasBegun = true;
            if (InOneGo is null)
            {
                Leave();
            }
            _isLeft = true;
        }
        Problem = null;
        IsWorking = true;
        if (InOneGo is not null)
        {
            await GoAsync(InOneGo).ConfigureAwait(true);
            return;
        }
        Changed();
        foreach (var task in Tasks.Where(task => !task.IsDone).ToList())
        {
            await task.RunAsync();
        }
        IsWorking = false;
        Changed();
    }

    private async Task GoAsync(Func<ObservableCollection<GuideTask>, CancellationToken, Task<GuideEnd>> work)
    {
        Tasks.Clear();
        _end = null;
        _stop = new CancellationTokenSource();
        Changed();
        _end = await work(Tasks, _stop.Token).ConfigureAwait(true);
        Problem = _end.Problem;
        IsWorking = false;
        _stop = null;
        Changed();
    }

    /// <summary>Stops what is done in one go. What is done already stays.</summary>
    public void Stop()
    {
        if (CanStop && !IsStopping)
        {
            _stop?.Cancel();
            Changed();
        }
    }

    /// <summary>The user closed it or went through it. What is done in one go stops, and tasks that are done
    /// one after the other go on.</summary>
    public void Leave()
    {
        Stop();
        if (!_isLeft)
        {
            _isLeft = true;
            _left();
        }
    }
}

/// <summary>How what was done in one go ended, and what there is to say of it, or null.</summary>
public sealed record GuideEnd(GuideEnding How, string? Problem = null);

public enum GuideEnding
{
    Done,
    SomeFailed,
    Stopped,
}

/// <summary>What would be downloaded, or why that is not known.</summary>
public sealed record GuideDownloads(IReadOnlyList<GuideDownload> All, string? Problem = null);

/// <summary>Something that is downloaded: from whom and how large, and whose terms apply.</summary>
public sealed class GuideDownload
{
    /// <summary><paramref name="size"/> is in bytes, or null where nobody knows it before;
    /// <paramref name="termsUrl"/> is empty where there are no terms to read.</summary>
    public GuideDownload(ITextSource text, string title, string from, long? size, string termsUrl = "")
    {
        Title = title;
        Detail = size is { } bytes
            ? string.Format(CultureInfo.CurrentCulture, text.Get("Guide_Download_Size"), from,
                Math.Max(1, bytes >> 20).ToString("N0", CultureInfo.CurrentCulture))
            : string.Format(CultureInfo.CurrentCulture, text.Get("Guide_Download"), from);
        TermsUrl = termsUrl.StartsWith("https://", StringComparison.OrdinalIgnoreCase) ? termsUrl : "";
        TermsText = HasTerms ? text.Get("Guide_Terms") : "";
        TermsName = HasTerms ? AccessibleText.ItemName(text, TermsText, title) : "";
    }

    public string Title { get; }
    public string Detail { get; }
    public string TermsUrl { get; }
    public bool HasTerms => TermsUrl.Length > 0;
    public string TermsText { get; }

    /// <summary>What a screen reader says of the link to the terms.</summary>
    public string TermsName { get; }
}

/// <summary>A step of a guide: what it is about, and what is chosen or typed there.</summary>
public sealed class GuideStep : Shown
{
    public GuideStep(string title, string text)
    {
        Title = title;
        Text = text;
    }

    public string Title { get; }
    public string Text { get; }

    /// <summary>Something to know before anything is answered, or an empty text.</summary>
    public string Note { get; set; } = "";
    public bool HasNote => Note.Length > 0;

    /// <summary>Whether what was chosen before leaves anything to be asked here.</summary>
    public Func<bool> IsNeeded { get; init; } = () => true;

    /// <summary>Boxes that stand for things and how they belong together, row by row.</summary>
    public IReadOnlyList<GuideBoxes> Picture { get; init; } = Array.Empty<GuideBoxes>();

    /// <summary>One of the choices is chosen, and not any number of them.</summary>
    public bool IsSingle { get; init; }
    public IReadOnlyList<GuideChoice> Choices { get; init; } = Array.Empty<GuideChoice>();
    public IReadOnlyList<GuideField> Fields { get; init; } = Array.Empty<GuideField>();

    /// <summary>Why it cannot be left as it is, or null.</summary>
    public Func<string?> Check { get; init; } = () => null;

    public IEnumerable<GuideChoice> Chosen => Choices.Where(choice => choice.IsChosen);
    public bool HasAnswer => Choices.Count > 0 || Fields.Count > 0;

    /// <summary>What was chosen here, in a line.</summary>
    public string Answer(ITextSource text)
    {
        var all = Chosen.Select(choice => choice.Folder ?? choice.Title)
            .Concat(Fields.Where(field => !field.IsSecret).Select(field => field.Value.Trim())).ToList();
        return all.Count == 0
            ? text.Get("Guide_None")
            : string.Join(CultureInfo.CurrentUICulture.TextInfo.ListSeparator + " ", all);
    }

    public void Choose(GuideChoice choice, bool on)
    {
        if (!choice.CanChange)
        {
            return;
        }
        foreach (var other in Choices.Where(other => IsSingle && other != choice))
        {
            other.IsChosen = false;
        }
        choice.IsChosen = on || IsSingle;
        Changed();
    }
}

/// <summary>Boxes beside each other. Those of the next row reach over all of these.</summary>
public sealed record GuideBoxes(params string[] Names);

/// <summary>Something that is chosen or not.</summary>
public sealed class GuideChoice : Shown
{
    private readonly bool _isRecommended;
    private bool _isChosen;

    public GuideChoice(string title, string text = "")
    {
        Title = title;
        Text = text;
    }

    public string Title { get; }
    public string Text { get; }
    public bool HasText => Text.Length > 0;

    public bool IsRecommended
    {
        get => _isRecommended && RecommendedWhile();
        init => _isRecommended = value;
    }

    /// <summary>Whether what was chosen elsewhere leaves it recommended.</summary>
    public Func<bool> RecommendedWhile { get; init; } = () => true;

    /// <summary>It can be chosen or left here. <see cref="Note"/> says why not.</summary>
    public bool CanChange { get; init; } = true;
    public string Note { get; init; } = "";
    public bool HasNote => Note.Length > 0;

    public bool IsChosen
    {
        get => _isChosen;
        set
        {
            if (_isChosen != value)
            {
                _isChosen = value;
                Changed();
            }
        }
    }

    /// <summary>The user is asked for a folder when it is chosen.</summary>
    public bool TakesFolder { get; init; }

    /// <summary>The folder that the user named, or null.</summary>
    public string? Folder { get; private set; }
    public bool HasFolder => Folder is not null;

    public void Take(string folder)
    {
        Folder = folder;
        Changed();
    }
}

/// <summary>Something that is typed. What is typed as a secret is shown nowhere.</summary>
public sealed class GuideField
{
    public GuideField(string title, bool isSecret, string value = "")
    {
        Title = title;
        IsSecret = isSecret;
        Value = value;
    }

    public string Title { get; }
    public bool IsSecret { get; }
    public bool IsPlain => !IsSecret;
    public string Value { get; set; }
}

public enum GuideTaskState
{
    Waiting,
    Working,
    Done,
    Failed,
    Stopped,
}

/// <summary>Something that is done once all was chosen.</summary>
public sealed class GuideTask : Shown
{
    private readonly ITextSource _text;
    private readonly Func<GuideTask, Task<string?>>? _work;
    private string _problem = "";

    /// <summary><paramref name="work"/> gives why it was not done, or null.</summary>
    public GuideTask(ITextSource text, string title, Func<GuideTask, Task<string?>> work)
        : this(text, title) => _work = work;

    /// <summary>One of the tasks that are done in one go, which says how it went (<see cref="To"/>).</summary>
    public GuideTask(ITextSource text, string title)
    {
        _text = text;
        Title = title;
    }

    public string Title { get; }

    /// <summary>What has to be done before, or null.</summary>
    public GuideTask? Needs { get; init; }
    public GuideTaskState State { get; private set; }
    public bool IsWorking => State == GuideTaskState.Working;
    public bool IsDone => State == GuideTaskState.Done;
    public bool HasFailed => State == GuideTaskState.Failed;

    /// <summary>What it says of how far it is, beside that it works.</summary>
    public string Detail { get; private set; } = "";

    public string StateText => State switch
    {
        GuideTaskState.Waiting => _text.Get("Guide_Waiting"),
        GuideTaskState.Working => Detail.Length > 0 ? Detail : _text.Get("Guide_Working"),
        GuideTaskState.Done => _text.Get("Guide_Done"),
        GuideTaskState.Stopped => _text.Get("Guide_Task_Stopped"),
        _ => AccessibleText.Notice(_text, _text.Get("Guide_Failed"), _problem),
    };

    public void Say(string detail)
    {
        Detail = detail;
        Changed();
    }

    /// <summary>How far it is, where that is known.</summary>
    public void Say(int percent) =>
        Say(string.Format(CultureInfo.CurrentCulture, _text.Get("Guide_Working_Percent"), percent));

    /// <summary><paramref name="problem"/> is why it failed.</summary>
    public void To(GuideTaskState state, string problem = "")
    {
        State = state;
        Detail = "";
        _problem = problem;
        Changed();
    }

    internal async Task RunAsync()
    {
        if (_work is null || Needs is { IsDone: false })
        {
            // It waits: the one that failed says why.
            return;
        }
        To(GuideTaskState.Working);
        var why = await _work(this);
        To(why is null ? GuideTaskState.Done : GuideTaskState.Failed, why ?? "");
    }
}
