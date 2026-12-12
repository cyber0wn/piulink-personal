using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Platform.Storage;

namespace PiuLink.Mac;

public sealed partial class MainWindow
{
    private int matteDialogDepth;
    private IEffect? originalMatteOwnerEffect;

    private static readonly (string Label, string Url)[] CommunityLinks =
    [
        ("GitHub 开源主页", "https://github.com/ATIpiu/PiuLink-Community"),
        ("QQ 交流与反馈", "https://blog.atipiu.org/community/"),
        ("提交 GitHub Issue", "https://github.com/ATIpiu/PiuLink-Community/issues/new/choose"),
        ("个人博客", "https://blog.atipiu.org/"),
        ("哔哩哔哩", "https://space.bilibili.com/113593166"),
        ("小红书", "https://www.xiaohongshu.com/user/profile/63610722000000001f01b8ac"),
        ("抖音", "https://www.douyin.com/user/MS4wLjABAAAAd4xTU3Y2zf-oWyxOcxvolhVusGsPYqmAVfRIlDwt38hJ6WEefz0eEJCE34MAHEtr"),
    ];

    private Button CreateAboutButton(string product = "PiuLink", bool includeTag = true)
    {
        var button = ClientButton("关于 " + product, () => ShowCommunityAbout(product));
        button.Classes.Add("community-pill");
        var label = new StackPanel
        {
            Orientation = Orientation.Horizontal, Spacing = 8,
            Children =
            {
                WorkspaceMarkIcon(18),
                new TextBlock { Text = product, FontWeight = FontWeight.SemiBold }
            }
        };
        if (includeTag) label.Children.Add(new TextBlock { Text = "开源 · 关于", Classes = { "client-label" } });
        button.Content = label;
        AutomationProperties.SetName(button, $"关于 {product} · 开源与交流");
        return button;
    }

    private Control CreateCommunityStrip()
    {
        var links = new WrapPanel { ItemSpacing = 6, LineSpacing = 6 };
        foreach (var (label, url) in new[]
        {
            ("GitHub", CommunityLinks[0].Url), ("QQ 交流", CommunityLinks[1].Url),
            ("哔哩哔哩", CommunityLinks[4].Url)
        })
            links.Children.Add(CreateExternalLink(label, url));
        var about = ClientButton("博客与社媒", ShowCommunityAbout);
        about.Classes.Add("community-pill");
        links.Children.Add(about);
        var exportSkill = Action("导出诊断 Skill", ExportDiagnoseSkillAsync);
        exportSkill.Classes.Add("community-pill");
        ToolTip.SetTip(exportSkill, "导出便携式 AI 诊断 Skill 包 (piulink-diagnose-skill.zip)");
        links.Children.Add(exportSkill);
        return links;
    }

    private async Task ExportDiagnoseSkillAsync()
    {
        var file = await StorageProvider.SaveFilePickerAsync(new Avalonia.Platform.Storage.FilePickerSaveOptions
        {
            Title = "导出 PiuLink AI 诊断 Skill 包",
            SuggestedFileName = PiuLink.Diagnostics.DiagnosticSkillExporter.DefaultFileName,
            DefaultExtension = "zip",
            FileTypeChoices = [new Avalonia.Platform.Storage.FilePickerFileType("ZIP 压缩包") { Patterns = ["*.zip"] }],
        });
        if (file?.TryGetLocalPath() is { } destination)
        {
            PiuLink.Diagnostics.DiagnosticSkillExporter.ExportZip(destination);
            status.Text = $"已导出诊断 Skill 包：{Path.GetFileName(destination)}";
        }
    }

    private Button CreateExternalLink(string label, string url)
    {
        var button = Action(label, async () =>
        {
            var target = new Uri(url);
            if (target.Scheme == Uri.UriSchemeHttps && !await Launcher.LaunchUriAsync(target))
                throw new IOException("无法打开浏览器。");
        });
        button.Classes.Add("community-pill");
        ToolTip.SetTip(button, url);
        return button;
    }

    private void ShowCommunityAbout() => ShowCommunityAbout("PiuLink");

    private void ShowCommunityAbout(string product)
    {
        var dialog = new Window
        {
            Title = "关于 " + product, Width = 500, MaxHeight = 640, SizeToContent = SizeToContent.Height,
            CanResize = false, WindowStartupLocation = WindowStartupLocation.CenterOwner,
            Classes = { "matte-dialog" }
        };
        var community = new StackPanel { Spacing = 5 };
        var creators = new WrapPanel { ItemSpacing = 7, LineSpacing = 7 };
        foreach (var (label, url) in CommunityLinks[..3])
        {
            var link = CreateExternalLink(label, url);
            link.HorizontalAlignment = HorizontalAlignment.Stretch;
            community.Children.Add(link);
        }
        foreach (var (label, url) in CommunityLinks[3..])
            creators.Children.Add(CreateExternalLink(label, url));
        var close = ClientButton("关闭", dialog.Close, primary: true);
        close.IsCancel = true;
        close.HorizontalAlignment = HorizontalAlignment.Right;
        var contents = new StackPanel
        {
            Spacing = 16,
            Children =
            {
                new StackPanel
                {
                    Orientation = Orientation.Horizontal, Spacing = 12,
                    Children =
                    {
                        WorkspaceMarkIcon(36),
                        new StackPanel
                        {
                            Spacing = 3,
                            Children =
                            {
                                new TextBlock { Text = product, Classes = { "dialog-title" } },
                                new TextBlock { Text = $"版本 {typeof(MainWindow).Assembly.GetName().Version?.ToString(3)}",
                                    Classes = { "hint" } }
                            }
                        }
                    }
                },
                ClientCard("开源与交流", community),
                ClientCard("作者与创作者主页", creators),
                close
            }
        };
        dialog.Content = new ScrollViewer { Content = new Border { Classes = { "matte-dialog" }, Child = contents } };
        _ = ShowMatteDialogAsync(dialog, radius: 30);
    }

    private Task ShowMatteDialogAsync(Window dialog, double radius = 22) =>
        ShowMatteDialogAsync<object?>(dialog, radius);

    private async Task<T> ShowMatteDialogAsync<T>(Window dialog, double radius = 22)
    {
        dialog.Classes.Add("matte-dialog");
        var ownerContent = Content as Control;
        if (matteDialogDepth++ == 0) originalMatteOwnerEffect = ownerContent?.Effect;
        if (!Classes.Contains("matte-solid") && ownerContent != null && (ownerContent.Effect is not BlurEffect blur || blur.Radius < radius))
            ownerContent.Effect = new BlurEffect { Radius = radius };
        try { return await dialog.ShowDialog<T>(this); }
        finally
        {
            if (--matteDialogDepth == 0)
            {
                if (ownerContent != null) ownerContent.Effect = originalMatteOwnerEffect;
                originalMatteOwnerEffect = null;
            }
        }
    }
}
