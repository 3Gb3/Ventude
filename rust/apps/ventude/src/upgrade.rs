//! Atualização automática: procura a última Release do GitHub ao iniciar (só no app instalado),
//! avisa na ilha e, pelo botão em Ajustes › Sobre, baixa o instalador (conferindo o SHA-256) e o
//! roda em silêncio. O instalador fecha o Ventude, atualiza e reabre.

use std::time::Duration;

use ventude_services::updates::{self, Update};

use super::{App, on_ui, test_action, test_dir};

#[derive(Default)]
pub struct UpdateState {
    pub found: Option<Update>,
    pub busy: bool,
    pub status: String,
}

/// Instalado pelo Inno Setup (tem o desinstalador ao lado do .exe)? Rodando do `cargo run`, não.
fn installed() -> bool {
    std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe").exists())).unwrap_or(false)
}

impl App {
    /// `manual`: o botão "Procurar atualização" (mostra o resultado mesmo sem novidade).
    pub fn check_updates(&mut self, manual: bool) {
        if test_dir().is_some() {
            if manual {
                test_action("ajustes procurar atualização");
                self.update.status = "Procura simulada (modo de teste).".into();
                self.render_prefs(false);
            }
            return;
        }
        if self.update.busy || (!manual && !updates::enabled(installed())) {
            return;
        }
        self.update.busy = true;
        if manual {
            self.update.status = "Procurando…".into();
            self.render_prefs(false);
        }
        std::thread::spawn(move || {
            let found = updates::check(&ventude_limits::Net, env!("VENTUDE_VERSION"));
            on_ui(move |app| app.update_checked(found, manual));
        });
    }

    fn update_checked(&mut self, found: Option<Update>, manual: bool) {
        self.update.busy = false;
        match &found {
            Some(up) => {
                log::info!("Atualização disponível: {}", up.version);
                self.update.status = format!("Versão {} disponível.", up.version);
                if self.update.found.as_ref().map(|u| &u.version) != Some(&up.version) {
                    self.show_toast("download", &format!("Ventude {} disponível · Ajustes › Sobre", up.version));
                }
            }
            None if manual => self.update.status = "Você já está na versão mais nova.".into(),
            None => {}
        }
        self.update.found = found;
        self.render_prefs(false);
    }

    /// Baixa e roda o instalador; o Ventude fecha logo depois (o instalador o reabre).
    pub fn install_update(&mut self) {
        let Some(up) = self.update.found.clone() else { return self.check_updates(true) };
        if test_dir().is_some() {
            test_action(&format!("ajustes atualizar {}", up.version));
            return;
        }
        if self.update.busy {
            return;
        }
        self.update.busy = true;
        self.update.status = format!("Baixando a versão {}…", up.version);
        self.render_prefs(false);
        std::thread::spawn(move || {
            let result = updates::download(&ventude_limits::Net, &up, &std::env::temp_dir()).and_then(|path| updates::launch_installer(&path).map_err(|e| e.to_string()));
            on_ui(move |app| {
                app.update.busy = false;
                match result {
                    Ok(()) => {
                        app.update.status = "Instalando… o Ventude reabre sozinho.".into();
                        app.render_prefs(false);
                        super::launcher::later(Duration::from_millis(800), |_| {
                            let _ = slint::quit_event_loop();
                        });
                    }
                    Err(e) => {
                        log::warn!("Atualização: {e}");
                        app.update.status = format!("Não deu para atualizar: {e}");
                        app.render_prefs(false);
                    }
                }
            });
        });
    }
}
