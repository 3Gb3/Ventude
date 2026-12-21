//! Timer e Pomodoro: contam no relógio monotônico e avisam quando terminam. Porta de
//! `services/timer.py` (sem Qt: quem mostra chama `tick` de tempos em tempos).

use std::time::{Duration, Instant};

pub const FOCUS_MIN: u64 = 25;
pub const BREAK_MIN: u64 = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct TimerState {
    /// Timer | Foco | Pausa
    pub label: String,
    /// timer | focus | break
    pub kind: &'static str,
    pub total: f64,
    pub ends_at: Instant,
    /// Segundos que faltavam ao pausar.
    pub paused_left: Option<f64>,
    /// Pomodoro: número do ciclo de foco.
    pub cycle: u32,
}

impl TimerState {
    fn new(label: &str, kind: &'static str, seconds: f64, now: Instant, cycle: u32) -> Self {
        Self { label: label.into(), kind, total: seconds, ends_at: now + Duration::from_secs_f64(seconds), paused_left: None, cycle }
    }

    pub fn running(&self) -> bool {
        self.paused_left.is_none()
    }

    pub fn left(&self, now: Instant) -> f64 {
        match self.paused_left {
            Some(left) => left.max(0.0),
            None => self.ends_at.saturating_duration_since(now).as_secs_f64(),
        }
    }

    /// 0 a 100: quanto do tempo já passou.
    pub fn progress(&self, now: Instant) -> f64 {
        if self.total > 0.0 { 100.0 * (1.0 - self.left(now) / self.total) } else { 100.0 }
    }
}

pub fn countdown(seconds: f64) -> String {
    let seconds = seconds.round().max(0.0) as u64;
    let (hours, rest) = (seconds / 3600, seconds % 3600);
    let (minutes, secs) = (rest / 60, rest % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{secs:02}") } else { format!("{minutes:02}:{secs:02}") }
}

/// "15", "15m", "90s", "1h30", "1h 30m", "1:30" (h:mm) → segundos (até 24 h).
pub fn parse_duration(text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return None;
    }
    let total: u64 = if let Some((h, m)) = text.split_once(':') {
        let ok = (1..=2).contains(&h.len()) && m.len() == 2 && h.chars().chain(m.chars()).all(|c| c.is_ascii_digit());
        if !ok {
            return None;
        }
        h.parse::<u64>().ok()? * 3600 + m.parse::<u64>().ok()? * 60
    } else {
        let mut total = 0u64;
        let mut rest = text.as_str();
        let mut any = false;
        loop {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            if digits == 0 {
                return None; // sobrou algo que não é número nem unidade
            }
            let number: u64 = rest[..digits].parse().ok()?;
            rest = rest[digits..].trim_start();
            let (unit, len) = if rest.starts_with("min") {
                (60, 3)
            } else if rest.starts_with('h') {
                (3600, 1)
            } else if rest.starts_with('m') {
                (60, 1)
            } else if rest.starts_with('s') {
                (1, 1)
            } else {
                (60, 0) // sem unidade: minutos
            };
            rest = &rest[len..];
            total = total.saturating_add(number.saturating_mul(unit));
            any = true;
        }
        if !any {
            return None;
        }
        total
    };
    (total > 0 && total <= 24 * 3600).then_some(total as f64)
}

/// O timer ao vivo (um por vez), com o ciclo do Pomodoro.
#[derive(Debug, Default)]
pub struct Timer {
    pub state: Option<TimerState>,
    pub pomodoro: bool,
}

impl Timer {
    pub fn start(&mut self, seconds: f64, now: Instant) {
        self.pomodoro = false;
        self.state = Some(TimerState::new("Timer", "timer", seconds, now, 1));
    }

    pub fn start_pomodoro(&mut self, now: Instant) {
        self.pomodoro = true;
        self.state = Some(TimerState::new("Foco", "focus", FOCUS_MIN as f64 * 60.0, now, 1));
    }

