using System.Windows;
using System.Windows.Automation;
using PiuLink.Host.Services;

internal static class SessionInputStatusTests
{
    public static void Run()
    {
        // Degenerate / tiny hidden-textarea bounds (Electron, Chromium, WebView).
        Assert(SessionInputStatus.IsDegenerateEditorBounds(Rect.Empty), "Rect.Empty must be treated as degenerate.");
        Assert(SessionInputStatus.IsDegenerateEditorBounds(new Rect(0, 0, 0, 0)), "0x0 rect must be treated as degenerate.");
        Assert(SessionInputStatus.IsDegenerateEditorBounds(new Rect(10, 20, 1, 1)), "1x1 hidden textarea must be treated as degenerate.");
        Assert(SessionInputStatus.IsDegenerateEditorBounds(new Rect(10, 20, 9.9, 32)), "Width < 10 must be treated as degenerate.");
        Assert(SessionInputStatus.IsDegenerateEditorBounds(new Rect(10, 20, 240, 9.9)), "Height < 10 must be treated as degenerate.");
        Assert(SessionInputStatus.IsDegenerateEditorBounds(new Rect(0, 0, double.PositiveInfinity, 20)), "Infinite width must be treated as degenerate.");
        Assert(!SessionInputStatus.IsDegenerateEditorBounds(new Rect(10, 20, 10, 10)), "10x10 rect must not be treated as degenerate.");
        Assert(!SessionInputStatus.IsDegenerateEditorBounds(new Rect(100, 100, 320, 40)), "Normal editor rect must not be treated as degenerate.");

        // Pointer containment vs. degenerate bypass.
        var normal = new Rect(100, 200, 300, 40);
        Assert(SessionInputStatus.MatchesEditorBounds(normal, new Point(250, 220)), "Point inside normal editor bounds must match.");
        Assert(SessionInputStatus.MatchesEditorBounds(normal, new Point(100, 200)), "Point on normal editor origin must match.");
        Assert(!SessionInputStatus.MatchesEditorBounds(normal, new Point(50, 220)), "Point left of normal editor bounds must not match.");
        Assert(!SessionInputStatus.MatchesEditorBounds(normal, new Point(250, 260)), "Point below normal editor bounds must not match.");

        var farPointer = new Point(1200, 800);
        Assert(SessionInputStatus.MatchesEditorBounds(Rect.Empty, farPointer), "Empty bounds must not reject focused editable element.");
        Assert(SessionInputStatus.MatchesEditorBounds(new Rect(0, 0, 1, 1), farPointer), "1x1 hidden textarea bounds must not reject focused editable element.");
        Assert(SessionInputStatus.MatchesEditorBounds(new Rect(50, 50, 8, 24), farPointer), "Narrow <10px bounds must not reject focused editable element.");
        Assert(SessionInputStatus.MatchesEditorBounds(new Rect(50, 50, 200, 4), farPointer), "Short <10px bounds must not reject focused editable element.");

        // Control-type classification for editable targets and hit-test wrappers.
        Assert(SessionInputStatus.IsEditableControlType(ControlType.Edit), "Edit must be classified as editable.");
        Assert(SessionInputStatus.IsEditableControlType(ControlType.Document), "Document must be classified as editable.");
        Assert(SessionInputStatus.IsEditableControlType(ControlType.ComboBox), "ComboBox must be classified as editable.");
        Assert(!SessionInputStatus.IsEditableControlType(ControlType.Text), "Text must not be classified as editable.");
        Assert(!SessionInputStatus.IsEditableControlType(ControlType.Pane), "Pane must not be classified as editable.");
        Assert(!SessionInputStatus.IsEditableControlType(ControlType.Button), "Button must not be classified as editable.");
        Assert(!SessionInputStatus.IsEditableControlType(null), "Null control type must not be classified as editable.");

        Assert(SessionInputStatus.IsHitWrapperControlType(ControlType.Text), "Text must be traversable during hit-test.");
        Assert(SessionInputStatus.IsHitWrapperControlType(ControlType.Pane), "Pane must be traversable during hit-test.");
        Assert(!SessionInputStatus.IsHitWrapperControlType(ControlType.Button), "Button must stop hit-test traversal.");
        Assert(!SessionInputStatus.IsHitWrapperControlType(ControlType.Window), "Window must stop hit-test traversal.");
        Assert(!SessionInputStatus.IsHitWrapperControlType(null), "Null control type must stop hit-test traversal.");

        Console.WriteLine("PASS: SessionInputStatus degenerate bounds, pointer containment, and control-type classification.");
    }

    private static void Assert(bool condition, string message)
    {
        if (!condition) throw new Exception(message);
    }
}
