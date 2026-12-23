//! Explorador de arquivos do Ventude.
//!
//! `ventude-explorer [pasta ou arquivo] [--select arquivo]`: sem argumentos, reabre as abas da
//! última vez; com um arquivo, abre a pasta dele com o arquivo selecionado. Com uma janela já
//! aberta, é ela que atende (numa aba); `--nova-janela` abre outra de propósito.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod listing;
mod prefs;
mod single;

use std::time::Duration;

use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

use app::{App, Tab, with_app, with_app_ret};
use prefs::Prefs;

slint::include_modules!();

#[derive(Debug, Default, PartialEq)]
struct Args {
    path: Option<String>,
    select: Option<String>,
    new_window: bool,
}

fn parse_args() -> Args {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--select" | "--selecionar" => args.select = it.next(),
            "--nova-janela" => args.new_window = true,
            other if !other.starts_with("--") => args.path = Some(other.to_string()),
            _ => {}
        }
    }
    args
}

fn window_handle(ui: &MainWindow) -> Option<isize> {
    ui.window().with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    })?
}

fn main() -> Result<(), slint::PlatformError> {
    // OLE na thread da janela: arrastar e soltar, área de transferência, menus do Shell.
    let _ole = ventude_win::ComApartment::ole();
    let args = parse_args();
    let opening = ventude_win::instance::Opening::wait("Local\\VentudeExplorerAbrindo", 4000);
    if !args.new_window && single::hand_over(&args) {
        return Ok(());
    }
    let store = ventude_core::Store::open_default().map_err(|e| eprintln!("sem o banco do Ventude: {e}")).ok();
    let prefs = Prefs::load(store.as_ref());

    // Abas: o que veio na linha de comando, senão as da última vez, senão o Início.
    let (tabs, active, select) = match (&args.path, &args.select) {
        (_, Some(file)) => {
            let folder = std::path::Path::new(file).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            (vec![Tab::new(&folder)], 0, Some(file.clone()))
        }
        (Some(path), None) if std::path::Path::new(path).is_dir() => (vec![Tab::new(path)], 0, None),
        (Some(path), None) => (vec![Tab::new("")], 0, Some(path.clone())),
        (None, None) if !prefs.tabs.is_empty() => {
            let tabs = prefs.tabs.iter().filter(|p| p.is_empty() || std::path::Path::new(p).is_dir()).map(|p| Tab::new(p)).collect::<Vec<_>>();
            let active = prefs.active.min(tabs.len().saturating_sub(1));
            (tabs, active, None)
        }
        _ => (vec![Tab::new("")], 0, None),
    };

    let ui = MainWindow::new()?;
    app::install(App::new(&ui, store, prefs, tabs, active));
    wire(&ui);

    ui.window().on_close_requested(|| {
        with_app(|app| {
            app.save_prefs();
            app.shutdown_private();
        });
        slint::CloseRequestResponse::HideWindow
    });

    ui.show()?;
    attach_native(ui.as_weak(), select, opening, 0);

    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(150), || with_app(|app| app.tick()));

    slint::run_event_loop()?;
    with_app(|app| {
        app.save_prefs();
        app.shutdown_private();
    });
    Ok(())
}

/// A janela nativa só nasce quando o laço de eventos começa: até lá, tenta de novo a cada quadro.
/// Com ela: estilo do Windows 11, alvo de soltar arquivos e o início de verdade (sem ela depois de
/// ~2 s, segue sem os extras do Windows).
fn attach_native(weak: slint::Weak<MainWindow>, select: Option<String>, opening: Option<ventude_win::instance::Opening>, tries: u32) {
    let Some(ui) = weak.upgrade() else { return };
    let hwnd = window_handle(&ui).unwrap_or(0);
    if hwnd == 0 && tries < 120 {
        slint::Timer::single_shot(Duration::from_millis(16), move || attach_native(weak, select, opening, tries + 1));
        return;
    }
    if hwnd != 0 {
        ventude_win::dwm::style_window(hwnd, 0x08090D, 0xF2F4F8, 0x1B1F29);
        ventude_win::dwm::use_exe_icon(hwnd);
        let registered = ventude_win::dragdrop::register(
            hwnd,
            ventude_win::dragdrop::DropCallbacks {
                target: Box::new(|x, y| with_app_ret(|app| app.drop_target(x, y)).flatten()),
                leave: Box::new(|| with_app(|app| app.drop_leave())),
                dropped: Box::new(|files, dest, moving| with_app(move |app| app.dropped(files, dest, moving))),
            },
        );
        if let Err(e) = registered {
            eprintln!("sem soltar arquivos: {e}");
        }
    }
    let scale = ui.window().scale_factor();
    with_app(move |app| {
        app.hwnd = hwnd;
        app.scale = scale;
        app.start();
        if let Some(path) = select {
            app.navigate(&path);
        }
    });
    // Pronta para atender os próximos pedidos: a trava pode sair.
    single::serve();
    drop(opening);
}

