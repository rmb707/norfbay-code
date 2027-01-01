using System.Diagnostics;
using System.Text.Json;
using System.Text.RegularExpressions;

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

    public string Name => Origin.Host.Split('.')[0] + (Origin.Port is 443 or 7337 ? "" : $":{Origin.Port}");

    // Uri leaves the part after # out when it compares.
    public bool IsLink => Initial.Fragment.Length > 0;

    public bool Allows(Uri url) => url.Scheme == Uri.UriSchemeHttps && url.UserInfo.Length == 0 &&
        url.IdnHost == Origin.IdnHost && url.Port == Origin.Port;
}

/// The computers this PC has used, last one first, and those that answer on the owner's Tailscale network.
static class Computers
{
    static readonly string Saved = Path.Combine(Connect.Folder, "server.txt");
    static readonly HttpClient Web = new(new HttpClientHandler { AllowAutoRedirect = false, UseCookies = false })
        { Timeout = TimeSpan.FromSeconds(4), MaxResponseContentBufferSize = 65536 };

    public static List<Destination> Load()
    {
        try { return Read(File.ReadAllText(Saved)); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return []; }
    }

    public static List<Destination> Read(string text) =>
        text.Split('\n').Select(Destination.Parse).OfType<Destination>().Select(d => new Destination(d.Origin, d.Origin)).Distinct().ToList();

    /// Only the address is kept. A one-time link never reaches the disk.
    public static List<Destination> Remember(List<Destination> known, Destination used)
    {
        var plain = new Destination(used.Origin, used.Origin);
        List<Destination> now = [plain, .. known.Where(d => d != plain)];
        try {
            Directory.CreateDirectory(Connect.Folder);
            File.WriteAllLines(Saved, now.Select(d => d.Origin.AbsoluteUri));
        } catch (Exception e) when (e is IOException or UnauthorizedAccessException) { }
        return now;
    }

    public static async Task<List<Destination>> Find()
    {
        var peers = Peers(await Status());
        var answers = await Task.WhenAll(peers.Select(Answers));
        return peers.Where((_, i) => answers[i]).ToList();
    }

    /// NB Code says who it is before any sign-in.
    public static async Task<bool> Answers(Destination computer)
    {
        try {
            using var reply = JsonDocument.Parse(await Web.GetStringAsync(new Uri(computer.Origin, "/api/health")));
            return reply.RootElement.GetProperty("name").GetString()?.StartsWith("NB Code") == true;
        } catch (Exception) { return false; }
    }

    static async Task<string> Status()
    {
        var program = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Tailscale", "tailscale.exe");
        if (!File.Exists(program)) return "";
        try {
            using var run = Process.Start(new ProcessStartInfo(program, "status --json")
                { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, StandardOutputEncoding = System.Text.Encoding.UTF8 })!;
            using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(6));
            try { return await run.StandardOutput.ReadToEndAsync().WaitAsync(limit.Token); }
            catch (OperationCanceledException) { run.Kill(); return ""; }
        } catch (Exception) { return ""; }
    }

    /// The owner's own computers that are on. Machines shared by others, and phones, are left out.
    public static List<Destination> Peers(string status)
    {
        try {
            using var all = JsonDocument.Parse(status);
            var owner = all.RootElement.GetProperty("Self").GetProperty("UserID").GetInt64();
            return all.RootElement.GetProperty("Peer").EnumerateObject().Select(p => p.Value)
                .Where(p => p.GetProperty("Online").GetBoolean() && p.GetProperty("UserID").GetInt64() == owner &&
                            p.GetProperty("OS").GetString() is "linux" or "macOS" or "windows")
                .Select(p => Destination.Parse($"https://{p.GetProperty("DNSName").GetString()?.TrimEnd('.')}:7337"))
                .OfType<Destination>().OrderBy(d => d.Name).ToList();
        } catch (Exception e) when (e is JsonException or KeyNotFoundException or InvalidOperationException) { return []; }
    }
}
