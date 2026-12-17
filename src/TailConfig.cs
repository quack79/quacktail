#region License statement
/* QuackTail is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, version 3 of the License.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <http://www.gnu.org/licenses/>.
 */
#endregion

using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Drawing;
using System.Text;
using System.Xml.Serialization;

namespace QuackTail
{
    public enum MdiLayoutMode
    {
        None,
        Cascade,
        TileHorizontal,
        TileVertical,
    }

    public class TailConfig
    {
        List<TailFileConfig> _tailFiles = new List<TailFileConfig>();

        public List<TailFileConfig> TailFiles { get { return _tailFiles; } set { _tailFiles = value; } }
        public int SelectedTab { get; set; }
        public System.Drawing.Size WindowSize { get; set; }
        public System.Drawing.Point WindowPosition { get; set; }
        public bool MinimizedToTray { get; set; }
        public bool AlwaysOnTop { get; set; }
        public System.Windows.Forms.FormWindowState MainWindowState { get; set; }
        public MdiLayoutMode MdiLayout { get; set; }
    }

    public class TailKeywordConfig
    {
        public string Keyword { get; set; }
        public bool MatchCaseSensitive { get; set; }
        public bool MatchRegularExpression { get; set; }
        public bool LogHitCounter { get; set; }
        public string ExternalToolName { get; set; }
        private bool? _textColoring;
        public bool? TextColoring { get { return _textColoring != null ? _textColoring : !LogHitCounter; } set { _textColoring = value; } }
        private bool? _alertHighlight;
        public bool? AlertHighlight { get { return _alertHighlight != null ? _alertHighlight : !LogHitCounter; } set { _alertHighlight = value; } }
        public string TextColor { get; set; }   // ColorTranslator
        public string BackColor { get; set; }   // ColorTranslator

        internal Color? FormTextColor
        {
            get
            {
                if (TextColor != null)
                    return ColorTranslator.FromHtml(TextColor);
                else
                    return null;
            }
            set
            {
                if (value.HasValue)
                    TextColor = ColorTranslator.ToHtml(value.Value);
                else
                    TextColor = null;
            }
        }

        internal Color? FormBackColor
        {
            get
            {
                if (BackColor != null)
                    return ColorTranslator.FromHtml(BackColor);
                else
                    return null;
            }
            set
            {
                if (value.HasValue)
                    BackColor = ColorTranslator.ToHtml(value.Value);
                else
                    BackColor = null;
            }
        }

        internal ExternalToolConfig ExternalToolConfig { get; set; }
        internal System.Text.RegularExpressions.Regex KeywordRegex { get; set; }
    }

    public class ExternalToolConfig
    {
        public string Name { get; set; }
        public string Command { get; set; }
        public string Arguments { get; set; }
        public string InitialDirectory { get; set; }
        public string ShortcutKey { get; set; }
        public bool RunAsAdmin { get; set; }
        public bool HideWindow { get; set; }

