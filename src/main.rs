mod avatars;
mod config;
mod git;
mod state;
mod storage;
mod ui;
#[cfg(target_os = "macos")]
mod updater;

mod scenes;
#[cfg(test)]
mod tests;

use rune::{App, AppSpec, ImageCache, Key, KeyEvent, Titlebar, Tx, Waker};
use state::{AppState, CenterView, ModalState, SettingsTab};

fn main() {
    #[cfg(target_os = "macos")]
    disable_text_input_autofill();

    let spec = AppSpec {
        scenes: scenes::SCENES,
        setup: Some(setup_waker),
        on_key: Some(on_key),
        poll: Some(poll),
        ..AppSpec::new("GitSquid", (1440.0, 900.0), AppState::default, ui::view)
    };

    let startup_state = (!rune::is_headless()).then(AppState::default);
    let theme = startup_state.as_ref().map(|s| s.config.settings.theme).unwrap_or_default();

    let mut app = App::new(spec)
        .frame_latency(1)
        .titlebar(Titlebar::new(42.0))
        .color_scheme(theme.color_scheme())
        .standard_menus();

    if let Some(window) = startup_state.as_ref()
        .and_then(|s| s.config.window.as_ref())
        .filter(|w| w.content_size.0 > 0 && w.content_size.1 > 0)
    {
        app = app.window_placement(window.to_rune());
    }

    if let Some(state) = startup_state {
        #[cfg(target_os = "macos")]
        {
            app = app.compositor(WindowCompositor);
        }
        let visible = state.window_visible.clone();
        app = app.init(move || state)
            .on_visibility(|s, visible, _| s.set_window_visible(visible))
            .on_placement(|s: &mut AppState, placement, _| {
                s.on_window_placement(&placement);
                false
            })
            .on_close(|s: &mut AppState, _| {
                s.flush_window_placement();
            })
            .on_quit(|s: &mut AppState, _| {
                s.flush_window_placement();
            });
        let handle = app.handle();
        #[cfg(target_os = "macos")]
        if updater::configured() {
            app = app.menu_item(rune::MenuItem::new("Check for Updates…", |s, _| {
                updater::check(s);
            }));
            let update_handle = handle.clone();
            handle.update(move |_, _| updater::start(update_handle));
        }
        let worker_tx = git::spawn_worker(handle.clone(), visible);
        let avatar_handle = handle.clone();
        handle.update(move |s, _| {
            #[cfg(target_os = "macos")]
            if let Err(error) = s.config.settings.dock_icon.apply() {
                eprintln!("Could not set the Dock icon: {error}");
            }
            s.worker = Some(worker_tx);
            s.avatar_handle = Some(avatar_handle);
            s.request_load_active_repo();
        });
    }

    app.run();
}

#[cfg(target_os = "macos")]
struct WindowCompositor;

#[cfg(target_os = "macos")]
impl rune::compose::Compositor<AppState> for WindowCompositor {
    fn draws_own(&self) -> bool {
        // Rune's partial redraws retain a full-size copy of the window between frames.
        true
    }

    fn render(&mut self, frame: &mut rune::compose::Frame<'_, AppState>) {
        frame.draw_ui();
    }
}

#[cfg(target_os = "macos")]
fn disable_text_input_autofill() {
    use objc2::{rc::autoreleasepool, runtime::AnyObject};
    use objc2_foundation::{NSDictionary, NSNumber, NSString, NSUserDefaults};

    autoreleasepool(|_| {
        // Keep AppKit's input context for IME without starting its AutoFill helper.
        let key = NSString::from_str("NSEnableTextInputContextBasedAutoFill");
        let disabled = NSNumber::numberWithBool(false);
        let defaults = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[&disabled]);
        // SAFETY: The dictionary contains a string key and a property-list boolean.
        unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&defaults) };
    });
}

fn poll(s: &mut AppState, clock: f64, _: &mut Tx) -> bool {
    if s.copied_commit_id
        .as_ref()
        .is_some_and(|(_, until)| clock >= *until)
    {
        s.copied_commit_id = None;
        return true;
    }
    false
}

fn setup_waker(s: &mut AppState, waker: Waker) {
    s.image_cache = std::sync::Arc::new(ImageCache::new(waker));
    s.request_missing_avatars();
}

fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        if std::mem::take(&mut s.profile_editor.signing_key_open) {
            return true;
        }
        if s.context_menu.is_some() {
            s.close_context_menu();
            return true;
        }
        if s.popover.is_some() {
            s.popover = None;
            return true;
        }
        if s.modal.is_some() {
            if matches!(s.modal, Some(ModalState::Settings)) {
                ui::settings::handle_settings_escape(s, tx);
                return true;
            }
            s.modal = None;
            return true;
        }
        if s.graph_ref_hover.take().is_some() {
            return true;
        }
        if s.search_open {
            s.close_search(tx);
            return true;
        }
        if s.has_focused_text_input() {
            tx.blur();
            return true;
        }
        if s.file_history.is_some() {
            s.close_file_history();
            return true;
        }
        if matches!(s.tab.center_view, CenterView::Diff(_)) {
            s.close_diff();
            return true;
        }
        return false;
    }

    if ev.key == Key::Tab
        && ev.mods.ctrl
        && !ev.mods.cmd
        && !ev.mods.alt
        && s.modal.is_none()
    {
        tx.blur();
        s.cycle_repo_tab(if ev.mods.shift { -1 } else { 1 });
        return true;
    }

    if !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.shift
        && s.modal.is_none()
        && s.popover.is_none()
        && s.context_menu.is_none()
        && s.file_history.is_none()
        && !s.has_focused_text_input()
    {
        match (&s.tab.center_view, &ev.key, ev.mods.cmd) {
            (CenterView::Graph, Key::Up | Key::Down, true) => {
                s.jump_to_graph_edge(ev.key == Key::Down, tx);
                return true;
            }
            (CenterView::Graph, Key::Up, false) => {
                s.navigate_graph(-1, tx);
                return true;
            }
            (CenterView::Graph, Key::Down, false) => {
                s.navigate_graph(1, tx);
                return true;
            }
            (CenterView::Graph, Key::Right, false) => {
                s.enter_selected_commit_diff(tx);
                return true;
            }
            (CenterView::Diff(_), Key::Left, false) => {
                s.close_diff();
                return true;
            }
            (CenterView::Diff(_), Key::Up, false) => {
                s.navigate_diff_files(-1, tx);
                return true;
            }
            (CenterView::Diff(_), Key::Down, false) => {
                s.navigate_diff_files(1, tx);
                return true;
            }
            _ => {}
        }
    }

    if ev.is_command('r') {
        s.request_load_active_repo();
        return true;
    }
    if ev.is_command('f') {
        s.open_search(tx);
        return true;
    }
    if ev.is_command('b') {
        s.sidebar_collapsed = !s.sidebar_collapsed;
        return true;
    }
    if ev.is_command(',') {
        if matches!(s.modal, Some(ModalState::Settings)) {
            s.close_settings();
        } else {
            s.open_settings(SettingsTab::General);
        }
        return true;
    }
    if ev.is_command('w') {
        if s.modal.is_none() {
            let idx = s.config.active_group().active_repo;
            s.close_repo_tab(idx);
        }
        return true;
    }
    if ev.key == Key::Enter && ev.mods.cmd && s.modal.is_none() {
        ui::inspector::submit_commit(s);
        return true;
    }
    false
}
