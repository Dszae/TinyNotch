using System;
using System.Collections.Generic;
using System.IO;
using System.Threading.Tasks;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;
using Windows.Foundation;
using Windows.Media.Control;
using Windows.Storage.Streams;
using Manager = Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager;
using Session = Windows.Media.Control.GlobalSystemMediaTransportControlsSession;
using Status = Windows.Media.Control.GlobalSystemMediaTransportControlsSessionPlaybackStatus;

static class AsyncExtensions
{
    // The compiler that ships with Windows can't await WinRT calls directly.
    public static Task<T> Go<T>(this IAsyncOperation<T> op)
    {
        var done = new TaskCompletionSource<T>();
        op.Completed = (o, s) =>
        {
            try { done.TrySetResult(o.GetResults()); }
            catch (Exception e) { done.TrySetException(e); }
        };
        return done.Task;
    }
}

// Whatever Windows considers the current media app: Spotify, a browser tab, a video player.
class Media
{
    public event Action Changed = delegate { };
    public string Title = "", Artist = "";
    public ImageSource Art;
    public bool Playing, CanSeek, CanNext, CanPrev, CanToggle;
    public double Length;
    public bool HasTrack { get { return Title != ""; } }

    readonly Dispatcher ui = Dispatcher.CurrentDispatcher;
    readonly TypedEventHandler<Session, MediaPropertiesChangedEventArgs> onTrack;
    readonly TypedEventHandler<Session, PlaybackInfoChangedEventArgs> onPlayback;
    readonly TypedEventHandler<Session, TimelinePropertiesChangedEventArgs> onTimeline;
    Manager manager;
    Session session;
    readonly List<Session> watched = new List<Session>(); // every app, to notice when another one starts playing
    int trackVersion;
    double position, rate = 1;
    DateTimeOffset positionAt;

    public Media()
    {
        onTrack = (s, e) => ui.BeginInvoke(new Action(ReadTrack));
        onPlayback = (s, e) => ui.BeginInvoke(new Action(() => { if (!Recheck()) ReadPlayback(); }));
        onTimeline = (s, e) => ui.BeginInvoke(new Action(ReadTimeline));
    }

    public async void Start()
    {
        try
        {
            manager = await Manager.RequestAsync().Go();
            manager.CurrentSessionChanged += (s, e) => ui.BeginInvoke(new Action(Attach));
            manager.SessionsChanged += (s, e) => ui.BeginInvoke(new Action(Attach));
            Attach();
        }
        catch (Exception e) { System.Diagnostics.Trace.WriteLine("Media controls unavailable: " + e.Message); }
    }

    // A media app can close between any two calls, so every session call goes through here.
    static void Try(Action action)
    {
        try { action(); }
        catch (Exception e) { System.Diagnostics.Trace.WriteLine("Media session: " + e.Message); }
    }

    // Windows can call an app "current" after it quit, which would leave dead buttons on screen.
    // Prefer what is playing, then what the notch already shows, then Windows' own choice.
    Session Pick()
    {
        Session best = null;
        int bestScore = 0;
        Try(() =>
        {
            var current = manager.GetCurrentSession();
            foreach (var s in manager.GetSessions())
            {
                var status = s.GetPlaybackInfo().PlaybackStatus;
                if (status == Status.Closed) continue;
                int score = 1 + (status == Status.Playing ? 4 : 0)
                    + (session != null && s.SourceAppUserModelId == session.SourceAppUserModelId ? 2 : 0)
                    + (current != null && s.SourceAppUserModelId == current.SourceAppUserModelId ? 1 : 0);
                if (score > bestScore) { best = s; bestScore = score; }
            }
        });
        return best;
    }

    // Switches to another app if there is now a better one to show.
    public bool Recheck()
    {
        if (manager == null) return false;
        var best = Pick();
        if (best != null && session != null && best.SourceAppUserModelId == session.SourceAppUserModelId) return false;
        if (best == null && session == null) return false;
        Attach();
        return true;
    }

