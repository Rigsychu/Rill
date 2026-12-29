// Small per-user Windows bootstrapper. Rill itself and the native host are Rust.
// scripts/setup.py embeds the exact full ZIP, or Core for the web installer.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed partial class RillSetup : Form
{
    static readonly string Programs = Environment.GetFolderPath(Environment.SpecialFolder.Programs);
    static readonly string Local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
    static readonly string Target = Path.Combine(Local, "Programs", "Rill");
    readonly CheckBox browser = new CheckBox();
    readonly Label note = new Label();
    readonly Button install = new Button();
    readonly ProgressBar busy = new ProgressBar();

    static bool Exists(string path)
    {
        try { File.GetAttributes(path); return true; }
        catch (FileNotFoundException) { return false; }
        catch (DirectoryNotFoundException) { return false; }
    }

    static void Folder(string path)
    {
        if (String.IsNullOrEmpty(path) || !Path.IsPathRooted(path))
            throw new IOException("Windows did not provide the current user’s application folder.");
        Directory.CreateDirectory(path);
        if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
            throw new IOException("Choose the portable edition for redirected program folders.");
    }

    static void Extract(string stage, string resource, string digest, string[] files)
    {
        using (Stream data = Assembly.GetExecutingAssembly().GetManifestResourceStream(resource))
        using (var sha = SHA256.Create())
        {
            if (BitConverter.ToString(sha.ComputeHash(data)).Replace("-", "") != digest)
                throw new InvalidDataException("The application package is incomplete. Download a fresh copy.");
            data.Position = 0;
            using (var archive = new ZipArchive(data, ZipArchiveMode.Read))
            {
                var missing = new HashSet<string>(files, StringComparer.Ordinal);
                foreach (var item in archive.Entries)
                {
                    if (!missing.Remove(item.FullName) ||
                        !Regex.IsMatch(item.FullName, @"\ARill/(?:(?:media|media-notices|extension)/)?[a-zA-Z0-9_-][a-zA-Z0-9_.-]*(?<!\.)\z"))
                        throw new InvalidDataException("The package contains an unexpected item.");
                    string file = Path.Combine(stage, item.FullName.Substring(5).Replace('/', '\\'));
                    Folder(Path.GetDirectoryName(file));
                    using (var input = item.Open())
                    using (var output = new FileStream(file, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    {
                        input.CopyTo(output);
                        if (output.Length != item.Length) throw new InvalidDataException("Incomplete file.");
                        output.Flush(true);
                    }
                }
                if (missing.Count != 0) throw new InvalidDataException("Missing application files.");
            }
        }
    }

    static void RemoveFiles(string dir, IEnumerable<string> files)
    {
        foreach (string name in files)
        {
            string file = Path.Combine(dir, name.Substring(5).Replace('/', '\\'));
            string parent = Path.GetDirectoryName(file);
            if (Directory.Exists(parent) && (File.GetAttributes(parent) & FileAttributes.ReparsePoint) == 0)
                File.Delete(file);
        }
    }

    static void RemoveStage(string dir)
    {
        // Only known files in a unique, private staging directory. Do not
        // traverse browser-owned directories or replace an existing install.
        if (!Directory.Exists(dir) || (File.GetAttributes(dir) & FileAttributes.ReparsePoint) != 0) return;
        RemoveFiles(dir, Payload.Files);
#if WEB
        RemoveFiles(dir, Payload.Notices);
        RemoveFiles(dir, MediaRelease.Outputs());
#endif
        foreach (string folder in new [] {"extension", "media", "media-notices"})
        {
            string path = Path.Combine(dir,folder);
            if (Directory.Exists(path) && (File.GetAttributes(path) & FileAttributes.ReparsePoint) == 0)
                Directory.Delete(path, false);
        }
        Directory.Delete(dir, false);
    }

    static void Install(string target, string menu, Action<string> prepare = null)
    {
        string baseDir = Path.GetDirectoryName(target);
        Folder(baseDir);
        Folder(menu);
        string link = Path.Combine(menu, "Rill.lnk");
        if (Exists(target) || Exists(link))
            throw new IOException("Rill is already installed. Your files and settings were left unchanged.");
        string uid = Guid.NewGuid().ToString("N");
        string stage = Path.Combine(baseDir, ".Rill-" + uid);
        string pending = Path.Combine(menu, ".Rill-" + uid + ".lnk");
        if (Exists(stage) || Exists(pending)) throw new IOException("Please run setup again.");
        Folder(stage);
        try
        {
            Extract(stage, "Rill.zip", Payload.Hash, Payload.Files);
            if (prepare != null) prepare(stage);
            dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
            dynamic shortcut = shell.CreateShortcut(pending);
            shortcut.TargetPath = Path.Combine(target, "Rill.exe");
            shortcut.WorkingDirectory = target;
            shortcut.Description = "Rill download manager";
            shortcut.IconLocation = shortcut.TargetPath + ",0";
            shortcut.Save();
            Directory.Move(stage, target);
            try { File.Move(pending, link); }
            catch { Directory.Move(target, stage); throw; }
        }
        finally
        {
            if (File.Exists(pending)) File.Delete(pending);
            RemoveStage(stage);
        }
    }

    // Exercise the real installer without changing any registrations, user
    // program files or shortcuts. The test package is removed after validation.
    static void Verify()
    {
        string root = Path.Combine(Path.GetTempPath(), "Rill-test-" + Guid.NewGuid().ToString("N"));
        string target = Path.Combine(root, "Rill");
        string link = Path.Combine(root, "Rill.lnk");
        try
        {
            Install(target, root);
            if (!File.Exists(link) || !File.Exists(Path.Combine(target,"extension","manifest.json")))
                throw new IOException("Incomplete setup.");
#if WEB
            if (Exists(Path.Combine(target, "media")))
                throw new IOException("Core unexpectedly installed media files.");
            Extract(target, "MediaNotices.zip", Payload.NoticeHash, Payload.Notices);
#endif
            try { Install(target, root); throw new InvalidOperationException("Existing install replaced."); }
            catch (IOException) { }
        }
        finally
        {
            File.Delete(link);
            RemoveStage(target);
            if (Directory.Exists(root)) Directory.Delete(root, false);
        }
    }

    RillSetup()
    {
        Text = "Install Rill";
        Icon = System.Drawing.Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        AutoScaleDimensions = new SizeF(96F, 96F);
        ClientSize = new Size(478, 307);
        AutoScaleMode = AutoScaleMode.Dpi;
        FormBorderStyle = FormBorderStyle.FixedDialog;
        StartPosition = FormStartPosition.CenterScreen;
        MaximizeBox = MinimizeBox = false;
        BackColor = Color.FromArgb(15, 21, 33);
        ForeColor = Color.FromArgb(235, 242, 253);
        Font = new Font("Segoe UI", 10);
        var title = new Label {Text="Rill", AutoSize=true, Font=new Font("Segoe UI", 24, FontStyle.Bold),
            Location=new Point(21,15)};
        var version = new Label {Text=Payload.Version + "   /   Windows x64", AutoSize=true,
            ForeColor=Color.FromArgb(133, 195, 249), Location=new Point(100,34)};
        var detail = new Label {Text="Download manager, media tools and browser extension.\nInstalled for your Windows account, with a Start menu shortcut.",
            Bounds=new Rectangle(26,78,430,53)};
        int extra = 0;
#if WEB
        detail.Text = "Download manager and browser extension.\nInstalls for this Windows account with a Start menu shortcut.";
        extra = AddMediaChoice();
        ClientSize = new Size(478, 307 + extra);
#endif
        browser.SetBounds(26,137 + extra,430,26);
        browser.Checked = true;
        browser.Text = "Show Chrome or Helium setup after installation";
        note.SetBounds(26,173 + extra,427,50);
        note.Text = "You decide whether to connect your browser. You can also do this later in Rill.";
        note.ForeColor = Color.FromArgb(168, 184, 206);
        busy.SetBounds(26,225 + extra,425,4);
        busy.Visible = false;
        busy.Style = ProgressBarStyle.Marquee;
        install.SetBounds(26,244 + extra,426,41);
        install.Text = "Install and open Rill";
        install.BackColor = Color.FromArgb(82, 208, 255);
        install.ForeColor = Color.FromArgb(6, 23, 37);
        install.FlatStyle = FlatStyle.Flat;
        install.FlatAppearance.BorderSize = 0;
        install.Font = new Font("Segoe UI", 10, FontStyle.Bold);
        install.Click += Begin;
        Controls.AddRange(new Control[]{title, version, detail, browser, note, busy, install});
        AcceptButton = install;
        FormClosing += (sender,e) => {
            if (!busy.Visible) return;
            e.Cancel = true;
#if WEB
            CancelDownload();
#endif
        };
    }

    async void Begin(object sender, EventArgs e)
    {
#if WEB
        if (busy.Visible) { CancelDownload(); return; }
        media.Enabled = false;
#endif
        bool setup = browser.Checked;
        install.Enabled = browser.Enabled = false;
        busy.Visible = true;
        install.Text = "Installing…";
        note.Text = "Checking and unpacking the application files…";
        try
        {
#if WEB
            await InstallWeb();
#else
            await Task.Run(() => Install(Target, Programs));
#endif
            string exe = Path.Combine(Target, "Rill.exe");
            var start = new ProcessStartInfo(exe) { WorkingDirectory = Target, UseShellExecute = false };
            if (setup) start.Arguments = "--welcome";
            Process.Start(start);
            busy.Visible = false;
            Close();
        }
        catch (OperationCanceledException)
        {
            busy.Visible = false;
            Close();
        }
        catch (Exception error)
        {
            busy.Visible = false;
            MessageBox.Show(this, error.Message, "Rill setup", MessageBoxButtons.OK, MessageBoxIcon.Information);
            Close();
        }
    }

    [STAThread]
    static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "--verify")
        {
            try { Verify(); return 0; }
            catch (Exception error) { Console.Error.WriteLine(error); return 1; }
        }
        if (args.Length != 0) return 2;
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
        Application.Run(new RillSetup());
        return 0;
    }
}
