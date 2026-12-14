// SPDX-License-Identifier: GPL-3.0-only
//! GTK's icon theme lookup (`gtkicontheme.c`): which file of the theme GTK
//! would draw for an icon name at a size and scale. The lookup libcosmic
//! uses breaks ties and orders sizes otherwise, so it finds another file for
//! some names (WhiteSur's `application-pdf`, the folders by size).

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

/// The sizes a directory of a theme is for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Sizes {
    kind: Kind,
    size: i32,
    min: i32,
    max: i32,
    threshold: i32,
    scale: i32,
}

impl Sizes {
    /// `theme_dir_size_difference`, its comparison of the unscaled size with
    /// the maximum included.
    fn difference(&self, size: i32, scale: i32) -> i32 {
        let scaled = size * scale;
        match self.kind {
            Kind::Fixed => (scaled - self.size * self.scale).abs(),
            Kind::Scalable if scaled < self.min * self.scale => self.min * self.scale - scaled,
            Kind::Scalable if size > self.max * self.scale => scaled - self.max * self.scale,
            Kind::Scalable => 0,
            Kind::Threshold => {
                let min = (self.size - self.threshold) * self.scale;
                let max = (self.size + self.threshold) * self.scale;
                (min - scaled).max(scaled - max).max(0)
            }
        }
    }

    /// `compare_dir_size_matches`: whether this directory fits better than
    /// `other`, found before it.
    fn beats(&self, other: &Self, size: i32, scale: i32) -> bool {
        let (a, b) = (self.difference(size, scale), other.difference(size, scale));
        if a == 0 {
            if b != 0 {
                return true;
            }
        } else {
            let (down_a, down_b) = (self.size >= size, other.size >= size);
            if down_a != down_b {
                return down_a;
            }
            if a != b {
                return a < b;
            }
        }
        let (scale_a, scale_b) = (self.scale == scale, other.scale == scale);
        if scale_a != scale_b {
            return scale_a;
        }
        let (fixed_a, fixed_b) = (self.kind != Kind::Scalable, other.kind != Kind::Scalable);
        if fixed_a != fixed_b {
            return fixed_a;
        }
        let off = |s: &Self| (size * scale - s.size * s.scale).abs();
        off(self) <= off(other)
    }
}

#[derive(Debug, Default, PartialEq)]
struct Index {
    inherits: Vec<String>,
    /// The directories, grouped by the sizes they are for.
    groups: Vec<(Sizes, Vec<String>)>,
}

fn parse(index: &str) -> Index {
    let mut sections: std::collections::HashMap<&str, std::collections::HashMap<&str, &str>> = Default::default();
    let mut section = "";
    for line in index.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
        } else if let Some((key, value)) = line.split_once('=')
            && !line.starts_with('#')
        {
            sections.entry(section).or_default().insert(key.trim(), value.trim());
        }
    }
    let list = |key: &str| -> Vec<String> {
        sections
            .get("Icon Theme")
            .and_then(|s| s.get(key))
            .map(|v| v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect())
            .unwrap_or_default()
    };
    let mut groups: Vec<(Sizes, Vec<String>)> = Vec::new();
    for dir in list("Directories").into_iter().chain(list("ScaledDirectories")) {
        let Some(keys) = sections.get(dir.as_str()) else { continue };
        let int = |key: &str| keys.get(key).and_then(|v| v.parse::<i32>().ok());
        let Some(size) = int("Size") else { continue };
        let sizes = Sizes {
            kind: match keys.get("Type").copied() {
                Some("Fixed") => Kind::Fixed,
                Some("Scalable") => Kind::Scalable,
                _ => Kind::Threshold,
            },
            size,
            min: int("MinSize").unwrap_or(size),
            max: int("MaxSize").unwrap_or(size),
            threshold: int("Threshold").unwrap_or(2),
            scale: int("Scale").unwrap_or(1),
        };
        match groups.iter_mut().find(|(s, _)| *s == sizes) {
            Some((_, dirs)) => dirs.push(dir),
            None => groups.push((sizes, vec![dir])),
        }
    }
    Index { inherits: list("Inherits"), groups }
}

/// Where icon themes are, the user's first.
fn bases() -> Vec<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    let data = std::env::var_os("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from);
    let dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(data.join("icons"))
        .chain(std::iter::once(home.join(".icons")))
        .chain(std::env::split_paths(&dirs).map(|d| d.join("icons")))
        .collect()
}

/// A theme with the ones it inherits from, in the order GTK asks them.
pub struct Theme {
    bases: Vec<PathBuf>,
    themes: Vec<(String, Index)>,
}

impl Theme {
    pub fn load(name: &str) -> Self {
        Self::load_from(name, bases())
    }

    fn load_from(name: &str, bases: Vec<PathBuf>) -> Self {
        let mut theme = Self { bases, themes: Vec::new() };
        theme.insert(name);
        theme.insert("Adwaita");
        theme.insert("hicolor");
        theme
    }