    void Attach()
    {
        var old = session;
        if (old != null) Try(() =>
        {
            old.MediaPropertiesChanged -= onTrack;
            old.TimelinePropertiesChanged -= onTimeline;
        });
        foreach (var s in watched) Try(() => s.PlaybackInfoChanged -= onPlayback);
        watched.Clear();
        Try(() => watched.AddRange(manager.GetSessions()));
        foreach (var s in watched) Try(() => s.PlaybackInfoChanged += onPlayback);
        session = Pick();
        if (session != null) Try(() =>
        {
            session.MediaPropertiesChanged += onTrack;
            session.TimelinePropertiesChanged += onTimeline;
        });
        ReadPlayback();
        ReadTimeline();
        ReadTrack();
    }

    async void ReadTrack()
    {
        int version = ++trackVersion;
        string title = "", artist = "";
        ImageSource art = null;
        try
        {
            if (session != null)
            {
                var p = await session.TryGetMediaPropertiesAsync().Go();
                title = p.Title ?? "";
                artist = p.Artist ?? "";
                // Show the new title straight away; artwork can take a moment.
                if (version == trackVersion && (title != Title || artist != Artist))
                {
                    Title = title; Artist = artist; Art = null;
                    Changed();
                }
                if (p.Thumbnail != null) art = await LoadArt(p.Thumbnail);
            }
        }
        catch (Exception e) { System.Diagnostics.Trace.WriteLine("Track info: " + e.Message); }
        if (version != trackVersion) return; // a newer track arrived while this one loaded
        Title = title; Artist = artist; Art = art;
        Changed();
    }

    static async Task<ImageSource> LoadArt(IRandomAccessStreamReference source)
    {
        using (var stream = await source.OpenReadAsync().Go())
        using (var reader = new DataReader(stream))
        {
            var bytes = new byte[await ((IAsyncOperation<uint>)reader.LoadAsync((uint)stream.Size)).Go()];
            if (bytes.Length == 0) return null;
            reader.ReadBytes(bytes);
            var img = new BitmapImage();
            img.BeginInit();
            img.CacheOption = BitmapCacheOption.OnLoad;
            img.DecodePixelHeight = 264; // 88 units at 300% scaling
            img.StreamSource = new MemoryStream(bytes);
            img.EndInit();
            img.Freeze();
            return img;
        }
    }

    void ReadPlayback()
    {
        Playing = CanSeek = CanNext = CanPrev = CanToggle = false;
        if (session != null) Try(() =>
        {
            var info = session.GetPlaybackInfo();
            Playing = info.PlaybackStatus == Status.Playing;
            rate = info.PlaybackRate ?? 1;
            CanSeek = info.Controls.IsPlaybackPositionEnabled;
            CanNext = info.Controls.IsNextEnabled;
            CanPrev = info.Controls.IsPreviousEnabled;
            CanToggle = info.Controls.IsPlayPauseToggleEnabled || info.Controls.IsPlayEnabled || info.Controls.IsPauseEnabled;
        });
        ReadTimeline(); // pausing moves the reference point the position is counted from
    }

    void ReadTimeline()
    {
        Length = position = 0;
        if (session != null) Try(() =>
        {
            var t = session.GetTimelineProperties();
            Length = (t.EndTime - t.StartTime).TotalSeconds;
            position = (t.Position - t.StartTime).TotalSeconds;
            positionAt = t.LastUpdatedTime;
        });
        Changed();
    }

    // Apps only report their position now and then, so count forward from the last report.
    public double Position
    {
        get
        {
            double p = position;
            if (Playing) p += Math.Max(0, (DateTimeOffset.Now - positionAt).TotalSeconds) * rate;
            return Math.Max(0, Math.Min(Length, p));
        }
    }

    async void Send(Func<Session, IAsyncOperation<bool>> command)
    {
        if (session == null) return;
        try { await command(session).Go(); }
        catch (Exception e) { System.Diagnostics.Trace.WriteLine("Media command: " + e.Message); }
    }

    public void Toggle() { Send(s => s.TryTogglePlayPauseAsync()); }
    public void Next() { Send(s => s.TrySkipNextAsync()); }
    public void Prev() { Send(s => s.TrySkipPreviousAsync()); }
    public void Seek(double seconds)
    {
        position = seconds;
        positionAt = DateTimeOffset.Now;
        long ticks = 0;
        Try(() => ticks = (session.GetTimelineProperties().StartTime + TimeSpan.FromSeconds(seconds)).Ticks);
        Send(s => s.TryChangePlaybackPositionAsync(ticks));
    }
}
