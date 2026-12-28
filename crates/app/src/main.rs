#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod colors;
mod editor;
mod home;
mod microphone;
mod motion;
mod onboarding;
mod player;
mod settings;
mod shell;
mod shortcuts;
mod store;
mod studio;
mod theme;
mod timeline;
mod ui;

use gpui_kit::*;
use std::{borrow::Cow, path::PathBuf};
use trackcast_core::i18n::t;

#[derive(rust_embed::RustEmbed)]
#[folder = "assets"]
#[include = "m3/*.svg"]
#[include = "fonts/*.ttf"]
struct Embedded;

/// Our icons first, then the few that gpui-component's inputs use.
struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        #[cfg(has_logo)]
        {
            let logo: &[u8] = match path {
                "logo.png" => include_bytes!(concat!(env!("OUT_DIR"), "/logo.png")),
                "logo-dark.png" => include_bytes!(concat!(env!("OUT_DIR"), "/logo-dark.png")),
                _ => &[],
            };
            if !logo.is_empty() {
                return Ok(Some(Cow::Borrowed(logo)));
            }
        }
        match Embedded::get(path) {
            Some(file) => Ok(Some(file.data)),
            None => assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        assets::Assets.list(path)
    }
}

actions!(trackcast, [Quit]);

/// Without a menu, macOS ignores Cmd+Q.
fn set_menu(cx: &mut App) {
    // Closing the window saves everything and then quits.
    cx.on_action(|_: &Quit, cx| shell::go(shell::Go::Close, cx));
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    let quit = MenuItem::action(t("Quit Trackcast"), Quit);
    cx.set_menus([Menu::new("Trackcast").items([quit])]);
}

fn load_fonts(cx: &App) {
    let fonts = Embedded::iter()
        .filter(|path| path.starts_with("fonts/"))
        .filter_map(|path| Embedded::get(&path))
        .map(|file| file.data)
        .collect();
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        eprintln!("The fonts could not be loaded: {error:#}");
    }
}

fn main() {
    // Otherwise the app would keep running without a window.
    #[cfg(target_os = "linux")]
    if ["WAYLAND_DISPLAY", "DISPLAY", "GPUI_HEADLESS"]
        .iter()
        .all(|name| std::env::var_os(name).is_none_or(|value| value.is_empty()))
    {
        eprintln!(
            "Trackcast needs a graphical desktop: neither WAYLAND_DISPLAY nor DISPLAY is set."
        );
        std::process::exit(1);
    }
    let store = match store::Store::open() {
        Ok(store) => store,
        Err(error) => {
            eprintln!("Trackcast could not start: {error:#}");
            std::process::exit(1);
        }
    };
    let file = std::env::args_os().nth(1).map(PathBuf::from);

    application().with_assets(Assets).run(move |cx| {
        init(cx);
        load_fonts(cx);
        store.settings.apply_language();
        if cfg!(target_os = "macos") {
            set_menu(cx);
        }
        cx.set_global(store);
        cx.set_global(shell::Snackbar::default());
        theme::apply(cx.window_appearance(), cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1360.), px(860.)), cx)),
            window_min_size: Some(size(px(960.), px(640.))),
            app_id: Some("trackcast".into()),
            titlebar: Some(TitlebarOptions {
                title: Some("Trackcast".into()),
                // Windows and macOS keep their own window buttons on our title bar.
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(14.))),
            }),
            app_owns_titlebar_drag: true,
            window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
            ..Default::default()
        };
        let window = open_window(options, cx, |window, cx| {
            cx.new(|cx| shell::Shell::new(file, window, cx))
        });
        cx.spawn(async move |_| {
            if let Err(error) = window.await {
                eprintln!(
                    "Trackcast could not open its window: {error:#}. \
                     Is a Vulkan or OpenGL driver installed?"
                );
                std::process::exit(1);
            }
        })
        .detach();
        cx.activate(true);
    });
}
