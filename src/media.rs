// Whatever Windows considers the current media app: Spotify, a browser tab, a video player.
// Runs on its own thread, because a media app can hang or close between any two calls.
use crate::native::{self, Image};
use std::sync::{mpsc::{channel, Sender}, Arc};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::Result;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

const SECOND: f64 = 1e7; // Windows counts time in 100 ns ticks

#[derive(Clone, Default)]
pub struct State {
    pub title: String,
    pub artist: String,
    pub art: Option<Arc<Image>>,
    pub playing: bool,
    pub can_seek: bool,
    pub can_next: bool,
    pub can_prev: bool,
    pub can_toggle: bool,
    pub length: f64,
    position: f64,
    position_at: i64,
    rate: f64,
}

// Ticks since 1601, the way Windows stores a moment.
fn now() -> i64 {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    (unix.as_nanos() / 100) as i64 + 116_444_736_000_000_000
}

impl State {
    pub fn has_track(&self) -> bool { !self.title.is_empty() }

    // Apps only report their position now and then, so count forward from the last report.
    pub fn position(&self) -> f64 {
        let since = if self.playing { (now() - self.position_at).max(0) as f64 / SECOND * self.rate } else { 0.0 };
        (self.position + since).min(self.length).max(0.0)
    }

    pub fn set_position(&mut self, seconds: f64) {
        self.position = seconds;
        self.position_at = now();
    }
}

pub enum Msg {
    Attach,
    Playback,
    Timeline,
    Track,
    Read { version: u32, title: String, artist: String, art: Option<Arc<Image>>, done: bool },
    Recheck, // switches to another app if there is now a better one to show
    Toggle,
    Next,
    Prev,
    Seek(f64),
}

struct Worker {
    tx: Sender<Msg>,
    manager: Manager,
    session: Option<Session>,
    tokens: (i64, i64),
    watched: Vec<(Session, i64)>, // every app, to notice when another one starts playing
    version: u32,
    state: State,
}

pub fn start() -> Sender<Msg> {
    let (tx, rx) = channel();
    let out = tx.clone();
    thread::spawn(move || {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let Ok(manager) = Manager::RequestAsync().and_then(|op| op.get()) else { return }; // no media controls on this Windows
        let (a, b) = (tx.clone(), tx.clone());
        _ = manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| { _ = a.send(Msg::Attach); Ok(()) }));
        _ = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| { _ = b.send(Msg::Attach); Ok(()) }));
        let mut w = Worker { tx, manager, session: None, tokens: (0, 0), watched: vec![], version: 0, state: State::default() };
        w.attach();
        for msg in rx { w.handle(msg) }
    });
    out
}

fn app_id(s: &Session) -> Option<windows::core::HSTRING> { s.SourceAppUserModelId().ok() }

