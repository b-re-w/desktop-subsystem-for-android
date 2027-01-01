using Dsx.Setup;
using Xunit;

namespace Dsx.Setup.Tests;

/// <summary>The files of the shared setup window, for what can be seen only in them: the window
/// is a .NET Framework app that these tests do not start.</summary>
internal static class SetupSource
{
    /// <summary>The path of <paramref name="file"/>, from the tests' folder upwards: they run from
    /// a build folder inside the repository.</summary>
    internal static string Find(string file)
    {
        for (var dir = new DirectoryInfo(AppContext.BaseDirectory); dir is not null; dir = dir.Parent)
        {
            var path = Path.Combine(dir.FullName, "apps", "setup", "window.mingw", file);
            if (File.Exists(path))
            {
                return path;
            }
        }
        throw new FileNotFoundException(file + " was not found above " + AppContext.BaseDirectory);
    }

    internal static string Read(string file) => File.ReadAllText(Find(file));

    public static IEnumerable<object[]> Languages() => UiLanguage.All.Select(l => new object[] { l.Tag });
}

/// <summary>The setup tests change the language setup's texts are read in, so they run one at a
/// time.</summary>
[CollectionDefinition(nameof(SetupLanguage), DisableParallelization = true)]
public sealed class SetupLanguage
{
}
