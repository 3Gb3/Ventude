//! Notificações do Windows (de outros apps) para a tela de Notificações do Ventude.
//!
//! Usa o `UserNotificationListener` do WinRT. O Windows pode pedir permissão na primeira vez
//! (Configurações > Privacidade > Notificações). O evento de "mudou" não funciona para apps sem
//! pacote da Loja, então a lista é relida de tempos em tempos numa thread própria.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};

use crate::com::ComApartment;

const POLL: Duration = Duration::from_secs(6);
/// Com a tela de Notificações aberta.
const POLL_FAST: Duration = Duration::from_secs(2);
/// 1601 -> 1970 em unidades de 100 ns.
const EPOCH_DIFF: i64 = 116_444_736_000_000_000;

#[derive(Debug, Clone, PartialEq)]
pub struct WinNotice {
    pub id: u32,
    pub app: String,
    pub aumid: String,
    pub title: String,
    pub text: String,
    /// Segundos desde 1970.
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    /// allowed | denied | unspecified | unavailable
    pub access: String,
    pub items: Vec<WinNotice>,
    /// Logo (PNG) de cada app que apareceu pela primeira vez: (AUMID, bytes).
    pub logos: Vec<(String, Vec<u8>)>,
}

pub enum Command {
    Fast(bool),
    Remove(u32),
    Clear,
    Refresh,
    Stop,
}

pub type OnChange = Box<dyn Fn(Snapshot) + Send>;

fn texts(n: &UserNotification) -> windows::core::Result<(String, String)> {
    let binding = n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?;
    let elements = binding.GetTextElements()?;
    let mut parts = Vec::new();
    for i in 0..elements.Size()? {
        let text = elements.GetAt(i)?.Text()?.to_string_lossy();
        let text = text.trim();
        if !text.is_empty() {
            parts.push(text.to_string());
        }
    }
    let mut it = parts.into_iter();
    let title = it.next().unwrap_or_default();
    Ok((title, it.collect::<Vec<_>>().join(" · ")))
}

fn notice(n: &UserNotification) -> windows::core::Result<WinNotice> {
    let info = n.AppInfo()?;
    let app = info.DisplayInfo().and_then(|d| d.DisplayName()).map(|s| s.to_string_lossy()).unwrap_or_default();
    let aumid = info.AppUserModelId().map(|s| s.to_string_lossy()).unwrap_or_default();
    let (title, text) = texts(n).unwrap_or_default();
    let at = n.CreationTime().map(|t| (t.universal_time - EPOCH_DIFF) as f64 / 10_000_000.0).unwrap_or(0.0);
    Ok(WinNotice { id: n.Id()?, app: if app.is_empty() { "Windows".into() } else { app }, aumid, title, text, at })
}

const LOGO_SIZE: f32 = 32.0;

/// Logo do app (o mesmo da central do Windows), em PNG.
fn logo(n: &UserNotification) -> windows::core::Result<Vec<u8>> {
    use windows::Foundation::Size;
    use windows::Storage::Streams::DataReader;
    let reference = n.AppInfo()?.DisplayInfo()?.GetLogo(Size { Width: LOGO_SIZE, Height: LOGO_SIZE })?;
    let stream = reference.OpenReadAsync()?.join()?;
    let size = stream.Size()? as u32;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    reader.LoadAsync(size)?.join()?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(bytes)
}

/// Lê a central do Windows agora. `request` pede a permissão se ainda não foi decidida.
pub fn read(listener: &UserNotificationListener, request: bool, known: &std::collections::HashSet<String>) -> Snapshot {
    let mut status = listener.GetAccessStatus().unwrap_or(UserNotificationListenerAccessStatus::Unspecified);
    if status == UserNotificationListenerAccessStatus::Unspecified && request {
        status = listener.RequestAccessAsync().and_then(|op| op.join()).unwrap_or(status);
    }
    let access = match status {
        UserNotificationListenerAccessStatus::Allowed => "allowed",
        UserNotificationListenerAccessStatus::Denied => "denied",
        _ => "unspecified",
    };
    if access != "allowed" {
        return Snapshot { access: access.into(), items: Vec::new(), logos: Vec::new() };
    }
    let mut items = Vec::new();
    let mut logos: Vec<(String, Vec<u8>)> = Vec::new();
    if let Ok(list) = listener.GetNotificationsAsync(NotificationKinds::Toast).and_then(|op| op.join()) {
        for i in 0..list.Size().unwrap_or(0) {
            if let Ok(raw) = list.GetAt(i)
                && let Ok(n) = notice(&raw)
                && !n.title.is_empty()
            {
                if !n.aumid.is_empty()
                    && !known.contains(&n.aumid)
                    && !logos.iter().any(|(a, _)| *a == n.aumid)
                    && let Ok(bytes) = logo(&raw)
                {
                    logos.push((n.aumid.clone(), bytes));
                }
                items.push(n);
            }
        }
    }
    items.sort_by(|a, b| b.at.total_cmp(&a.at));
    Snapshot { access: access.into(), items, logos }
}

/// Thread que relê a central e avisa quando muda. `None` se o Windows não tem o leitor.
pub fn spawn(on_change: OnChange) -> Sender<Command> {
    let (tx, rx) = mpsc::channel::<Command>();
    std::thread::Builder::new()
        .name("notificacoes-windows".into())
        .spawn(move || {
            let _com = ComApartment::mta();
            let Ok(listener) = UserNotificationListener::Current() else {
                on_change(Snapshot { access: "unavailable".into(), items: Vec::new(), logos: Vec::new() });
                return;
            };
            let mut last = Snapshot::default();
            let mut fast = false;
            let mut first = true;
            let mut known = std::collections::HashSet::new();
            loop {
                let snap = read(&listener, first, &known);
                first = false;
                known.extend(snap.logos.iter().map(|(a, _)| a.clone()));
                if snap != last || !snap.logos.is_empty() {
                    last = Snapshot { logos: Vec::new(), ..snap.clone() };
                    on_change(snap);
                }
                match rx.recv_timeout(if fast { POLL_FAST } else { POLL }) {
                    Ok(Command::Fast(on)) => fast = on,
                    Ok(Command::Remove(id)) => {
                        let _ = listener.RemoveNotification(id);
                    }
                    Ok(Command::Clear) => {
                        let _ = listener.ClearNotifications();
                    }
                    Ok(Command::Refresh) | Err(RecvTimeoutError::Timeout) => {}
                    Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        })
        .ok();
    tx
}
