using CrossPaste.Core;
using Microsoft.UI.Xaml;

namespace CrossPaste.Windows;

public partial class App : Application
{
    private MainWindow? _mainWindow;
    private LaunchOptions _launchOptions = new(StartMinimized: false);

    public App()
    {
        InitializeComponent();
        AppDomain.CurrentDomain.ProcessExit += OnProcessExit;
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        var cliArgs = Environment.GetCommandLineArgs().Skip(1);
        _launchOptions = LaunchOptions.Parse(cliArgs);

        _mainWindow = new MainWindow(_launchOptions);
        _mainWindow.InitializeHost();

        if (!_launchOptions.StartMinimized)
        {
            _mainWindow.ShowPanel();
        }
    }

    private void OnProcessExit(object? sender, EventArgs e)
    {
        _mainWindow?.ShutdownHostSynchronously();
    }
}
