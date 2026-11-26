using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Foundation;

namespace CrossPaste.Windows;

/// <summary>
/// On-demand paste detail dialog invoked from the card context menu or <c>Ctrl+Y</c>.
/// </summary>
internal static class PasteDetailDialog
{
    public static async Task ShowAsync(
        XamlRoot xamlRoot,
        PasteDetailViewModel detail,
        LocaleStore localeStore,
        Action<long> onCopy,
        ElementTheme requestedTheme = ElementTheme.Default)
    {
        var stack = new StackPanel { Spacing = 10, MinWidth = 420 };

        var metaParts = new List<string> { localeStore.PasteKindTitle(detail.Kind) };
        if (!string.IsNullOrWhiteSpace(detail.SourceApp))
        {
            metaParts.Add(detail.SourceApp);
        }
        if (detail.SizeBytes > 0)
        {
            metaParts.Add(SearchWindowMetrics.FormatFileSize(detail.SizeBytes));
        }

        stack.Children.Add(new TextBlock
        {
            Text = string.Join(" · ", metaParts),
            FontSize = 12,
            Opacity = 0.7,
        });

        if (detail.Kind == PasteKind.Image && !string.IsNullOrWhiteSpace(detail.ImagePath) && File.Exists(detail.ImagePath))
        {
            try
            {
                stack.Children.Add(new Image
                {
                    Source = new BitmapImage(new Uri(detail.ImagePath)),
                    MaxHeight = 280,
                    Stretch = Microsoft.UI.Xaml.Media.Stretch.Uniform,
                });
            }
            catch
            {
                // Ignore image decode failures.
            }
        }
        else if (detail.Kind == PasteKind.Color && detail.ColorArgb is int argb)
        {
            stack.Children.Add(new Border
            {
                Height = 120,
                CornerRadius = new CornerRadius(8),
                Background = ThemeBrushHelper.BrushFromArgb(argb),
                Child = new TextBlock
                {
                    Text = ColorFormatting.ToHexString(argb),
                    FontSize = 24,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                    Foreground = ThemeBrushHelper.BrushFromArgb(SearchWindowMetrics.BestTextColorArgb(unchecked((uint)argb))),
                }
            });
        }
        else if (detail.FilePaths.Length > 0)
        {
            stack.Children.Add(new TextBox
            {
                Text = string.Join(Environment.NewLine, detail.FilePaths),
                IsReadOnly = true,
                AcceptsReturn = true,
                TextWrapping = TextWrapping.NoWrap,
                MaxHeight = 260,
            });
        }
        else
        {
            var body = detail.FullText ?? detail.Url ?? detail.Html ?? detail.Rtf ?? string.Empty;
            stack.Children.Add(new TextBox
            {
                Text = body,
                IsReadOnly = true,
                AcceptsReturn = true,
                TextWrapping = TextWrapping.Wrap,
                MaxHeight = 280,
            });
        }

        var hostElement = xamlRoot.Content as FrameworkElement;
        var dialog = new ContentDialog
        {
            XamlRoot = xamlRoot,
            Title = string.IsNullOrWhiteSpace(detail.Title)
                ? localeStore.PasteKindTitle(detail.Kind)
                : detail.Title,
            Content = stack,
            PrimaryButtonText = localeStore.T("copy"),
            CloseButtonText = localeStore.T("cancel"),
            DefaultButton = ContentDialogButton.Close,
            RequestedTheme = requestedTheme,
        };

        TypedEventHandler<FrameworkElement, object>? onActualThemeChanged = null;
        if (hostElement is not null)
        {
            onActualThemeChanged = (sender, _) => dialog.RequestedTheme = sender.ActualTheme;
            hostElement.ActualThemeChanged += onActualThemeChanged;
        }

        ContentDialogResult result;
        try
        {
            result = await dialog.ShowAsync();
        }
        finally
        {
            if (hostElement is not null && onActualThemeChanged is not null)
            {
                hostElement.ActualThemeChanged -= onActualThemeChanged;
            }
        }

        if (result == ContentDialogResult.Primary)
        {
            onCopy(detail.Id);
        }
    }
}
