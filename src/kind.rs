//! What takes the space, and what files are for, judged by their names.
use std::{ffi::OsStr, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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
    #[default]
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

    /// The same in one word, to type and for programs.
    pub fn word(self) -> &'static str {
        use Kind::*;
        match self {
            Builds => "builds",
            Packages => "dependencies",
            Git => "git",
            Caches => "caches",
            Apps => "apps",
            Media => "media",
            Archives => "archives",
            Documents => "documents",
            Disks => "disks",
            Trash => "trash",
            Models => "models",
            Databases => "databases",
            Logs => "logs",
            Other => "other",
        }
    }

    /// Its colour as 0xRRGGBB, in the window and in a terminal.
    pub fn color(self) -> u32 {
        use Kind::*;
        match self {
            Builds => 0xf19771,
            Packages => 0x82bcec,
            Git => 0xdf7c77,
            Caches => 0x67c7bf,
            Apps => 0xb297e1,
            Media => 0xe697b7,
            Archives => 0xbbcf90,
            Documents => 0xb0bdd4,
            Disks => 0x7b96d2,
            Trash => 0xbd8171,
            Models => 0xffbc64,
            Databases => 0x859af1,
            Logs => 0x86cca1,
            Other => 0x808593,
        }
    }
}

impl clap::ValueEnum for Kind {
    fn value_variants<'a>() -> &'a [Self] {
        &KINDS
    }

    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        Some(self.word().into())
    }
}

impl serde::Serialize for Kind {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(self.word())
    }
}

/// What a file is for. `known` has what folders are.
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

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;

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
