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

use crate::{
    app::{
        Page::{self, *},
        Panel, Receipt, Strata,
    },
    commands::{self, Cmd::*},
    demo,
    engine::{Event, Matches, Status},
    index::{GONE, Index},
    kind::KINDS,
    known::What,
    testing,
    ui::Icons,
};
use std::{
    fs,
    prelude::v1::test,
    time::{Duration, Instant},
};

struct Screen {
    cx: HeadlessAppContext,
    window: WindowHandle<Strata>,
}

impl Screen {
    fn open(width: f32, height: f32) -> Self {
        let mut cx = context(Icons);
        cx.allow_parking();
        cx.background_executor().set_block_on_ticks(9999..=9999);
        cx.update(commands::init);
        let window = cx
            .open_window(size(px(width), px(height)), |w, cx| {
                cx.new(|cx| Strata::new(w, cx))
            })
            .unwrap();
        let mut screen = Self { cx, window };
        screen.settle();
        screen
    }
    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.cx
            .update_window(self.window.into(), |_, w, cx| w.simulate_next_frame(cx))
            .unwrap();
        self.cx.run_until_parked();
    }
    fn read<T>(&mut self, f: impl FnOnce(&Strata) -> T) -> T {
        self.window.update(&mut self.cx, |s, _, _| f(s)).unwrap()
    }
    #[track_caller]
    fn until(&mut self, f: impl Fn(&Strata) -> bool) {
        let start = Instant::now();
        loop {
            self.settle();
            if self.read(&f) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "window didn’t settle"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn update(&mut self, f: impl FnOnce(&mut Strata, &mut Context<Strata>)) {
        self.window
            .update(&mut self.cx, |s, _, cx| {
                f(s, cx);
                cx.notify()
            })
            .unwrap();
        self.until(|s| s.work.is_none());
    }
    fn show(&mut self, index: Arc<Index>, matches: Arc<Matches>) {
        self.update(|s, cx| {
            s.events(
                [
                    Event::Opened(vec!["/".into()]),
                    Event::Index {
                        index,
                        moved: vec![],
                        matches,
                        judged: Arc::default(),
                    },
                ],
                cx,
            )
        });
    }
    fn compare(&mut self) {
        self.update(|s, _| {
            let before = demo::earlier();
            let since = crate::text::days_ago(7);
            s.changes = crate::history::differences(&s.disk, Some(&before), since);
            s.rows = Arc::new(
                s.changes
                    .iter()
                    .map(|item| item.id.unwrap_or(GONE))
                    .collect(),
            );
            s.compared = Some(since);
        });
    }
    fn page(&mut self, p: Page) {
        self.update(|s, cx| {
            s.panel = None;
            s.go(p, cx);
        });
    }
    fn keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            let key = Keystroke::parse_with_os(key, OperatingSystem::Mac).unwrap();
            self.cx
                .update_window(self.window.into(), |_, w, cx| w.dispatch_keystroke(key, cx))
                .unwrap();
            self.until(|s| s.work.is_none());
        }
    }
    /// Presses the line of something on the Cleanup page, and opens its group before that.
    fn press(&mut self, id: u32) {
        self.update(|s, _| {
            let mut groups = s.cleanup.groups.iter();
            let holds = |i: &usize| s.judged.advice[*i].id == id;
            let group = groups.position(|group| group.members.iter().any(holds));
            let line = |s: &Strata, id| {
                let mut lines = s.cleanup.visible.iter();
                lines.position(|line| Some(line.group) == group && line.id == id)
            };
            if let Some(header) = line(s, None) {
                s.disclose(header, true);
            }
            s.select(line(s, Some(id)).unwrap(), true, false);
        });
    }
    fn picture(&mut self) -> image::RgbaImage {
        self.settle();
        self.cx.capture_screenshot(self.window.into()).unwrap()
    }
    fn save(&mut self, name: &str) {
        let shot = self.picture();
        fs::create_dir_all("target/screens").unwrap();
        shot.save(format!("target/screens/{}-{name}.png", shot.width()))
            .unwrap();
    }
}

#[test]
#[ignore = "Saves the rendered pages in target/screens"]
fn every_page() {
    std::thread::scope(|scope| {
        for (width, height) in [(760., 540.), (380., 560.), (1512., 949.), (380., 348.)] {
            scope.spawn(move || pages(width, height));
        }
    });
}

