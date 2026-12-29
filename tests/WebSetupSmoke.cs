// Compiled only by tests/setup_web.py with a separate, headless entry point.
using System;
using System.IO;
using System.IO.Compression;
using System.Net;
using System.Threading;

internal static class WebSetupSmoke
{
    [STAThread]
    static int Main(string[] args)
    {
        try { RillSetup.CheckInstall(args[0], args.Length == 2); return 0; }
        catch (Exception error) { Console.Error.WriteLine(error); return 1; }
    }
}

internal sealed partial class RillSetup
{
    static void Rejected<T>(Action action) where T : Exception
    {
        try { action(); }
        catch (T) { return; }
        throw new InvalidOperationException("Expected " + typeof(T).Name);
    }

    static void CheckAsset(string stage)
    {
        byte[] bytes = {97, 98, 99};
        const string good = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        string bad = new string('0', 64);
        string dir = Path.Combine(stage, "media");
        Folder(dir);
        using (var asset = new FileStream(Path.Combine(dir, ".download"), FileMode.CreateNew,
                   FileAccess.ReadWrite, FileShare.None, 4096, FileOptions.DeleteOnClose))
        {
            Rejected<InvalidDataException>(() =>
                MediaRelease.Copy(new MemoryStream(bytes), asset, bad, CancellationToken.None));
            asset.SetLength(0);
            using (var archive = new ZipArchive(asset, ZipArchiveMode.Create, true))
                foreach (string name in new [] {"bin/deno.exe", "bin/unused.exe"})
                    using (var file = archive.CreateEntry(name).Open()) file.Write(bytes, 0, bytes.Length);

            const string url = "https://github.com/example/example/releases/download/test/example.zip";
            var selected = new MediaRelease(url, good, new MediaFile("bin/deno.exe", good));
            selected.Unpack(asset, dir, CancellationToken.None);
            string output = Path.Combine(dir, "deno.exe");
            if (File.ReadAllText(output) != "abc" || File.Exists(Path.Combine(dir, "unused.exe")))
                throw new Exception("Wrong ZIP member selection.");
            File.Delete(output);
            var corrupt = new MediaRelease(url, good, new MediaFile("bin/deno.exe", bad));
            Rejected<InvalidDataException>(() => corrupt.Unpack(asset, dir, CancellationToken.None));
        }
        throw new OperationCanceledException();
    }

    internal static void CheckInstall(string root, bool online)
    {
        string target = Path.Combine(root, "Rill");
        Rejected<OperationCanceledException>(() => Install(target, root,
            stage => AddMedia(stage, s => {}, new CancellationToken(true))));
        Rejected<OperationCanceledException>(() => Install(target, root, CheckAsset));
        // Fail on the first status update, before any HTTP request starts.
        Rejected<MediaFailure>(() => Install(target, root, stage =>
            AddMedia(stage, s => { throw new WebException(); }, CancellationToken.None)));
        if (Directory.GetFileSystemEntries(root).Length != 0) throw new Exception("Incomplete cleanup.");
        if (online)
            Install(target, root, stage => AddMedia(stage, s => {}, CancellationToken.None));
        else
            Install(target, root);
    }
}
