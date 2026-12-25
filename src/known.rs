//! The things that tools and apps leave on a disk: what each one is, and how it comes back.
use crate::{
    kind::Kind::{self, *},
    scan::start_of,
};
use Back::*;
use std::{
    collections::HashMap, ffi::OsStr, fs, os::unix::ffi::OsStrExt, path::Path, sync::LazyLock,
};

/// Something that Strata recognises.
pub struct Known {
    /// Where it is: the end of a path, in which `*` is anything.
    place: &'static str,
    /// What it is, to someone who has never heard of it.
    pub name: &'static str,
    pub kind: Kind,
    pub back: Back,
    /// What to know about it that isn't true of others like it.
    pub note: &'static str,
    /// Part of something someone works on. Installed tools have some of these too, and need them.
    pub project: bool,
    /// Only next to these.
    beside: u32,
    /// Only with this inside.
    holding: u32,
}

/// How something comes back once it is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    /// Whatever made it makes it again when it needs it.
    Itself,
    /// Whatever uses it downloads it again.
    Download,
    /// This command makes it again, for a project in the folder around it.
    Run(&'static str),
    /// The first of these files that is next to it, or further up, says which command does.
    Listed(&'static [(&'static str, &'static str)]),
    /// A tool keeps track of what is inside, and only this cleans it properly.
    Tool(&'static str),
    /// It doesn't.
    Never,
    /// Nobody should be asked to delete it, because something needs it or someone made it.
    Keep,
    /// What is inside are separate things.
    Each,
}

const JAVASCRIPT: Back = Listed(&[
    ("bun.lock", "bun install"),
    ("bun.lockb", "bun install"),
    ("pnpm-lock.yaml", "pnpm install"),
    ("yarn.lock", "yarn install"),
    ("package-lock.json", "npm ci"),
    ("npm-shrinkwrap.json", "npm ci"),
    ("deno.lock", "deno install"),
]);
const PYTHON: Back = Listed(&[
    ("uv.lock", "uv sync"),
    ("poetry.lock", "poetry install"),
    ("pdm.lock", "pdm sync"),
    ("Pipfile.lock", "pipenv sync"),
    (
        "requirements.txt",
        "python3 -m venv .venv && .venv/bin/pip install -r requirements.txt",
    ),
]);

const fn known(place: &'static str, name: &'static str, kind: Kind, back: Back) -> Known {
    Known {
        place,
        name,
        kind,
        back,
        note: "",
        project: false,
        beside: 0,
        holding: 0,
    }
}

const fn project(place: &'static str, name: &'static str, kind: Kind, back: Back) -> Known {
    Known {
        project: true,
        ..known(place, name, kind, back)
    }
}

impl Known {
    const fn beside(mut self, signs: u32) -> Self {
        self.beside = signs;
        self
    }

    const fn holding(mut self, sign: u32) -> Self {
        self.holding = sign;
        self
    }

    const fn note(mut self, note: &'static str) -> Self {
        self.note = note;
        self
    }

    /// Whether looking inside is what gave this away.
    pub fn by_contents(&self) -> bool {
        self.holding != 0
    }
}

/// The first that fits counts, but one with a name comes before any with `*`.
static KNOWN: &[Known] = &[
    // Packages that a project lists somewhere.
    project("node_modules", "JavaScript packages", Packages, JAVASCRIPT),
    project(".venv", "Python environment", Packages, PYTHON),
    project("*", "Python environment", Packages, PYTHON).holding(VENV),
    project("Pods", "CocoaPods packages", Packages, Run("pod install")).beside(PODFILE),
    project("vendor", "PHP packages", Packages, Run("composer install")).beside(COMPOSER),
    project(
        "vendor/bundle",
        "Ruby packages",
        Packages,
        Run("bundle install"),
    ),
    project("deps", "Elixir packages", Packages, Run("mix deps.get")).beside(MIX),
    project(
        ".terraform",
        "Terraform providers",
        Packages,
        Run("terraform init"),
    ),
    // What building a project makes.
    project("target", "Rust build output", Builds, Run("cargo build")).beside(CARGO),
    project("target", "Java build output", Builds, Run("mvn package")).beside(MAVEN),
    project(
        "build",
        "Gradle build output",
        Builds,
        Run("./gradlew build"),
    )
    .beside(GRADLE),
    project(
        "build",
        "Flutter build output",
        Builds,
        Run("flutter build"),
    )
    .beside(DART),
    project(
        ".dart_tool",
        "Dart build files",
        Builds,
        Run("dart pub get"),
    )
    .beside(DART),
    project(".build", "Swift build output", Builds, Run("swift build")).beside(SWIFT),
    project("_build", "Elixir build output", Builds, Run("mix compile")).beside(MIX),
    project("bin", ".NET build output", Builds, Run("dotnet build")).beside(DOTNET),
    project("obj", ".NET build output", Builds, Run("dotnet build")).beside(DOTNET),
    project(".zig-cache", "Zig build output", Builds, Run("zig build")),
    project("zig-cache", "Zig build output", Builds, Run("zig build")).beside(ZIG),
    project("zig-out", "Zig build output", Builds, Run("zig build")).beside(ZIG),
    project(
        "dist-newstyle",
        "Haskell build output",
        Builds,
        Run("cabal build"),
    ),
    project(
        ".stack-work",
        "Haskell build output",
        Builds,
        Run("stack build"),
    ),
    project(
        "*",
        "CMake build output",
        Builds,
        Run("cmake -B build && cmake --build build"),
    )
    .holding(CMAKE),
    project(".next", "Next.js build output", Builds, Itself),
    project(".nuxt", "Nuxt build output", Builds, Itself),
    project(".svelte-kit", "SvelteKit build output", Builds, Itself),
    project(".docusaurus", "Docusaurus build files", Builds, Itself),
    project("Library", "Unity’s imported assets", Builds, Itself).beside(UNITY),
    project(".godot", "Godot’s imported assets", Builds, Itself).beside(GODOT),
    project("Intermediate", "Unreal build files", Builds, Itself).beside(UNREAL),
    project("DerivedDataCache", "Unreal’s cache", Caches, Itself).beside(UNREAL),
    known("*.dSYM", "Debug symbols", Builds, Keep),
    project(".gradle", "Gradle’s build state", Caches, Itself).beside(GRADLE),
    project(".turbo", "Turborepo’s cache", Caches, Itself),
    project(".angular", "Angular’s cache", Caches, Itself),
    project(".parcel-cache", "Parcel’s cache", Caches, Itself),
    project("__pycache__", "Compiled Python", Caches, Itself),
    project(".pytest_cache", "pytest’s cache", Caches, Itself),
    project(".mypy_cache", "mypy’s cache", Caches, Itself),
    project(".ruff_cache", "Ruff’s cache", Caches, Itself),
    project(".tox", "tox environments", Packages, Run("tox")),
    project(".nox", "Nox environments", Packages, Run("nox")),
    known(".git", "Git history", Git, Keep).note("It has every commit that isn’t on a server."),
    // Packages that tools keep for every project.
    known(
        ".bun/install/cache",
        "Bun’s package cache",
        Caches,
        Download,
    ),
    known(".npm/_cacache", "npm’s package cache", Caches, Download),
    known(".npm/_npx", "Tools npx downloaded", Caches, Download),
    known("Library/pnpm/store", PNPM, Packages, PRUNE),
    known(".local/share/pnpm/store", PNPM, Packages, PRUNE),
    known("pnpm/store", PNPM, Packages, PRUNE),
    known(".pnpm-store", PNPM, Packages, PRUNE),
    known(
        "Library/Caches/Yarn",
        "Yarn’s package cache",
        Caches,
        Download,
    ),
    known(
        ".yarn/berry/cache",
        "Yarn’s package cache",
        Caches,
        Download,
    ),
    known(".yarn/cache", "Yarn’s offline packages", Caches, Keep)
        .note("Some projects keep these in Git."),
    known(".cargo/registry", "Rust packages", Caches, Download),
    known(".cargo/git", "Rust packages from Git", Packages, Download),
    known(
        "go/pkg/mod",
        "Go modules",
        Packages,
        Tool("go clean -modcache"),
    ),
    known(
        ".cache/uv",
        "uv’s package cache",
        Caches,
        Tool("uv cache clean"),
    ),
    known("Library/Caches/pypoetry", "Poetry’s cache", Caches, Each),
    known(
        "Library/Caches/pypoetry/virtualenvs",
        "Poetry’s environments",
        Packages,
        Each,
    ),
    known(
        "Library/Caches/pypoetry/virtualenvs/*",
        "Python environment",
        Packages,
        Run("poetry install"),
    )
    .note("Its project stops working until you install its packages again."),
    known(
        "Library/Caches/pypoetry/*",
        "Poetry’s package cache",
        Caches,
        Download,
    ),
    known(".gradle/caches", "Gradle’s package cache", Caches, Download),
    known(".gradle/wrapper/dists", "Gradle versions", Caches, Download),
    known(
        ".m2/repository",
        "Maven’s packages",
        Packages,
        Run("mvn install"),
    )
    .note("Maven downloads packages again, but not the ones that your own projects installed."),
    known(".nuget/packages", ".NET packages", Packages, Download),
    known(
        ".pub-cache/hosted",
        "Dart packages",
        Packages,
        Run("dart pub get"),
    ),
    known(
        ".pub-cache/git",
        "Dart packages from Git",
        Packages,
        Run("dart pub get"),
    ),
    known(
        ".cocoapods/repos",
        "CocoaPods’ package list",
        Caches,
        Download,
    ),
    known(
        "Library/Caches/ms-playwright",
        "Browsers for Playwright",
        Caches,
        Run("npx playwright install"),
    ),
    known(
        ".cache/puppeteer",
        "Browsers for Puppeteer",
        Caches,
        Run("npx puppeteer browsers install"),
    ),
    known(
        "Library/Caches/Cypress",
        "Cypress versions",
        Caches,
        Run("npx cypress install"),
    ),
    known(
        "homebrew/Cellar",
        "Tools Homebrew installed",
        Packages,
        Keep,
    )
    .note("“brew uninstall” removes one, and “brew autoremove” what nothing needs."),
    known(
        "Library/Caches/Homebrew",
        "Homebrew’s downloads",
        Caches,
        Download,
    ),
    known(".rustup/toolchains", "Rust versions", Packages, Each),
    known(
        ".rustup/toolchains/*",
        "Rust version",
        Packages,
        Tool("rustup toolchain uninstall"),
    ),
    known(".nvm/versions/node", "Node.js versions", Packages, Each),
    known(
        ".nvm/versions/node/*",
        "Node.js version",
        Packages,
        Tool("nvm uninstall"),
    ),
    // AI models and conversations.
    known(
        ".cache/huggingface",
        "Hugging Face models",
        Models,
        Tool("hf cache rm"),
    ),
    known(".cache/torch", "PyTorch downloads", Models, Download),
    known(".ollama/models", "Ollama models", Models, Tool("ollama rm")),
    known(".lmstudio/models", "LM Studio models", Models, Each),
    known(".lmstudio/models/*", "AI models", Models, Run("lms get"))
        .note("LM Studio can download its models again, but not ones that you made or imported."),
    known(
        ".claude/projects",
        "Conversations with Claude Code",
        Logs,
        Never,
    )
    .note("Deleted conversations can’t be opened again."),
    known(".codex/sessions", "Conversations with Codex", Logs, Never)
        .note("Deleted conversations can’t be opened again."),
    // Xcode and simulators.
    known(
        "Library/Developer/Xcode/DerivedData",
        "Xcode build output",
        Builds,
        Each,
    ),
    known(
        "Library/Developer/Xcode/DerivedData/*",
        "Xcode build output",
        Builds,
        Itself,
    ),
    known("Xcode/iOS DeviceSupport", SYMBOLS, Caches, Each),
    known("Xcode/iOS DeviceSupport/*", SYMBOLS, Caches, Itself)
        .note("Xcode copies them again when that device connects."),
    known("Xcode/watchOS DeviceSupport", SYMBOLS, Caches, Each),
    known("Xcode/watchOS DeviceSupport/*", SYMBOLS, Caches, Itself)
        .note("Xcode copies them again when that device connects."),
    known("Xcode/tvOS DeviceSupport", SYMBOLS, Caches, Each),
    known("Xcode/tvOS DeviceSupport/*", SYMBOLS, Caches, Itself)
        .note("Xcode copies them again when that device connects."),
    known("Xcode/visionOS DeviceSupport", SYMBOLS, Caches, Each),
    known("Xcode/visionOS DeviceSupport/*", SYMBOLS, Caches, Itself)
        .note("Xcode copies them again when that device connects."),
    known(
        "Library/Developer/Xcode/UserData/Previews",
        "SwiftUI previews",
        Caches,
        Itself,
    ),
    known(
        "Library/Developer/Xcode/Archives",
        "App versions archived in Xcode",
        Archives,
        Never,
    )
    .note("Crash reports from these versions can’t be read without them."),
    known(
        "*.xcarchive",
        "App version archived in Xcode",
        Archives,
        Never,
    )
    .note("Crash reports from this version can’t be read without it."),
    known(
        "Library/Developer/CoreSimulator/Caches",
        "Simulator caches",
        Caches,
        Itself,
    ),
    known(
        "Library/Developer/CoreSimulator/Devices",
        "Simulators",
        Disks,
        Tool("xcrun simctl delete unavailable"),
    )
    .note("That removes the ones that no installed version of iOS can open."),
    known(
        "Library/Android/sdk/system-images",
        "Android emulator systems",
        Disks,
        Tool("sdkmanager --uninstall"),
    ),
    known(
        ".android/avd",
        "Android emulators",
        Disks,
        Tool("avdmanager delete avd"),
    ),
    // Virtual machines.
    known(
        "Library/Containers/com.docker.docker/Data/vms",
        "Docker’s disk",
        Disks,
        Tool("docker system prune"),
    ),
    known(
        "Library/Group Containers/HUAQ24HBR6.dev.orbstack",
        "OrbStack’s disk",
        Disks,
        Tool("docker system prune"),
    ),
    known(".colima", "Colima’s disk", Disks, Tool("colima prune")),
    known("*.vmwarevm", "Virtual machine", Disks, Keep),
    known("*.pvm", "Virtual machine", Disks, Keep),
    known("*.utm", "Virtual machine", Disks, Keep),
    known("*.sparsebundle", "Disk image", Disks, Keep),
    // Apps.
    known("*.app", "App", Apps, Keep),
    known("*.photoslibrary", "Photos library", Media, Keep),
    known("*.imovielibrary", "iMovie library", Media, Keep),
    known("*.fcpbundle", "Final Cut library", Media, Keep),
    known(
        "Application Support/MobileSync/Backup",
        "iPhone and iPad backups",
        Archives,
        Each,
    ),
    known(
        "Application Support/MobileSync/Backup/*",
        "iPhone or iPad backup",
        Archives,
        Never,
    )
    .note("You can’t restore a device from it any more."),
    known("Application Support/*/Cache", APP_CACHE, Caches, Itself),
    known(
        "Application Support/*/Code Cache",
        APP_CACHE,
        Caches,
        Itself,
    ),
    known("Application Support/*/GPUCache", APP_CACHE, Caches, Itself),
    known(
        "Application Support/*/CachedData",
        APP_CACHE,
        Caches,
        Itself,
    ),
    known(
        "Application Support/*/CachedExtensionVSIXs",
        "Downloaded extensions",
        Caches,
        Download,
    ),
    known("Library/Caches", "Caches of apps", Caches, Each),
    known("Library/Caches/JetBrains", "JetBrains caches", Caches, Each),
    known(
        "Library/Caches/JetBrains/*",
        "JetBrains cache and local history",
        Caches,
        Never,
    )
    .note("It also has the local history of your files."),
    known("Library/Caches/com.apple.*", "Cache of macOS", Caches, Keep),
    known(
        "Library/Caches/dev.izadoes.strata",
        "Strata’s own cache",
        Caches,
        Keep,
    )
    .note("Strata remembers here what it read, so that it can answer faster."),
    known("Library/Caches/*", APP_CACHE, Caches, Itself),
    known(".cache", "Caches of tools", Caches, Each),
    known(".cache/*", "Cache of a tool", Caches, Itself),
    known("Library/Logs", "Logs of apps", Logs, Each),
    known("Library/Logs/*", "Logs of an app", Logs, Itself)
        .note("Nothing needs old logs, unless you are looking into a problem."),
    known(".Trash", "Trash", Trash, Keep).note(EMPTY),
    known(".Trashes", "Trash", Trash, Keep).note(EMPTY),
    known("*", "Cache of a tool", Caches, Itself).holding(TAGGED),
];

const EMPTY: &str = "Its space comes back when you empty it.";
const PNPM: &str = "pnpm’s package store";
const PRUNE: Back = Tool("pnpm store prune");
const SYMBOLS: &str = "Debug symbols of a device";
const APP_CACHE: &str = "Cache of an app";

const CARGO: u32 = 1 << 0;
const MAVEN: u32 = 1 << 1;
const GRADLE: u32 = 1 << 2;
const DART: u32 = 1 << 3;
const SWIFT: u32 = 1 << 4;
const MIX: u32 = 1 << 5;
const DOTNET: u32 = 1 << 6;
const ZIG: u32 = 1 << 7;
const PODFILE: u32 = 1 << 8;
const COMPOSER: u32 = 1 << 9;
const GODOT: u32 = 1 << 10;
const UNREAL: u32 = 1 << 11;
const UNITY: u32 = 1 << 12 | 1 << 13;
const VENV: u32 = 1 << 14;
const CMAKE: u32 = 1 << 15;
const TAGGED: u32 = 1 << 16;
/// The sources that CMake builds are in the same folder.
const SOURCES: u32 = 1 << 17;
/// There is something here that Python doesn't put in an environment.
const MORE: u32 = 1 << 18;

/// Files and folders that say what they are in, or what is next to them.
#[derive(Clone, Copy, Default)]
pub struct Signs(u32);

impl Signs {
    /// As if everything that a folder could be next to was there.
    #[cfg(test)]
    pub const ANY: Self = Self(u32::MAX);

    pub fn note(&mut self, name: &[u8], folder: bool) {
        self.0 |= match (name, folder) {
            (b"bin" | b"include" | b"lib" | b"lib64" | b"share" | b"etc", _) => 0,
            (b"Assets", true) => MORE | 1 << 12,
            (b"ProjectSettings", true) => MORE | 1 << 13,
            (b".gitignore" | b".lock" | b".DS_Store", false) => 0,
            (_, true) => MORE,
            (b"Cargo.toml", _) => CARGO,
            (b"pom.xml", _) => MAVEN,
            (b"build.gradle" | b"build.gradle.kts", _) => GRADLE,
            (b"settings.gradle" | b"settings.gradle.kts", _) => GRADLE,
            (b"pubspec.yaml", _) => DART,
            (b"Package.swift", _) => SWIFT,
            (b"mix.exs", _) => MIX,
            (b"build.zig", _) => ZIG,
            (b"Podfile", _) => PODFILE,
            (b"composer.json", _) => COMPOSER,
            (b"project.godot", _) => GODOT,
            (b"pyvenv.cfg", _) => VENV,
            (b"CMakeCache.txt", _) => CMAKE,
            (b"CMakeLists.txt", _) => SOURCES,
            (b"CACHEDIR.TAG", _) => TAGGED,
            _ if name.ends_with(b"proj") => match name.rsplit(|&c| c == b'.').next() {
                Some(b"csproj" | b"fsproj" | b"vbproj") => DOTNET,
                _ => MORE,
            },
            _ if name.ends_with(b".uproject") => UNREAL,
            _ => MORE,
        }
    }

    /// The tag has to say so itself, because any file can have that name.
    pub fn check(&mut self, folder: &Path) {
        const SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
        if self.0 & TAGGED != 0 {
            let tag = start_of(&folder.join("CACHEDIR.TAG"), SIGNATURE.len());
            if tag.is_none_or(|tag| tag != SIGNATURE) {
                self.0 &= !TAGGED;
            }
        }
    }
}

/// What a folder is, in one byte.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct What(pub(crate) u8);

impl What {
    pub const NOTHING: Self = Self(0);
    pub const REPOSITORY: Self = Self(1);
    pub const WORKTREE: Self = Self(2);

    /// In words, if there is something to say.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::REPOSITORY => Some("Git repository"),
            Self::WORKTREE => Some("Git worktree"),
            _ => self.known().map(|known| known.name),
        }
    }

    pub fn known(self) -> Option<&'static Known> {
        KNOWN.get(usize::from(self.0).checked_sub(3)?)
    }

    pub fn checkout(self) -> bool {
        matches!(self, Self::REPOSITORY | Self::WORKTREE)
    }

    pub fn app(self) -> bool {
        self.known().is_some_and(|known| known.place == "*.app")
    }

    /// Whether what is inside are separate things.
    pub fn each(self) -> bool {
        self.known().is_some_and(|known| known.back == Each)
    }

    /// The number as it was saved, unless there is nothing with it.
    pub fn from_number(number: u8) -> Option<Self> {
        (usize::from(number) < KNOWN.len() + 3).then_some(Self(number))
    }

    /// What a folder is, without having read the one around it.
    pub fn of(path: &Path) -> Self {
        let mut signs = Signs::default();
        if let Some(items) = path.parent().and_then(|parent| fs::read_dir(parent).ok()) {
            for item in items.flatten() {
                let folder = item.file_type().is_ok_and(|kind| kind.is_dir());
                signs.note(item.file_name().as_bytes(), folder);
            }
        }
        Self::at(path, signs)
    }

    /// The outermost thing around something, or itself, that Strata knows by its name.
    pub fn around(path: &Path) -> Option<(&Path, Self)> {
        let known = path.ancestors().map(|folder| (folder, Self::of(folder)));
        known
            .filter(|(_, what)| what.known().is_some() && !what.each())
            .last()
    }

    /// What a folder at this path is, going by its name and what is next to it.
    pub fn at(path: &Path, beside: Signs) -> Self {
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            return Self::NOTHING;
        };
        let above = path.parent().and_then(|path| path.file_name()?.to_str());
        let extension = name.rsplit_once('.').map(|(_, extension)| extension);
        let rules = &*RULES;
        let found = [
            rules.named.get(name),
            above.and_then(|above| rules.inside.get(above)),
            extension.and_then(|extension| rules.extension.get(extension)),
        ];
        let fits = |&number: &u8| {
            let known = Self(number).known().expect("a rule");
            beside.0 & known.beside == known.beside && ends_with(path, known.place)
        };
        let found = found.into_iter().flatten().flatten().copied().find(fits);
        found.map_or(Self::NOTHING, Self)
    }

    /// What a folder is, going by what it holds. Someone's own files can be in the same one.
    pub fn holding(signs: Signs) -> Self {
        let fits = |sign| {
            signs.0 & sign != 0
                && (sign != CMAKE || signs.0 & SOURCES == 0)
                && (sign != VENV || signs.0 & MORE == 0)
        };
        let mut holding = RULES.holding.iter();
        let found = holding.find(|&&(sign, _)| fits(sign));
        found.map_or(Self::NOTHING, |&(_, number)| Self(number))
    }
}

