using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.IO;
using System.IO.Pipes;
using System.Linq;
using System.Management;
using System.Reflection;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Threading;
using Microsoft.Win32;
using Forms = System.Windows.Forms;
using Rectangle = System.Windows.Shapes.Rectangle;

// Turns on WPF's per-monitor scaling, which is off for apps that don't declare a target.
[assembly: System.Runtime.Versioning.TargetFramework(".NETFramework,Version=v4.8")]
[assembly: AssemblyTitle("TinyNotch")]
[assembly: AssemblyProduct("TinyNotch")]
[assembly: AssemblyVersion("1.2.0.0")]

public class Chip
{
    public List<string> Paths { get; set; }
    public string Label { get; set; }
    public string Tip { get; set; }
    public ImageSource Icon { get; set; }
}

class Notch : Window
{
    const string SettingsKey = @"Software\TinyNotch", RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    const double W = 600, H = 304;

    static readonly Brush White = Brushes.White;
    static readonly Brush Green = new SolidColorBrush(Color.FromRgb(0x30, 0xD1, 0x58));
    static readonly Brush Red = new SolidColorBrush(Color.FromRgb(0xFF, 0x45, 0x3A));
    static readonly Brush Blue = new SolidColorBrush(Color.FromRgb(0x4D, 0xA3, 0xFF));
    static readonly Brush Orange = new SolidColorBrush(Color.FromRgb(0xFF, 0x9F, 0x0A));

