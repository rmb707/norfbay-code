using System.Diagnostics;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

sealed class Connect : TitleWindow
{
    public static readonly string Folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "NB Code Connect");
    static readonly string Placement = Path.Combine(Folder, "window.json");
    static readonly JsonSerializerOptions Wire = new(JsonSerializerDefaults.Web);

    readonly Button switcher = new() { FlatStyle = FlatStyle.Flat, TabStop = true, Visible = false, AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink, AccessibleName = "Switch computer" };
    readonly ContextMenuStrip menu = new() { ShowImageMargin = false, ShowCheckMargin = true };
    // The start page is the app's own and may talk to this window. A computer's page never may.
    readonly WebView2 home = new() { Dock = DockStyle.Fill, AllowExternalDrop = false };
    WebView2? page;
    CoreWebView2Environment? environment;
    Destination? current, target;
    List<Destination> known = Computers.Load(), found = [];
    string view = "choose", problem = "";
    bool ready, searching, add, maximized;
    readonly System.Windows.Forms.Timer timeout = new() { Interval = 20000 }, again = new() { Interval = 5000 };

    public Connect()
    {
        Text = Caption = "NB Code";
        Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        AutoScaleMode = AutoScaleMode.None;
        Rescale();
        Place();
        switcher.FlatAppearance.BorderSize = 0;
        switcher.Click += (_, _) => OpenMenu();
        switcher.Paint += (_, e) => Glyph(e.Graphics, "\uE70D", new Rectangle(switcher.Width - Scaled(22), 0, Scaled(16), switcher.Height), Ink, DeviceDpi);
        menu.HandleCreated += (_, _) => { var round = 2; DwmSetWindowAttribute(menu.Handle, 33, ref round, 4); };
        Controls.Add(home);
        Controls.Add(switcher);
        timeout.Tick += (_, _) => Offline();
        again.Tick += async (_, _) => await TryAgain();
        Shown += async (_, _) => await Start();
        Activated += async (_, _) => await TakeColor();
        Resize += (_, _) => { if (WindowState != FormWindowState.Minimized) maximized = WindowState == FormWindowState.Maximized; };
        DpiChanged += (_, _) => Rescale();
        FormClosing += (_, _) => KeepPlace();
        FormClosed += (_, _) => { timeout.Dispose(); again.Dispose(); };
    }

    void Rescale()
    {
        Font = menu.Font = new Font("Segoe UI", Scaled(12), GraphicsUnit.Pixel);
        MinimumSize = new Size(Scaled(480), Scaled(480));
        switcher.Padding = new Padding(0, 0, Scaled(16), 0);
    }

    async Task Start()
    {
        try {
            Directory.CreateDirectory(Folder);
            environment = await CoreWebView2Environment.CreateAsync(null, Path.Combine(Folder, "Browser"));
            home.DefaultBackgroundColor = Bar;
            await home.EnsureCoreWebView2Async(environment);
        } catch (System.Runtime.InteropServices.COMException e) when (e.HResult == unchecked((int)0x8007139F)) {
            // Edge doesn't share its data with a window that scales differently, as those before this version do.
            if (MessageBox.Show(this, "An earlier version of NB Code is still open. Close its window, then choose Retry.", "NB Code",
                                MessageBoxButtons.RetryCancel, MessageBoxIcon.Information) == DialogResult.Retry) Application.Restart();
            else Close();
            return;
        } catch (Exception) {
            MessageBox.Show(this, "NB Code needs Microsoft Edge WebView2. Install or repair it, then open NB Code again.", "NB Code", MessageBoxButtons.OK, MessageBoxIcon.Warning);
            Close();
            return;
        }
        Limit(home.CoreWebView2);
        home.CoreWebView2.Settings.IsWebMessageEnabled = true;
        home.CoreWebView2.Settings.AreDefaultContextMenusEnabled = false;
        home.CoreWebView2.NavigationStarting += (_, e) => e.Cancel = ready;
        home.CoreWebView2.ProcessFailed += (_, e) => {
            if (e.ProcessFailedKind is CoreWebView2ProcessFailedKind.BrowserProcessExited or CoreWebView2ProcessFailedKind.RenderProcessExited) BeginInvoke(Restart);
        };
        home.CoreWebView2.NewWindowRequested += (_, e) => e.Handled = true;
        home.CoreWebView2.WebMessageReceived += async (_, e) => {
            using var said = JsonDocument.Parse(e.WebMessageAsJson);
            var address = said.RootElement.TryGetProperty("address", out var value) ? value.GetString() : null;
            await Do(said.RootElement.GetProperty("do").GetString(), address ?? "");
        };
        using var source = new StreamReader(typeof(Connect).Assembly.GetManifestResourceStream("start.html")!);
        home.NavigateToString(source.ReadToEnd().Replace("data-look=\"dark\"", Dark ? "data-look=\"dark\"" : "data-look=\"light\""));
        var search = Search();
        if (known.Count > 0) await Open(known[0]);
        await search;
    }

    async Task Do(string? what, string address)
    {
        switch (what) {
            case "ready": ready = true; Tell(); break;
            case "open":
                if (Destination.Parse(address) is { } to) await Open(to);
                else { problem = "That isn’t an https address or a complete one-time link."; Tell(); }
                break;
            case "retry": if (target != null) await Open(target); break;
            case "choose": Choose(); break;
            case "find": await Search(); break;
            case "back": Back(); break;
            case "local": StartLocal(); break;
        }
    }

    void Tell()
    {
        if (!ready) return;
        home.CoreWebView2.PostWebMessageAsJson(JsonSerializer.Serialize(new {
            view, problem, searching, add, look = Dark ? "dark" : "light", bar = ColorTranslator.ToHtml(Bar), name = target?.Name, back = current?.Name, local = File.Exists(LocalCommand().FileName),
            computers = All().Select(c => new { name = c.Name, address = c.Origin.AbsoluteUri, online = c == current || found.Contains(c) }),
        }, Wire));
        add = false;
    }

    IEnumerable<Destination> All() => known.Concat(found).Distinct();

    async Task Search()
    {
        if (searching) return;
        searching = true;
        Tell();
        var used = known.ToArray();
        var network = Computers.Find();
        var answers = await Task.WhenAll(used.Select(Computers.Answers));
        found = used.Where((_, i) => answers[i]).Union(await network).ToList();
        searching = false;
        if (IsDisposed) return;
        Tell();
        // Rows that move while the menu is open would put another one under the pointer.
        if (menu.Visible) foreach (ToolStripItem item in menu.Items) if (item.Tag is Destination computer) item.Text = Label(computer);
    }

    /// Shows the start page. A computer that is open stays open behind it.
    void Show(string what, string why = "")
    {
        view = what;
        problem = why;
        home.Visible = true;
        home.BringToFront();
        switcher.Visible = false;
        Caption = Text = "NB Code";
        Invalidate();
        Tell();
        home.Focus();
    }

    void Choose(string why = "")
    {
        StopTrying();
        Show("choose", why);
    }

    void Back()
    {
        if (current == null || page == null) return;
        StopTrying();
        home.Visible = false;
        Caption = "";
        Text = $"{current.Name} · NB Code";
        switcher.Visible = true;
        page.Focus();
    }

    /// Ends an attempt to connect. What is open already stays.
    void StopTrying()
    {
        timeout.Stop();
        again.Stop();
        target = null;
        if (current != null) return;
        page?.Dispose();
        page = null;
    }

    void Offline()
    {
        var tried = target;
        StopTrying();
        target = tried;
        Show("offline");
        again.Start();
    }

    async Task TryAgain()
    {
        var waiting = target;
        if (waiting != null && await Computers.Answers(waiting) && again.Enabled && target == waiting) await Open(waiting);
    }

    async Task Open(Destination to)
    {
        if (to.Origin == current?.Origin && !to.IsLink) { Back(); return; }
        current = null;
        StopTrying();
        target = to;
        Show("connecting");
        var browser = new WebView2 { Dock = DockStyle.Fill, AllowExternalDrop = false, DefaultBackgroundColor = Bar };
        page = browser;
        Controls.Add(browser);
        home.BringToFront();
        timeout.Start();
        try {
            await browser.EnsureCoreWebView2Async(environment);
        } catch (Exception) {
            if (page == browser) Choose("The window for this computer didn’t open. Try again.");
            return;
        }
        if (page != browser) return;
        var web = browser.CoreWebView2;
        Limit(web);
        web.Settings.IsWebMessageEnabled = false;
        web.NavigationStarting += (_, e) => {
            if (!Uri.TryCreate(e.Uri, UriKind.Absolute, out var url) || !to.Allows(url)) e.Cancel = true;
        };
        web.NewWindowRequested += (_, e) => {
            e.Handled = true;
            if (!e.IsUserInitiated || !Uri.TryCreate(e.Uri, UriKind.Absolute, out var url)) return;
            if (to.Allows(url)) web.Navigate(url.AbsoluteUri);
            else if (url.Scheme == Uri.UriSchemeHttps) {
                try { Process.Start(new ProcessStartInfo(url.AbsoluteUri) { UseShellExecute = true }); }
                catch (System.ComponentModel.Win32Exception) { }
            }
        };
        web.NavigationCompleted += (_, e) => {
            if (page != browser || e.WebErrorStatus == CoreWebView2WebErrorStatus.OperationCanceled) return;
            // A page that turns into a download ends like this, and the one before it stays.
            if (current != null && e.WebErrorStatus == CoreWebView2WebErrorStatus.ConnectionAborted) return;
            // The page can't be taken away while it reports.
            BeginInvoke(new Action(async () => { if (page == browser) await Arrived(to, e.IsSuccess, e.HttpStatusCode); }));
        };
        web.ProcessFailed += (_, e) => {
            if (e.ProcessFailedKind == CoreWebView2ProcessFailedKind.RenderProcessExited) BeginInvoke(() => { if (page == browser) web.Reload(); });
        };
        web.Navigate(to.Initial.AbsoluteUri);
    }

    /// The start page ended, and with Edge's own process every other page too. Asking first keeps a crash that repeats from going round.
    void Restart()
    {
        ready = false;
        current = null;
        StopTrying();
        if (MessageBox.Show(this, "The part of Microsoft Edge that shows NB Code stopped. Your work goes on, on the other computer.", "NB Code",
                            MessageBoxButtons.RetryCancel, MessageBoxIcon.Warning) == DialogResult.Retry) Application.Restart();
        else Close();
    }

    async Task Arrived(Destination at, bool success, int status)
    {
        timeout.Stop();
        // Edge writes down what was opened, and a link lets someone in.
        if (at.IsLink) _ = page!.CoreWebView2.Profile.ClearBrowsingDataAsync(CoreWebView2BrowsingDataKinds.BrowsingHistory);
        if (status is 401 or 403) {
            current = null;
            Choose($"{at.Name} doesn’t let this PC in. Check your Tailscale account, or add it with a new one-time link.");
            return;
        }
        if (!success || status >= 500) {
            var choosing = current != null && home.Visible;
            target = current ?? at;
            current = null;
            if (choosing) Choose();
            else Offline();
            return;
        }
        // A reload behind the start page leaves it where it is.
        if (current != null) return;
        current = new Destination(at.Origin, at.Origin);
        known = Computers.Remember(known, current);
        switcher.Text = current.Name;
        switcher.AccessibleName = $"{current.Name}, switch computer";
        Back();
        await TakeColor();
    }

    static void Limit(CoreWebView2 web)
    {
        web.Settings.AreHostObjectsAllowed = false;
        web.Settings.AreDevToolsEnabled = false;
    }

    /// The title bar takes the color of the theme that is chosen in the page.
    async Task TakeColor()
    {
        if (current == null) return;
        try {
            if (page?.CoreWebView2 is not { } web) return;
            var said = await web.ExecuteScriptAsync("document.querySelector('meta[name=\"theme-color\"]')?.content");
            if (Regex.Match(said, "^\"(#[0-9a-fA-F]{6})\"$") is { Success: true } color && !IsDisposed) Recolor(ColorTranslator.FromHtml(color.Groups[1].Value));
        } catch (Exception e) when (e is InvalidOperationException or System.Runtime.InteropServices.COMException) { }
    }

    protected override void Recolor(Color bar)
    {
        base.Recolor(bar);
        switcher.BackColor = Bar;
        switcher.ForeColor = Ink;
        switcher.FlatAppearance.MouseOverBackColor = switcher.FlatAppearance.MouseDownBackColor = Lifted;
        menu.Renderer = new MenuLook(new MenuColors(Lifted, Dark ? Color.FromArgb(28, 28, 35) : Color.White));
        menu.ForeColor = Ink;
        Tell();
    }

    protected override void OnLayout(LayoutEventArgs e)
    {
        base.OnLayout(e);
        switcher.Location = new Point(Scaled(34), (BarHeight - switcher.Height) / 2);
    }

    void OpenMenu()
    {
        FillMenu();
        menu.Show(switcher, new Point(0, switcher.Height + Scaled(4)));
        _ = Search();
    }

    string Label(Destination computer) =>
        searching || computer == current || found.Contains(computer) ? computer.Name : $"{computer.Name} (not answering)";

    void FillMenu()
    {
        menu.SuspendLayout();
        menu.Items.Clear();
        foreach (var computer in All()) {
            var item = new ToolStripMenuItem(Label(computer)) { Checked = computer == current, Tag = computer };
            item.Click += async (_, _) => await Open(computer);
            menu.Items.Add(item);
        }
        if (File.Exists(LocalCommand().FileName)) menu.Items.Add("This PC, separate workspace", null, (_, _) => StartLocal());
        menu.Items.Add(new ToolStripSeparator());
        menu.Items.Add("Add a computer…", null, (_, _) => { add = true; Choose(); });
        menu.Items.Add("Reload", null, (_, _) => page?.CoreWebView2?.Reload());
        foreach (ToolStripItem item in menu.Items) { item.Padding = new Padding(0, Scaled(4), Scaled(12), Scaled(4)); item.ForeColor = Ink; }
        menu.ResumeLayout();
    }

    void Place()
    {
        var screen = Screen.PrimaryScreen!.WorkingArea;
        Size = new Size(Math.Min(Scaled(1320), screen.Width), Math.Min(Scaled(850), screen.Height));
        StartPosition = FormStartPosition.CenterScreen;
        try {
            if (JsonSerializer.Deserialize<Spot>(File.ReadAllText(Placement)) is not { } was) return;
            var place = new Rectangle(was.X, was.Y, was.Width, was.Height);
            // Its title bar has to be within reach, also after a screen was unplugged.
            if (Screen.AllScreens.Any(s => Rectangle.Intersect(s.WorkingArea, new Rectangle(place.X, place.Y, place.Width, BarHeight)) is { Width: > 100, Height: > 10 })) {
                StartPosition = FormStartPosition.Manual;
                Bounds = place;
            }
            if (was.Maximized) WindowState = FormWindowState.Maximized;
        } catch (Exception e) when (e is IOException or JsonException or UnauthorizedAccessException) { }
    }

    void KeepPlace()
    {
        var place = WindowState == FormWindowState.Normal ? Bounds : RestoreBounds;
        try {
            File.WriteAllText(Placement, JsonSerializer.Serialize(new Spot(place.X, place.Y, place.Width, place.Height, maximized)));
        } catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
    }

    static ProcessStartInfo LocalCommand()
    {
        var app = Path.Combine(AppContext.BaseDirectory, "Local", "nb-code-desktop.exe");
        var info = new ProcessStartInfo(app) { UseShellExecute = false, WorkingDirectory = Path.GetDirectoryName(app)! };
        foreach (var key in info.Environment.Keys.Where(k => k.StartsWith("NB_", StringComparison.OrdinalIgnoreCase)).ToArray())
            info.Environment.Remove(key);
        info.Environment["NB_CODE_HOME"] = Path.Combine(Folder, "Local");
        info.Environment["NB_CODE_PORT"] = "7348";
        info.Environment["NB_CODE_INTERNAL_URL"] = "http://127.0.0.1:7348";
        return info;
    }

    /// The workspace on this PC is a program with a window of its own, which has no way back to the other computers.
    /// So it isn't opened by itself next time, and this window waits in the taskbar.
    void StartLocal()
    {
        try {
            var info = LocalCommand();
            if (!File.Exists(Path.Combine(info.WorkingDirectory, "nbd.exe"))) throw new FileNotFoundException();
            using var launched = Process.Start(info) ?? throw new InvalidOperationException();
            if (current != null) return;
            Choose();
            WindowState = FormWindowState.Minimized;
        } catch (Exception) { Choose("The workspace on this PC didn’t start. Install NB Code Connect again."); }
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
        if (args.SequenceEqual(new[] { "--self-test" })) return SelfTest();
        ApplicationConfiguration.Initialize();
        Application.Run(new Connect());
        return 0;
    }

    static int SelfTest()
    {
        Environment.SetEnvironmentVariable("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "test-only");
        Environment.SetEnvironmentVariable("webview2_test_option", "test-only");
        ClearBrowserOverrides();
        if (Environment.GetEnvironmentVariables().Keys.Cast<string>().Any(k => k.StartsWith("WEBVIEW2_", StringComparison.OrdinalIgnoreCase))) return 4;
        var host = "https://build.example.com:7337";
        var pair = host + "/#allow=" + new string('a', 32);
        var link = Destination.Parse(pair);
        if (link == null || link.Origin.Fragment != "" || link.Initial.AbsoluteUri != pair || !link.IsLink || Destination.Parse(host)!.IsLink || link.Name != "build" || Destination.Parse("https://build.example.com:7400")?.Name != "build:7400" ||
            !link.Allows(new Uri(host + "/?thread=one")) || link.Allows(new Uri("https://build.example.com")) ||
            link.Allows(new Uri("https://build.example.com.other.test:7337"))) return 1;
        foreach (var bad in new[] { "http://host.example", "https://127.0.0.1", host + "/bad", host + "/#allow=1234",
                                    "https://user@host.example", host + "?x=1", "file:///example", "https://host.localhost" })
            if (Destination.Parse(bad) != null) return 2;
        var cmd = LocalCommand();
        if (cmd.Environment["NB_CODE_PORT"] != "7348" || cmd.Environment["NB_CODE_HOME"] != Path.Combine(Folder, "Local") ||
            cmd.Environment.ContainsKey("NB_CODE_REPO_ROOT")) return 3;
        // The list starts with the one address that earlier versions saved, and never brings a one-time link back.
        var saved = Computers.Read($"{host}/\r\n{pair}\nnot an address\nhttps://other.example.com\n");
        if (saved.Count != 2 || saved[0].Initial.AbsoluteUri != host + "/" || saved[1].Name != "other") return 5;
        var peers = Computers.Peers("""
            {"Self":{"UserID":1},"Peer":{
              "a":{"DNSName":"mine.example.ts.net.","UserID":1,"Online":true,"OS":"linux"},
              "b":{"DNSName":"off.example.ts.net.","UserID":1,"Online":false,"OS":"linux"},
              "c":{"DNSName":"shared.example.ts.net.","UserID":2,"Online":true,"OS":"windows"},
              "d":{"DNSName":"phone.example.ts.net.","UserID":1,"Online":true,"OS":"iOS"}}}
            """);
        if (peers.Count != 1 || peers[0].Origin.AbsoluteUri != "https://mine.example.ts.net:7337/" || Computers.Peers("").Count != 0 || Computers.Peers("{}").Count != 0) return 6;
        return 0;
    }

    static void Glyph(Graphics on, string glyph, Rectangle place, Color ink, int dpi)
    {
        using var font = new Font(GlyphFont, 9 * dpi / 96, GraphicsUnit.Pixel);
        TextRenderer.DrawText(on, glyph, font, place, ink, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPadding);
    }

    record Spot(int X, int Y, int Width, int Height, bool Maximized);

    sealed class MenuLook(MenuColors colors) : ToolStripProfessionalRenderer(colors)
    {
        protected override void OnRenderItemCheck(ToolStripItemImageRenderEventArgs e) => Glyph(e.Graphics, "\uE73E", e.ImageRectangle, e.Item.ForeColor, e.ToolStrip!.DeviceDpi);
    }

    sealed class MenuColors(Color lifted, Color back) : ProfessionalColorTable
    {
        public override Color ToolStripDropDownBackground => back;
        public override Color ImageMarginGradientBegin => back;
        public override Color ImageMarginGradientMiddle => back;
        public override Color ImageMarginGradientEnd => back;
        public override Color MenuBorder => lifted;
        public override Color MenuItemBorder => lifted;
        public override Color MenuItemSelected => lifted;
        public override Color MenuItemSelectedGradientBegin => lifted;
        public override Color MenuItemSelectedGradientEnd => lifted;
        public override Color SeparatorDark => lifted;
        public override Color SeparatorLight => lifted;
    }
}
