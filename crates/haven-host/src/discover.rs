//! Finding plugins: `plugin.toml` manifests in plugin directories.

use std::fs;
use std::path::{Path, PathBuf};

use haven_protocol::{Manifest, PROTOCOL_VERSION, PluginKind};

/// A manifest that was read and accepted.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredPlugin {
    pub manifest: Manifest,
    /// Directory holding `plugin.toml`.
    pub dir: PathBuf,
}

/// A directory that holds a manifest which could not be used (the reason is shown to the user).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryIssue {
    pub dir: PathBuf,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Discovery {
    pub plugins: Vec<DiscoveredPlugin>,
    pub issues: Vec<DiscoveryIssue>,
}

/// Name of the manifest file.
pub const MANIFEST_FILE: &str = "plugin.toml";

/// Reads and checks one manifest file.
pub fn load_manifest(path: &Path) -> Result<Manifest, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let manifest: Manifest = toml::from_str(&text).map_err(|e| format!("{e}"))?;
    check(&manifest)?;
    Ok(manifest)
}

fn check(m: &Manifest) -> Result<(), String> {
    let id_ok = !m.id.is_empty()
        && m.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !id_ok {
        return Err(format!("invalid plugin id {:?} (use a-z, 0-9, - and _)", m.id));
    }
    if m.protocol_version != PROTOCOL_VERSION {
        return Err(format!(
            "plugin speaks protocol {}, this build speaks {PROTOCOL_VERSION}",
            m.protocol_version
        ));
    }
    if m.kind == PluginKind::Rpc
        && m.rpc.as_ref().and_then(|r| r.resolve(crate::os::OS_NAME)).is_none()
    {
        return Err(format!("rpc plugin without an executable for {}", crate::os::OS_NAME));
    }
    Ok(())
}

/// Scans the plugin directories, in priority order (user directory first). Every immediate
/// subdirectory holding a `plugin.toml` is a plugin; the first directory that provides an id
/// wins. Missing directories are skipped silently.
pub fn discover(dirs: &[PathBuf]) -> Discovery {
    let mut out = Discovery::default();
    for root in dirs {
        let Ok(entries) = fs::read_dir(root) else { continue };
        let mut subdirs: Vec<PathBuf> =
            entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        subdirs.sort();
        for dir in subdirs {
            let file = dir.join(MANIFEST_FILE);
            if !file.is_file() {
                continue;
            }
            match load_manifest(&file) {
                Ok(manifest) => {
                    if out.plugins.iter().any(|p| p.manifest.id == manifest.id) {
                        out.issues.push(DiscoveryIssue {
                            dir,
                            message: format!("id `{}` is already provided by an earlier directory", manifest.id),
                        });
                    } else {
                        out.plugins.push(DiscoveredPlugin { manifest, dir });
                    }
                }
                Err(message) => out.issues.push(DiscoveryIssue { dir, message }),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) {
        let d = dir.join(name);
        fs::create_dir_all(&d).expect("mkdir");
        fs::write(d.join(MANIFEST_FILE), text).expect("write");
    }

    const DECL: &str = "name='A'\nversion='1'\nprotocol_version=0\nkind='declarative'\n";

    #[test]
    fn finds_plugins_and_reports_bad_ones() {
        let t = tempfile::tempdir().expect("tmp");
        write(t.path(), "a", &format!("id='a'\n{DECL}"));
        write(t.path(), "bad", "this is not toml");
        write(t.path(), "old", &format!("id='old'\n{DECL}").replace("protocol_version=0", "protocol_version=9"));
        write(t.path(), "rpc", &format!("id='rpc'\n{DECL}").replace("declarative", "rpc"));
        let d = discover(&[t.path().to_path_buf(), t.path().join("missing")]);
        assert_eq!(d.plugins.len(), 1);
        assert_eq!(d.plugins[0].manifest.id, "a");
        assert_eq!(d.issues.len(), 3, "{:?}", d.issues);
    }

    #[test]
    fn earlier_directory_wins() {
        let user = tempfile::tempdir().expect("tmp");
        let system = tempfile::tempdir().expect("tmp");
        write(user.path(), "x", &format!("id='x'\n{DECL}"));
        write(system.path(), "x2", &format!("id='x'\n{DECL}"));
        let d = discover(&[user.path().to_path_buf(), system.path().to_path_buf()]);
        assert_eq!(d.plugins.len(), 1);
        assert!(d.plugins[0].dir.starts_with(user.path()));
        assert_eq!(d.issues.len(), 1);
    }
}
