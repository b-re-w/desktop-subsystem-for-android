using System.Collections.ObjectModel;
using System.Globalization;
using System.Text.Json;
using Dsx.Settings.Core;

namespace Dsa.Settings.Core;

/// <summary>Runs a dsa command that works through several things and says how each goes.</summary>
public interface IGuideWork
{
    /// <summary>Gives each line dsa prints to <paramref name="line"/> as it comes, until dsa ends.
    /// Once <paramref name="stop"/> is canceled dsa is told so and ends by itself, with what it was
    /// doing put away; it is never killed.</summary>
    Task FollowAsync(IReadOnlyList<string> args, Action<string> line, CancellationToken stop);
}

/// <summary>The first setup: the recommended first choices, step by step. The last step sums up what
/// was chosen, and then all of it is done, with one start of Android for everything. It opens once
/// by itself after a new installation, can be left at any time, and is opened again from the
/// settings. Which steps there are, what each offers and in which order it is done is what
/// <c>dsa first-setup</c> says, and the words are here; the way through it is the guide's, which
/// every settings app shares.</summary>
public sealed class FirstSetup
{
    private readonly DsaService _service;
    private readonly IGuideWork _work;
    private readonly SharedText _text;
    private readonly List<KeyValuePair<string, GuideChoice>> _choices = new();

    private FirstSetup(DsaService service, IGuideWork work, ITextSource text)
    {
        _service = service;
        _work = work;
        _text = new SharedText(text);
    }

    public static string Title(ITextSource text) => text.Get("FirstSetup_Title");

    /// <summary>A guide from its start: reads what there is to choose now. Null when dsa names no
    /// steps.</summary>
    public static async Task<SetupGuide?> OpenAsync(DsaService service, IGuideWork work, ITextSource text)
    {
        var json = await service.FirstSetupAsync().ConfigureAwait(true);
        return new FirstSetup(service, work, text).Guide(json);
    }

    private SetupGuide? Guide(JsonElement json)
    {
        var steps = Each(json, "steps").Select(Step).ToList();
        return steps.Count == 0 ? null
            : new SetupGuide(_text, _text.Get("FirstSetup_Title"), steps, _text.Get("FirstSetup_Finish"),
                Array.Empty<GuideTask>, Leave)
            {
                FinishWithDownloads = _text.Get("FirstSetup_Go"),
                Asks = DownloadsAsync,
                InOneGo = CarryOutAsync,
            };
    }

    /// <summary>It was closed or put off: nothing else changes, and it does not open by itself
    /// again.</summary>
    private async void Leave()
    {
        try
        {
            await _service.CloseFirstSetupAsync().ConfigureAwait(true);
        }
        catch (DsaException)
        {
            // The service is away, so it opens once more the next time.
        }
    }

    private GuideStep Step(JsonElement json)
    {
        var (title, words) = Read(json, "id") switch
        {
            "google" => ("FirstSetup_Google", "FirstSetup_Google_Text"),
            "stores" => ("FirstSetup_Stores", "FirstSetup_Stores_Text"),
            "arm" => ("FirstSetup_Arm", "FirstSetup_Arm_Text"),
            "video" => ("FirstSetup_Video", "FirstSetup_Video_Text"),
            "computer" => ("FirstSetup_Computer", "FirstSetup_Computer_Text"),
            "check" => ("Guide_Check", "FirstSetup_Check_Text"),
            _ => ("FirstSetup_Welcome", "FirstSetup_Welcome_Text"),
        };
        var choices = Each(json, "choices").Select(Choice).ToList();
        return new GuideStep(_text.Get(title), _text.Get(words))
        {
            IsSingle = Is(json, "single"),
            Choices = choices,
            Check = () => choices.Any(choice => choice is { IsChosen: true, TakesFolder: true, Folder: null })
                ? _text.Get("FirstSetup_ArmFolder_Needed")
                : null,
        };
    }

    private GuideChoice Choice(JsonElement json)
    {
        var id = Read(json, "id") ?? "";
        var (title, words) = Words(id, Read(json, "name"));
        var unless = Read(json, "unless");
        var can = Read(json, "can");
        var choice = new GuideChoice(title, words)
        {
            IsRecommended = Is(json, "recommended"),
            RecommendedWhile = () => unless is null || ChoiceOf(unless) is not { IsChosen: true },
            IsChosen = Is(json, "chosen"),
            TakesFolder = Is(json, "needs_folder"),
            CanChange = can is null or "choose",
            Note = can switch
            {
                "installed" => _text.Get("AltStore_Installed"),
                "managed" => _text.Get("Managed_ByOrganization"),
                "rival" => _text.Get("FirstSetup_Rival"),
                "as-app" => _text.Get("FirstSetup_MicrogApp"),
                _ => "",
            },
        };
        _choices.Add(new KeyValuePair<string, GuideChoice>(id, choice));
        return choice;
    }

    private GuideChoice? ChoiceOf(string id) => _choices.FirstOrDefault(one => one.Key == id).Value;