impl Worker {
    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Attach => self.attach(),
            Msg::Playback => if !self.recheck() { self.read_playback() },
            Msg::Timeline => self.read_timeline(),
            Msg::Track => self.read_track(),
            Msg::Recheck => { self.recheck(); }
            Msg::Read { version, title, artist, art, done } => {
                if version != self.version { return } // a newer track arrived while this one loaded
                // Show the new title straight away; artwork can take a moment.
                if done || title != self.state.title || artist != self.state.artist {
                    (self.state.title, self.state.artist, self.state.art) = (title, artist, art);
                    self.publish();
                }
            }
            // The answers don't matter: the app reports its new state by itself.
            Msg::Toggle => if let Some(s) = &self.session { _ = s.TryTogglePlayPauseAsync() },
            Msg::Next => if let Some(s) = &self.session { _ = s.TrySkipNextAsync() },
            Msg::Prev => if let Some(s) = &self.session { _ = s.TrySkipPreviousAsync() },
            Msg::Seek(to) => {
                self.state.set_position(to);
                if let Some(s) = &self.session {
                    let start = s.GetTimelineProperties().and_then(|t| t.StartTime()).map_or(0, |t| t.Duration);
                    _ = s.TryChangePlaybackPositionAsync(start + (to * SECOND) as i64);
                }
                self.publish();
            }
        }
    }

    fn publish(&self) {
        let state = self.state.clone();
        native::post(move |a| a.media_changed(state));
    }

    // Windows can call an app "current" after it quit, which would leave dead buttons on screen.
    // Prefer what is playing, then what the notch already shows, then Windows' own choice.
    fn pick(&self) -> Option<Session> {
        let current = self.manager.GetCurrentSession().ok().as_ref().and_then(app_id);
        let shown = self.session.as_ref().and_then(app_id);
        let (mut best, mut best_score) = (None, 0);
        for s in self.manager.GetSessions().ok()? {
            let Ok(status) = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()) else { continue };
            if status == Status::Closed { continue }
            let id = app_id(&s);
            let score = 1 + if status == Status::Playing { 4 } else { 0 }
                + if id.is_some() && id == shown { 2 } else { 0 }
                + if id.is_some() && id == current { 1 } else { 0 };
            if score > best_score { (best, best_score) = (Some(s), score) }
        }
        best
    }

    fn recheck(&mut self) -> bool {
        let best = self.pick();
        if best.as_ref().and_then(app_id) == self.session.as_ref().and_then(app_id) { return false }
        self.attach();
        true
    }

    fn attach(&mut self) {
        if let Some(old) = &self.session {
            _ = old.RemoveMediaPropertiesChanged(self.tokens.0);
            _ = old.RemoveTimelinePropertiesChanged(self.tokens.1);
        }
        for (s, token) in self.watched.drain(..) { _ = s.RemovePlaybackInfoChanged(token) }
        if let Ok(all) = self.manager.GetSessions() {
            for s in all {
                let tx = self.tx.clone();
                if let Ok(token) = s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| { _ = tx.send(Msg::Playback); Ok(()) })) { self.watched.push((s, token)) }
            }
        }
        self.session = self.pick();
        if let Some(s) = &self.session {
            let (a, b) = (self.tx.clone(), self.tx.clone());
            self.tokens = (
                s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| { _ = a.send(Msg::Track); Ok(()) })).unwrap_or(0),
                s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| { _ = b.send(Msg::Timeline); Ok(()) })).unwrap_or(0),
            );
        }
        self.read_playback();
        self.read_track();
    }

    fn read_track(&mut self) {
        self.version += 1;
        let (version, tx, session) = (self.version, self.tx.clone(), self.session.clone());
        thread::spawn(move || {
            let (mut title, mut artist, mut art) = (String::new(), String::new(), None);
            _ = (|| -> Result<()> {
                let Some(s) = session else { return Ok(()) };
                let p = s.TryGetMediaPropertiesAsync()?.get()?;
                title = p.Title()?.to_string_lossy();
                artist = p.Artist()?.to_string_lossy();
                _ = tx.send(Msg::Read { version, title: title.clone(), artist: artist.clone(), art: None, done: false });
                art = Some(Arc::new(native::load_art(&p.Thumbnail()?.OpenReadAsync()?.get()?)?));
                Ok(())
            })();
            _ = tx.send(Msg::Read { version, title, artist, art, done: true });
        });
    }

    fn read_playback(&mut self) {
        let s = &mut self.state;
        (s.playing, s.can_seek, s.can_next, s.can_prev, s.can_toggle, s.rate) = (false, false, false, false, false, 1.0);
        if let Some(session) = &self.session {
            _ = (|| -> Result<()> {
                let info = session.GetPlaybackInfo()?;
                s.playing = info.PlaybackStatus()? == Status::Playing;
                s.rate = info.PlaybackRate().and_then(|r| r.Value()).unwrap_or(1.0);
                let c = info.Controls()?;
                s.can_seek = c.IsPlaybackPositionEnabled()?;
                s.can_next = c.IsNextEnabled()?;
                s.can_prev = c.IsPreviousEnabled()?;
                s.can_toggle = c.IsPlayPauseToggleEnabled()? || c.IsPlayEnabled()? || c.IsPauseEnabled()?;
                Ok(())
            })();
        }
        self.read_timeline(); // pausing moves the reference point the position is counted from
    }

    fn read_timeline(&mut self) {
        let s = &mut self.state;
        (s.length, s.position) = (0.0, 0.0);
        if let Some(session) = &self.session {
            _ = (|| -> Result<()> {
                let t = session.GetTimelineProperties()?;
                let seconds = |a: TimeSpan, b: TimeSpan| (a.Duration - b.Duration) as f64 / SECOND;
                s.length = seconds(t.EndTime()?, t.StartTime()?);
                s.position = seconds(t.Position()?, t.StartTime()?);
                s.position_at = t.LastUpdatedTime()?.UniversalTime;
                Ok(())
            })();
        }
        self.publish();
    }
}