    /// `insert_theme`: the theme, then each parent with its own parents.
    fn insert(&mut self, name: &str) {
        if self.themes.iter().any(|(n, _)| n == name) {
            return;
        }
        let Some(index) =
            self.bases.iter().find_map(|b| std::fs::read_to_string(b.join(name).join("index.theme")).ok())
        else {
            return;
        };
        let index = parse(&index);
        let parents = index.inherits.clone();
        self.themes.push((name.to_string(), index));
        parents.iter().for_each(|p| self.insert(p));
    }

    /// The file GTK draws for the first of `names` a theme has.
    pub fn find(&self, names: &[&str], size: u16, scale: u16) -> Option<PathBuf> {
        let (size, scale) = (i32::from(size), i32::from(scale));
        self.themes
            .iter()
            .find_map(|(theme, index)| names.iter().find_map(|name| self.find_in(theme, index, name, size, scale)))
    }

    fn find_in(&self, theme: &str, index: &Index, name: &str, size: i32, scale: i32) -> Option<PathBuf> {
        let mut best: Option<(&Sizes, PathBuf)> = None;
        for (sizes, dirs) in &index.groups {
            if best.as_ref().is_some_and(|(b, _)| !sizes.beats(b, size, scale)) {
                continue;
            }
            let file = dirs
                .iter()
                .flat_map(|dir| self.bases.iter().map(move |b| b.join(theme).join(dir)))
                .find_map(|dir| icon_in(&dir, name));
            if let Some(file) = file {
                best = Some((sizes, file));
            }
        }
        best.map(|(_, file)| file)
    }
}

fn icon_in(dir: &Path, name: &str) -> Option<PathBuf> {
    ["png", "svg"].iter().map(|ext| dir.join(format!("{name}.{ext}"))).find(|f| f.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A theme on disk, its directories given with their keys, each with the
    /// icons listed.
    fn theme(test: &str, dirs: &[(&str, &str, &[&str])]) -> Theme {
        let base = std::env::temp_dir().join(format!("lume-files-icons-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let names: Vec<&str> = dirs.iter().map(|d| d.0).collect();
        let mut index = format!("[Icon Theme]\nName=T\nDirectories={}\n", names.join(","));
        for (dir, keys, icons) in dirs {
            index += &format!("\n[{dir}]\n{}\n", keys.replace(' ', "\n"));
            std::fs::create_dir_all(base.join("T").join(dir)).unwrap();
            for icon in *icons {
                std::fs::write(base.join("T").join(dir).join(icon), "").unwrap();
            }
        }
        std::fs::write(base.join("T/index.theme"), index).unwrap();
        Theme::load_from("T", vec![base])
    }

    fn dir_of(t: &Theme, name: &str, size: u16, scale: u16) -> String {
        let file = t.find(&[name], size, scale).unwrap();
        let dir = file.parent().unwrap().strip_prefix(t.bases[0].join("T")).unwrap();
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn folders_by_size_and_scale() {
        let f: &[&str] = &["folder.png"];
        let t = theme(
            "folders",
            &[
                ("24", "Size=24 Type=Fixed", f),
                ("24@2x", "Size=24 Scale=2 Type=Fixed", f),
                ("32", "Size=32 Type=Fixed", f),
                ("32@2x", "Size=32 Scale=2 Type=Fixed", f),
                ("48", "Size=48 Type=Fixed", f),
                ("48@2x", "Size=48 Scale=2 Type=Fixed", f),
                ("256", "Size=256 MinSize=64 MaxSize=256 Type=Scalable", f),
            ],
        );
        assert_eq!(dir_of(&t, "folder", 48, 1), "48");
        assert_eq!(dir_of(&t, "folder", 48, 2), "48@2x");
        assert_eq!(dir_of(&t, "folder", 32, 1), "32");
        assert_eq!(dir_of(&t, "folder", 32, 2), "32@2x");
        assert_eq!(dir_of(&t, "folder", 96, 1), "256");
        let _ = std::fs::remove_dir_all(&t.bases[0]);
    }

    /// WhiteSur has `application-pdf` among its apps and its file types, both
    /// scalable: the last one wins.
    #[test]
    fn a_tie_goes_to_the_last_directory() {
        let pdf: &[&str] = &["application-pdf.svg"];
        let t = theme(
            "tie",
            &[
                ("apps/scalable", "Size=64 MinSize=16 MaxSize=512 Type=Scalable", pdf),
                ("mimes/16", "Size=16 Type=Fixed", pdf),
                ("mimes/scalable", "Size=64 MinSize=24 MaxSize=512 Type=Scalable", pdf),
            ],
        );
        assert_eq!(dir_of(&t, "application-pdf", 48, 1), "mimes/scalable");
        assert_eq!(dir_of(&t, "application-pdf", 16, 1), "mimes/16");
        assert!(t.find(&["missing"], 48, 1).is_none());
        let _ = std::fs::remove_dir_all(&t.bases[0]);
    }
}
