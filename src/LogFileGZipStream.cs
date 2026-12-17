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
using System.IO;
using System.IO.Compression;
using System.Text;

namespace QuackTail
{
    // Reads a GZip compressed log file (.gz), decompressing it while reading.
    // Must not declare instance fields: the base constructor calls the overridden methods before this constructor body runs
    class LogFileGZipStream : LogFileStream
    {
        public LogFileGZipStream(string configPath, string filePath, Encoding fileEncoding, int fileCheckFrequency, bool fileCheckPattern)
            : base(configPath, filePath, fileEncoding, fileCheckFrequency, fileCheckPattern)
        {
        }

        public static bool IsGZipFile(string filePath)
        {
            return filePath != null && filePath.EndsWith(".gz", StringComparison.OrdinalIgnoreCase);
        }

        // Opens a plain or GZip log file stream depending on the file extension
        public static LogFileStream Create(string configPath, string filePath, Encoding fileEncoding, int fileCheckFrequency, bool fileCheckPattern)
        {
            if (IsGZipFile(filePath))
                return new LogFileGZipStream(configPath, filePath, fileEncoding, fileCheckFrequency, fileCheckPattern);
            return new LogFileStream(configPath, filePath, fileEncoding, fileCheckFrequency, fileCheckPattern);
        }

        protected override StreamReader CreateFileReader(FileStream fileStream, Encoding fileEncoding)
        {
            // leaveOpen, so disposing the reader doesn't close the FileStream owned by the base class
            var gzipStream = new GZipStream(fileStream, CompressionMode.Decompress, true);
            // StreamReader detects the BOM, which takes precedence over the specified encoding
            return new StreamReader(gzipStream, fileEncoding, true, 65536);
        }

        protected override void RewindFile()
        {
            // GZipStream is not seekable, so restart decompression from the beginning of the file
            Encoding encoding = _fileReader.CurrentEncoding;
            _fileStream.Seek(0, SeekOrigin.Begin);
            _fileReader.Dispose();
            _fileReader = CreateFileReader(_fileStream, encoding);
        }

        protected override bool TryResyncReaderAtEof()
        {
            // The compressed stream position cannot be used to resume decompression.
            // A changed archive is picked up by the regular file check, which reloads it.
            return false;
        }
    }
}
