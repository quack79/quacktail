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
using System.IO;

namespace QuackTail.Storage
{
    /// <summary>
    /// Cleans up a restored session before its tabs are opened.
    /// </summary>
    internal static class SessionRestore
    {
        /// <summary>
        /// Removes entries whose log file no longer exists, keeping event logs and wildcard monitors.
        /// Returns the number of entries removed.
        /// </summary>
        public static int RemoveUnavailableFiles(TailConfig tailConfig, string configBasePath, ICollection<string> eventLogFiles)
        {
            if (tailConfig == null || tailConfig.TailFiles == null)
                return 0;

            int removed = 0;
            for (int i = tailConfig.TailFiles.Count - 1; i >= 0; --i)
            {
                if (IsAvailable(tailConfig.TailFiles[i], configBasePath, eventLogFiles))
                    continue;

                tailConfig.TailFiles.RemoveAt(i);
                removed++;

                if (tailConfig.SelectedTab == i)
                {
                    if (tailConfig.TailFiles.Count > 0)
                        tailConfig.SelectedTab = Math.Min(i, tailConfig.TailFiles.Count - 1);
                    else
                        tailConfig.SelectedTab = -1;
                }
                else if (tailConfig.SelectedTab > i)
                {
                    tailConfig.SelectedTab--;
                }
            }
            return removed;
        }

        internal static bool IsAvailable(TailFileConfig tailFile, string configBasePath, ICollection<string> eventLogFiles)
        {
            if (tailFile == null || string.IsNullOrWhiteSpace(tailFile.FilePath))
                return false;

            // A wildcard monitor is valid even when nothing matches its pattern right now.
            if (tailFile.FileCheckPattern)
                return true;

            if (eventLogFiles != null)
            {
                foreach (string eventLogFile in eventLogFiles)
                {
                    if (string.Equals(tailFile.FilePath, eventLogFile, StringComparison.Ordinal))
                        return true;
                }
            }

            try
            {
                string path = string.IsNullOrEmpty(configBasePath)
                    ? tailFile.FilePath
                    : Path.Combine(configBasePath, tailFile.FilePath);
                return File.Exists(path);
            }
            catch (ArgumentException)
            {
                return false;
            }
            catch (NotSupportedException)
            {
                return false;
            }
            catch (PathTooLongException)
            {
                return false;
            }
            catch (System.Security.SecurityException)
            {
                return false;
            }
            catch (UnauthorizedAccessException)
            {
                return false;
            }
        }
    }
}