    readonly FrameworkElement ui;
    readonly Border pill, miniArt, art, hudFill, hudTrack;
    readonly FrameworkElement compact, hud, expandedView;
    readonly FrameworkElement tuckedView;
    readonly Slider seek, volumeBar, brightnessBar;
    readonly List<Rectangle> bars = new List<Rectangle>();
    readonly DispatcherTimer hoverIn = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(120) };
    readonly DispatcherTimer hoverOut = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(150) };
    readonly DispatcherTimer edge = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(100) };
    readonly DispatcherTimer hudOff = new DispatcherTimer();
    readonly DispatcherTimer meter = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(66) };
    readonly DispatcherTimer tick = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(500) };
    readonly Queue<double> levels = new Queue<double>(new double[4]);
    readonly ObservableCollection<Chip> chips = new ObservableCollection<Chip>();

    public readonly Media Media = new Media();
    public readonly List<string> Files = new List<string>();
    readonly List<string> caught = new List<string>(); // files the shelf added by itself, oldest first
    readonly Dictionary<string, long> arriving = new Dictionary<string, long>(StringComparer.OrdinalIgnoreCase); // path, last seen size
    readonly List<FileSystemWatcher> watchers = new List<FileSystemWatcher>();
    string[] draggedNames = new string[0];
    DateTime draggedAt;
    public bool PinnedForTest;
    public bool IsExpanded { get; private set; }
    public DateTime? TimerEnd { get; private set; }

    internal Audio audio;
    ManagementEventWatcher brightness;
    Forms.NotifyIcon tray;
    IntPtr hwnd;
    FrameworkElement shown;
    Size shownSize;
    string activity;
    int edgeTicks, outsideTicks, timerMinutes = 10, lastBattery = -1;
    bool? wasPlugged;
    bool draggingOut, tucked, line, settingBrightness;
    double? wantedBrightness;
    Slider sliding;
    Chip pressed;
    Point pressedAt;

    T Find<T>(string name) where T : class { return (T)ui.FindName(name); }

    public Notch()
    {
        Title = "TinyNotch";
        Width = W; Height = H;
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        AllowsTransparency = true; // fully transparent pixels also let clicks through
        Background = Brushes.Transparent;
        Topmost = true;
        ShowInTaskbar = ShowActivated = false;

        using (var s = Assembly.GetExecutingAssembly().GetManifestResourceStream("Ui.xaml"))
            ui = (FrameworkElement)XamlReader.Load(s);
        Content = ui;

        pill = Find<Border>("Pill"); miniArt = Find<Border>("MiniArt"); art = Find<Border>("Art");
        hudFill = Find<Border>("HudFill"); hudTrack = Find<Border>("HudTrack");
        compact = Find<FrameworkElement>("Compact"); hud = Find<FrameworkElement>("Hud"); expandedView = Find<FrameworkElement>("Expanded");
        tuckedView = Find<FrameworkElement>("Tucked");
        seek = Find<Slider>("Seek"); volumeBar = Find<Slider>("Volume"); brightnessBar = Find<Slider>("Brightness");

        for (int i = 0; i < 4; i++)
        {
            var bar = new Rectangle { Width = 3, Height = 3, RadiusX = 1.5, RadiusY = 1.5, Fill = White, Margin = new Thickness(2, 0, 0, 0), VerticalAlignment = VerticalAlignment.Center };
            bars.Add(bar);
            Find<StackPanel>("Bars").Children.Add(bar);
        }

        pill.SizeChanged += (s, e) =>
        {
            double r = Math.Min(pill.ActualHeight / 2, 26);
            pill.CornerRadius = new CornerRadius(0, 0, r, r);
        };

        WireHover();
        WireMedia();
        WireSlider(volumeBar, SetVolume, null);
        WireSlider(brightnessBar, SetBrightness, null);
        WireShelf();
        WireTimer();
        Find<Button>("ActivityClose").Click += (s, e) => SetActivity(null, 0);
        hudOff.Tick += (s, e) => { hudOff.Stop(); Refresh(); };
        tick.Tick += (s, e) => Tick();
        meter.Tick += (s, e) => DrawLevels();
        Refresh();
    }

    protected override void OnSourceInitialized(EventArgs e)
    {
        base.OnSourceInitialized(e);
        hwnd = new WindowInteropHelper(this).Handle;
        // Tool window: not in Alt+Tab. No-activate: never takes keyboard focus.
        Native.SetWindowLong(hwnd, -20, Native.GetWindowLong(hwnd, -20) | 0x80 | 0x08000000);
        HwndSource.FromHwnd(hwnd).AddHook(WndProc);
        Place();
        SystemEvents.DisplaySettingsChanged += OnDisplayChanged;
        SystemEvents.PowerModeChanged += OnPowerChanged;
        DpiChanged += (s, a) => Dispatcher.BeginInvoke(new Action(Place));

        audio = new Audio();
        audio.VolumeChanged += (level, muted) =>
        {
            if (IsExpanded) DrawVolume();
            else ShowHud(muted || level < 0.005 ? "\uE74F" : "\uE767", White, muted ? 0 : level, Percent(muted ? 0 : level), 1.6);
        };
        WatchBrightness();
        ReadBrightness();
        CheckBattery();
        Media.Start();
        BuildTray();
        Listen();
        if (!PinnedForTest && CatchFiles) Watch(Native.CatchFolders());
        tick.Start();
    }

    static IntPtr WndProc(IntPtr h, int msg, IntPtr w, IntPtr l, ref bool handled)
    {
        if (msg != 0x21) return IntPtr.Zero; // WM_MOUSEACTIVATE
        handled = true;
        return new IntPtr(3); // MA_NOACTIVATE
    }

    protected override void OnClosed(EventArgs e)
    {
        SystemEvents.DisplaySettingsChanged -= OnDisplayChanged;
        SystemEvents.PowerModeChanged -= OnPowerChanged;
        if (brightness != null) brightness.Dispose();
        audio.Close();
        Watch(new string[0]);
        tray.Dispose();
        base.OnClosed(e);
    }

    // ---- Position ----

    static Forms.Screen CurrentScreen()
    {
        var name = Registry.GetValue(@"HKEY_CURRENT_USER\" + SettingsKey, "Monitor", null) as string;
        return Forms.Screen.AllScreens.FirstOrDefault(s => s.DeviceName == name) ?? Forms.Screen.PrimaryScreen;
    }

    void Place()
    {
        var b = CurrentScreen().Bounds;
        double scale = Native.ScaleAt(b.Left + b.Width / 2, b.Top + b.Height / 2);
        int x = b.Left + (int)Math.Round((b.Width - W * scale) / 2);
        Native.SetWindowPos(hwnd, new IntPtr(-1), x, b.Top, 0, 0, 0x1 | 0x10); // topmost, keep size, no activate
    }

    void OnDisplayChanged(object s, EventArgs e) { Dispatcher.BeginInvoke(new Action(Place)); }

    static readonly string[] ShellWindows = { "Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow", "ForegroundStaging" };

    // With an auto-hidden taskbar a maximized window also covers the monitor, but it keeps its title bar.
    public static bool CoversScreen(Native.RECT w, System.Drawing.Rectangle m, bool titleBar, bool maximized)
    {
        return w.Left <= m.Left && w.Top <= m.Top && w.Right >= m.Right && w.Bottom >= m.Bottom && !(titleBar && maximized);
    }

    bool FullscreenAppInFront()
    {
        var w = Native.GetForegroundWindow();
        Native.RECT r;
        if (w == IntPtr.Zero || w == hwnd || !Native.GetWindowRect(w, out r)) return false;
        bool titleBar = (Native.GetWindowLong(w, -16) & 0xC00000) == 0xC00000;
        return CoversScreen(r, CurrentScreen().Bounds, titleBar, Native.IsZoomed(w)) && !ShellWindows.Contains(Native.ClassName(w));
    }

    // Looks just beside the notch's own window, so it sees what the notch sits on even when another app has focus.
    bool OverMaximizedWindow()
    {
        var b = CurrentScreen().Bounds;
        int x = b.Left + b.Width / 2, gap = (int)((W / 2 + 10) * Native.ScaleAt(x, b.Top));
        return Native.IsZoomed(Native.GetAncestor(Native.WindowFromPoint(new Native.POINT { X = x - gap, Y = b.Top + 2 }), 2)); // GA_ROOT
    }

    public void Tuck(bool on)
    {
        if (on == tucked) return;
        tucked = on;
        Refresh();
    }

    // As a thin line or a small countdown the notch lets clicks through to the window below, so hovering goes by the edge timer.
    void SetLine(bool on)
    {
        if (on == line) return;
        line = on;
        Find<FrameworkElement>("EarLeft").Visibility = Find<FrameworkElement>("EarRight").Visibility = Show(!on);
        int style = Native.GetWindowLong(hwnd, -20);
        Native.SetWindowLong(hwnd, -20, on ? style | 0x20 : style & ~0x20); // WS_EX_TRANSPARENT
        edgeTicks = 0;
        edge.IsEnabled = on;
    }

    // ---- What the pill shows ----

    void Refresh()
    {
        bool timer = TimerEnd != null, music = Media.Playing && Media.HasTrack, files = Files.Count > 0, active = activity != null;

        miniArt.Visibility = Show(music);
        Find<FrameworkElement>("Bars").Visibility = Show(music);
        Find<FrameworkElement>("MiniClock").Visibility = Show(timer && !music);
        Find<FrameworkElement>("MiniShelf").Visibility = Show(files);
        Find<TextBlock>("MiniShelfCount").Text = Files.Count.ToString();
        Find<TextBlock>("MiniTimer").Visibility = Find<TextBlock>("TuckedTimer").Visibility = Show(timer);
        foreach (var name in new[] { "MiniActivity", "MiniProgress", "TuckedProgress", "ActivityRow" }) Find<FrameworkElement>(name).Visibility = Show(active);
        compact.Width = active ? 320 : 220;
        expandedView.Height = active ? 272 : 238;

        SetLine(tucked && !IsExpanded && !hudOff.IsEnabled);
        if (IsExpanded) Morph(expandedView, 520, expandedView.Height);
        else if (hudOff.IsEnabled) Morph(hud, 300, 38);
        else if (tucked && (timer || active)) Morph(tuckedView, timer && active ? 110 : 64, 18);
        else if (tucked) Morph(null, 150, 3);
        else if (timer || music || files || active) Morph(compact, compact.Width, 32);
        else Morph(null, 150, 20);

        meter.IsEnabled = music && shown == compact && ui.IsVisible;
    }

    static Visibility Show(bool yes) { return yes ? Visibility.Visible : Visibility.Collapsed; }

    void Morph(FrameworkElement view, double width, double height)
    {
        if (view == shown && shownSize == new Size(width, height)) return;
        shown = view;
        shownSize = new Size(width, height);

        // Follows the Windows "Animation effects" accessibility setting.
        var time = TimeSpan.FromMilliseconds(!SystemParameters.ClientAreaAnimation ? 0 : view == expandedView ? 420 : 300);
        IEasingFunction ease = view == null
            ? (IEasingFunction)new CubicEase { EasingMode = EasingMode.EaseOut }
            : new BackEase { EasingMode = EasingMode.EaseOut, Amplitude = 0.35 };
        pill.BeginAnimation(WidthProperty, new DoubleAnimation(width, time) { EasingFunction = ease });
        pill.BeginAnimation(HeightProperty, new DoubleAnimation(height, time) { EasingFunction = ease });

        foreach (var v in new[] { compact, hud, expandedView, tuckedView })
        {
            v.IsHitTestVisible = v == view;
            v.BeginAnimation(OpacityProperty, new DoubleAnimation(v == view ? 1 : 0, TimeSpan.FromMilliseconds(v == view ? 220 : 90))
            { BeginTime = TimeSpan.FromMilliseconds(v == view ? 80 : 0) });
        }
    }

    void ShowHud(string icon, Brush color, double? level, string text, double seconds)
    {
        var i = Find<TextBlock>("HudIcon");
        i.Text = icon; i.Foreground = color;
        hudTrack.Visibility = Show(level != null);
        hudFill.Background = color;
        hudFill.Width = hudTrack.Width * Math.Max(0, Math.Min(1, level ?? 0));
        Find<TextBlock>("HudText").Text = text;
        hudOff.Stop();
        hudOff.Interval = TimeSpan.FromSeconds(seconds);
        hudOff.Start();
        Refresh();
    }

    static string Percent(double level) { return Math.Round(level * 100) + "%"; }

    // ---- Hover ----

    void WireHover()
    {
        pill.MouseEnter += (s, e) => { if (!IsExpanded) hoverIn.Start(); };
        pill.MouseLeave += (s, e) => hoverIn.Stop();
        hoverIn.Tick += (s, e) => { hoverIn.Stop(); if (CursorOnPill()) Expand(); };

        edge.Tick += (s, e) =>
        {
            edgeTicks = !PinnedForTest && CursorOnPill(4) ? edgeTicks + 1 : 0;
            if (edgeTicks >= 4) Expand();
        };

        // Mouse events don't arrive during a file drag, so closing goes by the real cursor position.
        hoverOut.Tick += (s, e) =>
        {
            outsideTicks = PinnedForTest || draggingOut || sliding != null || CursorOnPill() ? 0 : outsideTicks + 1;
            if (outsideTicks >= 2) Collapse();
        };
    }

    bool CursorOnPill(double depth = H)
    {
        Native.POINT p;
        if (!ui.IsVisible || !Native.GetCursorPos(out p)) return false;
        var local = pill.PointFromScreen(new Point(p.X, p.Y));
        return new Rect(0, 0, pill.ActualWidth, Math.Min(depth, pill.ActualHeight)).Contains(local);
    }

    public void Expand()
    {
        if (IsExpanded) return;
        IsExpanded = true;
        outsideTicks = 0;
        hoverOut.Start();
        Media.Recheck();
        DrawMediaTime();
        DrawVolume();
        ReadBrightness();
        Refresh();
    }

    public void Collapse()
    {
        hoverOut.Stop();
        IsExpanded = false;
        Refresh();
    }

    // ---- Media ----

    void WireMedia()
    {
        Media.Changed += DrawMedia;
        Find<Button>("Play").Click += (s, e) => Media.Toggle();
        Find<Button>("Next").Click += (s, e) => Media.Next();
        Find<Button>("Prev").Click += (s, e) => Media.Prev();

        WireSlider(seek, at => Find<TextBlock>("Elapsed").Text = Clock(at), at => Media.Seek(at));
        DrawMedia();
    }

    void WireSlider(Slider bar, Action<double> moved, Action<double> released)
    {
        Action<MouseEventArgs> move = e =>
        {
            bar.Value = bar.Maximum * Math.Max(0, Math.Min(1, e.GetPosition(bar).X / bar.ActualWidth));
            moved(bar.Value);
        };
        bar.PreviewMouseLeftButtonDown += (s, e) =>
        {
            e.Handled = true;
            if ((bar == seek && !Media.CanSeek) || !bar.CaptureMouse()) return;
            sliding = bar;
            move(e);
        };
        bar.PreviewMouseMove += (s, e) => { if (sliding == bar) move(e); };
        bar.PreviewMouseLeftButtonUp += (s, e) =>
        {
            if (sliding != bar) return;
            if (released != null) released(bar.Value);
            bar.ReleaseMouseCapture();
        };
        bar.LostMouseCapture += (s, e) => sliding = null;
    }

    void DrawMedia()
    {
        Find<TextBlock>("SongTitle").Text = Media.HasTrack ? Media.Title : "Nothing playing";
        Find<TextBlock>("SongArtist").Text = Media.HasTrack ? Media.Artist : "Play something and it shows up here";
        var brush = Media.Art == null ? null : new ImageBrush(Media.Art) { Stretch = Stretch.UniformToFill };
        art.Background = brush;
        miniArt.Background = brush ?? (Brush)new SolidColorBrush(Color.FromRgb(0x38, 0x38, 0x3A));
        Find<Button>("Play").Content = Media.Playing ? "\uE769" : "\uE768";
        Find<Button>("Play").IsEnabled = Media.HasTrack && Media.CanToggle;
        Find<Button>("Next").IsEnabled = Media.HasTrack && Media.CanNext;
        Find<Button>("Prev").IsEnabled = Media.HasTrack && Media.CanPrev;
        DrawMediaTime();
        Refresh();
    }

    void DrawMediaTime()
    {
        // Live streams and some players report no length.
        Find<FrameworkElement>("SeekRow").Visibility = Media.HasTrack && Media.Length > 0 ? Visibility.Visible : Visibility.Hidden;
        if (sliding == seek) return;
        seek.Maximum = Math.Max(1, Media.Length);
        seek.Value = Media.Position;
        Find<TextBlock>("Elapsed").Text = Clock(Media.Position);
        Find<TextBlock>("Total").Text = Clock(Media.Length);
    }

    void DrawLevels()
    {
        levels.Dequeue();
        levels.Enqueue(Math.Sqrt(audio.Peak()));
        int i = 0;
        foreach (var level in levels) bars[i++].Height = 3 + 13 * Math.Min(1, level);
    }

    // ---- Shelf ----

    void WireShelf()
    {
        var shelf = Find<ItemsControl>("Shelf");
        shelf.ItemsSource = chips;
        pill.DragEnter += OnDrag;
        pill.DragOver += OnDrag;
        pill.Drop += (s, e) =>
        {
            OnDrag(s, e);
            if (e.Effects != DragDropEffects.None) AddFiles((string[])e.Data.GetData(DataFormats.FileDrop));
        };
        shelf.AddHandler(Button.ClickEvent, new RoutedEventHandler((s, e) => RemoveFiles(ChipOf(e).Paths)));
        shelf.MouseLeftButtonDown += (s, e) => { pressed = ChipOf(e); pressedAt = e.GetPosition(this); };
        shelf.MouseMove += (s, e) =>
        {
            if (pressed == null || e.LeftButton != MouseButtonState.Pressed) { pressed = null; return; }
            var moved = e.GetPosition(this) - pressedAt;
            if (Math.Abs(moved.X) < SystemParameters.MinimumHorizontalDragDistance && Math.Abs(moved.Y) < SystemParameters.MinimumVerticalDragDistance) return;
            var chip = pressed;
            pressed = null;
            DragOut(chip.Paths);
        };
        var scroll = Find<ScrollViewer>("ShelfScroll");
        scroll.PreviewMouseWheel += (s, e) => { scroll.ScrollToHorizontalOffset(scroll.HorizontalOffset - e.Delta); e.Handled = true; };
    }

    static Chip ChipOf(RoutedEventArgs e)
    {
        var el = e.OriginalSource as FrameworkElement;
        return el == null ? null : el.DataContext as Chip;
    }

    void OnDrag(object sender, DragEventArgs e)
    {
        e.Handled = true;
        e.Effects = DragDropEffects.None;
        if (draggingOut || !e.Data.GetDataPresent(DataFormats.FileDrop)) return;
        // Never answer "Move": the source app could delete a file the shelf only points to.
        e.Effects = (e.AllowedEffects & DragDropEffects.Copy) != 0 ? DragDropEffects.Copy : e.AllowedEffects & DragDropEffects.Link;
        if (e.Effects != DragDropEffects.None) Expand();
    }

    static bool Exists(string path) { return File.Exists(path) || Directory.Exists(path); }

    // ---- Catching new screenshots and downloads ----

    const int MaxCaught = 5;
    static readonly string[] Unfinished = { ".crdownload", ".part", ".partial", ".opdownload", ".download", ".tmp" };

    static bool CatchFiles
    {
        get { return !0.Equals(Registry.GetValue(@"HKEY_CURRENT_USER\" + SettingsKey, "CatchFiles", 1)); }
        set { Registry.SetValue(@"HKEY_CURRENT_USER\" + SettingsKey, "CatchFiles", value ? 1 : 0); }
    }

    // Replaces whatever was watched before; no folders turns it off.
    public void Watch(IEnumerable<string> folders)
    {
        foreach (var w in watchers) w.Dispose();
        watchers.Clear();
        arriving.Clear();
        foreach (var folder in folders.Where(Directory.Exists))
        {
            var w = new FileSystemWatcher(folder) { NotifyFilter = NotifyFilters.FileName };
            w.Created += (s, e) => Arrive(w, e.FullPath);
            // Browsers rename a finished download. Any other rename is the user tidying up.
            w.Renamed += (s, e) => { if (IsUnfinished(e.OldFullPath)) Arrive(w, e.FullPath); };
            w.EnableRaisingEvents = true;
            watchers.Add(w);
        }
    }

    static bool IsUnfinished(string path) { return Unfinished.Contains(Path.GetExtension(path), StringComparer.OrdinalIgnoreCase); }

    void Arrive(FileSystemWatcher from, string path)
    {
        if (IsUnfinished(path)) return;
        Dispatcher.BeginInvoke(new Action(() => { if (watchers.Contains(from)) arriving[path] = -1; }));
    }

    void CheckArrivals()
    {
        foreach (var path in arriving.Keys.ToList())
        {
            try
            {
                var file = new FileInfo(path);
                if (!file.Exists || (file.Attributes & (FileAttributes.Hidden | FileAttributes.System | FileAttributes.Temporary)) != 0) { arriving.Remove(path); continue; }
                using (file.Open(FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete)) { } // fails while something is still writing
                if (file.Length == 0)
                {
                    // Firefox holds the name with an empty file, then renames the real one over it.
                    if (DateTime.UtcNow - file.CreationTimeUtc > TimeSpan.FromMinutes(1)) arriving.Remove(path);
                    continue;
                }
                if (arriving[path] != file.Length) { arriving[path] = file.Length; continue; }
                arriving.Remove(path);
                Catch(path);
            }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { arriving.Remove(path); }
        }
        var gone = caught.Where(f => !File.Exists(f)).ToList();
        if (gone.Count > 0 && !draggingOut) RemoveFiles(gone);
    }

    void Catch(string path)
    {
        // Dragging a file from the shelf into Downloads shouldn't bring it straight back.
        bool justDragged = draggingOut || DateTime.UtcNow - draggedAt < TimeSpan.FromSeconds(10);
        if (Files.Contains(path, StringComparer.OrdinalIgnoreCase) || justDragged && draggedNames.Contains(Path.GetFileName(path), StringComparer.OrdinalIgnoreCase)) return;
        Files.Insert(0, path);
        caught.Add(path);
        if (caught.Count > MaxCaught) RemoveFiles(new[] { caught[0] }); else DrawShelf();
        if (!hudOff.IsEnabled) ShowHud("\uE8B7", White, null, Path.GetFileName(path), 2.5);
    }

    public void AddFiles(IEnumerable<string> paths)
    {
        if (paths != null) caught.RemoveAll(f => paths.Contains(f, StringComparer.OrdinalIgnoreCase)); // dropped by hand, so it stays
        Files.AddRange((paths ?? new string[0]).Where(Exists).Except(Files, StringComparer.OrdinalIgnoreCase).ToList());
        DrawShelf();
    }

    public void RemoveFiles(IEnumerable<string> paths)
    {
        var gone = paths.ToList();
        Files.RemoveAll(gone.Contains);
        caught.RemoveAll(gone.Contains);
        DrawShelf();
    }

    void DragOut(List<string> paths)
    {
        var present = paths.Where(Exists).ToArray();
        if (present.Length == 0) { RemoveFiles(paths); return; }
        draggingOut = true;
        draggedNames = present.Select(Path.GetFileName).ToArray();
        try
        {
            var result = DragDrop.DoDragDrop(pill, new DataObject(DataFormats.FileDrop, present), DragDropEffects.Copy | DragDropEffects.Move | DragDropEffects.Link);
            // Explorer reports None after a move it did itself, so also drop files that left their old place.
            if (result != DragDropEffects.None) RemoveFiles(paths);
            else RemoveFiles(paths.Where(p => !Exists(p)));
        }
        finally { draggingOut = false; draggedAt = DateTime.UtcNow; }
    }

    void DrawShelf()
    {
        var icons = chips.Where(c => c.Paths.Count == 1).ToDictionary(c => c.Paths[0], c => c.Icon);
        chips.Clear();
        if (Files.Count > 1)
            chips.Add(new Chip { Paths = Files.ToList(), Label = "All " + Files.Count, Tip = "Drag every file at once", Icon = Native.FileIcon(Path.GetTempPath()) });
        foreach (var f in Files)
        {
            var name = Path.GetFileName(f.TrimEnd('\\'));
            ImageSource icon;
            if (!icons.TryGetValue(f, out icon)) icon = Native.Preview(f) ?? Native.FileIcon(f);
            chips.Add(new Chip { Paths = new List<string> { f }, Label = name == "" ? f : name, Tip = f, Icon = icon });
        }
        Find<FrameworkElement>("ShelfHint").Visibility = Show(Files.Count == 0);
        Refresh();
    }

    // ---- Timer ----

    void WireTimer()
    {
        Find<Button>("TimerLess").Click += (s, e) => { timerMinutes = Step(timerMinutes, false); DrawTimer(); };
        Find<Button>("TimerMore").Click += (s, e) => { timerMinutes = Step(timerMinutes, true); DrawTimer(); };
        Find<Button>("TimerStart").Click += (s, e) => StartTimer(TimeSpan.FromMinutes(timerMinutes));
        Find<Button>("TimerCancel").Click += (s, e) => { TimerEnd = null; DrawTimer(); Refresh(); };
        DrawTimer();
    }

    // One minute at a time up to 5, then in fives.
    public static int Step(int minutes, bool up)
    {
        return Math.Max(1, Math.Min(180, up ? minutes + (minutes < 5 ? 1 : 5) : minutes - (minutes <= 5 ? 1 : 5)));
    }

    public void StartTimer(TimeSpan length)
    {
        TimerEnd = DateTime.UtcNow + length;
        DrawTimer();
        Refresh();
    }

    void DrawTimer()
    {
        Find<FrameworkElement>("TimerSetup").Visibility = Show(TimerEnd == null);
        Find<FrameworkElement>("TimerRunning").Visibility = Show(TimerEnd != null);
        Find<TextBlock>("TimerMinutes").Text = timerMinutes + " min";
        if (TimerEnd == null) return;
        var left = Clock(Math.Ceiling(Math.Max(0, (TimerEnd.Value - DateTime.UtcNow).TotalSeconds)));
        Find<TextBlock>("TimerLeft").Text = left;
        Find<TextBlock>("MiniTimer").Text = Find<TextBlock>("TuckedTimer").Text = left;
    }

    void FinishTimer()
    {
        TimerEnd = null;
        DrawTimer();
        ShowHud("\uE916", Orange, null, "Time's up", 10);
        var alarm = Environment.ExpandEnvironmentVariables(@"%WINDIR%\Media\Alarm01.wav");
        if (File.Exists(alarm)) new System.Media.SoundPlayer(alarm).Play();
        else System.Media.SystemSounds.Exclamation.Play();
    }

    public static string Clock(double seconds)
    {
        var t = TimeSpan.FromSeconds(Math.Floor(seconds));
        return t.TotalHours >= 1 ? (int)t.TotalHours + t.ToString(@"\:mm\:ss") : t.Minutes + t.ToString(@"\:ss");
    }

    // ---- Live activities: TinyNotch.exe --show "Rendering" --progress 60 ----

    // One pipe per Windows session, like the single-instance mutex.
    public static string PipeName = "TinyNotch-" + System.Diagnostics.Process.GetCurrentProcess().SessionId;

    // The message is the progress (or nothing), a line break, then the text. No text clears the activity.
    public static string Message(string[] args)
    {
        int progress;
        if (args.Length == 1 && args[0] == "--clear") return "\n";
        if (args.Length < 2 || args[0] != "--show" || args[1].Trim() == "") return null;
        var text = "\n" + args[1].Substring(0, Math.Min(200, args[1].Length));
        if (args.Length == 2) return text;
        return args.Length == 4 && args[2] == "--progress" && int.TryParse(args[3], out progress) ? progress + text : null;
    }

    public static int Send(string message)
    {
        try
        {
            using (var pipe = new NamedPipeClientStream(".", PipeName, PipeDirection.Out))
            {
                pipe.Connect(2000);
                var bytes = Encoding.UTF8.GetBytes(message);
                pipe.Write(bytes, 0, bytes.Length);
                pipe.WaitForPipeDrain();
            }
            return 0;
        }
        catch (Exception x)
        {
            if (x is TimeoutException || x is IOException || x is UnauthorizedAccessException) return 1; // the notch isn't running
            throw;
        }
    }

    async void Listen()
    {
        var buffer = new byte[2048]; // Send caps the text, so one read gets the whole message
        while (true)
        {
            try
            {
                using (var pipe = new NamedPipeServerStream(PipeName, PipeDirection.In, NamedPipeServerStream.MaxAllowedServerInstances, PipeTransmissionMode.Byte, PipeOptions.Asynchronous))
                {
                    await pipe.WaitForConnectionAsync();
                    var read = pipe.ReadAsync(buffer, 0, buffer.Length);
                    if (await Task.WhenAny(read, Task.Delay(1000)) == read) Receive(Encoding.UTF8.GetString(buffer, 0, await read));
                    else buffer = new byte[2048]; // the stuck read still owns the old one
                }
            }
            catch (IOException) { } // the sender went away
        }
    }

    void Receive(string message)
    {
        int cut = message.IndexOf('\n'), progress;
        if (cut < 0) return;
        bool hasProgress = int.TryParse(message.Substring(0, cut), out progress);
        var text = string.Join(" ", message.Substring(cut + 1).Split((char[])null, StringSplitOptions.RemoveEmptyEntries));
        if (text == "") SetActivity(null, 0);
        else if (!hasProgress) ShowHud("\uEA8F", Blue, null, text, 6);
        else if (progress < 100) SetActivity(text, Math.Max(0, progress));
        else
        {
            SetActivity(null, 0);
            ShowHud("\uE73E", Green, null, text, 4);
        }
    }

    void SetActivity(string text, int progress)
    {
        activity = text;
        Find<TextBlock>("MiniActivity").Text = Find<TextBlock>("ActivityText").Text = text ?? "";
        Find<TextBlock>("MiniProgress").Text = Find<TextBlock>("TuckedProgress").Text = Find<TextBlock>("ActivityPercent").Text = progress + "%";
        Find<Border>("ActivityFill").Width = Find<Border>("ActivityTrack").Width * progress / 100;
        Refresh();
    }

    // ---- Volume, brightness, battery ----

    internal void SetVolume(double level)
    {
        audio.Set(level);
        Find<TextBlock>("VolumeText").Text = Percent(level);
    }

    void DrawVolume()
    {
        double level; bool muted;
        volumeBar.IsEnabled = audio.Read(out level, out muted);
        Find<FrameworkElement>("VolumeRow").Opacity = volumeBar.IsEnabled ? 1 : 0.35; // no speakers
        if (muted) level = 0;
        Find<TextBlock>("VolumeIcon").Text = level < 0.005 ? "\uE74F" : "\uE767";
        if (sliding == volumeBar) return;
        volumeBar.Value = level;
        Find<TextBlock>("VolumeText").Text = Percent(level);
    }

    // Nothing on screens Windows can't dim, such as most external monitors.
    internal static double? Brightness()
    {
        try
        {
            using (var found = new ManagementObjectSearcher(@"root\wmi", "SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active = TRUE"))
                foreach (ManagementObject screen in found.Get())
                    using (screen) return Convert.ToInt32(screen["CurrentBrightness"]) / 100.0;
        }
        catch (ManagementException) { }
        catch (System.Runtime.InteropServices.COMException) { }
        return null;
    }

    async void ReadBrightness() { DrawBrightness(await Task.Run(() => Brightness())); }

    void DrawBrightness(double? level)
    {
        Find<FrameworkElement>("BrightnessRow").Visibility = Show(level != null);
        if (level == null || sliding == brightnessBar) return;
        brightnessBar.Value = level.Value;
        Find<TextBlock>("BrightnessText").Text = Percent(level.Value);
    }

    // Setting it is slow, so it runs in the background and skips to the newest value while dragging.
    internal async void SetBrightness(double level)
    {
        Find<TextBlock>("BrightnessText").Text = Percent(level);
        wantedBrightness = level;
        if (settingBrightness) return;
        settingBrightness = true;
        while (wantedBrightness != null)
        {
            var percent = (byte)Math.Round(wantedBrightness.Value * 100);
            wantedBrightness = null;
            await Task.Run(() =>
            {
                try
                {
                    using (var found = new ManagementObjectSearcher(@"root\wmi", "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active = TRUE"))
                        foreach (ManagementObject screen in found.Get())
                            using (screen) screen.InvokeMethod("WmiSetBrightness", new object[] { 0u, percent });
                }
                catch (ManagementException) { } // the screen was just unplugged or turned off
                catch (System.Runtime.InteropServices.COMException) { }
            });
        }
        settingBrightness = false;
    }

    void OnPowerChanged(object s, PowerModeChangedEventArgs e) { Dispatcher.BeginInvoke(new Action(CheckBattery)); }

    public static bool CrossedLow(int before, int now) { return new[] { 20, 10, 5 }.Any(mark => before > mark && now <= mark); }

    void CheckBattery()
    {
        var p = Forms.SystemInformation.PowerStatus;
        if ((p.BatteryChargeStatus & Forms.BatteryChargeStatus.NoSystemBattery) != 0 || p.BatteryLifePercent > 1) return;
        bool plugged = p.PowerLineStatus == Forms.PowerLineStatus.Online;
        int now = (int)Math.Round(p.BatteryLifePercent * 100);
        if (wasPlugged != null && plugged != wasPlugged)
            ShowHud(plugged ? "\uEA93" : "\uE83F", plugged ? Green : White, now / 100.0, now + "%", 2.5);
        else if (!plugged && CrossedLow(lastBattery, now))
            ShowHud("\uE851", Red, now / 100.0, now + "%", 5);
        wasPlugged = plugged;
        lastBattery = now;
    }

    void WatchBrightness()
    {
        try
        {
            brightness = new ManagementEventWatcher(@"root\wmi", "SELECT * FROM WmiMonitorBrightnessEvent");
            brightness.EventArrived += (s, e) =>
            {
                double level = Convert.ToInt32(e.NewEvent["Brightness"]) / 100.0;
                Dispatcher.BeginInvoke(new Action(() =>
                {
                    if (IsExpanded) DrawBrightness(level); else ShowHud("\uE706", White, level, Percent(level), 1.6);
                }));
            };
            brightness.Start();
        }
        catch (ManagementException) { brightness = null; } // desktops with external monitors have no brightness events
    }

    void Tick()
    {
        bool hide = FullscreenAppInFront();
        if (hide == ui.IsVisible)
        {
            ui.Visibility = hide ? Visibility.Hidden : Visibility.Visible;
            if (hide) Collapse(); else { Place(); Refresh(); }
        }
        if (!hide && !PinnedForTest) Tuck(OverMaximizedWindow());
        if (TimerEnd != null)
        {
            if (DateTime.UtcNow >= TimerEnd) FinishTimer(); else DrawTimer();
        }
        if (IsExpanded) { DrawMediaTime(); DrawVolume(); }
        CheckArrivals();
        CheckBattery();
    }

    // ---- Tray ----

    void BuildTray()
    {
        var menu = new Forms.ContextMenuStrip();
        tray = new Forms.NotifyIcon { Text = "TinyNotch", Icon = System.Drawing.Icon.ExtractAssociatedIcon(Assembly.GetExecutingAssembly().Location), ContextMenuStrip = menu, Visible = true };
        menu.Opening += (s, e) => { e.Cancel = false; FillMenu(menu); };
        FillMenu(menu);
    }

    void FillMenu(Forms.ContextMenuStrip menu)
    {
        menu.Items.Clear();
        var current = CurrentScreen().DeviceName;
        int n = 0;
        foreach (var screen in Forms.Screen.AllScreens)
        {
            var name = screen.DeviceName;
            var item = new Forms.ToolStripMenuItem("Show on display " + ++n + (screen.Primary ? " (main)" : "")) { Checked = name == current };
            item.Click += (s, e) => { Registry.SetValue(@"HKEY_CURRENT_USER\" + SettingsKey, "Monitor", name); Place(); };
            menu.Items.Add(item);
        }
        menu.Items.Add(new Forms.ToolStripSeparator());
        var catching = new Forms.ToolStripMenuItem("Put new screenshots and downloads on the shelf") { Checked = CatchFiles };
        catching.Click += (s, e) => { CatchFiles = !catching.Checked; Watch(CatchFiles ? Native.CatchFolders() : new string[0]); };
        menu.Items.Add(catching);
        var command = "\"" + Assembly.GetExecutingAssembly().Location + "\"";
        var startup = new Forms.ToolStripMenuItem("Start with Windows");
        using (var key = Registry.CurrentUser.OpenSubKey(RunKey)) startup.Checked = key != null && command.Equals(key.GetValue("TinyNotch"));
        startup.Click += (s, e) =>
        {
            using (var key = Registry.CurrentUser.CreateSubKey(RunKey))
                if (startup.Checked) key.DeleteValue("TinyNotch", false); else key.SetValue("TinyNotch", command);
        };
        menu.Items.Add(startup);
        menu.Items.Add("Quit", null, (s, e) => Close());
    }

    [STAThread]
    static int Main(string[] args)
    {
        if (args.Length > 0 && (args[0] == "--show" || args[0] == "--clear"))
        {
            var message = Message(args);
            return message == null ? 2 : Send(message);
        }
        bool test = args.Length == 2 && args[0] == "--selftest", first;
        if (test) PipeName += "-test";
        using (new Mutex(true, test ? "TinyNotchSelfTest" : "TinyNotch", out first))
        {
            if (!first) return 0;
            Forms.Application.EnableVisualStyles();
            var app = new Application();
            var notch = new Notch();
            if (test) SelfTest.Begin(app, notch, args[1]);
            return app.Run(notch);
        }
    }
}
