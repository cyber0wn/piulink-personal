using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;

namespace PiuLink.Host;

public partial class SettingLabel : UserControl
{
    public static readonly DependencyProperty TitleProperty = DependencyProperty.Register(nameof(Title), typeof(string), typeof(SettingLabel));
    public static readonly DependencyProperty ExplanationProperty = DependencyProperty.Register(nameof(Explanation), typeof(string), typeof(SettingLabel));
    public string Title { get => (string)GetValue(TitleProperty); set => SetValue(TitleProperty, value); }
    public string Explanation { get => (string)GetValue(ExplanationProperty); set => SetValue(ExplanationProperty, value); }
    private Window? owner;

    public SettingLabel()
    {
        InitializeComponent();
        Unloaded += (_, _) => Flyout.IsOpen = false;
        IsVisibleChanged += (_, _) => { if (!IsVisible) Flyout.IsOpen = false; };
    }

    private void OpenHelp(object sender, RoutedEventArgs e) => Flyout.IsOpen = true;

    private void HelpOpened(object? sender, EventArgs e)
    {
        owner = Window.GetWindow(this);
        if (owner is null) return;
        owner.PreviewKeyDown += HandleKey;
        owner.Deactivated += Dismiss;
        owner.LocationChanged += Dismiss;
        owner.AddHandler(ScrollViewer.ScrollChangedEvent, new ScrollChangedEventHandler(Scrolled));
    }

    private void HandleKey(object sender, KeyEventArgs e)
    {
        if (e.Key != Key.Escape) return;
        Flyout.IsOpen = false;
        e.Handled = true;
    }

    private void Dismiss(object? sender, EventArgs e) => Flyout.IsOpen = false;
    private void Scrolled(object sender, ScrollChangedEventArgs e)
    {
        if (e.VerticalChange != 0 || e.HorizontalChange != 0) Flyout.IsOpen = false;
    }

    private void HelpClosed(object? sender, EventArgs e)
    {
        if (owner is null) return;
        owner.PreviewKeyDown -= HandleKey;
        owner.Deactivated -= Dismiss;
        owner.LocationChanged -= Dismiss;
        owner.RemoveHandler(ScrollViewer.ScrollChangedEvent, new ScrollChangedEventHandler(Scrolled));
        owner = null;
    }
}