        // Consider to use  System.Windows.Input.KeyConverter (.NET 3.0+)
        internal System.Windows.Forms.Keys? ShortcutKeyEnum
        {
            get
            {
                if (!string.IsNullOrEmpty(ShortcutKey))
                {
                    System.Windows.Forms.Keys keyPress = 0;
                    string keyCode = ShortcutKey;
                    if (keyCode.Contains("Ctrl+"))
                    {
                        keyCode = keyCode.Replace("Ctrl+", "");
                        keyPress |= System.Windows.Forms.Keys.Control;
                    }
                    if (keyCode.Contains("Shift+"))
                    {
                        keyCode = keyCode.Replace("Shift+", "");
                        keyPress |= System.Windows.Forms.Keys.Shift;
                    }
                    if (keyCode.Contains("Alt+"))
                    {
                        keyCode = keyCode.Replace("Alt+", "");
                        keyPress |= System.Windows.Forms.Keys.Alt;
                    }
                    try
                    {
                        keyPress |= (System.Windows.Forms.Keys)Enum.Parse(typeof(System.Windows.Forms.Keys), keyCode);
                    }
                    catch
                    {
                        return null;
                    }
                    return keyPress;
                }
                else
                {
                    return null;
                }
            }
            set
            {
                if (value.HasValue)
                {
                    System.Windows.Forms.Keys keyPress = value.Value;
                    ShortcutKey = "";
                    if ((keyPress & System.Windows.Forms.Keys.Control) != 0)
                    {
                        keyPress -= System.Windows.Forms.Keys.Control;
                        ShortcutKey += "Ctrl+";
                    }
                    if ((keyPress & System.Windows.Forms.Keys.Alt) != 0)
                    {
                        keyPress -= System.Windows.Forms.Keys.Alt;
                        ShortcutKey += "Alt+";
                    }
                    if ((keyPress & System.Windows.Forms.Keys.Shift) != 0)
                    {
                        keyPress -= System.Windows.Forms.Keys.Shift;
                        ShortcutKey += "Shift+";
                    }
                    ShortcutKey += keyPress.ToString();
                }
                else
                {
                    ShortcutKey = null;
                }
            }
        }
    }

    public class TailFileConfig
    {
        // Defaults for new configs: avoid degrading into high-frequency busy polling when polling parameters are missing.
        public const int DefaultFileCacheSize = 1000;
        public const int DefaultFileCheckIntervalSeconds = 10;
        public const int DefaultFileChangeCheckIntervalMs = 500;

        public TailFileConfig()
        {
            // Only takes effect when the config doesn't set a value explicitly, which also covers deserializing old sessions.
            FileCacheSize = DefaultFileCacheSize;
            FileCheckInterval = DefaultFileCheckIntervalSeconds;
            FileChangeCheckInterval = DefaultFileChangeCheckIntervalMs;
        }

        public string FilePath { get; set; }
        public string FileEncoding { get; set; }
        public int FileCacheSize { get; set; }
        public int FileCheckInterval { get; set; }
        public int FileChangeCheckInterval { get; set; }
        public bool FileCheckPattern { get; set; }
        public bool TitleMatchFilename { get; set; }
        public string TextColor { get; set; }   // ColorTranslator
        public string BackColor { get; set; }   // ColorTranslator
        public string Font { get; set; }        // TypeConverter
        public string FontInvariant { get; set; }        // TypeConverter
        public string BookmarkTextColor { get; set; } // ColorTranslator
        public string BookmarkBackColor { get; set; } // ColorTranslator
        public bool Modeless { get; set; }
        public string Title { get; set; }
        public System.Windows.Forms.FormWindowState WindowState { get; set; }
        public System.Drawing.Size WindowSize { get; set; }
        public System.Drawing.Point WindowPosition { get; set; }
        public string ServiceName { get; set; }
        public string ServiceMachineName { get; set; }
        public string IconFile { get; set; }
        public bool DisplayTabIcon { get; set; }
        public bool ColumnFilterActive { get; set; }
        [XmlArray("ColumnFilters")]
        [XmlArrayItem("Filters")]
        public List<List<string>> ColumnFilters { get; set; }
        [XmlArray("KeywordHighlight")]
        [XmlArrayItem("Keyword")]
        public List<TailKeywordConfig> KeywordHighlight { get; set; }
        [XmlArrayItem("ExternalTools")]
        public List<ExternalToolConfig> ExternalTools { get; set; }
        [XmlArray("EnabledDisplayPlugins")]
        [XmlArrayItem("Plugin")]
        public List<string> EnabledDisplayPlugins { get; set; }

        // Quick keyword settings
        public string QuickKeyword { get; set; }
        public bool QuickHighlight { get; set; }
        public string QuickHighlightColor { get; set; }   // ColorTranslator
        public bool QuickFilter { get; set; }
        public bool QuickInverse { get; set; }