fn wire(ui: &MainWindow) {
    ui.on_key(|event| with_app_ret(|app| app.key(&event)).unwrap_or(false));
    ui.on_item_down(|row, ctrl, shift| with_app(move |app| app.item_down(row as usize, ctrl, shift)));
    ui.on_item_click(|row| with_app(move |app| app.item_click(row as usize)));
    ui.on_item_open(|row| with_app(move |app| app.item_open(row as usize)));
    ui.on_item_menu(|row| with_app(move |app| app.item_menu(row as usize)));
    ui.on_item_middle(|row| with_app(move |app| app.item_middle(row as usize)));
    ui.on_item_drag(|row| with_app(move |app| app.item_drag(row as usize)));
    ui.on_background_down(|| with_app(|app| app.background_down()));
    ui.on_background_menu(|| with_app(|app| app.background_menu()));
    ui.on_nav_back(|| with_app(|app| app.back()));
    ui.on_nav_forward(|| with_app(|app| app.forward()));
    ui.on_nav_up(|| with_app(|app| app.up()));
    ui.on_refresh(|| with_app(|app| app.reload()));
    ui.on_crumb(|i| with_app(move |app| app.crumb(i as usize)));
    ui.on_path_accepted(|text| with_app(move |app| app.path_accepted(&text)));
    ui.on_side_open(|i| with_app(move |app| app.side_open(i as usize)));
    ui.on_side_menu(|i| with_app(move |app| app.side_menu(i as usize)));
    ui.on_side_middle(|i| with_app(move |app| app.side_middle(i as usize)));
    ui.on_tile_open(|i| with_app(move |app| app.tile_open(i as usize)));
    ui.on_tile_menu(|i| with_app(move |app| app.tile_menu(i as usize)));
    ui.on_tile_middle(|i| with_app(move |app| app.tile_middle(i as usize)));
    ui.on_tab_select(|i| with_app(move |app| app.select_tab(i as usize)));
    ui.on_tab_close(|i| with_app(move |app| app.close_tab(i as usize)));
    ui.on_tab_new(|| with_app(|app| app.new_tab("", true)));
    ui.on_search_edited(|text| with_app(move |app| app.search_edited(&text)));
    ui.on_search_accepted(|text| with_app(move |app| app.search_accepted(&text)));
    ui.on_rename_done(|text| with_app(move |app| app.rename_done(&text)));
    ui.on_set_sort(|key| with_app(move |app| app.set_sort(key)));
    ui.on_set_grid(|grid| with_app(move |app| app.set_grid(grid)));
    ui.on_toggle_hidden(|| with_app(|app| app.toggle_hidden()));
    ui.on_toggle_preview(|| with_app(|app| app.toggle_preview()));
    ui.on_new_folder(|| with_app(|app| app.new_folder()));
    ui.on_cut(|| with_app(|app| app.cut_selection()));
    ui.on_copy(|| with_app(|app| app.copy()));
    ui.on_paste(|| with_app(|app| app.paste()));
    ui.on_rename(|| with_app(|app| app.start_rename()));
    ui.on_delete(|| with_app(|app| app.delete(false)));
    ui.on_open_terminal(|| with_app(|app| app.open_terminal()));
    ui.on_sidebar_resized(|width| with_app(move |app| app.sidebar_resized(width)));
    ui.on_lock_submit(|| with_app(|app| app.lock_submit()));
    ui.on_lock_cancel(|| with_app(|app| app.lock_cancel()));
    ui.on_private_add(|| with_app(|app| app.private_add()));
    ui.on_private_lock(|| with_app(|app| app.private_lock_button()));
    ui.on_menu_pick(|id| with_app(move |app| app.menu_pick(id)));
    ui.on_menu_close(|| with_app(|app| app.menu_close()));
    ui.on_dialog_choose(|i| with_app(move |app| app.dialog_choose(i)));
    ui.on_op_cancel(|| with_app(|app| app.op_cancel()));
}
