use std::collections::HashSet;
use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::now;
use crate::profile::Profile;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub profiles: Vec<Profile>,
    pub selected: usize,
    pub restore: bool,
    /// The profile that is set on Discord, so it can be restored on launch.
    pub active: Option<u64>,
}

impl Default for Store {
    fn default() -> Self {
        let first =
            Profile { id: now() as u64, title: "My first profile".into(), ..Default::default() };
        Self { profiles: vec![first], selected: 0, restore: true, active: None }
    }
}

impl Store {
    /// Also returns a notice if the file was damaged and was moved aside.
    /// Fails if saving later would destroy a file that could not be read or moved.
    pub fn load(path: &Path) -> io::Result<(Self, Option<String>)> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
            Err(e) => return Err(e),
        };
        let Ok(mut store) = serde_json::from_slice::<Self>(&bytes) else {
            let name = format!("profiles-damaged-{}.json", now());
            std::fs::rename(path, path.with_file_name(&name))?;
            let notice =
                format!("Your saved profiles were damaged, the old file is kept as {name}");
            return Ok((Self::default(), Some(notice)));
        };
        if store.profiles.is_empty() {
            store.profiles = Self::default().profiles;
        }
        store.selected = store.selected.min(store.profiles.len() - 1);
        // Everything tells profiles apart by ID, which a file edited by hand may repeat.
        let mut seen = HashSet::new();
        for profile in &mut store.profiles {
            while !seen.insert(profile.id) {
                profile.id = profile.id.wrapping_add(1);
            }
        }
        Ok((store, None))
    }

    /// Writes a new file first, so a crash or a full disk cannot damage the old one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let new = path.with_extension("json.new");
        let mut file = std::fs::File::create(&new)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&new, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("presence-manager-test-{name}-{}", now()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn saves_and_loads() {
        let folder = folder("save");
        let path = folder.join("profiles.json");
        assert!(Store::load(&path).unwrap().1.is_none());
        let mut store = Store::default();
        store.profiles[0].details = "Größe 🎵 \"quoted\"".into();
        store.active = Some(store.profiles[0].id);
        store.save(&path).unwrap();
        store.save(&path).unwrap();
        assert_eq!(Store::load(&path).unwrap(), (store, None));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn damaged_file_is_kept() {
        let folder = folder("damaged");
        let path = folder.join("profiles.json");
        for damaged in [&b"{ \"profiles\": [{"[..], b"", b"\xff\xfe\x00", b"[]x"] {
            std::fs::write(&path, damaged).unwrap();
            let (store, notice) = Store::load(&path).unwrap();
            assert_eq!(store.profiles.len(), 1);
            let notice = notice.unwrap();
            let kept = folder.join(notice.rsplit(' ').next().unwrap());
            assert_eq!(std::fs::read(kept).unwrap(), damaged);
            assert!(Store::load(&path).unwrap().1.is_none());
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn odd_files_are_repaired() {
        let folder = folder("odd");
        let path = folder.join("profiles.json");
        std::fs::write(&path, r#"{ "profiles": [], "selected": 9 }"#).unwrap();
        let (store, _) = Store::load(&path).unwrap();
        assert_eq!((store.profiles.len(), store.selected), (1, 0));
        std::fs::write(&path, r#"{ "profiles": [{"id":1},{"id":1},{"id":2},{}], "selected": 9 }"#)
            .unwrap();
        let (store, _) = Store::load(&path).unwrap();
        let ids: HashSet<u64> = store.profiles.iter().map(|p| p.id).collect();
        assert_eq!((ids.len(), store.selected), (4, 3));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn unreadable_file_is_an_error() {
        // A folder in place of the file cannot be read, like a file without permission.
        let folder = folder("unreadable");
        let path = folder.join("profiles.json");
        std::fs::create_dir(&path).unwrap();
        assert!(Store::load(&path).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