fn pages(width: f32, height: f32) {
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    let mut s = Screen::open(width, height);
    let mut a11y = TestAppContext::single();
    a11y.app = s.cx.app.clone();
    VisualTestContext::from_window(s.window.into(), &a11y).simulate_accessibility_activation();
    s.show(disk.clone(), copies.clone());
    s.update(|s, cx| s.events([Event::Judged(judged.clone())], cx));
    s.save(if height == 348. {
        "smallest"
    } else {
        "overview"
    });
    s.page(Cleanup);
    s.save(if height == 348. {
        "short-cleanup"
    } else {
        "cleanup"
    });
    s.keys("down right down space");
    s.save(if height == 348. {
        "short-expanded"
    } else {
        "expanded"
    });
    s.keys("left cmd-a");
    s.save(if height == 348. {
        "short-selected"
    } else {
        "cleanup-selected"
    });
    s.keys("cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Confirm(..))));
    s.save(if height == 348. {
        "short-confirm"
    } else {
        "cleanup-confirm"
    });
    s.keys("escape cmd-shift-a / t a r g e t down cmd-i");
    s.until(|s| matches!(s.panel, Some(Panel::Details(_))));
    s.update(|s, _| {
        if let Some(Panel::Details(found)) = &mut s.panel {
            found.advice = judged
                .advice
                .iter()
                .find(|a| a.id == found.advice.id)
                .unwrap()
                .clone();
            found.frees = Some(disk[found.advice.id].bytes);
        }
    });
    s.save(if height == 348. { "short-why" } else { "why" });
    if height == 348. {
        s.page(Browse);
        s.save("short-browse");
        return;
    }
    s.page(Cleanup);
    s.keys("/ d e v i c e s");
    s.save("command");
    s.page(Changes);
    s.save("dates");
    s.compare();
    s.save("changes");
    for p in [
        Browse, Large, Cleanup, Repos, Worktrees, Duplicates, Skipped,
    ] {
        s.page(p);
        s.save(p.title());
    }
    for k in KINDS {
        s.page(Category(k));
        s.save(k.name());
    }
    s.page(Folder(testing::find(
        &disk,
        std::path::Path::new("/Users/sam/Dev"),
    )));
    s.save("folder");
    s.page(Repos);
    s.keys("cmd-a cmd-shift-g");
    s.save("generated");
    s.page(Duplicates);
    s.keys("down enter");
    s.save("compare");
    s.command(Keep);
    s.save("keep");
    s.page(Large);
    s.keys("down shift-down");
    s.save("selection");
    s.click(
        if width > 690. { 300. } else { 100. },
        111.,
        MouseButton::Right,
        Modifiers::default(),
    );
    s.save("menu");
    s.keys("escape cmd-k");
    s.save("palette");
    s.keys("escape");
    s.page(Cleanup);
    s.keys("down right down space down space down space cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Confirm(..))));
    s.save("confirm");
    s.keys("escape");
    s.page(Large);
    s.keys("cmd-f l l a m a");
    s.command(Idle(90));
    s.save("filtered");
    s.keys("cmd-f x x x");
    s.save("nothing-found");
    s.page(Overview);
    s.command(Usage);
    s.save("usage");
    s.page(Large);
    let moved = crate::journal::Trashed {
        time: 0,
        from: "/Users/sam/Downloads/old.dmg".into(),
        to: "/Users/sam/.Trash/old.dmg".into(),
        inode: 1,
        frees: 4_500_000_000,
    };
    s.update(|s, _| s.receipt = Some(Receipt::moved(std::slice::from_ref(&moved), moved.frees)));
    s.save("undo");
    s.update(|s, _| s.panel = Some(Panel::Empty(vec![moved.clone()])));
    s.save("delete-confirm");
    s.update(|s, _| {
        s.receipt = Some(Receipt::moved(
            &[moved.clone(), moved.clone()],
            moved.frees * 2,
        ));
        s.panel = Some(Panel::Failed(crate::journal::Outcome {
            done: vec![moved.clone(), moved],
            failed: vec![
                (
                    "/Users/sam/Movies/Screen recordings/Product tour 2026-09-14.mov".into(),
                    "Another copy changed. Recheck duplicates.".into(),
                ),
                (
                    "/Users/sam/Documents/Launch/launch-assets.zip".into(),
                    "It changed since the scan, or macOS protects it.".into(),
                ),
            ],
            ..Default::default()
        }))
    });
    s.save("partial-trash");
    s.update(|s, _| s.receipt = None);
    s.show(
        disk.clone(),
        Arc::new(Matches {
            min: 10_000_000,
            ..Default::default()
        }),
    );
    s.page(Cleanup);
    s.save("nothing-to-clean");
    s.update(|s, _| s.status.judging = true);
    s.save("judging");
    s.update(|s, cx| {
        let mut checking = (*judged).clone();
        checking.weights = None;
        s.events([Event::Judged(Arc::new(checking))], cx);
    });
    s.save("weighing");
    s.page(Overview);
    s.save("overview-weighing");
    s.update(|s, _| s.status.judging = false);
    s.page(Duplicates);
    s.save("no-duplicates");
    s.update(|s, _| s.status.search = Some((Arc::default(), 2400)));
    s.save("checking");
    s.show(disk.clone(), copies.clone());
    s.update(|s, _| {
        s.status = Status {
            scan: Some((Arc::default(), Instant::now())),
            ..Default::default()
        }
    });
    s.save("refreshing");
    s.update(|s, _| s.status.partial = true);
    s.save("partial");
    s.update(|s, cx| {
        s.events([Event::Opened(vec!["/".into()])], cx);
        s.waiting = false;
        s.status = Status {
            scan: Some((Arc::default(), Instant::now())),
            partial: true,
            ..Default::default()
        };
    });
    s.save("first-scan");
    s.update(|s, cx| {
        s.events(
            [
                Event::Status(Status::default()),
                Event::Failed("The selected drive is no longer connected.".into()),
            ],
            cx,
        )
    });
    s.save("failed");
    let mut long = (*disk).clone();
    let id = long.large[0] as usize;
    let end = long.nodes[id].name as usize;
    let extra = "Very long name ".repeat(12);
    long.names.splice(end..end, extra.bytes());
    for node in &mut long.nodes[id + 1..] {
        node.name += extra.len() as u32;
    }
    s.show(Arc::new(long), copies.clone());
    s.page(Large);
    s.save("long-names");
    let (disk, copies, judged) = demo::nested();
    let tree = std::path::Path::new("/Users/sam/Dev/atlas.worktrees/search-rewrite");
    s.show(disk.clone(), copies);
    s.update(|s, cx| s.events([Event::Judged(judged)], cx));
    s.page(Cleanup);
    s.press(testing::find(&disk, tree));
    s.press(testing::find(&disk, &tree.join("node_modules")));
    s.save("goes-with");
    s.page(Worktrees);
    s.keys("cmd-a");
    s.save("nested-worktrees");
    let (busy, copies, advice) = demo::busy();
    s.show(busy, copies);
    s.update(|s, cx| s.events([Event::Judged(advice)], cx));
    s.save("little-safe");
    s.page(Browse);
    s.save("busy-browse");
    s.page(Repos);
    s.save("busy-repos");
    s.page(Worktrees);
    s.save("busy-projects");
    s.page(Cleanup);
    s.save("busy-cleanup");
    s.keys("down down space cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Confirm(..))));
    s.save("busy-confirm");
    s.keys("right");
    s.save("busy-expanded");
}

impl Screen {
    fn click(&mut self, x: f32, y: f32, button: MouseButton, modifiers: Modifiers) {
        let position = point(px(x), px(y));
        for event in [
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                modifiers,
                ..Default::default()
            }),
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button,
                modifiers,
                click_count: 1,
                ..Default::default()
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button,
                modifiers,
                click_count: 1,
            }),
        ] {
            self.cx
                .update_window(self.window.into(), |_, w, cx| w.dispatch_event(event, cx))
                .unwrap();
            self.until(|s| s.work.is_none());
        }
    }
    fn command(&mut self, c: commands::Cmd) {
        self.window
            .update(&mut self.cx, |s, w, cx| s.run(c, w, cx))
            .unwrap();
        self.until(|s| s.work.is_none());
    }
}

