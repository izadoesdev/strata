//! What files and folders are for, judged by their names.
use std::{ffi::OsStr, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Builds,
    Packages,
    Git,
    Caches,
    Apps,
    Media,
    Archives,
    Documents,
    Disks,
    Trash,
    Models,
    Databases,
    Logs,
    Other,
}

/// Every kind, in the order of its number.
pub const KINDS: [Kind; 14] = {
    use Kind::*;
    [
        Builds, Packages, Git, Caches, Apps, Media, Archives, Documents, Disks, Trash, Models,
        Databases, Logs, Other,
    ]
};

impl Kind {
    pub fn name(self) -> &'static str {
        use Kind::*;
        match self {
            Builds => "Builds",
            Packages => "Dependencies",
            Git => "Git history",
            Caches => "Caches",
            Apps => "Applications",
            Media => "Media",
            Archives => "Archives",
            Documents => "Documents",
            Disks => "Disk images",
            Trash => "Trash",
            Models => "AI models",
            Databases => "Databases",
            Logs => "Logs & records",
            Other => "Other files",
        }
    }
}

pub fn folder(path: &Path, has_cargo_manifest_in_parent: bool) -> Option<Kind> {
    use Kind::*;
    Some(match path.file_name()?.to_str()? {
        ".git" => Git,
        "Logs" if path.ends_with("Library/Logs") => Logs,
        "Cellar" if path.ends_with("homebrew/Cellar") => Packages,
        "target" if has_cargo_manifest_in_parent => Builds,
        ".next" | ".nuxt" | ".svelte-kit" => Builds,
        "DerivedData" if path.ends_with("Xcode/DerivedData") => Builds,
        "node_modules" | ".venv" | ".pnpm-store" => Packages,
        "store" if path.ends_with("pnpm/store") => Packages,
        "packages" if path.ends_with(".nuget/packages") => Packages,
        "repository" if path.ends_with(".m2/repository") => Packages,
        "mod" if path.ends_with("go/pkg/mod") => Packages,
        "git" if path.ends_with(".cargo/git") => Packages,
        "registry" if path.ends_with(".cargo/registry") => Caches,
        "Caches" if path.ends_with("Library/Caches") => Caches,
        "caches" if path.ends_with(".gradle/caches") => Caches,
        ".cache" | ".parcel-cache" | "__pycache__" | ".pytest_cache" | ".mypy_cache"
        | ".ruff_cache" => Caches,
        "_cacache" if path.ends_with(".npm/_cacache") => Caches,
        "cache"
            if [
                ".bun/install/cache",
                ".turbo/cache",
                ".angular/cache",
                ".yarn/cache",
            ]
            .iter()
            .any(|suffix| path.ends_with(suffix)) =>
        {
            Caches
        }
        ".Trash" | ".Trashes" => Trash,
        name => match name.rsplit_once('.')?.1 {
            "app" => Apps,
            "photoslibrary" | "imovielibrary" | "fcpbundle" => Media,
            "vmwarevm" | "pvm" | "utm" | "sparsebundle" => Disks,
            "xcarchive" => Archives,
            "dSYM" => Builds,
            _ => return None,
        },
    })
}