/// Which of `KNOWN` to look at for a name, so that no folder is compared with all of them.
#[derive(Default)]
struct Rules {
    named: HashMap<&'static str, Vec<u8>>,
    /// By the folder that these are in.
    inside: HashMap<&'static str, Vec<u8>>,
    extension: HashMap<&'static str, Vec<u8>>,
    holding: Vec<(u32, u8)>,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let mut rules = Rules::default();
    for (known, number) in KNOWN.iter().zip(3..) {
        if known.holding != 0 {
            rules.holding.push((known.holding, number));
            continue;
        }
        let (above, name) = known.place.rsplit_once('/').unwrap_or(("", known.place));
        let list = if let Some(extension) = name.strip_prefix("*.") {
            rules.extension.entry(extension)
        } else if name.contains('*') {
            let above = above.rsplit('/').next().unwrap_or(above);
            rules.inside.entry(above)
        } else {
            rules.named.entry(name)
        };
        list.or_default().push(number);
    }
    rules
});

fn ends_with(path: &Path, place: &str) -> bool {
    let mut parts = path.iter().rev();
    place.rsplit('/').all(|wanted| {
        let part = parts.next().unwrap_or_default().as_encoded_bytes();
        match wanted.split_once('*') {
            Some((start, end)) => {
                !part.is_empty()
                    && part.starts_with(start.as_bytes())
                    && part.ends_with(end.as_bytes())
            }
            None => part == wanted.as_bytes(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &str, beside: &[&str]) -> Option<&'static Known> {
        let mut signs = Signs::default();
        for name in beside {
            signs.note(
                name.as_bytes(),
                matches!(*name, "Assets" | "ProjectSettings"),
            );
        }
        What::at(Path::new(path), signs).known()
    }

    #[test]
    fn knows_what_tools_make() {
        for (path, beside, name, kind) in [
            ("app/node_modules", &[][..], "JavaScript packages", Packages),
            ("app/target", &["Cargo.toml"], "Rust build output", Builds),
            ("app/target", &["pom.xml"], "Java build output", Builds),
            (
                "app/build",
                &["build.gradle.kts"],
                "Gradle build output",
                Builds,
            ),
            ("app/obj", &["App.csproj"], ".NET build output", Builds),
            (
                "game/Library",
                &["Assets", "ProjectSettings"],
                "Unity’s imported assets",
                Builds,
            ),
            ("a/Library/Caches/com.example.app", &[], APP_CACHE, Caches),
            (
                "a/Library/Caches/ms-playwright",
                &[],
                "Browsers for Playwright",
                Caches,
            ),
            ("a/.cache/huggingface", &[], "Hugging Face models", Models),
            ("a/.cache/something", &[], "Cache of a tool", Caches),
            (
                "a/Library/Application Support/Code/CachedData",
                &[],
                APP_CACHE,
                Caches,
            ),
            (
                "a/Library/Developer/Xcode/DerivedData/App-abc",
                &[],
                "Xcode build output",
                Builds,
            ),
            ("Photos.photoslibrary", &[], "Photos library", Media),
            ("project/.git", &[], "Git history", Git),
        ] {
            let known = at(path, beside).unwrap_or_else(|| panic!("{path} is unknown"));
            assert_eq!((known.name, known.kind), (name, kind), "{path}");
        }
    }

    #[test]
    fn claims_nothing_that_could_be_someones_work() {
        for (path, beside) in [
            ("build", &[][..]),
            ("dist", &["package.json"]),
            ("target", &[]),
            ("vendor", &["go.mod"]),
            ("bin", &[]),
            ("cache", &[]),
            ("deps", &[]),
            ("my-library/Caches", &[]),
            ("game/Library", &["Assets"]),
            ("store", &[]),
            ("repo/.cargo", &[]),
            ("Application Support/Cache", &[]),
            ("Library", &[]),
        ] {
            assert!(at(path, beside).is_none(), "{path}");
        }
    }

    #[test]
    fn leaves_folders_with_someones_own_files_alone() {
        let holds = |names: &[&str]| {
            let mut signs = Signs::default();
            for name in names {
                signs.note(name.as_bytes(), !name.contains('.'));
            }
            What::holding(signs).known().map(|known| known.name)
        };
        let environment = ["bin", "include", "lib", "pyvenv.cfg", ".gitignore"];
        assert_eq!(holds(&environment), Some("Python environment"));
        assert_eq!(holds(&["bin", "lib", "pyvenv.cfg", "app.py"]), None);
        assert_eq!(holds(&["bin", "lib", "pyvenv.cfg", "notes"]), None);
        let build = ["CMakeCache.txt", "CMakeFiles", "Makefile"];
        assert_eq!(holds(&build), Some("CMake build output"));
        let sources = ["CMakeCache.txt", "CMakeFiles", "CMakeLists.txt", "main.c"];
        assert_eq!(holds(&sources), None);
    }

    #[test]
    fn every_rule_can_be_found_and_saved() {
        assert!(KNOWN.len() < 250);
        for (known, number) in KNOWN.iter().zip(3..) {
            assert_eq!(
                What::from_number(number).unwrap().known().unwrap().name,
                known.name
            );
            if known.holding != 0 {
                assert_eq!(
                    What::holding(Signs(known.holding)).known().unwrap().name,
                    known.name
                );
                continue;
            }
            // Something this rule is for isn't caught by one before it.
            let path = Path::new("/top").join(known.place.replace('*', "thing"));
            let found = What::at(&path, Signs(known.beside));
            assert_eq!(found, What(number), "{}", known.place);
        }
        assert!(What::from_number(KNOWN.len() as u8 + 3).is_none());
    }
}
