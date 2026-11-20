using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace CrossPaste.Windows;

/// <summary>
/// AOT-friendly, strongly-typed view item for <c>{x:Bind}</c> in the WinUI 3 history list.
/// </summary>
public sealed class PasteCardListItem
{
    public PasteCardListItem(PasteCardViewModel model)
    {
        Model = model;
        Id = model.Id;
        KindLabel = model.Kind.ToString().ToUpperInvariant();
        PrimaryText = string.IsNullOrWhiteSpace(model.Title) ? model.Preview : model.Title;
        SecondaryText = BuildMetadataLine(model);
        FavoriteVisibility = model.Favorite ? Visibility.Visible : Visibility.Collapsed;
        RemoteVisibility = model.IsRemote ? Visibility.Visible : Visibility.Collapsed;

        if (model.ColorArgb is int argb)
        {
            var c = ColorFormatting.FromArgbInt32(argb);
            ColorSwatchBrush = new SolidColorBrush(Color.FromArgb(c.A, c.R, c.G, c.B));
            ColorSwatchVisibility = Visibility.Visible;
        }
        else
        {
            ColorSwatchBrush = new SolidColorBrush(Color.FromArgb(0, 0, 0, 0));
            ColorSwatchVisibility = Visibility.Collapsed;
        }
    }

    public PasteCardViewModel Model { get; }
    public long Id { get; }
    public string KindLabel { get; }
    public string PrimaryText { get; }
    public string SecondaryText { get; }
    public Visibility FavoriteVisibility { get; }
    public Visibility RemoteVisibility { get; }
    public SolidColorBrush ColorSwatchBrush { get; }
    public Visibility ColorSwatchVisibility { get; }

    private static string BuildMetadataLine(PasteCardViewModel model)
    {
        var parts = new List<string>(3);
        if (!string.IsNullOrWhiteSpace(model.SourceApp))
        {
            parts.Add(model.SourceApp);
        }
        if (model.Kind == PasteKind.Color && model.ColorArgb is int argb)
        {
            parts.Add(ColorFormatting.ToHexString(argb));
        }
        if (model.FileCount is uint count && count > 0)
        {
            parts.Add(count == 1 ? "1 file" : $"{count} files");
        }
        parts.Add($"#{model.Id}");
        return string.Join(" · ", parts);
    }
}
