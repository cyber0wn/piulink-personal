using System.Text.RegularExpressions;

namespace PiuLink.Client.Core.Networking;

public static class PresentationInvite
{
    public static Uri? Parse(string input)
    {
        if (input.Length > 2048 || !Uri.TryCreate(input, UriKind.Absolute, out var uri) ||
            uri.Scheme != Uri.UriSchemeHttps || uri.Host.Length == 0 || uri.UserInfo.Length != 0 ||
            uri.AbsolutePath != "/piulink/web" || uri.Query.Length != 0 ||
            !Regex.IsMatch(uri.Fragment, @"\A#[0-9a-f]{64}\.[0-9a-f]{64}\.present\z"))
            return null;
        return uri;
    }
}