pub fn file(name: &OsStr) -> Kind {
    use Kind::*;
    if name == ".git" {
        return Git;
    }
    if name == "Docker.raw" || name == "data.img" {
        return Disks;
    }
    let Some(ext) = Path::new(name).extension() else {
        return Other;
    };
    let bytes = ext.as_encoded_bytes();
    let mut normalized = [0; 12];
    let Some(ext) = normalized.get_mut(..bytes.len()) else {
        return Other;
    };
    ext.copy_from_slice(bytes);
    ext.make_ascii_lowercase();
    match &*ext {
        b"safetensors" | b"gguf" | b"onnx" | b"mlmodel" | b"ckpt" | b"pth" | b"pt" => Models,
        b"sqlite" | b"db" | b"sqlite3" | b"vscdb" | b"realm" | b"duckdb" => Databases,
        b"log" | b"tracev3" | b"jsonl" | b"ndjson" => Logs,
        b"jpg" | b"jpeg" | b"heic" | b"heif" | b"png" | b"gif" | b"webp" | b"avif" | b"tif"
        | b"tiff" | b"dng" | b"cr2" | b"cr3" | b"nef" | b"arw" | b"psd" | b"mp4" | b"mov"
        | b"mkv" | b"webm" | b"m4v" | b"avi" | b"mp3" | b"m4a" | b"wav" | b"aiff" | b"flac"
        | b"ogg" | b"opus" | b"aac" => Media,
        b"zip" | b"tar" | b"gz" | b"tgz" | b"xz" | b"bz2" | b"zst" | b"rar" | b"7z" | b"pkg"
        | b"ipa" | b"xip" => Archives,
        b"pdf" | b"doc" | b"docx" | b"xls" | b"xlsx" | b"ppt" | b"pptx" | b"pages" | b"numbers"
        | b"key" | b"rtf" | b"txt" | b"md" | b"csv" | b"epub" => Documents,
        b"dmg" | b"iso" | b"img" | b"sparseimage" | b"qcow" | b"qcow2" | b"vmdk" | b"vdi"
        | b"vhd" | b"vhdx" => Disks,
        _ => Other,
    }
}

pub fn suggestion(path: &Path, kind: Kind) -> Option<&'static str> {
    use Kind::*;
    Some(match (kind, path.file_name()?.to_str()?) {
        (Builds, "Library") => {
            "Unity reimports assets when this cache is removed. Close the editor first."
        }
        (Builds, "target") => "Cargo output. Keep any binaries you still run.",
        (Builds, "DerivedData") => "Xcode will rebuild and reindex projects.",
        (Builds, ".next" | ".nuxt" | ".svelte-kit") => {
            "Build output. Check for running servers first."
        }
        (Packages, "node_modules") => "Check the lockfile and local edits before reinstalling.",
        (Caches, "Caches" | ".cache") => "Review app caches individually. Some hold offline data.",
        (Caches, "registry" | "_cacache" | "caches") => "Packages may need downloading again.",
        (Caches, "cache") if path.ends_with(".yarn/cache") => return None,
        (Caches, _) => "Tools may need to rebuild or download cached data.",
        (Trash, ".Trash" | ".Trashes") => "Check for files you still need to restore.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;

    #[test]
    fn avoids_ambiguous_source_and_local_state() {
        for name in [
            "build",
            "dist",
            "target",
            "cache",
            "my-library/Caches",
            "store",
            "repo/.cargo",
        ] {
            assert_eq!(folder(Path::new(name), false), None);
        }
        assert_eq!(folder(Path::new("project/target"), true), Some(Builds));
        for (name, expected) in [
            ("project/.git", Git),
            ("Photos.photoslibrary", Media),
            ("project/.yarn/cache", Caches),
            ("project/.venv", Packages),
            ("VM.utm", Disks),
        ] {
            let path = Path::new(name);
            assert_eq!(folder(path, false), Some(expected));
            assert!(suggestion(path, expected).is_none());
        }
    }

    #[test]
    fn recognizes_generated_directories() {
        for (name, expected) in [
            ("project/node_modules", Packages),
            ("repo/.next", Builds),
            ("Library/Developer/Xcode/DerivedData", Builds),
            (".bun/install/cache", Caches),
            ("Library/Caches", Caches),
            (".cargo/registry", Caches),
            (".npm/_cacache", Caches),
        ] {
            let path = Path::new(name);
            assert_eq!(folder(path, false), Some(expected));
            assert!(suggestion(path, expected).is_some());
        }
    }

    #[test]
    fn classifies_the_final_extension_only() {
        for (name, expected) in [
            ("film.MOV", Media),
            ("book.pdf.ZIP", Archives),
            ("Docker.raw", Disks),
            ("notes.md", Documents),
            ("photo.raw", Other),
            ("abc.verylongextension", Other),
            (".git", Git),
            (".zip", Other),
        ] {
            assert_eq!(file(OsStr::new(name)), expected);
        }
    }
}
