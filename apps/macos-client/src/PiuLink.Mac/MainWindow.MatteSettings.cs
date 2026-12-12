using System.Text.Json;
using Avalonia.Controls;
using Avalonia.Layout;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private sealed record MacAppearance(bool Transparent, bool ReducedMotion, string Theme = "light");
    private MacAppearance appearance = new(true, false, "light");

    private static string NormalizeMacTheme(string? raw) => raw?.Trim().ToLowerInvariant() switch
    {
        "dark" => "dark",
        "system" => "system",
        _ => "light",
    };
    private MacMatteWallpaper? macWallpaper;
    private string AppearancePath => Path.Combine(Path.GetDirectoryName(repository.FilePath)!, "matte-appearance.json");

    private void ReadMacAppearance()
    {
        try
        {
            if (File.Exists(AppearancePath))
            {
                var loaded = JsonSerializer.Deserialize<MacAppearance>(File.ReadAllText(AppearancePath));
                if (loaded != null) appearance = loaded with { Theme = NormalizeMacTheme(loaded.Theme) };
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or JsonException)
        {
            _ = LocalLog.WriteAsync("Could not load the Mac appearance preference.");
        }
        ApplyMacAppearance();
    }

    private void ApplyMacAppearance()
    {
        bool solid = !appearance.Transparent || MacPageMotion.ReduceTransparency();
        Classes.Set("matte-solid", solid);
        if (macWallpaper != null) macWallpaper.IsVisible = !solid;
        Classes.Set("matte-reduced-motion", appearance.ReducedMotion);
        SyncMacThemeVariant();
        RefreshWebMatte();
    }

    private void SaveMacAppearance(MacAppearance updated)
    {
        appearance = updated;
        ApplyMacAppearance();
        var path = AppearancePath;
        var temporary = path + "-" + Guid.NewGuid().ToString("N");
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            File.WriteAllText(temporary, JsonSerializer.Serialize(appearance));
            File.Move(temporary, path, overwrite: true);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            _ = LocalLog.WriteAsync("Could not save the Mac appearance preference.");
            status.Text = "外观设置未能保存。";
        }
        finally
        {
            try { File.Delete(temporary); }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException) { }
        }
    }

    private Control CreateMacApplicationSettings(Control diagnostics, Control updates)
    {
        var glass = new ToggleSwitch
        {
            Content = "雾面玻璃透明效果", IsChecked = appearance.Transparent
        };
        var motion = new ToggleSwitch
        {
            Content = "减少动态效果", IsChecked = appearance.ReducedMotion
        };
        glass.IsCheckedChanged += (_, _) => SaveMacAppearance(appearance with { Transparent = glass.IsChecked == true });
        motion.IsCheckedChanged += (_, _) => SaveMacAppearance(appearance with { ReducedMotion = motion.IsChecked == true });

        var stream = ClientButton("进入画面与输入", () => macClientRoutes["画面与输入"].IsChecked = true, primary: true);
        var devices = ClientButton("管理已保存设备", () => macClientRoutes["我的设备"].IsChecked = true);
        var open = ClientButton("关于 PiuLink", ShowCommunityAbout, primary: true);
        var community = new StackPanel { Spacing = 12, Children = { CreateCommunityStrip(), open } };
        var tabs = new TabControl
        {
            Classes = { "matte-settings" },
            TabStripPlacement = Dock.Top,
            Items =
            {
                new TabItem { Header = "串流", Content = ClientCard("串流与设备", Flow(stream, devices)) },
                new TabItem { Header = "外观", Content = ClientCard("雾面玻璃与动效", glass, motion) },
                new TabItem { Header = "诊断", Content = diagnostics },
            }
        };
        if (!IsAppStoreBuild) tabs.Items.Add(new TabItem { Header = "更新", Content = updates });
        tabs.Items.Add(new TabItem { Header = "社区", Content = ClientCard("开源与交流", community) });
        return tabs;
    }
}
