//! Mídia do Windows (GlobalSystemMediaTransportControls): o que está tocando, capa e controles.
//!
//! Roda numa thread própria (MTA). Os eventos do WinRT só acordam a thread, que relê o estado
//! e chama `on_change`; sem evento, confere a cada 3 s. Por padrão só segue o Spotify, como na
//! versão em Python; `set_source("any")` segue qualquer player.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

const TICKS_PER_SECOND: f64 = 10_000_000.0;
/// Diferença entre 1601 (FILETIME) e 1970 (Unix), em segundos.
const EPOCH_DIFF: f64 = 11_644_473_600.0;

#[derive(Debug, Clone, PartialEq)]
pub struct MediaState {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// closed, opened, changing, stopped, playing ou paused.
    pub status: String,
    pub position_s: f64,
    pub duration_s: f64,
    /// Quando `position_s` valia.
    pub updated_at: Instant,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    pub source_app: String,
}

impl MediaState {
    pub fn is_playing(&self) -> bool {
        self.status == "playing"
    }

    pub fn position_at(&self, now: Instant) -> f64 {
        let mut pos = self.position_s;
        if self.is_playing() {
            pos += now.saturating_duration_since(self.updated_at).as_secs_f64();
        }
        if self.duration_s > 0.0 {
            pos = pos.min(self.duration_s);
        }
        pos.max(0.0)
    }

    pub fn track_key(&self) -> (String, String, String) {
        (self.title.clone(), self.artist.clone(), self.album.clone())
    }

    /// Mesma música e mesmo estado (a posição só conta se pulou mais de 2 s).
    fn same_as(&self, other: &MediaState) -> bool {
        let now = Instant::now();
        self.track_key() == other.track_key()
            && self.status == other.status
            && (self.can_play_pause, self.can_next, self.can_previous, self.can_seek) == (other.can_play_pause, other.can_next, other.can_previous, other.can_seek)
            && (self.position_at(now) - other.position_at(now)).abs() < 2.0
            && (self.duration_s - other.duration_s).abs() < 1.0
    }
}