    /// <summary>What a choice is called and what it says of itself. <paramref name="name"/> is the
    /// proper name of what it installs or uses.</summary>
    private (string Title, string Text) Words(string id, string? name) => id switch
    {
        "google-play" => (name ?? id, _text.Get("FirstSetup_GooglePlay_Text")),
        "microg" => (name ?? id, _text.Get("FirstSetup_Microg_Text")),
        "no-google" => (_text.Get("FirstSetup_NoGoogle"), _text.Get("FirstSetup_NoGoogle_Text")),
        "arm-default" => (name is null
            ? _text.Get("FirstSetup_ArmDefault")
            : string.Format(CultureInfo.CurrentCulture, _text.Get("FirstSetup_ArmDefault_Named"), name),
            _text.Get("FirstSetup_ArmDefault_Text")),
        "arm-google" => (_text.Get("FirstSetup_ArmGoogle"), _text.Get("FirstSetup_ArmGoogle_Text")),
        "arm-own" => (_text.Get("FirstSetup_ArmOwn"), _text.Get("FirstSetup_ArmOwn_Text")),
        "arm-off" => (_text.Get("FirstSetup_ArmOff"), _text.Get("FirstSetup_ArmOff_Text")),
        "widevine" => (_text.Get("FirstSetup_Widevine"), _text.Get("FirstSetup_Widevine_Text")),
        "start-at-sign-in" => (_text.Get("FirstSetup_StartAtSignIn"), _text.Get("FirstSetup_StartAtSignIn_Text")),
        _ when id.StartsWith("folder-", StringComparison.Ordinal) => (_text.Get("Folder_" + id.Substring("folder-".Length)), ""),
        _ => (name ?? id, _text.Get("FirstSetup_Store_" + id)),
    };

    /// <summary>What a task is called: the choice it carries out, or its own words.</summary>
    private string TitleOf(string id) => id switch
    {
        "computer" => _text.Get("FirstSetup_Computer"),
        "restart" => _text.Get("FirstSetup_Restart"),
        _ => ChoiceOf(id)?.Title ?? id,
    };

    /// <summary>The choices as <c>dsa first-setup</c> takes them.</summary>
    private List<string> Chosen()
    {
        var words = _choices.Where(one => one.Value.IsChosen).Select(one => one.Key).ToList();
        if (_choices.Select(one => one.Value).FirstOrDefault(choice => choice is { IsChosen: true, TakesFolder: true, Folder: not null }) is { } own)
        {
            words.Add("--arm-folder");
            words.Add(own.Folder!);
        }
        return words;
    }

    private async Task<GuideDownloads> DownloadsAsync()
    {
        try
        {
            var json = await _service.FirstSetupDownloadsAsync(Chosen()).ConfigureAwait(true);
            return new GuideDownloads(Each(json, "downloads").Select(one => new GuideDownload(_text, TitleOf(Read(one, "id") ?? ""),
                Read(one, "from") ?? "",
                one.TryGetProperty("size", out var size) && size.ValueKind == JsonValueKind.Number ? size.GetInt64() : null,
                Read(one, "terms_url") ?? "")).ToList());
        }
        catch (DsaException e)
        {
            return new GuideDownloads(Array.Empty<GuideDownload>(), Format.Problem(_text.Own, e));
        }
    }

    private async Task<GuideEnd> CarryOutAsync(ObservableCollection<GuideTask> tasks, CancellationToken stop)
    {
        var args = new List<string> { "first-setup", "apply" };
        args.AddRange(Chosen());
        // The last step showed whose terms apply, and the user went on.
        args.AddRange(new[] { "--cancel-with-input", "--yes", "--json" });
        var byId = new Dictionary<string, GuideTask>();
        // A dsa that ends without having said how it went leaves it to be tried again.
        var end = new GuideEnd(GuideEnding.SomeFailed);
        try
        {
            await _work.FollowAsync(args, line => end = Take(line, tasks, byId) ?? end, stop).ConfigureAwait(true);
        }
        catch (Exception e)
        {
            end = end with { Problem = Format.Problem(_text.Own, e) };
        }
        return end;
    }

    /// <summary>Reads one line of <c>dsa first-setup apply --json</c>; the last says how it ended.</summary>
    private GuideEnd? Take(string line, ObservableCollection<GuideTask> tasks, Dictionary<string, GuideTask> byId)
    {
        JsonElement json;
        try
        {
            using var document = JsonDocument.Parse(line);
            json = document.RootElement.Clone();
        }
        catch (JsonException)
        {
            return null;
        }
        if (json.ValueKind != JsonValueKind.Object)
        {
            return null;
        }
        foreach (var id in Each(json, "tasks").Select(task => task.GetString() ?? ""))
        {
            tasks.Add(byId[id] = new GuideTask(_text, TitleOf(id)));
        }
        if (json.TryGetProperty("finished", out _))
        {
            return new GuideEnd(Is(json, "canceled") ? GuideEnding.Stopped
                : json.TryGetProperty("failed", out var failed) && failed.ValueKind == JsonValueKind.Number && failed.GetInt32() > 0
                    ? GuideEnding.SomeFailed
                    : GuideEnding.Done);
        }
        if (Read(json, "task") is { } name && byId.TryGetValue(name, out var one))
        {
            switch (Read(json, "state"))
            {
                case "working":
                    one.To(GuideTaskState.Working);
                    if (json.TryGetProperty("percent", out var percent) && percent.ValueKind == JsonValueKind.Number)
                    {
                        one.Say(percent.GetInt32());
                    }
                    break;
                case "done":
                    one.To(GuideTaskState.Done);
                    break;
                case "failed":
                    one.To(GuideTaskState.Failed, Read(json, "problem") ?? "");
                    break;
                case "canceled":
                    one.To(GuideTaskState.Stopped);
                    break;
                case "not-needed":
                    tasks.Remove(one);
                    break;
            }
        }
        return null;
    }

    private static string? Read(JsonElement json, string name) =>
        json.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.String ? value.GetString() : null;

    private static bool Is(JsonElement json, string name) =>
        json.TryGetProperty(name, out var value) && value.ValueKind == JsonValueKind.True;

    private static IEnumerable<JsonElement> Each(JsonElement json, string name) =>
        json.TryGetProperty(name, out var list) && list.ValueKind == JsonValueKind.Array
            ? list.EnumerateArray()
            : Enumerable.Empty<JsonElement>();
}
