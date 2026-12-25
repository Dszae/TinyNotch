using System;
using System.IO;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Media;
using System.Windows.Media.Imaging;

// TinyNotch.exe --selftest <folder>: drives the real window, saves a picture of each state, exit code 0 = passed.
static class SelfTest
{
    static StringWriter log = new StringWriter();
    static int failed;

    static void Check(string what, bool ok)
    {
        log.WriteLine((ok ? "PASS " : "FAIL ") + what);
        if (!ok) failed++;
    }

    public static void Begin(Application app, Notch n, string dir)
    {
        n.PinnedForTest = true;
        n.Loaded += async (s, e) =>
        {
            Directory.CreateDirectory(dir);
            try { await Run(n, dir); }
            catch (Exception x) { Check("no exception: " + x, false); }
            File.WriteAllText(Path.Combine(dir, "result.txt"), log.ToString());
            app.Shutdown(failed);
        };
    }

    static async Task Run(Notch n, string dir)
    {
        Check("clock", Notch.Clock(65.9) == "1:05" && Notch.Clock(3725) == "1:02:05" && Notch.Clock(0) == "0:00");
        Check("timer steps", Notch.Step(5, true) == 10 && Notch.Step(4, true) == 5 && Notch.Step(5, false) == 4 && Notch.Step(10, false) == 5 && Notch.Step(1, false) == 1 && Notch.Step(180, true) == 180);
        Check("low battery warns once per mark", Notch.CrossedLow(21, 20) && !Notch.CrossedLow(20, 19) && Notch.CrossedLow(11, 9) && !Notch.CrossedLow(-1, 15));
        var mon = new System.Drawing.Rectangle(0, 0, 1920, 1080);
        var exact = new Native.RECT { Right = 1920, Bottom = 1080 };
        var max = new Native.RECT { Left = -8, Top = -8, Right = 1928, Bottom = 1088 };
        Check("fullscreen vs maximized", Notch.CoversScreen(exact, mon, false, false) && !Notch.CoversScreen(max, mon, true, true) && !Notch.CoversScreen(new Native.RECT { Right = 1920, Bottom = 1040 }, mon, false, false));

        await Task.Delay(1500);
        await Snap(n, dir, "1-idle");

        string a = Path.Combine(dir, "Budget 2026.txt"), b = Path.Combine(dir, "photo.png"), folder = Path.Combine(dir, "Folder");
        File.WriteAllText(a, "x"); File.WriteAllText(b, "x"); Directory.CreateDirectory(folder);
        n.AddFiles(new[] { a, a.ToUpper(), b, folder, @"C:\missing\nope.txt" });
        n.AddFiles(new[] { b });
        n.AddFiles(null);
        Check("shelf keeps real files once", n.Files.Count == 3);
        await Task.Delay(700);
        await Snap(n, dir, "2-files");

        n.Expand();
        await Task.Delay(700);
        await Snap(n, dir, "3-expanded");
        Click(n, "TimerMore");
        Check("timer adjusts", Text(n, "TimerMinutes") == "15 min");
        Click(n, "TimerStart");
        await Task.Delay(1900); // the display refreshes every half second
        Check("timer counts down", Text(n, "TimerLeft").StartsWith("14:5"));
        await Snap(n, dir, "4-expanded-timer");
        n.RemoveFiles(new[] { a, b, folder });
        Check("shelf empties without touching files", n.Files.Count == 0 && File.Exists(a) && File.Exists(b) && Directory.Exists(folder));
        n.Collapse();
        await Task.Delay(700);
        await Snap(n, dir, "5-timer");
        n.Expand();
        Click(n, "TimerCancel");
        Check("timer cancels", n.TimerEnd == null);
        n.Collapse();

        n.StartTimer(TimeSpan.FromSeconds(1));
        await Task.Delay(2300);
        Check("timer finishes", n.TimerEnd == null && Text(n, "HudText") == "Time's up");
        await Snap(n, dir, "6-timer-done");
        Check("media: " + n.Media.Title + " / " + n.Media.Artist + ", playing " + n.Media.Playing + ", " + Notch.Clock(n.Media.Position) + " of " + Notch.Clock(n.Media.Length) + ", art " + (n.Media.Art != null), true);
    }

    static string Text(Notch n, string name) { return ((TextBlock)((FrameworkElement)n.Content).FindName(name)).Text; }

    static void Click(Notch n, string name)
    {
        ((Button)((FrameworkElement)n.Content).FindName(name)).RaiseEvent(new RoutedEventArgs(ButtonBase.ClickEvent));
    }

    static async Task Snap(Notch n, string dir, string name)
    {
        await n.Dispatcher.InvokeAsync(() => { }, System.Windows.Threading.DispatcherPriority.ApplicationIdle);
        var v = new DrawingVisual();
        var area = new Rect(0, 0, n.ActualWidth, n.ActualHeight);
        using (var d = v.RenderOpen())
        {
            d.DrawRectangle(new SolidColorBrush(Color.FromRgb(0x7A, 0x9C, 0xC6)), null, area);
            d.DrawRectangle(new VisualBrush(n) { Stretch = Stretch.None, ViewboxUnits = BrushMappingMode.Absolute, Viewbox = area }, null, area);
        }
        var bmp = new RenderTargetBitmap((int)area.Width * 2, (int)area.Height * 2, 192, 192, PixelFormats.Pbgra32);
        bmp.Render(v);
        var png = new PngBitmapEncoder();
        png.Frames.Add(BitmapFrame.Create(bmp));
        using (var f = File.Create(Path.Combine(dir, name + ".png"))) png.Save(f);
    }
}
