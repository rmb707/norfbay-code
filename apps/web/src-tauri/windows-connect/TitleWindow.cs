using System.Runtime.InteropServices;
using Microsoft.Win32;

/// A window whose title bar is part of the app. Windows still moves, snaps and resizes it.
class TitleWindow : Form
{
    const int HtClient = 1, HtCaption = 2, HtMinimize = 8, HtMaximize = 9, HtTop = 12, HtTopLeft = 13, HtTopRight = 14, HtClose = 20;
    protected static readonly string GlyphFont = FontFamily.Families.Any(f => f.Name == "Segoe Fluent Icons") ? "Segoe Fluent Icons" : "Segoe MDL2 Assets";
    int hover, pressed;
    bool active = true;

    protected Color Bar { get; private set; }
    protected bool Dark => Bar.GetBrightness() < 0.5;
    protected Color Ink => Dark ? Color.FromArgb(245, 245, 247) : Color.FromArgb(23, 23, 27);
    protected Color Lifted => Mix(Ink, 0.1);
    protected string Caption { get; set; } = "";

    protected TitleWindow()
    {
        SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.OptimizedDoubleBuffer | ControlStyles.ResizeRedraw, true);
        var light = Registry.GetValue(@"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme", 1) is not 0;
        Bar = light ? Color.FromArgb(246, 246, 248) : Color.FromArgb(9, 9, 12);
    }

    protected int Scaled(int size) => size * DeviceDpi / 96;
    protected int BarHeight => Scaled(36);
    int ButtonWidth => Scaled(46);
    int Edge => GetSystemMetricsForDpi(33, DeviceDpi) + GetSystemMetricsForDpi(92, DeviceDpi);

    Color Mix(Color over, double share) => Color.FromArgb(
        (int)(Bar.R + (over.R - Bar.R) * share), (int)(Bar.G + (over.G - Bar.G) * share), (int)(Bar.B + (over.B - Bar.B) * share));

    protected virtual void Recolor(Color bar)
    {
        Bar = BackColor = bar;
        var dark = Dark ? 1 : 0;
        if (IsHandleCreated) DwmSetWindowAttribute(Handle, 20, ref dark, 4);
        Invalidate(true);
    }

    protected override void OnHandleCreated(EventArgs e)
    {
        base.OnHandleCreated(e);
        Recolor(Bar);
        // Has Windows ask for the frame again, now that this window answers.
        SetWindowPos(Handle, 0, 0, 0, 0, 0, 0x37);
    }

    protected override void OnLayout(LayoutEventArgs e)
    {
        Padding = new Padding(0, BarHeight, 0, 0);
        base.OnLayout(e);
    }

    protected override void OnPaint(PaintEventArgs e)
    {
        var bar = new Rectangle(0, 0, ClientSize.Width, BarHeight);
        using (var fill = new SolidBrush(Bar)) e.Graphics.FillRectangle(fill, bar);
        var ink = active ? Ink : Mix(Ink, 0.5);
        if (Icon != null) e.Graphics.DrawIcon(Icon, new Rectangle(Scaled(12), (BarHeight - Scaled(16)) / 2, Scaled(16), Scaled(16)));
        TextRenderer.DrawText(e.Graphics, Caption, Font, new Rectangle(Scaled(38), 0, bar.Width / 2, bar.Height), ink,
                              TextFormatFlags.VerticalCenter | TextFormatFlags.Left | TextFormatFlags.EndEllipsis | TextFormatFlags.NoPrefix);
        using var glyphs = new Font(GlyphFont, Scaled(10), GraphicsUnit.Pixel);
        foreach (var (hit, glyph) in new[] { (HtMinimize, "\uE921"), (HtMaximize, WindowState == FormWindowState.Maximized ? "\uE923" : "\uE922"), (HtClose, "\uE8BB") }) {
            var place = ButtonPlace(hit);
            var lit = hover == hit;
            if (lit) {
                using var back = new SolidBrush(hit == HtClose ? Color.FromArgb(196, 43, 28) : Lifted);
                e.Graphics.FillRectangle(back, place);
            }
            TextRenderer.DrawText(e.Graphics, glyph, glyphs, place, lit && hit == HtClose ? Color.White : ink,
                                  TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPadding);
        }
    }

    Rectangle ButtonPlace(int hit)
    {
        var fromRight = hit == HtClose ? 1 : hit == HtMaximize ? 2 : 3;
        return new Rectangle(ClientSize.Width - fromRight * ButtonWidth, 0, ButtonWidth, BarHeight);
    }

    int HitInBar(Point at)
    {
        if (WindowState != FormWindowState.Maximized && at.Y < Scaled(5))
            return at.X < Scaled(8) ? HtTopLeft : at.X >= ClientSize.Width - Scaled(8) ? HtTopRight : HtTop;
        foreach (var hit in new[] { HtMinimize, HtMaximize, HtClose })
            if (ButtonPlace(hit).Contains(at)) return hit;
        return HtCaption;
    }

    void Light(int hit)
    {
        if (hover == hit) return;
        hover = hit;
        Invalidate(new Rectangle(0, 0, ClientSize.Width, BarHeight));
    }

    protected override void WndProc(ref Message m)
    {
        switch (m.Msg) {
            case 0x83 when m.WParam != 0: // WM_NCCALCSIZE: keep the frame at the sides, take the title bar
                var top = Marshal.ReadInt32(m.LParam, 4);
                base.WndProc(ref m);
                var zoomed = IsZoomed(Handle);
                Marshal.WriteInt32(m.LParam, 4, top + (zoomed ? Edge : 0));
                if (zoomed) LeaveTaskbar(m.LParam);
                m.Result = 0;
                return;
            case 0x84: // WM_NCHITTEST
                var at = PointToClient(new Point((short)((long)m.LParam & 0xffff), (short)(((long)m.LParam >> 16) & 0xffff)));
                if (at.X >= 0 && at.X < ClientSize.Width && at.Y >= 0 && at.Y < BarHeight) m.Result = HitInBar(at);
                else base.WndProc(ref m);
                return;
            case 0xA0: // WM_NCMOUSEMOVE
                Light((int)m.WParam is HtMinimize or HtMaximize or HtClose ? (int)m.WParam : 0);
                var leave = new TrackMouse { Size = Marshal.SizeOf<TrackMouse>(), Flags = 0x12, Window = Handle };
                TrackMouseEvent(ref leave);
                break;
            case 0x2A2: // WM_NCMOUSELEAVE
                Light(0);
                pressed = 0;
                break;
            case 0xA1 or 0xA3 when (int)m.WParam is HtMinimize or HtMaximize or HtClose: // WM_NCLBUTTONDOWN, WM_NCLBUTTONDBLCLK
                pressed = (int)m.WParam;
                return;
            case 0xA2 when (int)m.WParam is HtMinimize or HtMaximize or HtClose: // WM_NCLBUTTONUP
                var same = pressed == (int)m.WParam;
                pressed = 0;
                if (!same) return;
                Light(0);
                if ((int)m.WParam == HtClose) Close();
                else if ((int)m.WParam == HtMinimize) WindowState = FormWindowState.Minimized;
                else WindowState = WindowState == FormWindowState.Maximized ? FormWindowState.Normal : FormWindowState.Maximized;
                return;
            case 0x86: // WM_NCACTIVATE
                active = m.WParam != 0;
                Invalidate(new Rectangle(0, 0, ClientSize.Width, BarHeight));
                break;
        }
        base.WndProc(ref m);
    }

    /// A taskbar that hides comes back when the pointer reaches its edge of the screen, unless a window covers all of it.
    void LeaveTaskbar(nint client)
    {
        // The window itself can still be on the screen it comes from.
        var at = Marshal.PtrToStructure<Sides>(client);
        var screen = Screen.FromRectangle(Rectangle.FromLTRB(at.Left, at.Top, at.Right, at.Bottom)).Bounds;
        for (var edge = 0; edge < 4; edge++) { // left, top, right, bottom, in both structures
            var bar = new AppBar { Size = Marshal.SizeOf<AppBar>(), Edge = edge, Left = screen.Left, Top = screen.Top, Right = screen.Right, Bottom = screen.Bottom };
            if (SHAppBarMessage(11, ref bar) == 0) continue; // ABM_GETAUTOHIDEBAREX
            Marshal.WriteInt32(client, edge * 4, Marshal.ReadInt32(client, edge * 4) + (edge < 2 ? 2 : -2));
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    struct Sides { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    struct AppBar { public int Size; public nint Window; public int Message, Edge, Left, Top, Right, Bottom; public nint Param; }

    [StructLayout(LayoutKind.Sequential)]
    struct TrackMouse { public int Size, Flags; public nint Window; public int Hover; }

    [DllImport("shell32.dll")] static extern nint SHAppBarMessage(int what, ref AppBar bar);
    [DllImport("user32.dll")] static extern bool TrackMouseEvent(ref TrackMouse what);
    [DllImport("user32.dll")] static extern bool IsZoomed(nint window);
    [DllImport("user32.dll")] static extern int GetSystemMetricsForDpi(int which, int dpi);
    [DllImport("user32.dll")] static extern bool SetWindowPos(nint window, nint after, int x, int y, int width, int height, int flags);
    [DllImport("dwmapi.dll")] protected static extern int DwmSetWindowAttribute(nint window, int which, ref int value, int size);
}
