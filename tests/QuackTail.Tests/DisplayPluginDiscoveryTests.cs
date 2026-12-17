using System.Reflection;
using Xunit;

namespace QuackTail.Tests;

public class DisplayPluginDiscoveryTests
{
    [Fact]
    public void TryCreatePluginInstance_should_find_valid_plugin_type()
    {
        // Verify a plugin instance can be created from an assembly containing an implementing type
        bool ok = DisplayPluginManager.TryCreatePluginInstance(Assembly.GetExecutingAssembly(), out ILogDisplayPlugin? plugin, out string? error);

        Assert.True(ok);
        Assert.NotNull(plugin);
        Assert.True(string.IsNullOrEmpty(error));
    }

    [Fact]
    public void TryLoadPluginDirectory_should_ignore_invalid_dll_and_accept_valid_plugin()
    {
        // Verify directory scanning ignores invalid DLLs and recognizes valid plugin implementations
        string tempRoot = Path.Combine(Path.GetTempPath(), "quacktail-plugin-scan-" + Guid.NewGuid().ToString("N"));
        string pluginRoot = Path.Combine(tempRoot, "config", "plugins");
        string invalidDir = Path.Combine(pluginRoot, "invalid");
        string validDir = Path.Combine(pluginRoot, "valid");
        Directory.CreateDirectory(invalidDir);
        Directory.CreateDirectory(validDir);
        try
        {
            File.WriteAllText(Path.Combine(invalidDir, "broken.dll"), "not a dll");
            string assemblyPath = Assembly.GetExecutingAssembly().Location;
            File.Copy(assemblyPath, Path.Combine(validDir, Path.GetFileName(assemblyPath)), overwrite: true);

            var manager = new DisplayPluginManager(tempRoot);
            bool invalidLoaded = manager.TryLoadPluginDirectory(invalidDir, "invalid", string.Empty, out LoadedDisplayPlugin? _);
            bool validLoaded = manager.TryLoadPluginDirectory(validDir, "valid", string.Empty, out LoadedDisplayPlugin? loadedPlugin);

            Assert.False(invalidLoaded);
            Assert.True(validLoaded);
            Assert.NotNull(loadedPlugin);
            Assert.Equal("TestAssemblyPlugin", loadedPlugin.DisplayName);
        }
        finally
        {
            Directory.Delete(tempRoot, recursive: true);
        }
    }

    public sealed class TestAssemblyPlugin : ILogDisplayPlugin
    {
        public string Name => "TestAssemblyPlugin";

        public void Initialize(PluginContext context)
        {
            // Test plugin needs no initialization logic
        }

        public bool CanProcess(string line)
        {
            return false;
        }

        public PluginProcessResult TryProcess(string line)
        {
            return new PluginProcessResult { Handled = false, Output = line };
        }
    }
}
