namespace Dsa.Setup
{
    using System;
    using System.IO;
    using System.Windows;
    using System.Windows.Automation;
    using System.Windows.Controls;
    using Dsx.Setup;

    /// <summary>The page behind Change: the program's folder, the folder of the Android images,
    /// settings and logs, and the folder of each user's Android data.</summary>
    public partial class FoldersPage : StackPanel, IOptionsPage
    {
        private readonly MainWindow window;
        private readonly DsaSubsystem subsystem;

        internal FoldersPage(MainWindow window, DsaSubsystem subsystem)
        {
            this.window = window;
            this.subsystem = subsystem;
            this.InitializeComponent();
            this.OptionsHeader.Text = Text.OptionsHeader;
            this.OptionsProgramLabel.Text = Text.OptionsProgramLabel;
            this.OptionsDataLabel.Text = Text.OptionsDataLabel;
            this.OptionsUserLabel.Text = Text.OptionsUserLabel;
            MainWindow.Show(this.OptionsNote, Text.OptionsDataNote);
            AutomationProperties.SetName(this.UserFolderBox, Text.OptionsUserLabel);
            AutomationProperties.SetName(this.ProgramFolderBox, Text.OptionsProgramLabel);
            AutomationProperties.SetName(this.DataFolderBox, Text.OptionsDataLabel);
            this.BrowseProgram.Content = Text.BrowseButton;
            this.BrowseData.Content = Text.BrowseButton;
            this.BrowseUser.Content = Text.BrowseButton;
            // The Browse buttons keep the words they show, which voice control users say; their
            // help says which folder each one picks.
            AutomationProperties.SetHelpText(this.BrowseProgram, Text.BrowseProgramTitle);
            AutomationProperties.SetHelpText(this.BrowseData, Text.BrowseDataTitle);
            AutomationProperties.SetHelpText(this.BrowseUser, Text.BrowseUserTitle);
        }

        UIElement IOptionsPage.Element => this;

        TextBox IOptionsPage.FirstField => this.ProgramFolderBox;

        void IOptionsPage.Open()
        {
            this.ProgramFolderBox.Text = this.subsystem.GetFolder(DsaSubsystem.InstallFolderVariable);
            this.DataFolderBox.Text = this.subsystem.GetFolder(DsaSubsystem.DataFolderVariable);
            this.UserFolderBox.Text = this.ShownUserFolder();
        }

        bool IOptionsPage.Accept()
        {
            var program = Clean(this.ProgramFolderBox.Text);
            var data = Clean(this.DataFolderBox.Text);
            var user = UserDataFolder.Normalize(this.UserFolderBox.Text);
            if (user == null)
            {
                MessageBox.Show(this.window, Text.OptionsInvalid, Text.Caption, MessageBoxButton.OK, MessageBoxImage.Warning);
                this.UserFolderBox.Focus();
                return false;
            }

            if (program == null || data == null)
            {
                MessageBox.Show(this.window, Text.OptionsInvalid, Text.Caption, MessageBoxButton.OK, MessageBoxImage.Warning);
                (program == null ? this.ProgramFolderBox : this.DataFolderBox).Focus();
                return false;
            }

            this.subsystem.SetFolder(DsaSubsystem.InstallFolderVariable, program);
            this.subsystem.SetFolder(DsaSubsystem.DataFolderVariable, data);
            this.subsystem.SetFolder(DsaSubsystem.UserDataFolderVariable, user);
            return true;
        }

        private void OnBrowseProgram(object sender, RoutedEventArgs e)
        {
            this.window.Pressed(sender);
            this.Browse(this.ProgramFolderBox, Text.BrowseProgramTitle);
        }

        private void OnBrowseData(object sender, RoutedEventArgs e)
        {
            this.window.Pressed(sender);
            this.Browse(this.DataFolderBox, Text.BrowseDataTitle);
        }

        private void OnBrowseUser(object sender, RoutedEventArgs e)
        {
            this.window.Pressed(sender);
            this.Browse(this.UserFolderBox, Text.BrowseUserTitle);
        }

        /// <summary>The folder for each user's data as chosen now, as an earlier installation
        /// recorded it, or the default.</summary>
        private string ShownUserFolder()
        {
            var chosen = this.subsystem.GetFolder(DsaSubsystem.UserDataFolderVariable);
            if (!string.IsNullOrWhiteSpace(chosen))
            {
                return chosen;
            }

            return UserDataFolder.Installed() ?? UserDataFolder.Default;
        }

        private void Browse(TextBox box, string title)
        {
            try
            {
                var folder = FolderPicker.Pick(this.window.Handle, title, box.Text);
                if (folder != null)
                {
                    box.Text = folder;
                }
            }
            catch (Exception ex)
            {
                MessageBox.Show(this.window, ex.Message, Text.Caption, MessageBoxButton.OK, MessageBoxImage.Error);
            }
        }

        /// <summary>A full local path without a trailing separator, or null.</summary>
        private static string Clean(string path)
        {
            try
            {
                path = (path ?? string.Empty).Trim().Trim('"');
                if (path.Length < 3 || !Path.IsPathRooted(path) || path.StartsWith(@"\\", StringComparison.Ordinal))
                {
                    return null;
                }

                path = Path.GetFullPath(path);
                return path.Length > 3 ? path.TrimEnd('\\') : path;
            }
            catch (Exception)
            {
                return null;
            }
        }
    }
}
