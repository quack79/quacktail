using System.IO.Compression;
using System.Text;
using Xunit;

namespace QuackTail.Tests;

public class LogFileGZipStreamTests
{
    static string CreateTempRoot()
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), "quacktail-gzip-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(tempRoot);
        return tempRoot;
    }

    static void WriteGZipLines(string path, IEnumerable<string> lines, Encoding encoding)
    {
        using var file = File.Create(path);
        using var gzip = new GZipStream(file, CompressionMode.Compress);
        using var writer = new StreamWriter(gzip, encoding);
        foreach (string line in lines)
            writer.WriteLine(line);
    }

    [Fact]
    public void Create_should_pick_the_gzip_reader_only_for_gz_files()
    {
        string tempRoot = CreateTempRoot();
        try
        {
            File.WriteAllLines(Path.Combine(tempRoot, "plain.log"), ["alpha"]);
            WriteGZipLines(Path.Combine(tempRoot, "packed.log.gz"), ["alpha"], new UTF8Encoding(false));

            using var plain = LogFileGZipStream.Create(tempRoot, "plain.log", new UTF8Encoding(false), 10, false);
            using var packed = LogFileGZipStream.Create(tempRoot, "packed.log.GZ", new UTF8Encoding(false), 10, false);

            Assert.IsNotType<LogFileGZipStream>(plain);
            Assert.IsType<LogFileGZipStream>(packed);
        }
        finally
        {
            Directory.Delete(tempRoot, recursive: true);
        }
    }

    [Fact]
    public void ReadLine_should_decompress_lines_and_rewind_to_earlier_lines()
    {
        string tempRoot = CreateTempRoot();
        try
        {
            WriteGZipLines(Path.Combine(tempRoot, "sample.log.gz"), ["alpha", "beta", "gamma"], new UTF8Encoding(false));

            using var stream = LogFileGZipStream.Create(tempRoot, "sample.log.gz", new UTF8Encoding(false), 10, false);

            Assert.Equal("alpha", stream.ReadLine(1));
            Assert.Equal("gamma", stream.ReadLine(3));
            // Going back restarts decompression from the start of the file
            Assert.Equal("beta", stream.ReadLine(2));
            Assert.Null(stream.ReadLine(4));
        }
        finally
        {
            Directory.Delete(tempRoot, recursive: true);
        }
    }

    [Fact]
    public void FastForward_should_keep_the_last_lines_in_the_ring_buffer()
    {
        string tempRoot = CreateTempRoot();
        try
        {
            string[] lines = Enumerable.Range(1, 10).Select(i => "line " + i).ToArray();
            WriteGZipLines(Path.Combine(tempRoot, "sample.log.gz"), lines, new UTF8Encoding(false));

            using var stream = LogFileGZipStream.Create(tempRoot, "sample.log.gz", new UTF8Encoding(false), 10, false);
            var tailLines = new string[4];
            int lineCount = 0;
            int readLines;
            do
            {
                int previous = lineCount;
                lineCount = stream.FastForward(tailLines);
                readLines = lineCount - previous;
            } while (readLines == tailLines.Length);

            Assert.Equal(10, lineCount);
            for (int i = lineCount - tailLines.Length; i < lineCount; ++i)
                Assert.Equal(lines[i], tailLines[i % tailLines.Length]);
        }
        finally
        {
            Directory.Delete(tempRoot, recursive: true);
        }
    }

    [Fact]
    public void ReadLine_should_report_invalid_gzip_data_instead_of_throwing()
    {
        string tempRoot = CreateTempRoot();
        try
        {
            File.WriteAllText(Path.Combine(tempRoot, "broken.log.gz"), "this is not gzip data");

            using var stream = LogFileGZipStream.Create(tempRoot, "broken.log.gz", new UTF8Encoding(false), 10, false);
            string firstLine = stream.ReadLine(1);

            Assert.StartsWith("Cannot open file:", firstLine);
            Assert.Contains("Invalid file data", firstLine);
        }
        finally
        {
            Directory.Delete(tempRoot, recursive: true);
        }
    }

    [Fact]
    public void DetectFileEncoding_should_look_inside_gzip_files()
    {
        string tempRoot = CreateTempRoot();
        try
        {
            string path = Path.Combine(tempRoot, "unicode.log.gz");
            WriteGZipLines(path, ["alpha", "beta"], Encoding.Unicode);

            Assert.Equal(Encoding.Unicode, EncodingHelper.DetectFileEncoding(path));
        }
        finally
        {
            Directory.Delete(tempRoot, recursive: true);
        }
    }
}
