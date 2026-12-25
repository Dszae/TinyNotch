using System;
using System.IO;
using System.Linq;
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

        Check("command line", Notch.Message(new[] { "--show", "Hi" }) == "\nHi" && Notch.Message(new[] { "--show", "Hi", "--progress", "60" }) == "60\nHi" && Notch.Message(new[] { "--clear" }) == "\n"
            && Notch.Message(new[] { "--show" }) == null && Notch.Message(new[] { "--show", " " }) == null && Notch.Message(new[] { "--show", "Hi", "--progress", "x" }) == null && Notch.Message(new[] { "--show", new string('x', 999) }).Length == 201);

        await Task.Delay(1500);
        await Snap(n, dir, "1-idle");

        n.Tuck(true);
        await Task.Delay(700);
        Check("tucks to a line, height " + PillHeight(n), PillHeight(n) <= 4); // display scaling rounds it to whole pixels
        Check("line lets clicks through", ClickThrough(n));
        await Snap(n, dir, "1-tucked");
        n.Expand();
        await Task.Delay(700);
        Check("opens from the line", Math.Abs(PillHeight(n) - 238) < 1 && !ClickThrough(n));
        n.Collapse();
        await Task.Delay(700);
        Check("goes back to the line", PillHeight(n) <= 4 && ClickThrough(n));
        n.Tuck(false);
        await Task.Delay(700);
        Check("untucks", PillHeight(n) >= 20 && !ClickThrough(n));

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
        await Levels(n);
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
        n.Tuck(true);
        await Task.Delay(700);
        Check("tucked timer stays readable and lets clicks through", ((FrameworkElement)((FrameworkElement)n.Content).FindName("Tucked")).Opacity == 1 && Text(n, "TuckedTimer") == Text(n, "TimerLeft") && PillHeight(n) > 15 && ClickThrough(n));
        await Snap(n, dir, "5-timer-tucked");
        n.Tuck(false);
        n.Expand();
        Click(n, "TimerCancel");
        Check("timer cancels", n.TimerEnd == null);
        n.Collapse();

        n.StartTimer(TimeSpan.FromSeconds(1));
        await Task.Delay(2300);
        Check("timer finishes", n.TimerEnd == null && Text(n, "HudText") == "Time's up");
        await Snap(n, dir, "6-timer-done");

        Check("message arrives", await Post(n, "--show", "Claude needs\r\nyour answer") && Text(n, "HudText") == "Claude needs your answer");
        await Snap(n, dir, "7-message");
        await Post(n, "--show", "A message far too long to fit in the notch without being cut off somewhere");
        await Snap(n, dir, "7-message-long");
        await Task.Delay(6500);
        await CatchFiles(n, Path.Combine(dir, "Downloads " + DateTime.Now.Ticks), a);
        n.AddFiles(new[] { a });
        n.StartTimer(TimeSpan.FromMinutes(15));
        Check("progress arrives", await Post(n, "--show", "Rendering नेपाली video", "--progress", "60") && Text(n, "MiniActivity") == "Rendering नेपाली video" && Text(n, "MiniProgress") == "60%");
        await Snap(n, dir, "8-progress");
        n.Expand();
        await Task.Delay(700);
        await Snap(n, dir, "8-progress-expanded");
        n.Collapse();
        n.Tuck(true);
        await Task.Delay(700);
        Check("tucked progress lets clicks through", PillHeight(n) > 15 && ClickThrough(n));
        await Snap(n, dir, "8-progress-tucked");
        n.Tuck(false);
        await Post(n, "--show", "Rendering", "--progress", "100");
        Check("100 finishes", Text(n, "MiniActivity") == "" && Text(n, "HudText") == "Rendering");
        await Post(n, "--show", "Again", "--progress", "-5");
        Check("progress stays in range", Text(n, "MiniProgress") == "0%");
        await Post(n, "--clear");
        Check("clears", Text(n, "MiniActivity") == "");
        Check("media: " + n.Media.Title + " / " + n.Media.Artist + ", playing " + n.Media.Playing + ", " + Notch.Clock(n.Media.Position) + " of " + Notch.Clock(n.Media.Length) + ", art " + (n.Media.Art != null), true);
    }

    // Nudges the real volume and brightness by 3% and puts them back.
    static async Task Levels(Notch n)
    {
        Func<double, double> nudge = x => x > 0.5 ? x - 0.03 : x + 0.03;
        Func<string, double, bool> shows = (name, x) => Math.Abs(((Slider)((FrameworkElement)n.Content).FindName(name)).Value - x) < 0.011;
        double was, now; bool muted;
        if (!n.audio.Read(out was, out muted) || muted) Check("volume skipped: no speakers or muted", true);
        else try
        {
            Check("volume slider starts at the real level", shows("Volume", was));
            n.SetVolume(nudge(was));
            await Task.Delay(500);
            Check("sets the volume", n.audio.Read(out now, out muted) && Math.Abs(now - nudge(was)) < 0.011 && shows("Volume", now));
        }
        finally { n.audio.Set(was); }

        var bright = Notch.Brightness();
        if (bright == null) Check("brightness skipped, slider hidden", ((FrameworkElement)((FrameworkElement)n.Content).FindName("BrightnessRow")).Visibility == Visibility.Collapsed);
        else try
        {
            Check("brightness slider starts at the real level", shows("Brightness", bright.Value));
            n.SetBrightness(0.5); // skipped over by the next one
            n.SetBrightness(nudge(bright.Value));
            await Task.Delay(1500);
            Check("sets the brightness", Math.Abs(Notch.Brightness().Value - nudge(bright.Value)) < 0.011 && shows("Brightness", nudge(bright.Value)));
        }
        finally { n.SetBrightness(bright.Value); }
        await Task.Delay(1000);
    }

    static async Task Until(Func<bool> done)
    {
        for (int i = 0; i < 50 && !done(); i++) await Task.Delay(100);
    }

    static async Task CatchFiles(Notch n, string downloads, string manual)
    {
        Directory.CreateDirectory(downloads);
        Func<string, string> at = name => Path.Combine(downloads, name);
        File.WriteAllText(at("old.txt"), "x");
        n.AddFiles(new[] { manual });
        n.Watch(new[] { downloads, at("missing") });

        File.WriteAllText(at("empty.txt"), "");
        File.WriteAllText(at("movie.mp4.crdownload"), "x");
        File.WriteAllText(at("hidden.txt"), "x");
        File.SetAttributes(at("hidden.txt"), FileAttributes.Hidden);
        Directory.CreateDirectory(at("folder"));
        File.Move(at("old.txt"), at("renamed.txt"));
        using (var slow = new StreamWriter(at("slow.zip")))
        {
            slow.Write("half");
            slow.Flush();
            await Task.Delay(1800);
            Check("leaves unfinished files alone", n.Files.Count == 1);
        }
        File.Move(at("movie.mp4.crdownload"), at("movie.mp4"));
        await Until(() => n.Files.Count == 3);
        Check("catches finished downloads", n.Files.Count == 3 && n.Files.Contains(at("slow.zip")) && n.Files.Contains(at("movie.mp4")));

        var png = new PngBitmapEncoder();
        png.Frames.Add(BitmapFrame.Create(BitmapSource.Create(200, 100, 96, 96, PixelFormats.Bgr24, new BitmapPalette(new[] { Colors.Red }), Enumerable.Repeat((byte)0x90, 200 * 100 * 3).ToArray(), 600)));
        using (var f = File.Create(at("shot.png"))) png.Save(f);
        await Until(() => n.Files[0] == at("shot.png"));
        Check("newest first, images get a preview", n.Files[0] == at("shot.png") && Native.Preview(at("shot.png")).Width > Native.Preview(at("shot.png")).Height && Native.Preview(at("movie.mp4")) == null);
        File.WriteAllText(at("broken.png"), "not a picture");
        await Until(() => n.Files[0] == at("broken.png"));
        Check("a broken image is still caught", n.Files[0] == at("broken.png") && Native.Preview(at("broken.png")) == null);
        await Snap(n, downloads + "\\..", "9-caught");
        n.Expand();
        await Task.Delay(700);
        await Snap(n, downloads + "\\..", "9-caught-expanded");
        n.Collapse();

        foreach (var i in new[] { "1", "2", "3" }) File.WriteAllText(at(i + ".txt"), "x");
        await Until(() => n.Files.Intersect(new[] { at("1.txt"), at("2.txt"), at("3.txt") }).Count() == 3);
        Check("keeps the last five and what you dropped", n.Files.Count == 6 && n.Files.Contains(manual) && !n.Files.Contains(at("slow.zip")) && File.Exists(at("slow.zip")));
        File.Delete(at("3.txt"));
        await Until(() => n.Files.Count == 5);
        Check("forgets a deleted file", n.Files.Count == 5 && !n.Files.Contains(at("3.txt")));
        n.Watch(new string[0]);
        File.WriteAllText(at("off.txt"), "x");
        await Task.Delay(1800);
        Check("off means off", n.Files.Count == 5);
        n.RemoveFiles(n.Files.ToList());
        await Task.Delay(2700); // lets the last message close
    }

    static async Task<bool> Post(Notch n, params string[] args)
    {
        int code = await Task.Run(() => Notch.Send(Notch.Message(args)));
        await Task.Delay(700);
        return code == 0;
    }

    static double PillHeight(Notch n) { return ((FrameworkElement)((FrameworkElement)n.Content).FindName("Pill")).ActualHeight; }

    static bool ClickThrough(Notch n) { return (Native.GetWindowLong(new System.Windows.Interop.WindowInteropHelper(n).Handle, -20) & 0x20) != 0; }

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
