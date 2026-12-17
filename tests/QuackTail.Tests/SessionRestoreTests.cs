using System.Drawing;
using QuackTail.Storage;
using Xunit;

namespace QuackTail.Tests;

public class SessionRestoreTests
{
    [Fact]
    public void Restored_session_drops_missing_files_and_keeps_existing_event_logs_and_wildcards()
    {
        string root = NewTempRoot();
        try
        {
            Directory.CreateDirectory(root);
            File.WriteAllText(Path.Combine(root, "existing.log"), "line");
            var config = new TailConfig { SelectedTab = 2, WindowSize = new Size(800, 600) };
            config.TailFiles.Add(new TailFileConfig { FilePath = "existing.log" });
            config.TailFiles.Add(new TailFileConfig { FilePath = Path.Combine(root, "missing.log") });
            config.TailFiles.Add(new TailFileConfig { FilePath = Path.Combine(root, "*.log"), FileCheckPattern = true });
            config.TailFiles.Add(new TailFileConfig { FilePath = "Application" });

            int removed = SessionRestore.RemoveUnavailableFiles(config, root, new[] { "Application" });

            Assert.Equal(1, removed);
            Assert.Collection(config.TailFiles,
                f => Assert.Equal("existing.log", f.FilePath),
                f => Assert.True(f.FileCheckPattern),
                f => Assert.Equal("Application", f.FilePath));
            Assert.Equal(1, config.SelectedTab);
            Assert.Equal(new Size(800, 600), config.WindowSize);
        }
        finally
        {
            Cleanup(root);
        }
    }

    [Fact]
    public void Filtered_session_saved_back_preserves_existing_entries()
    {
        string root = NewTempRoot();
        try
        {
            Directory.CreateDirectory(root);
            string existingPath = Path.Combine(root, "existing.log");
            File.WriteAllText(existingPath, "line");
            string dbPath = Path.Combine(root, "xQuackTail.db");

            using (var storage = new QuackTailStorage(dbPath))
            {
                var config = new TailConfig();
                config.TailFiles.Add(new TailFileConfig { FilePath = existingPath });
                config.TailFiles.Add(new TailFileConfig { FilePath = Path.Combine(root, "missing.log") });
                storage.SaveDefaultSession(config);

                TailConfig restored = storage.LoadDefaultSession();
                Assert.Equal(2, restored.TailFiles.Count);

                SessionRestore.RemoveUnavailableFiles(restored, "", Array.Empty<string>());
                storage.SaveDefaultSession(restored);
            }
            System.Data.SQLite.SQLiteConnection.ClearAllPools();

            using (var storage = new QuackTailStorage(dbPath))
            {
                TailConfig restored = storage.LoadDefaultSession();
                Assert.Single(restored.TailFiles);
                Assert.Equal(existingPath, restored.TailFiles[0].FilePath);
            }
        }
        finally
        {
            Cleanup(root);
        }
    }

    [Fact]
    public void Closing_the_last_tab_and_saving_does_not_restore_the_file()
    {
        string root = NewTempRoot();
        try
        {
            string dbPath = Path.Combine(root, "xQuackTail.db");
            using (var storage = new QuackTailStorage(dbPath))
            {
                var config = new TailConfig();
                config.TailFiles.Add(new TailFileConfig { FilePath = Path.Combine(root, "missing.log") });
                storage.SaveDefaultSession(config);
                Assert.Single(storage.LoadDefaultSession().TailFiles);
            }
            System.Data.SQLite.SQLiteConnection.ClearAllPools();

            using (var storage = new QuackTailStorage(dbPath))
            {
                // Closing the last tab exits with zero open files, and that empty state is saved
                storage.SaveDefaultSession(new TailConfig());
                TailConfig restored = storage.LoadDefaultSession();
                Assert.NotNull(restored);
                Assert.Empty(restored.TailFiles);
            }
        }
        finally
        {
            Cleanup(root);
        }
    }

    private static string NewTempRoot()
    {
        return Path.Combine(Path.GetTempPath(), "QuackTailSessionTest_" + Guid.NewGuid().ToString("N"));
    }

    private static void Cleanup(string root)
    {
        System.Data.SQLite.SQLiteConnection.ClearAllPools();
        try { Directory.Delete(root, true); } catch { }
    }
}
