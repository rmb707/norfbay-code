using System.Diagnostics;
using System.Text.RegularExpressions;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

record Destination(Uri Origin, Uri Initial)
{
    public static Destination? Parse(string input)
    {
        var value = input.Trim();
        if (!Regex.IsMatch(value, @"\Ahttps://[A-Za-z0-9.-]+(:[0-9]+)?/?(#allow=[0-9a-f]{32})?\z") ||
            !Uri.TryCreate(value, UriKind.Absolute, out var uri) || uri.HostNameType != UriHostNameType.Dns ||
            !uri.Host.Contains('.') || uri.IsLoopback || uri.Port == 0 ||
            uri.Host.EndsWith(".localhost", StringComparison.OrdinalIgnoreCase) ||
            uri.Host.Split('.').Any(s => s.Length == 0 || s.StartsWith('-') || s.EndsWith('-'))) return null;
        return new(new Uri(uri.GetLeftPart(UriPartial.Authority)), uri);
    }

    public bool Allows(Uri url) => url.Scheme == Uri.UriSchemeHttps && url.UserInfo.Length == 0 &&
        url.IdnHost == Origin.IdnHost && url.Port == Origin.Port;
}

sealed class Connect : Form
{
    static readonly string Folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "NB Code Connect");
    static readonly string Preference = Path.Combine(Folder, "server.txt");
    readonly TextBox address = new() { PlaceholderText = "HTTPS server address or one-time link", AccessibleName = "Server address or one-time link" };
    readonly Label problem = new() { ForeColor = Color.Firebrick, AutoSize = true, MaximumSize = new Size(440,0) };
    readonly TableLayoutPanel chooser = new() { ColumnCount = 1, AutoSize = true, Padding = new Padding(16) };
    readonly Button join = new() { Text = "Connect to server", Height = 42 };
    readonly Button local = new() { Text = "Start local server", Height = 42 };
    readonly Button retry = new() { Text = "Retry", Height = 38, Visible = false };
    readonly Button back = new() { Text = "Choose server", Dock = DockStyle.Top, Height = 34, Visible = false };
    WebView2? view;
    Destination? selected;
    readonly System.Windows.Forms.Timer timeout = new() { Interval = 20000 };

    public Connect()
    {
        Text = "NB Code Connect";
        Font = new Font("Segoe UI", 10);
        Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        AutoScaleMode = AutoScaleMode.Dpi;
        StartPosition = FormStartPosition.CenterScreen;
        MinimumSize = new Size(500,470);
        ClientSize = new Size(660,540);
        chooser.Controls.Add(new Label { Text = "Where do you want to work?", Font = new Font(Font.FontFamily,17,FontStyle.Bold), AutoSize = true });
        chooser.Controls.Add(new Label { Text = "Use the projects and agents on your other computer.", AutoSize = true });
        chooser.Controls.Add(address);
        chooser.Controls.Add(join);
        chooser.Controls.Add(problem);
        chooser.Controls.Add(retry);
        chooser.Controls.Add(new Label { Text = "Or start an independent workspace on this PC.", AutoSize = true });
        chooser.Controls.Add(local);
        foreach (Control item in chooser.Controls) {
            item.Dock = DockStyle.Fill;
            item.Margin = new Padding(6,6,6,6);
        }
        Controls.Add(chooser);
        Controls.Add(back);
        Resize += (_,_) => CenterChoices();
        Shown += (_,_) => CenterChoices();
        AcceptButton = join;
        join.Click += async (_,_) => await Open(address.Text);
        retry.Click += async (_,_) => await Open(address.Text);
        back.Click += (_,_) => Choose("");
        local.Click += (_,_) => StartLocal();
        timeout.Tick += (_,_) => Offline();
        FormClosed += (_,_) => timeout.Dispose();
        try {
            if (File.Exists(Preference)) address.Text = Destination.Parse(File.ReadAllText(Preference))?.Origin.AbsoluteUri ?? "";
        } catch (IOException) { problem.Text = "Enter the server address again."; }
    }

    void CenterChoices()
    {
        chooser.Width = Math.Min(ClientSize.Width-20, 530);
        chooser.Location = new Point(Math.Max(0,(ClientSize.Width-chooser.Width)/2),Math.Max(0,(ClientSize.Height-chooser.Height)/2));
    }

    void Choose(string reason)
    {
        timeout.Stop();
        var old = view;
        view = null;
        old?.Dispose();
        back.Visible = false;
        chooser.Visible = true;
        retry.Visible = reason.Length > 0;
        problem.Text = reason;
        Text = "NB Code Connect";
        AcceptButton = join;
        CenterChoices();
        address.Focus();
    }

    void Offline() => Choose($"{selected?.Origin.Host} doesn’t answer. Check Tailscale and retry.");

    async Task Open(string input)
    {
        var target = Destination.Parse(input);
        address.Clear();
        address.ClearUndo();
        if (target == null) { Choose("Enter an HTTPS origin or the complete one-time HTTPS link."); return; }
        address.Text = target.Origin.AbsoluteUri;
        selected = new(target.Origin,target.Origin);
        chooser.Visible = false;
        back.Visible = true;
        AcceptButton = null;
        Text = $"Connecting to {target.Origin.Host}…";
        var browser = new WebView2 { Dock = DockStyle.Fill, AllowExternalDrop = false };
        view = browser;
        Controls.Add(browser);
        back.BringToFront();
        timeout.Start();
        try {
            Directory.CreateDirectory(Folder);
            File.WriteAllText(Preference,address.Text);
            var environment = await CoreWebView2Environment.CreateAsync(null,Path.Combine(Folder,"Browser"));
            if (view != browser) return;
            await browser.EnsureCoreWebView2Async(environment);
            if (view != browser) return;
            var web = browser.CoreWebView2;
            web.Settings.AreHostObjectsAllowed = false;
            web.Settings.IsWebMessageEnabled = false;
            web.Settings.AreDevToolsEnabled = false;
            var origin = selected!;
            web.NavigationStarting += (_,e) => {
                if (!Uri.TryCreate(e.Uri,UriKind.Absolute,out var url) || !origin.Allows(url)) e.Cancel = true;
            };
            web.NewWindowRequested += (_,e) => {
                e.Handled = true;
                if (!e.IsUserInitiated || !Uri.TryCreate(e.Uri,UriKind.Absolute,out var url)) return;
                if (origin.Allows(url)) web.Navigate(url.AbsoluteUri);
                else if (url.Scheme == Uri.UriSchemeHttps) Process.Start(new ProcessStartInfo(url.AbsoluteUri){UseShellExecute=true});
            };
            web.NavigationCompleted += (_,e) => {
                if (view != browser || e.WebErrorStatus == CoreWebView2WebErrorStatus.OperationCanceled) return;
                timeout.Stop();
                if (e.HttpStatusCode == 401 || e.HttpStatusCode == 403) {
                    BeginInvoke(new Action(() => {
                        if (view == browser) Choose("This server refused access. Check your Tailscale account or use a new one-time link from the owner.");
                    }));
                    return;
                }
                if (!e.IsSuccess || e.HttpStatusCode >= 500) { BeginInvoke(new Action(() => { if(view==browser) Offline(); })); return; }
                Text = "NB Code · " + origin.Origin.Host;
                browser.Focus();
            };
            web.Navigate(target.Initial.AbsoluteUri);
        } catch (Exception) {
            if (view == browser) Choose("Cannot open the server window. Check Microsoft Edge WebView2 and try again.");
        }
    }

    static ProcessStartInfo LocalCommand()
    {
        var app = Path.Combine(AppContext.BaseDirectory,"Local","nb-code-desktop.exe");
        var info = new ProcessStartInfo(app) { UseShellExecute = false, WorkingDirectory = Path.GetDirectoryName(app)! };
        foreach (var key in info.Environment.Keys.Where(k=>k.StartsWith("NB_",StringComparison.OrdinalIgnoreCase)).ToArray())
            info.Environment.Remove(key);
        info.Environment["NB_CODE_HOME"] = Path.Combine(Folder,"Local");
        info.Environment["NB_CODE_PORT"] = "7348";
        info.Environment["NB_CODE_INTERNAL_URL"] = "http://127.0.0.1:7348";
        return info;
    }

    void StartLocal()
    {
        if (MessageBox.Show(this,"Start a separate local workspace on this computer? Existing projects and automations are not copied.",
                            "Start local server",MessageBoxButtons.OKCancel,MessageBoxIcon.Question,MessageBoxDefaultButton.Button2) != DialogResult.OK) return;
        try {
            var info = LocalCommand();
            if (!File.Exists(info.FileName) || !File.Exists(Path.Combine(info.WorkingDirectory,"nbd.exe")))
                throw new FileNotFoundException();
            using var launched = Process.Start(info);
            if (launched == null) throw new InvalidOperationException();
            Close();
        } catch (Exception) { problem.Text = "Could not start the local desktop. Check the installation."; }
    }

    // Keep the runtime and browser switches under the signed-in desktop's control.
    static void ClearBrowserOverrides()
    {
        foreach (var name in Environment.GetEnvironmentVariables().Keys.Cast<string>())
            if (name.StartsWith("WEBVIEW2_", StringComparison.OrdinalIgnoreCase))
                Environment.SetEnvironmentVariable(name, null, EnvironmentVariableTarget.Process);
    }

    [STAThread]
    static int Main(string[] args)
    {
        ClearBrowserOverrides();
        if (args.SequenceEqual(new[]{"--self-test"})) {
            Environment.SetEnvironmentVariable("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS","test-only");
            Environment.SetEnvironmentVariable("webview2_test_option","test-only");
            ClearBrowserOverrides();
            if (Environment.GetEnvironmentVariables().Keys.Cast<string>().Any(k => k.StartsWith("WEBVIEW2_",StringComparison.OrdinalIgnoreCase))) return 4;
            var host = "https://build.example.com:7337";
            var pair = host + "/#allow=" + new string('a',32);
            var link = Destination.Parse(pair);
            if (link == null || link.Origin.Fragment != "" || link.Initial.AbsoluteUri != pair ||
                !link.Allows(new Uri(host+"/?thread=one")) || link.Allows(new Uri("https://build.example.com")) ||
                link.Allows(new Uri("https://build.example.com.other.test:7337"))) return 1;
            foreach (var bad in new[]{"http://host.example", "https://127.0.0.1", host+"/bad", host+"/#allow=1234",
                                      "https://user@host.example", host+"?x=1", "file:///example", "https://host.localhost"})
                if (Destination.Parse(bad) != null) return 2;
            var cmd=LocalCommand();
            if(cmd.Environment["NB_CODE_PORT"]!="7348" || cmd.Environment["NB_CODE_HOME"]!=Path.Combine(Folder,"Local") ||
                cmd.Environment.ContainsKey("NB_CODE_REPO_ROOT")) return 3;
            return 0;
        }
        ApplicationConfiguration.Initialize();
        Application.Run(new Connect());
        return 0;
    }
}
