//! Opens the window.
use crate::{app, commands, ui};
use gpui::{prelude::*, *};
use std::path::PathBuf;

pub fn open(mut paths: Vec<PathBuf>) {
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
