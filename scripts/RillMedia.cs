// Compiled only for Rill-Setup-Web.exe. The URLs, ZIP member names and both
// levels of SHA-256 pins come from scripts/fetch_media.py at build time.
using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Net;
using System.Security.Cryptography;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed class MediaFile
{
    internal readonly string Member, Hash;
    internal string Name { get { return Path.GetFileName(Member); } }

    internal MediaFile(string member, string hash)
    {
        Member = member;
        Hash = hash;
    }
}

internal sealed class MediaRelease
{
    const int MB = 1000000;
    const long MaxBytes = 256L * MB;
    readonly Uri url;
    readonly string hash;
    readonly MediaFile[] files;

    internal MediaRelease(string address, string digest, params MediaFile[] members)
    {
        url = new Uri(address);
        hash = digest;
        files = members;
    }

    internal static IEnumerable<string> Outputs()
    {
        foreach (var release in Payload.Releases)
            foreach (var file in release.files)
                yield return "Rill/media/" + file.Name;
    }

    // Keep the same exclusive handle from the first byte to checksum verification
    // and ZIP reads. No archive-supplied filename is used as a destination.
    internal static void Copy(Stream source, FileStream output, string expected, CancellationToken cancel,
                              Action<long> progress = null)
    {
        byte[] buffer = new byte[128 * 1024];
        using (var sha = SHA256.Create())
        {
            int count;
            while ((count = source.Read(buffer, 0, buffer.Length)) > 0)
            {
                cancel.ThrowIfCancellationRequested();
                long previous = output.Position;
                if (previous + count > MaxBytes) throw new InvalidDataException();
                sha.TransformBlock(buffer, 0, count, null, 0);
                output.Write(buffer, 0, count);
                if (progress != null && previous / MB != output.Position / MB)
                    progress(output.Position / MB);
            }
            sha.TransformFinalBlock(buffer, 0, 0);
            if (BitConverter.ToString(sha.Hash).Replace("-", "") != expected)
                throw new InvalidDataException();
        }
    }

    void Fetch(FileStream asset, string label, Action<string> report, CancellationToken cancel)
    {
        Uri next = url;
        for (int redirects = 0; redirects <= 5; ++redirects)
        {
            cancel.ThrowIfCancellationRequested();
            if (next.Scheme != Uri.UriSchemeHttps || !next.IsDefaultPort || next.UserInfo != "" ||
                (next.Host != "github.com" && next.Host != "release-assets.githubusercontent.com" &&
                 next.Host != "objects.githubusercontent.com" && next.Host != "github-releases.githubusercontent.com"))
                throw new InvalidDataException();

            var request = WebRequest.CreateHttp(next);
            request.AllowAutoRedirect = false;
            request.UserAgent = "Rill-Setup/" + Payload.Version;
            request.Timeout = request.ReadWriteTimeout = 30000;
            using (cancel.Register(request.Abort))
            using (var response = (HttpWebResponse)request.GetResponse())
            {
                int status = (int)response.StatusCode;
                if (status == 301 || status == 302 || status == 303 || status == 307 || status == 308)
                {
                    if (!Uri.TryCreate(next, response.Headers["Location"], out next))
                        throw new InvalidDataException();
                    continue;
                }
                if (status != 200 || response.ContentLength > MaxBytes)
                    throw new InvalidDataException();
                string total = response.ContentLength > 0 ? " of " + (response.ContentLength / MB) : "";
                using (var input = response.GetResponseStream())
                    Copy(input, asset, hash, cancel, mb => report(label + "  ·  " + mb + total + " MB"));
                return;
            }
        }
        throw new InvalidDataException();
    }

    static void Save(string directory, MediaFile file, Stream input, CancellationToken cancel)
    {
        using (var output = new FileStream(Path.Combine(directory, file.Name), FileMode.CreateNew,
                                           FileAccess.Write, FileShare.None))
        {
            Copy(input, output, file.Hash, cancel);
            output.Flush(true);
        }
    }

    internal void Unpack(FileStream asset, string directory, CancellationToken cancel)
    {
        asset.Position = 0;
        if (!url.AbsolutePath.EndsWith(".zip", StringComparison.Ordinal))
        {
            Save(directory, files[0], asset, cancel);
            return;
        }
        using (var archive = new ZipArchive(asset, ZipArchiveMode.Read, true))
        {
            foreach (var file in files)
            {
                cancel.ThrowIfCancellationRequested();
                var item = archive.GetEntry(file.Member);
                if (item == null || item.FullName != file.Member) throw new InvalidDataException();
                using (var input = item.Open()) Save(directory, file, input, cancel);
            }
        }
    }