    pub fn toggle_pause(&mut self, now: Instant) {
        let Some(state) = self.state.as_mut() else { return };
        match state.paused_left.take() {
            Some(left) => state.ends_at = now + Duration::from_secs_f64(left),
            None => state.paused_left = Some(state.left(now)),
        }
    }

    pub fn stop(&mut self) {
        self.pomodoro = false;
        self.state = None;
    }

    /// Terminou? Devolve o estado que acabou (e, no Pomodoro, já engata o próximo ciclo).
    pub fn tick(&mut self, now: Instant) -> Option<TimerState> {
        let state = self.state.clone()?;
        if !state.running() || state.left(now) > 0.0 {
            return None;
        }
        self.state = if self.pomodoro {
            Some(if state.kind == "focus" {
                TimerState::new("Pausa", "break", BREAK_MIN as f64 * 60.0, now, state.cycle)
            } else {
                TimerState::new("Foco", "focus", FOCUS_MIN as f64 * 60.0, now, state.cycle + 1)
            })
        } else {
            None
        };
        Some(state)
    }
}

/// Título e texto do aviso de fim.
pub fn finished_text(state: &TimerState, pomodoro: bool) -> (String, String) {
    if pomodoro && state.kind == "focus" {
        (format!("Foco {} concluído", state.cycle), format!("Hora da pausa de {BREAK_MIN} min."))
    } else if pomodoro {
        ("Pausa acabou".into(), format!("Mais {FOCUS_MIN} min de foco começando agora."))
    } else {
        ("Timer terminou".into(), format!("{} se passaram.", countdown(state.total)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("15"), Some(900.0));
        assert_eq!(parse_duration("15m"), Some(900.0));
        assert_eq!(parse_duration("90s"), Some(90.0));
        assert_eq!(parse_duration("1h30"), Some(5400.0));
        assert_eq!(parse_duration("1h 30m"), Some(5400.0));
        assert_eq!(parse_duration("2min"), Some(120.0));
        assert_eq!(parse_duration("1:30"), Some(5400.0));
        assert_eq!(parse_duration("abc"), None);
        assert_eq!(parse_duration("0"), None);
        assert_eq!(parse_duration("25h"), None);
        assert_eq!(parse_duration(""), None);
    }

    #[test]
    fn countdown_text() {
        assert_eq!(countdown(65.0), "01:05");
        assert_eq!(countdown(3725.0), "1:02:05");
    }

    #[test]
    fn pomodoro_cycles() {
        let t0 = Instant::now();
        let mut timer = Timer::default();
        timer.start_pomodoro(t0);
        assert!(timer.tick(t0).is_none());
        let end = t0 + Duration::from_secs(FOCUS_MIN * 60);
        let done = timer.tick(end).unwrap();
        assert_eq!(done.kind, "focus");
        assert_eq!(timer.state.as_ref().unwrap().kind, "break");
        assert_eq!(finished_text(&done, true).0, "Foco 1 concluído");
        let done = timer.tick(end + Duration::from_secs(BREAK_MIN * 60)).unwrap();
        assert_eq!(done.kind, "break");
        assert_eq!(timer.state.as_ref().unwrap().cycle, 2);
    }

    #[test]
    fn pause_and_resume() {
        let t0 = Instant::now();
        let mut timer = Timer::default();
        timer.start(60.0, t0);
        timer.toggle_pause(t0 + Duration::from_secs(10));
        let paused = timer.state.clone().unwrap();
        assert!(!paused.running());
        assert_eq!(paused.left(t0 + Duration::from_secs(500)).round(), 50.0);
        timer.toggle_pause(t0 + Duration::from_secs(100));
        assert!(timer.tick(t0 + Duration::from_secs(149)).is_none());
        assert!(timer.tick(t0 + Duration::from_secs(151)).is_some());
        assert!(timer.state.is_none());
    }
}
