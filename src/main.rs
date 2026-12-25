mod advice;
mod app;
mod busy;
mod cli;
mod commands;
#[cfg(test)]
mod demo;
mod duplicates;
mod engine;
mod field;
mod git;
mod hashes;
mod index;
mod kind;
mod known;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
#[path = "linux.rs"]
mod mac;
mod saved;
mod scan;
#[cfg(test)]
mod screens;
#[cfg(test)]
mod testing;
mod text;
mod trash;
mod ui;
mod views;
mod weigh;

fn main() {
    if let Err(error) = mac::prepare() {
        eprintln!("strata: can’t keep cloud files from downloading: {error}");
        std::process::exit(1);
    }
    if cli::run() {
        return;
    }
    use gpui::{prelude::*, *};
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|a| a == "open") {
        args.next();
    }
    let mut paths: Vec<_> = args
        .filter(|a| !a.as_encoded_bytes().starts_with(b"-psn_"))
        .map(|a| std::path::absolute(&a).unwrap_or_else(|_| a.into()))
        .collect();
    if paths.is_empty() {
        paths.push("/".into());
    }
    gpui_platform::application()
        .with_assets(ui::Icons)
        .run(move |cx| {
            commands::init(cx);
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let bounds = Bounds::centered(None, size(px(760.), px(540.)), cx);
            let window = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(380.), px(348.))),
                    app_owns_titlebar_drag: true,
                    titlebar: Some(TitlebarOptions {
                        title: Some("Strata".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(16.), px(18.))),
                    }),
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut app = app::Strata::new(w, cx);
                        app.start(paths, cx);
                        app
                    })
                },
            );
            cx.spawn(async move |_| window.await.map(|_| ()))
                .detach_and_log_err(cx);
            cx.activate(true);
        });
}
