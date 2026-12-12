namespace PiuLink.Host.Services;

internal static class StoreDistribution
{
    internal const string LocalConnectionMessage = "Microsoft Store 版请使用局域网或 Tailscale 地址手动连接。";
#if PIULINK_STORE
    internal static bool IsStore => true;

    internal static async Task<bool> HasLicenseAsync()
    {
        try
        {
            _ = Windows.ApplicationModel.Package.Current.Id;
            var license = await Windows.Services.Store.StoreContext.GetDefault().GetAppLicenseAsync();
            return license.IsActive && !license.IsTrial;
        }
        catch (Exception)
        {
            return false;
        }
    }
#else
    internal static bool IsStore => false;
#endif
}
