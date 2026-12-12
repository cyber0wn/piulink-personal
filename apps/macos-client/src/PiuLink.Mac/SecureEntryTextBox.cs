using Avalonia.Automation.Peers;
using Avalonia.Automation.Provider;
using Avalonia.Controls;

namespace PiuLink.Mac;

internal sealed class SecureEntryTextBox : TextBox
{
    protected override Type StyleKeyOverride => typeof(TextBox);

    protected override AutomationPeer OnCreateAutomationPeer() => new SecureEntryPeer(this);

    private sealed class SecureEntryPeer(SecureEntryTextBox owner) : ControlAutomationPeer(owner), IValueProvider
    {
        bool IValueProvider.IsReadOnly => owner.IsReadOnly;
        string? IValueProvider.Value => null;

        void IValueProvider.SetValue(string? value)
        {
            if (!owner.IsReadOnly && owner.IsEffectivelyEnabled) owner.Text = value;
        }

        protected override AutomationControlType GetAutomationControlTypeCore() => AutomationControlType.Edit;
        protected override string? GetPlaceholderTextCore() => owner.Watermark;
        protected override IReadOnlyList<AutomationPeer> GetChildrenCore() => [];
    }
}