#[test]
fn select_and_filter() {
    let mut s = Screen::open(760., 540.);
    let (disk, copies) = demo::disk();
    s.show(disk, copies);
    s.keys("cmd-5");
    assert_eq!(s.read(|s| s.query.page), Large);
    s.click(308., 109., MouseButton::Left, Modifiers::default());
    assert_eq!(s.read(|s| s.picked.cursor), Some(0));
    s.click(
        310.,
        160.,
        MouseButton::Left,
        Modifiers {
            platform: true,
            ..Default::default()
        },
    );
    assert_eq!(s.read(|s| s.picked.ids.len()), 2);
    s.click(
        310.,
        252.,
        MouseButton::Left,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    assert_eq!(s.read(|s| s.picked.ids.len()), 3);
    s.keys("shift-down");
    assert_eq!(s.read(|s| s.picked.ids.len()), 4);
    s.keys("cmd-shift-a / d o c k e r");
    assert_eq!(s.read(|s| s.rows.len()), 1);
    s.keys("down");
    assert!(s.read(|s| s.disk.name(s.current().unwrap()) == "Docker.raw"));
    s.keys("cmd-[");
    assert_eq!(s.read(|s| s.query.page), Overview);
    s.keys("cmd-k w o r k t r e e enter");
    assert_eq!(s.read(|s| s.query.page), Worktrees);
    s.keys("cmd-a cmd-shift-g");
    assert_eq!(s.read(|s| s.query.page), Generated);
    assert!(
        s.read(|s| !s.rows.is_empty() && s.rows.iter().all(|id| s.disk.suggestions.contains(id)))
    );
}

#[test]
fn compare_and_keep() {
    let mut s = Screen::open(760., 540.);
    let (disk, copies) = demo::disk();
    s.show(disk, copies);
    s.keys("cmd-4");
    s.click(300., 155., MouseButton::Left, Modifiers::default());
    assert!(s.read(|s| matches!(s.query.page, Group(_))));
    s.click(247., 68., MouseButton::Left, Modifiers::default());
    assert!(s.read(|s| {
        s.picked.ids.len() + 1 == s.rows.len()
            && s.picked
                .ids
                .iter()
                .all(|&i| s.disk[i].changed < s.disk[s.newest.unwrap()].changed)
    }));
    s.keys("cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Confirm(..))));
    s.keys("escape cmd-a cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Error(_))));
}

#[test]
fn refresh_open_folder() {
    let root = testing::folder("selection");
    let folder = root.join("folder");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("chosen");
    fs::write(&path, b"chosen").unwrap();
    fs::create_dir(root.join("old")).unwrap();
    let mut s = Screen::open(760., 540.);
    s.update(|s, cx| s.start(vec![root.clone()], cx));
    s.until(|s| !s.disk.is_empty() && s.status.scan.is_none() && s.work.is_none());
    let original = s.read(|s| s.disk.index.clone());
    s.page(Folder(testing::find(&original, &folder)));
    s.keys("down");
    fs::remove_dir(root.join("old")).unwrap();
    for i in 0..5 {
        fs::create_dir(root.join(format!("new{i}"))).unwrap();
    }
    s.keys("cmd-r");
    s.until(|s| {
        !Arc::ptr_eq(&original, &s.disk.index) && s.status.scan.is_none() && s.work.is_none()
    });
    s.read(|s| {
        assert_eq!(s.query.page, Folder(testing::find(&s.disk, &folder)));
        assert_eq!(s.disk.path(s.current().unwrap()), path);
        assert!(s.picked.ids.contains(&testing::find(&s.disk, &path)));
    });
    fs::remove_dir_all(&folder).unwrap();
    s.keys("cmd-r");
    s.until(|s| s.query.page == Folder(0) && s.work.is_none());
    assert!(s.read(|s| s.picked.ids.is_empty()));
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn trash_from_window() {
    let root = testing::folder("window-trash");
    let paths = ["one", "two", "three"]
        .map(|name| root.join(format!("strata-{name}-{}", std::process::id())));
    let trash = std::env::home_dir().unwrap().join(".Trash");
    for (i, path) in paths.iter().enumerate() {
        assert!(!trash.join(path.file_name().unwrap()).exists());
        fs::write(path, vec![7; i + 1]).unwrap();
    }
    let mut s = Screen::open(760., 540.);
    s.update(|s, cx| s.start(vec![root.clone()], cx));
    s.until(|s| s.rows.len() == 3 && s.status.search.is_none() && s.copies.min != 0);
    s.keys("cmd-2 down cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Error(_))));
    s.keys("escape enter cmd-a cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Confirm(..))));
    fs::rename(&paths[0], root.join("original")).unwrap();
    fs::write(&paths[0], b"replacement").unwrap();
    s.keys("enter");
    s.until(|s| {
        matches!(&s.panel,Some(Panel::Failed(m)) if m.done.len()==2&&m.failed.len()==1)
            && s.rows.len() == 2
            && s.work.is_none()
    });
    assert_eq!(fs::read(&paths[0]).unwrap(), b"replacement");
    s.keys("escape / o n e down cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Confirm(..))));
    s.keys("enter");
    s.until(|s| s.panel.is_none() && s.rows.is_empty() && s.work.is_none());
    assert!(root.join("original").exists());
    assert!(paths.iter().all(|path| !path.exists()));
    s.keys("cmd-z");
    s.until(|s| s.panel.is_none() && s.rows.len() == 1 && s.work.is_none());
    assert_eq!(fs::read(&paths[0]).unwrap(), b"replacement");
    assert!(paths[1..].iter().all(|path| !path.exists()));
    s.command(EmptyTrash);
    s.until(|s| matches!(&s.panel, Some(Panel::Empty(items)) if items.len() == 2));
    s.keys("escape");
    for path in &paths[1..] {
        assert!(trash.join(path.file_name().unwrap()).exists());
    }
    s.command(EmptyTrash);
    s.until(|s| matches!(s.panel, Some(Panel::Empty(_))));
    s.keys("enter");
    s.until(|s| s.panel.is_none());
    for path in &paths[1..] {
        assert!(!trash.join(path.file_name().unwrap()).exists());
    }
    assert_eq!(fs::read(&paths[0]).unwrap(), b"replacement");

    // One project loses its lockfile while the confirmation is open.
    let cache = root
        .join("Library/Caches")
        .join(format!("sample-{}", std::process::id()));
    let packages = root.join("app/node_modules");
    let lock = root.join("app/bun.lock");
    for folder in [&cache, &packages] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("data"), vec![1; 2_000_000]).unwrap();
    }
    fs::write(&lock, "").unwrap();
    testing::rest(&root, 30);
    s.keys("cmd-r");
    s.until(|s| {
        s.judged.advice.len() == 2
            && s.review.is_some()
            && !s.status.judging
            && s.status.search.is_none()
    });
    s.keys("cmd-3 cmd-a cmd-backspace");
    s.until(|s| matches!(&s.panel, Some(Panel::Confirm(plan)) if plan.items.len() == 2));
    fs::remove_file(lock).unwrap();
    s.keys("enter");
    s.until(|s| matches!(&s.panel, Some(Panel::Failed(outcome)) if outcome.failed.len() == 1 && outcome.failed[0].0 == packages));
    assert!(packages.exists() && !cache.exists());
    s.keys("escape cmd-z");
    s.until(|s| s.panel.is_none() && s.rows.iter().any(|&id| s.disk.path(id) == cache));
    assert_eq!(fs::metadata(cache.join("data")).unwrap().len(), 2_000_000);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn accessible_choices() {
    let mut s = Screen::open(760., 540.);
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    s.show(disk, copies);
    s.update(|s, cx| s.events([Event::Judged(judged)], cx));
    let mut cx = TestAppContext::single();
    cx.app = s.cx.app.clone();
    VisualTestContext::from_window(s.window.into(), &cx).simulate_accessibility_activation();
    for keys in ["down", "cmd-3 cmd-a", "cmd-i", "escape cmd-8 down"] {
        s.keys(keys);
        if keys == "cmd-i" {
            s.until(|s| matches!(s.panel, Some(Panel::Details(_))));
        }
        let json =
            s.cx.update_window(s.window.into(), |_, w, _| w.debug_a11y_tree_json().unwrap())
                .unwrap();
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let nodes = tree["nodes"].as_object().unwrap();
        assert!(nodes.values().any(|n| n["aria"]["selected"] == true));
        for node in nodes.values() {
            let aria = &node["aria"];
            if aria["on_action"]
                .as_array()
                .is_some_and(|a| a.contains(&"Click".into()))
            {
                assert!(
                    aria["label"].as_str().is_some_and(|s| !s.is_empty()),
                    "{aria}"
                );
            }
        }
    }
}

#[test]
#[ignore = "Run with cargo test --release update_and_draw -- --ignored --nocapture"]
fn update_and_draw() {
    use crate::index::{Node, Type};
    let mut disk = Index {
        roots: vec![0],
        devices: vec![1],
        ..Default::default()
    };
    for i in 0..=250_000 {
        let root = i == 0;
        disk.nodes.push(Node {
            ty: if root { Type::Folder } else { Type::File },
            bytes: 10_000_000 + i as u64,
            amount: 10_000_000,
            inode: i as u64,
            parent: 0,
            name: disk.names.len() as u32,
            changed: 1234,
            created: 1234,
            copied: 0,
            children: if root { (1, 250_001) } else { (0, 0) },
            kind: crate::kind::Kind::Other,
            what: What::NOTHING,
            unread: 0,
        });
        disk.names.extend_from_slice(
            if root {
                "/tmp".into()
            } else {
                format!("record-{i}.raw")
            }
            .as_bytes(),
        );
    }
    let disk = Arc::new(disk.finish());
    let mut s = Screen::open(760., 540.);
    s.show(disk.clone(), Arc::default());
    s.page(Large);
    s.keys("down");
    for mode in ["first", "repeat", "changed"] {
        let mut new = (*disk).clone();
        if mode == "changed" {
            new.nodes[1].bytes += 500_000;
            new.large.rotate_right(1);
        }
        let moved = new.follow(&disk);
        let event = Event::Index {
            index: Arc::new(new),
            moved,
            matches: Arc::default(),
            judged: Arc::default(),
        };
        let start = Instant::now();
        s.window
            .update(&mut s.cx, |s, _, cx| s.events([event], cx))
            .unwrap();
        let apply = start.elapsed();
        s.cx.update_window(s.window.into(), |_, w, cx| w.draw(cx).clear(cx))
            .unwrap();
        let draw = start.elapsed();
        s.until(|s| s.work.is_none());
        assert_eq!(s.read(|s| s.rows.len()), 250_000);
        eprintln!(
            "{mode} apply {apply:?}, with draw {draw:?}, settled {:?}",
            start.elapsed()
        );
    }
}

#[test]
fn an_open_group_follows_a_surviving_copy() {
    let (disk, copies) = demo::disk();
    let group = copies.groups.values().find(|g| g.len() == 3).unwrap();
    let mut s = Screen::open(760., 540.);
    s.show(disk.clone(), copies.clone());
    s.page(Group(group[0]));
    s.keys("cmd-a");
    let mut moved: Vec<_> = (0..disk.nodes.len() as u32).collect();
    moved[group[0] as usize] = crate::index::GONE;
    let mut next = (*copies).clone();
    next.groups.remove(&group[0]);
    next.groups.insert(group[1], group[1..].to_vec());
    s.update(|s, cx| {
        s.events(
            [Event::Index {
                index: disk,
                moved,
                matches: Arc::new(next),
                judged: Arc::default(),
            }],
            cx,
        )
    });
    s.read(|s| {
        assert_eq!(s.query.page, Group(group[1]));
        assert_eq!(s.picked.ids.len(), 2);
        assert!(group[1..].iter().all(|id| s.picked.ids.contains(id)));
    });
}

#[test]
fn small_files_in_an_open_folder() {
    let root = testing::folder("small-window");
    fs::write(root.join("letter"), b"one").unwrap();
    let scan = || {
        Arc::new(
            crate::scan::scan(
                std::slice::from_ref(&root),
                Some(crate::index::LISTED),
                &Arc::default(),
                None,
            )
            .unwrap(),
        )
    };
    let before = scan();
    let mut s = Screen::open(760., 540.);
    s.show(before.clone(), Arc::default());
    s.page(Folder(0));
    s.keys("down cmd-i");
    s.until(|s| matches!(&s.panel, Some(Panel::Details(found)) if found.item.path == root.join("letter")));
    s.keys("escape");
    fs::write(root.join("note"), b"two").unwrap();
    let after = scan();
    let moved = after.follow(&before);
    s.update(|s, cx| {
        s.events(
            [Event::Index {
                index: after,
                moved,
                matches: Arc::default(),
                judged: Arc::default(),
            }],
            cx,
        )
    });
    s.read(|s| {
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.disk.path(s.current().unwrap()), root.join("letter"));
        assert!(s.picked.ids.contains(&s.current().unwrap()));
    });
    s.keys("cmd-backspace");
    s.until(|s| matches!(&s.panel, Some(Panel::Confirm(plan)) if plan.items.len() == 1));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cleanup_keeps_tools_and_only_copies_out_of_bulk_choices() {
    use crate::advice::Verdict;
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    let mut s = Screen::open(380., 560.);
    s.show(disk, copies);
    s.update(|s, cx| s.events([Event::Judged(judged.clone())], cx));
    s.keys("cmd-3 cmd-a");
    s.read(|s| {
        assert!(s.picked.back.is_some_and(|n| n > 0 && n < s.picked.bytes));
        assert_eq!(s.picked.back, s.review);
        for a in &judged.advice {
            assert_eq!(s.picked.ids.contains(&a.id), a.verdict == Verdict::Safe);
        }
    });
    s.keys("cmd-backspace");
    s.until(|s| matches!(&s.panel, Some(Panel::Confirm(plan)) if Some(plan.back) == s.review));
    let mut changed = (*judged).clone();
    changed.advice[0].verdict = Verdict::Check;
    changed.weights = None;
    s.update(|s, cx| s.events([Event::Judged(Arc::new(changed))], cx));
    assert!(s.read(|s| matches!(s.panel, Some(Panel::Error(_))) && s.picked.ids.is_empty()));
    s.keys("escape / d e v i c e s down space cmd-backspace");
    s.read(|s| {
        assert!(s.available(CopyCommand));
        assert!(s.panel.is_none() && !s.available(Trash) && s.picked.ids.is_empty());
    });
    s.keys("cmd-k w h a t enter");
    s.until(|s| matches!(&s.panel, Some(Panel::Details(found)) if found.advice.tool.is_some()));
    s.keys("cmd-c");
    let copied =
        s.cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied, s.read(|s| s.command_text().map(str::to_owned)));
    s.keys("escape");
    s.page(Worktrees);
    s.keys("cmd-a");
    let only = judged
        .advice
        .iter()
        .find(|a| a.verdict == Verdict::OnlyCopy)
        .unwrap();
    assert!(s.read(|s| !s.picked.ids.is_empty() && !s.picked.ids.contains(&only.id)));
}

#[test]
fn changes_open_surviving_paths_and_skip_missing_ones() {
    let (disk, copies) = demo::disk();
    assert!(crate::history::differences(&disk, Some(&disk), 0).is_empty());
    let mut s = Screen::open(380., 560.);
    s.show(disk, copies);
    s.keys("cmd-8");
    let week = s.read(|s| s.rows.len());
    s.keys("cmd-k m o n t h enter");
    assert!(s.read(|s| s.query.period == 30 && s.rows.len() > week && s.compared.is_none()));
    s.command(Since(1));
    assert!(s.read(|s| s.rows.len() < week));
    s.command(Since(7));
    s.compare();
    s.read(|s| {
        assert!(s.changes.iter().any(|d| d.by() > 0));
        assert!(
            s.changes
                .iter()
                .filter(|d| d.id.is_none())
                .all(|d| d.path.ends_with("preview.mov"))
        );
        assert!(s.changes.iter().any(|d| d.by() < 0));
        assert!(
            s.changes
                .windows(2)
                .all(|pair| pair[0].by().unsigned_abs() >= pair[1].by().unsigned_abs())
        );
    });
    let gone = s.read(|s| s.rows.iter().position(|&id| id == GONE).unwrap());
    s.update(|s, _| s.select(gone, false, false));
    s.keys("enter");
    assert!(s.read(|s| s.query.page == Changes && !s.available(Open)));
    let (i, id) = s.read(|s| {
        s.rows
            .iter()
            .copied()
            .enumerate()
            .find(|&(_, id)| id != GONE && s.disk[id].dir())
            .unwrap()
    });
    s.update(|s, _| s.select(i, false, false));
    s.keys("enter");
    assert_eq!(s.read(|s| s.query.page), Folder(id));
}

#[test]
fn choosing_cleanup_groups_from_the_keyboard() {
    use crate::advice::Verdict;
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    let mut s = Screen::open(380., 348.);
    s.show(disk, copies);
    let mut checking = (*judged).clone();
    checking.weights = None;
    s.update(|s, cx| s.events([Event::Judged(Arc::new(checking))], cx));
    s.keys("cmd-3 down");
    let collapsed = s.read(|s| s.item_count());
    let group = s.read(|s| s.cleanup.groups[s.focused_group().unwrap()].clone());
    assert!(group.count > 1 && group.verdict == Verdict::Safe);
    s.keys("space right");
    assert!(s.read(|s| s.picked.back.is_none() && s.picked.ids.len() == group.count));
    s.update(|s, cx| s.events([Event::Judged(judged.clone())], cx));
    let weighed = s.read(|s| s.cleanup.groups[s.focused_group().unwrap()].clone());
    assert_eq!(group.members, weighed.members);
    assert!(weighed.frees.is_some());
    s.read(|s| {
        assert_eq!(s.item_count(), collapsed + group.count);
        assert_eq!(s.picked.back, weighed.frees);
        assert_eq!(s.picked.ids.len(), group.count);
        assert!(
            group
                .members
                .iter()
                .all(|&i| s.picked.ids.contains(&judged.advice[i].id))
        );
    });
    s.keys("down space left");
    assert!(s.read(|s| s.item_count() == collapsed && s.picked.ids.len() == group.count - 1));
    s.keys("space cmd-backspace");
    s.until(|s| matches!(&s.panel,Some(Panel::Confirm(plan)) if plan.items.len() == group.count && Some(plan.back) == weighed.frees));
    s.keys("escape cmd-shift-a down");
    for _ in 0..collapsed {
        if s.read(|s| s.focused_group().is_some()) {
            s.keys("space");
        }
        s.keys("down");
    }
    s.read(|s| {
        assert!(
            s.picked
                .ids
                .iter()
                .any(|&id| s.advice(id).unwrap().verdict != Verdict::Safe)
        );
        for a in &judged.advice {
            if a.tool.is_some() || a.verdict == Verdict::OnlyCopy {
                assert!(!s.picked.ids.contains(&a.id));
            }
        }
    });
}

#[test]
fn what_is_inside_something_chosen_goes_with_it() {
    let (disk, copies, judged) = demo::nested();
    let home = std::path::Path::new("/Users/sam/Dev/atlas.worktrees");
    let tree = testing::find(&disk, &home.join("search-rewrite"));
    let packages = testing::find(&disk, &home.join("search-rewrite/node_modules"));
    let mut s = Screen::open(380., 700.);
    s.show(disk.clone(), copies);
    s.update(|s, cx| s.events([Event::Judged(judged)], cx));
    s.page(Cleanup);
    let total = |s: &Strata| (s.picked.count, s.picked.bytes, s.picked.back);
    let whole = (1, disk[tree].bytes, Some(disk[tree].bytes));
    // It can't stay by itself, and the window doesn't look as if it could.
    s.press(tree);
    s.press(packages);
    s.read(|s| {
        assert_eq!((total(s), s.goes_with(packages)), (whole, Some(tree)));
        assert!(s.goes(packages) && !s.goes(s.disk[tree].parent));
        assert_eq!(s.picked.ids.len(), 1);
    });
    s.press(tree);
    s.press(packages);
    s.press(tree);
    s.press(packages);
    assert_eq!(s.read(total), whole);
    s.keys("cmd-backspace");
    s.until(|s| matches!(&s.panel, Some(Panel::Confirm(plan)) if plan.items.len() == 1));
    // Without the worktree, it is as it was before.
    s.keys("escape");
    s.press(tree);
    s.read(|s| {
        assert_eq!((s.picked.count, s.goes_with(packages)), (1, None));
        assert_eq!(s.picked.bytes, disk[packages].bytes);
    });

    // A worktree can be inside another one too.
    s.page(Worktrees);
    s.keys("cmd-a");
    s.read(|s| {
        let inner = s.rows.iter().filter(|&&id| s.goes_with(id).is_some());
        assert_eq!((inner.count(), s.picked.ids.len() - s.picked.count), (1, 1));
        let alone = s.rows.iter().filter(|&&id| s.goes_with(id).is_none());
        assert_eq!(s.picked.bytes, alone.map(|&id| disk[id].bytes).sum::<u64>());
        assert!(s.picked.back.is_some_and(|back| back > disk[tree].bytes));
    });
}

/// Files change all the time while someone looks at a page.
#[test]
fn a_page_stays_until_there_is_a_new_one() {
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    let (newer, same) = demo::renumbered();
    let again = demo::judged(&newer);
    let dev = testing::find(&disk, std::path::Path::new("/Users/sam/Dev"));
    let mut s = Screen::open(1200., 700.);
    let mut wrong = vec![];
    for (page, keys) in [
        (Overview, "down down"),
        (Browse, "down down"),
        (Folder(dev), "down down"),
        (Cleanup, "down right down down"),
        (Cleanup, "down down down"),
        (Large, "down down"),
        (Large, "/ x x x"),
        (Category(crate::kind::Kind::Builds), "down down"),
        (Worktrees, "down down"),
        (Duplicates, "down"),
        (Changes, "down down"),
        (Skipped, "down"),
    ] {
        s.show(disk.clone(), copies.clone());
        s.update(|s, cx| s.events([Event::Judged(judged.clone())], cx));
        s.page(page);
        s.keys(keys);
        let before = s.picture();
        // A picture doesn't show what a line would open.
        let opens = |s: &Strata| Some(s.disk.path(s.current().filter(|_| page != Skipped)?));
        let here = s.read(opens);
        let events = [
            Event::Index {
                index: newer.clone(),
                moved: newer.follow(&disk),
                matches: same.clone(),
                judged: again.clone(),
            },
            Event::Judged(again.clone()),
        ];
        for (event, what) in events.into_iter().zip(["index", "judged"]) {
            // As if finding out what is on the page now took forever.
            let forever = |s: &mut Strata, _: &mut _, cx: &mut Context<Strata>| {
                s.events([event], cx);
                s.work = Some(cx.spawn(async |_, _| std::future::pending().await));
            };
            s.window.update(&mut s.cx, forever).unwrap();
            if before != s.picture() || here != s.read(opens) {
                wrong.push((page, keys, what, "at once"));
            }
            s.update(|s, cx| s.rebuild(cx));
            if before != s.picture() {
                wrong.push((page, keys, what, "in the end"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_cursor_stays_at_the_same_thing() {
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    let at = |s: &Strata, i: usize| match s.query.page {
        Changes => s.changes[i].path.clone(),
        Skipped => s.disk.errors[s.rows[i] as usize].0.clone(),
        _ => s.disk.path(s.cleanup.visible[i].id.unwrap()),
    };
    let mut s = Screen::open(760., 540.);
    for (page, keys) in [
        (Cleanup, "down right down down down"),
        (Changes, "down down down"),
        (Skipped, "down down"),
    ] {
        for goes in ["the one before", "this one"] {
            s.show(disk.clone(), copies.clone());
            s.update(|s, cx| s.events([Event::Judged(judged.clone())], cx));
            s.page(page);
            s.keys(keys);
            let i = s.read(|s| s.picked.cursor.unwrap());
            let here = s.read(|s| at(s, i));
            let gone = s.read(|s| at(s, if goes == "this one" { i } else { i - 1 }));
            let (mut index, matches) = demo::without(&gone);
            let errors = &mut Arc::make_mut(&mut index).errors;
            errors.retain(|(path, _)| *path != gone);
            let moved = index.follow(&disk);
            let mut judged = (*judged).clone();
            for advice in &mut judged.advice {
                advice.id = moved[advice.id as usize];
            }
            let event = Event::Index {
                index,
                moved,
                matches,
                judged: Arc::new(judged),
            };
            s.update(|s, cx| s.events([event], cx));
            let now = s.read(|s| s.picked.cursor.map(|i| at(s, i)));
            let left = (goes != "this one").then_some(here);
            assert_eq!(now, left, "{page:?}, {goes}");
        }
    }
}

#[test]
fn a_range_starts_at_the_cursor() {
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    let mut s = Screen::open(380., 700.);
    s.show(disk, copies);
    s.update(|s, cx| s.events([Event::Judged(judged)], cx));
    // Down to what is in the first group, and past the first one there.
    s.keys("cmd-3 down right down down shift-down");
    let group = s.read(|s| s.cleanup.groups[0].clone());
    assert!(group.count > 3);
    let members = |s: &Strata, range: std::ops::Range<usize>| {
        let members = group.members[range].iter();
        members
            .map(|&i| s.judged.advice[i].id)
            .collect::<std::collections::HashSet<_>>()
    };
    assert!(s.read(|s| s.picked.ids == members(s, 1..3)));
    // The line of an open group isn't one more thing in the range.
    s.keys("shift-up shift-up shift-up");
    assert!(s.read(|s| s.picked.ids == members(s, 0..2)));
}

#[test]
fn inspect_and_choose_without_closing_details() {
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    let mut s = Screen::open(1200., 660.);
    s.show(disk, copies);
    s.update(|s, cx| s.events([Event::Judged(judged)], cx));
    s.keys("cmd-3 / t a r g e t down cmd-i");
    s.until(|s| matches!(s.panel, Some(Panel::Details(_))));
    let bounds = s.read(|s| s.scroll.list.viewport_bounds());
    assert!(bounds.right() < px(900.));
    s.click(
        f32::from(bounds.left()) + 18.,
        f32::from(bounds.top()) + 62.,
        MouseButton::Left,
        Modifiers::default(),
    );
    assert!(s.read(|s| matches!(s.panel, Some(Panel::Details(_))) && s.picked.ids.len() == 1));
    s.keys("escape");
    assert!(s.read(|s| s.panel.is_none() && s.scroll.list.viewport_bounds().right() > px(1150.)));
}

#[test]
fn open_a_folder_from_the_map_and_review_safe_items() {
    let (disk, copies) = demo::disk();
    let judged = demo::judged(&disk);
    let users = testing::find(
        &disk,
        &std::path::Path::new(crate::index::DATA).join("Users"),
    );
    let movies = testing::find(&disk, std::path::Path::new("/Users/sam/Movies"));
    let mut s = Screen::open(760., 540.);
    s.show(disk, copies);
    let kinds = s.read(|s| s.kinds.clone());
    s.update(|s, cx| s.events([Event::Judged(judged)], cx));
    s.keys("cmd-2");
    s.read(|s| {
        assert!(Arc::ptr_eq(&kinds, &s.kinds));
        let kinds = kinds.get().unwrap();
        assert_eq!(kinds[movies as usize], crate::kind::Kind::Media);
        assert_eq!(kinds[users as usize], crate::kind::Kind::Other);
    });
    s.read(|s| {
        assert_eq!(s.rows[0], users);
        assert_eq!(s.sum, s.disk.total());
        assert_eq!(s.map.safe.get(&users).copied(), s.review);
        assert!(s.offer().unwrap().safe, "{:?} out of {}", s.review, s.could);
        assert_eq!(s.map.could[&users], s.could);
    });
    s.click(230., 101., MouseButton::Left, Modifiers::default());
    s.until(|s| s.query.page == Folder(users) && s.work.is_none());
    s.keys("cmd-[ cmd-1");
    s.click(680., 69., MouseButton::Left, Modifiers::default());
    s.until(|s| s.query.page == Cleanup && s.work.is_none());
    s.read(|s| {
        assert!(s.review.is_some());
        assert_eq!(s.picked.back, s.review);
        assert!(s.panel.is_none());
    });
}

#[test]
fn expanding_a_large_group_only_lays_out_the_visible_items() {
    let (disk, copies) = demo::disk();
    let mut index = (*disk).clone();
    let root = index.roots[1];
    let mut advice = Vec::new();
    for i in 0..300 {
        let id = index.nodes.len() as u32;
        index.nodes.push(crate::index::Node {
            parent: root,
            name: index.names.len() as u32,
            kind: crate::kind::Kind::Caches,
            children: (0, 0),
            what: What::NOTHING,
            bytes: 100_000_000,
            ..index[root]
        });
        index
            .names
            .extend_from_slice(format!("cache-{i}").as_bytes());
        advice.push(crate::advice::Advice::new(
            id,
            crate::advice::Verdict::Safe,
            "This cache can be rebuilt.",
        ));
    }
    let mut s = Screen::open(380., 348.);
    s.show(Arc::new(index), copies);
    s.update(|s, cx| {
        s.events(
            [Event::Judged(Arc::new(crate::engine::Judged {
                advice,
                weights: None,
            }))],
            cx,
        )
    });
    s.keys("cmd-3 down enter space");
    s.read(|s| {
        assert_eq!(s.item_count(), 301);
        assert_eq!(s.picked.ids.len(), 300);
        assert!(s.scroll.list.bounds_for_item(299).is_none());
    });
    s.keys("down space left");
    assert!(s.read(|s| s.item_count() == 1 && s.picked.ids.len() == 299));
}

#[test]
fn review_a_busy_disk_without_preselecting_anything() {
    use crate::advice::Verdict;
    let (disk, copies, advice) = demo::busy();
    let mut s = Screen::open(760., 540.);
    s.show(disk, copies);
    s.update(|s, cx| s.events([Event::Judged(advice.clone())], cx));
    s.read(|s| {
        let offer = s.offer().unwrap();
        assert!(!offer.safe && offer.amount > s.review.unwrap());
        let eligible = advice
            .advice
            .iter()
            .enumerate()
            .filter(|(_, a)| a.verdict != Verdict::OnlyCopy && a.tool.is_none())
            .map(|(i, _)| i);
        assert_eq!(
            Some(offer.amount),
            advice.weights.as_ref().unwrap().together(eligible)
        );
        assert_eq!(s.map.could[&s.disk.roots[0]], offer.amount);
        let trees = s.rows[0];
        assert_eq!(s.disk.name(trees), "atlas.worktrees");
        assert!(s.disk.for_worktrees(trees) && !s.disk.for_worktrees(s.disk[trees].parent));
        for a in &advice.advice {
            if a.tool.is_some() {
                assert!(!s.map.could.contains_key(&a.id));
            }
        }
    });
    s.click(680., 69., MouseButton::Left, Modifiers::default());
    s.until(|s| s.query.page == Cleanup && s.work.is_none());
    s.read(|s| {
        assert!(s.picked.ids.is_empty());
        assert_eq!(s.item_count(), s.cleanup.groups.len());
    });
    s.keys("down down space cmd-backspace");
    s.until(|s| matches!(&s.panel, Some(Panel::Confirm(plan)) if plan.items.len() == 77));
    s.read(|s| {
        let Some(Panel::Confirm(plan)) = &s.panel else {
            unreachable!()
        };
        assert_eq!(plan.rows.len(), 1);
        assert_eq!(plan.groups[0].frees, Some(plan.back));
    });
    s.keys("right");
    assert!(s.read(|s| matches!(&s.panel, Some(Panel::Confirm(plan)) if plan.rows.len() == 78)));
    s.keys("left");
    assert!(s.read(|s| matches!(&s.panel, Some(Panel::Confirm(plan)) if plan.rows.len() == 1 && plan.items.len() == 77)));

    // What has to stay can't be chosen all at once, only one by one.
    s.keys("escape cmd-shift-a");
    let stays = |g: &crate::report::Group| g.verdict == Verdict::OnlyCopy && g.count > 1;
    let worktrees = s.read(|s| s.cleanup.groups.iter().position(stays).unwrap());
    for _ in 0..=worktrees {
        s.keys("down");
    }
    s.keys("space");
    assert!(s.read(|s| s.picked.ids.is_empty()));
    s.keys("right down space");
    assert_eq!(s.read(|s| s.picked.ids.len()), 1);
}

#[test]
fn a_file_inside_a_managed_store_cannot_be_sent_to_the_trash() {
    let (disk, copies) = demo::disk();
    let mut s = Screen::open(760., 540.);
    s.show(disk, copies);
    s.page(Large);
    s.keys("/ d o c k e r down");
    assert_eq!(s.read(|s| s.picked.ids.len()), 1);
    s.keys("cmd-backspace");
    s.until(|s| matches!(s.panel, Some(Panel::Error(_))));
    s.keys("escape");
    assert!(s.read(|s| s.picked.ids.len() == 1 && s.panel.is_none()));
}
