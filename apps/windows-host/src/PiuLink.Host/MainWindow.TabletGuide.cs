using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using PiuLink.Desktop;
using Button = System.Windows.Controls.Button;
using Orientation = System.Windows.Controls.Orientation;

namespace PiuLink.Host;

public partial class MainWindow
{
    private enum TabletStep { Off, Copy, Add, Open }
    private TabletStep _tabletStep;
    private readonly Border _guidePanel = new() { CornerRadius = new CornerRadius(12), Padding = new Thickness(16), Margin = new Thickness(0, 4, 0, 10) };
    private readonly TextBlock _guideTitle = new() { FontWeight = FontWeights.SemiBold, FontSize = 16 };
    private readonly TextBlock _guideHint = new() { Margin = new Thickness(0,6,0,6), TextWrapping = TextWrapping.Wrap };
    private readonly Button _guideNext = new(), _guideSkip = new(), _guideBack = new(), _guideEnd = new();
    private readonly Border _guideInviteTarget = new();

    private Border BuildTabletGuide()
    {
        var actions = new WrapPanel { Orientation = Orientation.Horizontal };
        foreach (var button in new[]{_guideNext, _guideSkip, _guideBack, _guideEnd}) {
            button.Margin = new Thickness(0,4,8,0);
            actions.Children.Add(button);
        }
        AutomationProperties.SetAutomationId(_guideNext, "TabletGuideNext");
        AutomationProperties.SetAutomationId(_guideSkip, "TabletGuideAlreadyPaired");
        AutomationProperties.SetAutomationId(_guideHint, "TabletGuideHint");
        AutomationProperties.SetLiveSetting(_guideHint, AutomationLiveSetting.Polite);
        _guidePanel.SetResourceReference(Border.BackgroundProperty, "NavigationActiveBrush");
        _guidePanel.Child = Stack(_guideTitle, _guideHint, actions);
        _guideNext.Click += (_,_) => SetTabletStep(TabletStep.Add);
        _guideSkip.Click += (_,_) => SetTabletStep(TabletStep.Open);
        _guideBack.Click += (_,_) => SetTabletStep(TabletStep.Copy);
        _guideEnd.Click += (_,_) => SetTabletStep(TabletStep.Off);
        InviteLinkFallback.IsVisibleChanged += (_,_) => { if (_tabletStep == TabletStep.Copy) RenderTabletStep(); };
        _guidePanel.IsVisibleChanged += (_,_) => { if (_guidePanel.IsVisible) RenderTabletStep(); };
        SetTabletStep(TabletStep.Off);
        return _guidePanel;
    }

    private void SetTabletStep(TabletStep step)
    {
        _tabletStep = step;
        _guidePanel.Visibility = step == TabletStep.Off ? Visibility.Collapsed : Visibility.Visible;
        RenderTabletStep();
        if (step == TabletStep.Off) return;
        Dispatcher.BeginInvoke(new Action(() => {
            if (!_guidePanel.IsVisible || _tabletStep != step) return;
            _guidePanel.BringIntoView();
        }));
    }

    private void RenderTabletStep()
    {
        _guideInviteTarget.BorderThickness = _tabletStep == TabletStep.Copy ? new Thickness(3,0,0,0) : new Thickness(0);
        _guideInviteTarget.Padding = _tabletStep == TabletStep.Copy ? new Thickness(9,0,0,0) : new Thickness(0);
        _guideInviteTarget.SetResourceReference(Border.BorderBrushProperty, "PrimaryBrush");
        var t = ConnectionGuideText.Current;
        _guideTitle.Text = _tabletStep == TabletStep.Open ? t.Receive : $"{(int)_tabletStep} / 2   {t.Receive}";
        _guideHint.Text = _tabletStep switch { TabletStep.Copy => t.Copy, TabletStep.Add => t.Add, TabletStep.Open => t.Open, _ => "" };
        _guideNext.Content = t.ManualCopy;
        _guideNext.Visibility = _tabletStep == TabletStep.Copy && InviteLinkFallback.IsVisible ? Visibility.Visible : Visibility.Collapsed;
        _guideSkip.Content = t.HasApps;
        _guideSkip.Visibility = _tabletStep == TabletStep.Add ? Visibility.Visible : Visibility.Collapsed;
        _guideBack.Content = t.Back;
        _guideBack.Visibility = _tabletStep == TabletStep.Add ? Visibility.Visible : Visibility.Collapsed;
        _guideEnd.Content = t.End;
    }
}