        internal Font FormFont
        {
            get
            {
                if (FontInvariant != null)
                {
                    TypeConverter fontConverter = TypeDescriptor.GetConverter(typeof(Font));
                    return (Font)fontConverter.ConvertFromInvariantString(FontInvariant);
                }
                else
                if (Font != null)
                {
                    // Old Config File
                    TypeConverter fontConverter = TypeDescriptor.GetConverter(typeof(Font));
                    return (Font)fontConverter.ConvertFromString(Font);
                }
                else
                {
                    return null;
                }
            }
            set
            {
                TypeConverter fontConverter = TypeDescriptor.GetConverter(typeof(Font));
                FontInvariant = fontConverter.ConvertToInvariantString(value);
                Font = null;
            }
        }

        internal Encoding EnumFileEncoding
        {
            get
            {
                if (string.IsNullOrEmpty(FileEncoding))
                    return Encoding.Default;

                // Check for UTF8 BOM (special handling)
                if (FileEncoding.Contains("UTF8") && FileEncoding.Contains("BOM"))
                    return new UTF8Encoding(true);
                else if (FileEncoding == Encoding.UTF8.ToString() || FileEncoding.Contains("UTF8"))
                {
                    // Check if it's UTF8 with BOM by checking if the encoding has a preamble
                    UTF8Encoding utf8 = new UTF8Encoding(true);
                    if (FileEncoding == utf8.ToString() || FileEncoding.Contains("BOM"))
                        return new UTF8Encoding(true);
                    else
                        return new UTF8Encoding(false);
                }
                else if (FileEncoding == Encoding.ASCII.ToString())
                    return Encoding.ASCII;
                else if (FileEncoding == Encoding.Unicode.ToString())
                    return Encoding.Unicode;
                else
                    return Encoding.Default;
            }
            set
            {
                if (value is UTF8Encoding)
                {
                    UTF8Encoding utf8 = (UTF8Encoding)value;
                    // Store with BOM indicator if it has BOM
                    if (utf8.GetPreamble().Length > 0)
                        FileEncoding = "UTF8 BOM";
                    else
                        FileEncoding = "UTF8";
                }
                else
                {
                    FileEncoding = value.ToString();
                }
            }
        }

        internal Color? FormTextColor
        {
            get
            {
                if (TextColor != null)
                    return ColorTranslator.FromHtml(TextColor);
                else
                    return null;
            }
            set
            {
                if (value.HasValue)
                    TextColor = ColorTranslator.ToHtml(value.Value);
                else
                    TextColor = null;
            }
        }

        internal Color? FormBackColor
        {
            get
            {
                if (BackColor != null)
                    return ColorTranslator.FromHtml(BackColor);
                else
                    return null;
            }
            set
            {
                if (value.HasValue)
                    BackColor = ColorTranslator.ToHtml(value.Value);
                else
                    BackColor = null;
            }
        }

        internal Color? FormBookmarkTextColor
        {
            get
            {
                if (BookmarkTextColor != null)
                    return ColorTranslator.FromHtml(BookmarkTextColor);
                else
                    return null;
            }
            set
            {
                if (value.HasValue)
                    BookmarkTextColor = ColorTranslator.ToHtml(value.Value);
                else
                    BookmarkTextColor = null;
            }
        }

        internal Color? FormBookmarkBackColor
        {
            get
            {
                if (BookmarkBackColor != null)
                    return ColorTranslator.FromHtml(BookmarkBackColor);
                else
                    return null;
            }
            set
            {
                if (value.HasValue)
                    BookmarkBackColor = ColorTranslator.ToHtml(value.Value);
                else
                    BookmarkBackColor = null;
            }
        }

        internal Color? FormQuickHighlightColor
        {
            get
            {
                if (QuickHighlightColor != null)
                    return ColorTranslator.FromHtml(QuickHighlightColor);
                else
                    return null;
            }
            set
            {
                if (value.HasValue)
                    QuickHighlightColor = ColorTranslator.ToHtml(value.Value);
                else
                    QuickHighlightColor = null;
            }
        }
   }
}