    internal static void Install(string directory, Action<string> report, CancellationToken cancel)
    {
        ServicePointManager.SecurityProtocol = SecurityProtocolType.Tls12;
        int index = 0;
        foreach (var release in Payload.Releases)
        {
            string name = release.url.Segments[2].TrimEnd('/');
            if (name == "deno") name = "Deno";
            if (name == "FFmpeg-Builds") name = "FFmpeg";
            string label = "Downloading " + name + " (" + (++index) + " of " + Payload.Releases.Length + ")";
            report(label + "…");
            using (var asset = new FileStream(Path.Combine(directory, ".download"), FileMode.CreateNew,
                       FileAccess.ReadWrite, FileShare.None, 128 * 1024, FileOptions.DeleteOnClose))
            using (var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancel))
            {
                deadline.CancelAfter(TimeSpan.FromMinutes(10));
                release.Fetch(asset, label, report, deadline.Token);
                report("Checking " + name + "…");
                release.Unpack(asset, directory, cancel);
            }
        }
    }
}

internal sealed partial class RillSetup
{
    readonly CheckBox media = new CheckBox();
    CancellationTokenSource downloading;

    int AddMediaChoice()
    {
        media.Text = "Add YouTube and X media tools (optional)";
        media.SetBounds(26, 132, 430, 26);
        Controls.Add(media);
        Controls.Add(new Label {
            Text = "Downloads yt-dlp, Deno and FFmpeg from GitHub\n(about 150 MB).",
            Bounds = new Rectangle(45, 159, 410, 44),
            ForeColor = Color.FromArgb(168, 184, 206)
        });
        return 70;
    }

    void CancelDownload()
    {
        if (downloading == null) return;
        install.Enabled = false;
        install.Text = "Canceling…";
        downloading.Cancel();
    }

    void FinishDownload()
    {
        downloading = null;
        CancelButton = null;
        install.Enabled = false;
        install.Text = "Installing…";
        note.Text = "Finishing setup…";
    }

    sealed class MediaFailure : Exception
    {
        internal MediaFailure(string message, Exception cause) : base(message, cause) {}
    }

    static void AddMedia(string stage, Action<string> report, CancellationToken cancel)
    {
        string directory = Path.Combine(stage, "media");
        Folder(directory);
        try
        {
            MediaRelease.Install(directory, report, cancel);
        }
        catch (Exception error)
        {
            var webError = error as WebException;
            if (webError != null && webError.Response != null) webError.Response.Close();
            cancel.ThrowIfCancellationRequested();
            if (error is InvalidDataException)
                throw new MediaFailure("The media tools failed verification. Setup discarded the files.", error);
            if (error is WebException || error is IOException || error is OperationCanceledException)
                throw new MediaFailure("Setup couldn’t download the media tools. Check your connection and disk space.", error);
            throw;
        }
        Extract(stage, "MediaNotices.zip", Payload.NoticeHash, Payload.Notices);
    }

    async Task InstallWeb()
    {
        // Each attempt owns an isolated staging directory. A failure discards
        // that whole attempt before retrying or installing Core by itself.
        while (media.Checked)
        {
            using (var stop = new CancellationTokenSource())
            {
                downloading = stop;
                AcceptButton = null;
                CancelButton = install;
                install.Enabled = true;
                install.Text = "Cancel setup";
                try
                {
                    await Task.Run(() => Install(Target, Programs, stage => {
                        AddMedia(stage, message => Invoke(new Action(() => note.Text = message)), stop.Token);
                        Invoke(new Action(FinishDownload));
                        stop.Token.ThrowIfCancellationRequested();
                    }));
                    return;
                }
                catch (MediaFailure error)
                {
                    stop.Token.ThrowIfCancellationRequested();
                    FinishDownload();
                    var choice = MessageBox.Show(this, error.Message + "\n\nTry downloading the media tools again?" +
                        "\nYes — Retry\nNo — Install Core without media tools\nCancel — Stop setup",
                        "Rill setup", MessageBoxButtons.YesNoCancel, MessageBoxIcon.Warning);
                    if (choice == DialogResult.Cancel) throw new OperationCanceledException();
                    if (choice == DialogResult.No) break;
                }
                finally { downloading = null; }
            }
        }
        await Task.Run(() => Install(Target, Programs));
    }
}
