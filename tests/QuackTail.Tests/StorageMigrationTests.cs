using QuackTail.Storage;
using Xunit;

namespace QuackTail.Tests;

public class StorageMigrationTests
{
    [Fact]
    public void Copies_legacy_SnakeTail_database_when_QuackTail_has_none()
    {
        string root = NewTempRoot();
        try
        {
            string legacyPath = Path.Combine(root, "SnakeTail", "xSnakeTail.db");
            string newPath = Path.Combine(root, "QuackTail", "xQuackTail.db");
            using (var legacy = new QuackTailStorage(legacyPath))
            {
                Assert.True(legacy.IsAvailable);
                legacy.SaveThemeMode(ThemeMode.Dark);
            }
            System.Data.SQLite.SQLiteConnection.ClearAllPools();

            Assert.True(QuackTailStorage.MigrateLegacyDatabase(newPath, legacyPath));

            Assert.True(File.Exists(legacyPath), "The SnakeTail database must be copied, not moved");
            using (var migrated = new QuackTailStorage(newPath))
            {
                Assert.Equal(ThemeMode.Dark, migrated.LoadThemeMode());
            }
        }
        finally
        {
            Cleanup(root);
        }
    }

    [Fact]
    public void Leaves_existing_QuackTail_database_alone()
    {
        string root = NewTempRoot();
        try
        {
            string legacyPath = Path.Combine(root, "SnakeTail", "xSnakeTail.db");
            string newPath = Path.Combine(root, "QuackTail", "xQuackTail.db");
            using (var legacy = new QuackTailStorage(legacyPath))
                legacy.SaveThemeMode(ThemeMode.Dark);
            using (var current = new QuackTailStorage(newPath))
                current.SaveThemeMode(ThemeMode.System);
            System.Data.SQLite.SQLiteConnection.ClearAllPools();

            Assert.False(QuackTailStorage.MigrateLegacyDatabase(newPath, legacyPath));

            using (var current = new QuackTailStorage(newPath))
                Assert.Equal(ThemeMode.System, current.LoadThemeMode());
        }
        finally
        {
            Cleanup(root);
        }
    }

    [Fact]
    public void Does_nothing_without_a_legacy_database()
    {
        string root = NewTempRoot();
        try
        {
            string newPath = Path.Combine(root, "QuackTail", "xQuackTail.db");
            Assert.False(QuackTailStorage.MigrateLegacyDatabase(newPath, Path.Combine(root, "SnakeTail", "xSnakeTail.db")));
            Assert.False(File.Exists(newPath));
        }
        finally
        {
            Cleanup(root);
        }
    }

    private static string NewTempRoot()
    {
        return Path.Combine(Path.GetTempPath(), "QuackTailMigrationTest_" + Guid.NewGuid().ToString("N"));
    }

    private static void Cleanup(string root)
    {
        System.Data.SQLite.SQLiteConnection.ClearAllPools();
        try { Directory.Delete(root, true); } catch { }
    }
}
