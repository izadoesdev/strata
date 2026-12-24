//! The real window, run without a screen, so that tests can click, type and look at it.
use gpui::*;
use std::sync::Arc;

#[cfg(target_os = "macos")]
fn text_system() -> Arc<dyn PlatformTextSystem> {
    Arc::new(gpui_platform_apple::AppleTextSystem::new())
}

/// Inter is close to the font that macOS uses.
#[cfg(target_os = "linux")]
fn text_system() -> Arc<dyn PlatformTextSystem> {
    Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("Inter"))
}

pub fn context(icons: impl AssetSource) -> HeadlessAppContext {
    let renderer = gpui_platform::current_headless_renderer;
    HeadlessAppContext::with_platform(text_system(), Arc::new(icons), renderer)
}

mod tests {
    use super::*;
    use crate::{demo, text::bytes};
    // gpui::* has a #[test] of its own.
    use std::prelude::v1::test;

    struct Probe;

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (index, _) = demo::disk();
            div()
                .size_full()
                .bg(rgb(0x141517))
                .text_color(rgb(0xf5f5f6))
                .child(bytes(index.total()))
        }
    }

    #[test]
    fn takes_a_picture() {
        let mut cx = context(());
        let size = size(px(760.), px(540.));
        let window = cx.open_window(size, |_, cx| cx.new(|_| Probe)).unwrap();
        cx.run_until_parked();
        let picture = cx.capture_screenshot(window.into()).unwrap();
        std::fs::create_dir_all("target/screens").unwrap();
        picture.save("target/screens/probe.png").unwrap();
    }
}