/// "3:07" ou "1:02:03".
pub fn format_time(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, rem) = (total / 3600, total % 3600);
    let (m, s) = (rem / 60, rem % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// O player da sessão é o escolhido? (Spotify da loja ou do site: AUMID com "spotify").
pub fn matches(app_id: &str, source: &str) -> bool {
    source != "spotify" || app_id.to_lowercase().contains("spotify")
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    /// Segundos desde o começo da faixa.
    Seek(f64),
}

enum Msg {
    Wake,
    Command(Command),
    Source(String),
    Stop,
}

/// Recebe `Some(estado)` ou `None` (nada tocando) e, quando a faixa muda, a capa (bytes da imagem).
pub type OnChange = Box<dyn Fn(Option<MediaState>, Option<Vec<u8>>) + Send>;

pub struct Media {
    tx: Sender<Msg>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Media {
    pub fn start(source: &str, on_change: OnChange) -> Self {
        let (tx, rx) = mpsc::channel();
        let wake = tx.clone();
        let source = source.to_string();
        let thread = std::thread::Builder::new()
            .name("ventude-media".into())
            .spawn(move || {
                unsafe {
                    let _ = RoInitialize(RO_INIT_MULTITHREADED);
                }
                if let Err(e) = Worker::run(source, rx, wake, on_change) {
                    log::info!("Controle de mídia indisponível: {e}");
                }
            })
            .ok();
        Self { tx, thread }
    }

    pub fn command(&self, command: Command) {
        let _ = self.tx.send(Msg::Command(command));
    }

    pub fn set_source(&self, source: &str) {
        let _ = self.tx.send(Msg::Source(source.into()));
    }

    pub fn refresh(&self) {
        let _ = self.tx.send(Msg::Wake);
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Subscribed {
    session: Session,
    app: String,
    tokens: [i64; 3],
}

struct Worker {
    manager: Manager,
    source: String,
    wake: Sender<Msg>,
    current: Option<Subscribed>,
    last: Option<MediaState>,
    track: Option<(String, String, String)>,
}

fn status_name(status: Status) -> &'static str {
    match status.0 {
        1 => "opened",
        2 => "changing",
        3 => "stopped",
        4 => "playing",
        5 => "paused",
        _ => "closed",
    }
}

fn read_state(session: &Session, app: &str) -> windows::core::Result<Option<MediaState>> {
    let props = session.TryGetMediaPropertiesAsync()?.join()?;
    let title = props.Title()?.to_string_lossy().trim().to_string();
    if title.is_empty() {
        return Ok(None);
    }
    let playback = session.GetPlaybackInfo()?;
    let status = status_name(playback.PlaybackStatus()?);
    let controls = playback.Controls()?;
    let timeline = session.GetTimelineProperties()?;
    let start = timeline.StartTime()?.duration as f64 / TICKS_PER_SECOND;
    let end = timeline.EndTime()?.duration as f64 / TICKS_PER_SECOND;
    let duration = (end - start).max(0.0);
    let mut pos = timeline.Position()?.duration as f64 / TICKS_PER_SECOND - start;
    if status == "playing" && duration > 0.0 {
        let updated = timeline.LastUpdatedTime()?.universal_time as f64 / TICKS_PER_SECOND - EPOCH_DIFF;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        if updated > 0.0 {
            pos += (now - updated).max(0.0);
        }
    }
    if duration > 0.0 {
        pos = pos.min(duration);
    }
    Ok(Some(MediaState {
        title,
        artist: props.Artist()?.to_string_lossy().trim().to_string(),
        album: props.AlbumTitle()?.to_string_lossy().trim().to_string(),
        status: status.into(),
        position_s: pos.max(0.0),
        duration_s: duration,
        updated_at: Instant::now(),
        can_play_pause: controls.IsPlayPauseToggleEnabled()?,
        can_next: controls.IsNextEnabled()?,
        can_previous: controls.IsPreviousEnabled()?,
        can_seek: controls.IsPlaybackPositionEnabled()? && duration > 0.0,
        source_app: app.into(),
    }))
}

fn read_thumbnail(session: &Session) -> windows::core::Result<Vec<u8>> {
    let props = session.TryGetMediaPropertiesAsync()?.join()?;
    let Ok(reference) = props.Thumbnail() else { return Ok(Vec::new()) };
    let stream = reference.OpenReadAsync()?.join()?;
    let size = stream.Size()? as u32;
    if size == 0 {
        return Ok(Vec::new());
    }
    let buffer = stream.ReadAsync(&Buffer::Create(size)?, size, InputStreamOptions::ReadAhead)?.join()?;
    let mut bytes = vec![0u8; buffer.Length()? as usize];
    DataReader::FromBuffer(&buffer)?.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

impl Worker {
    fn run(source: String, rx: Receiver<Msg>, wake: Sender<Msg>, on_change: OnChange) -> windows::core::Result<()> {
        let manager = match Manager::RequestAsync().and_then(|op| op.join()) {
            Ok(m) => m,
            Err(e) => {
                on_change(None, None);
                // Sem controle de mídia: só espera o fim.
                while !matches!(rx.recv(), Ok(Msg::Stop) | Err(_)) {}
                return Err(e);
            }
        };
        let w = wake.clone();
        let t1 = manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            let _ = w.send(Msg::Wake);
            Ok(())
        }))?;
        let w = wake.clone();
        let t2 = manager.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            let _ = w.send(Msg::Wake);
            Ok(())
        }))?;
        let mut worker = Worker { manager, source, wake, current: None, last: None, track: None };
        worker.update(&on_change, true);
        loop {
            match rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(Msg::Command(c)) => worker.command(c),
                Ok(Msg::Source(s)) => {
                    worker.source = s;
                    worker.update(&on_change, true);
                }
                Ok(Msg::Wake) => {
                    // Vários eventos juntos (troca de faixa): espera assentar.
                    std::thread::sleep(Duration::from_millis(60));
                    while let Ok(Msg::Wake) = rx.try_recv() {}
                    worker.update(&on_change, true);
                }
                Err(RecvTimeoutError::Timeout) => worker.update(&on_change, false),
            }
        }
        worker.unsubscribe();
        let _ = worker.manager.RemoveCurrentSessionChanged(t1);
        let _ = worker.manager.RemoveSessionsChanged(t2);
        Ok(())
    }

    fn pick(&self) -> Option<(Session, String)> {
        let app = |s: &Session| s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
        if let Ok(current) = self.manager.GetCurrentSession() {
            let id = app(&current);
            if matches(&id, &self.source) {
                return Some((current, id));
            }
        }
        if self.source != "spotify" {
            return None;
        }
        let sessions = self.manager.GetSessions().ok()?;
        (0..sessions.Size().ok()?).filter_map(|i| sessions.GetAt(i).ok()).map(|s| (app(&s), s)).find(|(id, _)| matches(id, &self.source)).map(|(id, s)| (s, id))
    }

    fn subscribe(&mut self, session: Session, app: String) {
        self.unsubscribe();
        let w1 = self.wake.clone();
        let w2 = self.wake.clone();
        let w3 = self.wake.clone();
        let tokens = [
            session.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = w1.send(Msg::Wake);
                Ok(())
            })),
            session.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                let _ = w2.send(Msg::Wake);
                Ok(())
            })),
            session.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = w3.send(Msg::Wake);
                Ok(())
            })),
        ];
        let tokens = tokens.map(|t| t.unwrap_or(0));
        self.current = Some(Subscribed { session, app, tokens });
    }

    fn unsubscribe(&mut self) {
        if let Some(sub) = self.current.take() {
            let [a, b, c] = sub.tokens;
            let _ = sub.session.RemoveMediaPropertiesChanged(a);
            let _ = sub.session.RemovePlaybackInfoChanged(b);
            let _ = sub.session.RemoveTimelinePropertiesChanged(c);
        }
    }

    fn update(&mut self, on_change: &OnChange, forced: bool) {
        match self.pick() {
            Some((session, app)) => {
                if self.current.as_ref().is_none_or(|c| c.app != app) {
                    self.subscribe(session, app);
                }
            }
            None => self.unsubscribe(),
        }
        let state = self.current.as_ref().and_then(|c| read_state(&c.session, &c.app).ok().flatten());
        let changed = match (&state, &self.last) {
            (Some(a), Some(b)) => !a.same_as(b),
            (None, None) => false,
            _ => true,
        };
        if !changed && !forced {
            return;
        }
        let key = state.as_ref().map(MediaState::track_key);
        let art = if key != self.track {
            self.track = key;
            Some(self.current.as_ref().filter(|_| state.is_some()).and_then(|c| read_thumbnail(&c.session).ok()).unwrap_or_default())
        } else {
            None
        };
        if changed || art.is_some() {
            on_change(state.clone(), art);
        }
        self.last = state;
    }

    fn command(&mut self, command: Command) {
        let Some(sub) = self.current.as_ref() else { return };
        let s = &sub.session;
        let _ = match command {
            Command::PlayPause => s.TryTogglePlayPauseAsync().and_then(|o| o.join()),
            Command::Next => s.TrySkipNextAsync().and_then(|o| o.join()),
            Command::Previous => s.TrySkipPreviousAsync().and_then(|o| o.join()),
            Command::Seek(seconds) => {
                let start = s.GetTimelineProperties().and_then(|t| t.StartTime()).map(|t| t.duration).unwrap_or(0);
                s.TryChangePlaybackPositionAsync(start + (seconds.max(0.0) * TICKS_PER_SECOND) as i64).and_then(|o| o.join())
            }
        };
        let _ = self.wake.send(Msg::Wake);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_position() {
        assert_eq!(format_time(187.4), "3:07");
        assert_eq!(format_time(3723.0), "1:02:03");
        assert_eq!(format_time(-5.0), "0:00");
        let now = Instant::now();
        let state = MediaState {
            title: "A".into(),
            artist: String::new(),
            album: String::new(),
            status: "playing".into(),
            position_s: 10.0,
            duration_s: 12.0,
            updated_at: now,
            can_play_pause: true,
            can_next: true,
            can_previous: true,
            can_seek: true,
            source_app: "Spotify.exe".into(),
        };
        assert_eq!(state.position_at(now + Duration::from_secs(1)), 11.0);
        assert_eq!(state.position_at(now + Duration::from_secs(5)), 12.0); // não passa do fim
        let paused = MediaState { status: "paused".into(), ..state.clone() };
        assert_eq!(paused.position_at(now + Duration::from_secs(5)), 10.0);
        assert!(matches("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "spotify"));
        assert!(!matches("Chrome", "spotify") && matches("Chrome", "any"));
    }
}
