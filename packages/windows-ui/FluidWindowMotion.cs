using System;
using System.Windows;
using System.Windows.Media;
using System.Windows.Media.Animation;
using Point = System.Windows.Point;

namespace PiuLink.Desktop;

internal static class FluidWindowMotion
{
    private static readonly DependencyProperty MotionStateProperty =
        DependencyProperty.RegisterAttached(
            "MotionState",
            typeof(MotionState),
            typeof(FluidWindowMotion),
            new PropertyMetadata(null));

    private sealed class MotionState(ScaleTransform scale, TranslateTransform translate, Point origin)
    {
        public ScaleTransform Scale { get; } = scale;
        public TranslateTransform Translate { get; } = translate;
        public Point Origin { get; } = origin;
        public long LastPlayedTick { get; set; }
    }

    internal static void Attach(Window window, FrameworkElement rootCard) =>
        Attach(window, rootCard, new Point(0.5, 0.5));

    internal static void Attach(Window window, FrameworkElement rootCard, Point origin)
    {
        if (window is null || rootCard is null) return;

        var scale = new ScaleTransform(1.0, 1.0);
        var translate = new TranslateTransform(0.0, 0.0);
        var group = new TransformGroup();
        group.Children.Add(scale);
        group.Children.Add(translate);

        rootCard.RenderTransformOrigin = origin;
        rootCard.RenderTransform = group;
        rootCard.SetValue(MotionStateProperty, new MotionState(scale, translate, origin));

        window.Loaded += (_, _) => PlayEntrance(window, rootCard);
        window.ContentRendered += (_, _) =>
        {
            if (rootCard.GetValue(MotionStateProperty) is MotionState { LastPlayedTick: 0 })
            {
                PlayEntrance(window, rootCard);
            }
        };
    }

    internal static void Replay(Window window, FrameworkElement rootCard)
    {
        if (window is null || rootCard is null) return;
        if (rootCard.GetValue(MotionStateProperty) is MotionState state)
        {
            state.LastPlayedTick = 0;
        }
        PlayEntrance(window, rootCard);
    }

    private static void PlayEntrance(Window window, FrameworkElement rootCard)
    {
        if (rootCard.GetValue(MotionStateProperty) is not MotionState state) return;
        if (!ReferenceEquals(Window.GetWindow(rootCard), window))
        {
            Reset(rootCard, state);
            return;
        }

        var now = Environment.TickCount64;
        if (state.LastPlayedTick != 0 && now - state.LastPlayedTick < 120)
        {
            return;
        }

        if (!window.IsLoaded ||
            !window.IsVisible ||
            !SystemParameters.ClientAreaAnimation ||
            SystemParameters.HighContrast ||
            (RenderCapability.Tier >> 16) == 0)
        {
            Reset(rootCard, state);
            return;
        }

        state.LastPlayedTick = now;

        state.Scale.BeginAnimation(ScaleTransform.ScaleXProperty, null);
        state.Scale.BeginAnimation(ScaleTransform.ScaleYProperty, null);
        state.Translate.BeginAnimation(TranslateTransform.YProperty, null);
        rootCard.BeginAnimation(UIElement.OpacityProperty, null);

        rootCard.RenderTransformOrigin = state.Origin;
        state.Scale.ScaleX = 0.93;
        state.Scale.ScaleY = 0.93;
        state.Translate.Y = 12.0;
        rootCard.Opacity = 0.0;

        var duration = new Duration(TimeSpan.FromMilliseconds(220));
        var springEase = new BackEase { EasingMode = EasingMode.EaseOut, Amplitude = 0.22 };
        var quintEase = new QuinticEase { EasingMode = EasingMode.EaseOut };

        var scaleX = new DoubleAnimation(0.93, 1.0, duration) { EasingFunction = springEase };
        var scaleY = new DoubleAnimation(0.93, 1.0, duration) { EasingFunction = springEase };
        var slideY = new DoubleAnimation(12.0, 0.0, duration) { EasingFunction = quintEase };
        var fade = new DoubleAnimation(0.0, 1.0, duration) { EasingFunction = quintEase };

        var capturedTick = now;
        fade.Completed += (_, _) =>
        {
            if (state.LastPlayedTick == capturedTick)
            {
                Reset(rootCard, state);
            }
        };

        state.Scale.BeginAnimation(ScaleTransform.ScaleXProperty, scaleX);
        state.Scale.BeginAnimation(ScaleTransform.ScaleYProperty, scaleY);
        state.Translate.BeginAnimation(TranslateTransform.YProperty, slideY);
        rootCard.BeginAnimation(UIElement.OpacityProperty, fade);
    }

    private static void Reset(FrameworkElement rootCard, MotionState state)
    {
        state.Scale.BeginAnimation(ScaleTransform.ScaleXProperty, null);
        state.Scale.BeginAnimation(ScaleTransform.ScaleYProperty, null);
        state.Translate.BeginAnimation(TranslateTransform.YProperty, null);
        rootCard.BeginAnimation(UIElement.OpacityProperty, null);

        state.Scale.ScaleX = 1.0;
        state.Scale.ScaleY = 1.0;
        state.Translate.Y = 0.0;
        rootCard.Opacity = 1.0;
    }
}
