using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Text;

namespace PiuLink.Diagnostics;

/// Exports a portable, stateless AI diagnostic skill package (`piulink-diagnose-skill.zip`).
public static class DiagnosticSkillExporter
{
    private const string EmbeddedResourceName = "PiuLink.DiagnoseSkill";

    public static string DefaultFileName => "piulink-diagnose-skill.zip";

    private const string ReadmeText = """
PiuLink AI Diagnostic Skill Package (piulink-diagnose)
======================================================

This archive contains a portable Agent Skill (`piulink-diagnose/SKILL.md`) designed
for stateless AI-assisted diagnostics with Claude Code, Codex, Cursor, Antigravity,
or local LLMs.

How to install
--------------
1. Extract this archive so the `piulink-diagnose` folder sits inside your agent's
   skills directory:
   - Claude Code / Codex / Antigravity: `<project>/.agents/skills/piulink-diagnose/`
     or `~/.agents/skills/piulink-diagnose/` (or `~/.claude/skills/piulink-diagnose/`)
   - Cursor: `.cursor/skills/piulink-diagnose/`
2. Ask your AI assistant: "Diagnose why PiuLink cannot connect" or "Use piulink-diagnose".

Stateless CLI quick reference
-----------------------------
- Client health & environment summary: `piulink diagnose --json`
- Host service & port self-check:      `piulink-host check --json`
- Dry-run anonymized log preview:      `piulink upload-logs --dry-run --json`
- Upload anonymized logs (after OK):   `piulink upload-logs --yes --json`

All diagnostic probes are stateless and redact IP addresses, paths, URLs, and secrets.
Auto-upload always runs `--dry-run --json` first so the user can review the exact payload for personal privacy and explicitly approve before uploading.
""";

    public static string LoadSkillMarkdown()
    {
        var assembly = typeof(DiagnosticSkillExporter).Assembly;
        using var stream = assembly.GetManifestResourceStream(EmbeddedResourceName)
            ?? throw new InvalidOperationException("找不到内嵌的 piulink-diagnose Skill 资源。");
        using var reader = new StreamReader(stream, Encoding.UTF8, detectEncodingFromByteOrderMarks: true);
        return reader.ReadToEnd();
    }

    public static void ExportZip(string destinationPath)
    {
        if (string.IsNullOrWhiteSpace(destinationPath))
            throw new ArgumentException("请提供有效的导出路径。", nameof(destinationPath));

        var fullPath = Path.GetFullPath(destinationPath);
        var dir = Path.GetDirectoryName(fullPath);
        if (!string.IsNullOrEmpty(dir))
            Directory.CreateDirectory(dir);

        var tempPath = fullPath + "." + Guid.NewGuid().ToString("N") + ".tmp";
        var skillMd = LoadSkillMarkdown();
        try
        {
            using (var fs = new FileStream(tempPath, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            using (var archive = new ZipArchive(fs, ZipArchiveMode.Create, leaveOpen: false, entryNameEncoding: Encoding.UTF8))
            {
                WriteEntry(archive, "piulink-diagnose/SKILL.md", skillMd);
                WriteEntry(archive, "piulink-diagnose/README.txt", ReadmeText.Replace("\r\n", "\n"));
            }
            File.Move(tempPath, fullPath, overwrite: true);
        }
        finally
        {
            try
            {
                if (File.Exists(tempPath)) File.Delete(tempPath);
            }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
    }

    private static void WriteEntry(ZipArchive archive, string entryName, string content)
    {
        var entry = archive.CreateEntry(entryName, CompressionLevel.Optimal);
        using var stream = entry.Open();
        var bytes = Encoding.UTF8.GetBytes(content);
        stream.Write(bytes, 0, bytes.Length);
    }
}
