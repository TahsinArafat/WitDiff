//! Integration ownership is decided by the installer, never by a directory
//! name. Each record holds exactly the file the installer created, so manual,
//! pre-existing, and edited files survive. Keep this allowlist and record
//! format in step with integrations/install.sh and the standalone removers.

use std::{
    env,
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Path, PathBuf},
};

const RECORD_ROOT: &str = ".witdiff/integrations-v1";
const GLOBAL: &[(&str, &str)] = &[
    (".claude/skills/witdiff/SKILL.md", "claude-skill"),
    (".config/opencode/plugins/witdiff.ts", "opencode-plugin"),
    (".config/opencode/skills/witdiff/SKILL.md", "opencode-skill"),
];
const PROJECT: &[(&str, &str)] = &[
    (".claude/skills/witdiff/SKILL.md", "claude-skill"),
    (".opencode/plugins/witdiff.ts", "opencode-plugin"),
    (".opencode/skills/witdiff/SKILL.md", "opencode-skill"),
    (".cursor/rules/witdiff.mdc", "cursor-rule"),
];

pub(crate) fn uninstall(project: &Path, dry_run: bool, problems: &mut Vec<String>) -> usize {
    let home = env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .or_else(|| env::var_os("USERPROFILE").filter(|path| !path.is_empty()))
        .map(PathBuf::from);
    let mut removed = 0;
    if let Some(home) = home {
        removed += remove_scope(&home, "global", GLOBAL, dry_run, problems);
    }
    removed + remove_scope(project, "project", PROJECT, dry_run, problems)
}

fn remove_scope(
    root: &Path,
    kind: &str,
    installed: &[(&str, &str)],
    dry_run: bool,
    problems: &mut Vec<String>,
) -> usize {
    let root = match fs::canonicalize(root) {
        Ok(root) => root,
        Err(error) => {
            problems.push(format!("could not locate {}: {error}", root.display()));
            return 0;
        }
    };
    let mut removed = 0;
    for (relative, key) in installed {
        let path = root.join(relative);
        let record = root.join(RECORD_ROOT).join(kind).join(key);
        match removal_plan(&root, &path, &record) {
            Ok(None) => {}
            Ok(Some(Plan::Keep(reason))) => println!("  kept ({reason}) : {}", path.display()),
            Ok(Some(Plan::Remove)) if dry_run => {
                println!("  would remove     : {}", path.display());
                removed += 1;
            }
            Ok(Some(Plan::Remove)) => {
                if let Err(error) = fs::remove_file(&path) {
                    problems.push(format!("could not remove {}: {error}", path.display()));
                    continue;
                }
                removed += 1;
                println!("  removed          : {}", path.display());
                if let Err(error) = fs::remove_file(&record) {
                    problems.push(format!("could not remove {}: {error}", record.display()));
                }
                if relative.ends_with("/skills/witdiff/SKILL.md") {
                    // A non-empty skill directory may contain the user's files.
                    // Leave it, and never prune the shared agent directories.
                    let _ = fs::remove_dir(path.parent().expect("valid skill path"));
                }
            }
            Err(error) => problems.push(format!("could not inspect {}: {error}", path.display())),
        }
    }
    removed
}

enum Plan {
    Keep(&'static str),
    Remove,
}

fn removal_plan(root: &Path, path: &Path, record: &Path) -> io::Result<Option<Plan>> {
    let installed = match file_below(root, path)? {
        Entry::File(metadata) => metadata,
        Entry::Missing => return Ok(None),
        Entry::Other => return Ok(Some(Plan::Keep("not a plain file"))),
    };
    let original = match file_below(root, record)? {
        Entry::File(metadata) => metadata,
        _ => return Ok(Some(Plan::Keep("unrecorded"))),
    };
    if installed.len() == original.len() && same_bytes(path, record, original.len())? {
        Ok(Some(Plan::Remove))
    } else {
        Ok(Some(Plan::Keep("modified")))
    }
}

/// Compare in bounded space; a user may have replaced the installed file with
/// something large. No checksum tool, encoding conversion, or shell is needed.
fn same_bytes(path: &Path, record: &Path, mut remaining: u64) -> io::Result<bool> {
    let mut left = File::open(path)?;
    let mut right = File::open(record)?;
    let (mut a, mut b) = ([0; 4096], [0; 4096]);
    while remaining != 0 {
        let count = remaining.min(a.len() as u64) as usize;
        left.read_exact(&mut a[..count])?;
        right.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Ok(false);
        }
        remaining -= count as u64;
    }
    Ok(left.read(&mut a[..1])? == 0 && right.read(&mut b[..1])? == 0)
}

enum Entry {
    File(Metadata),
    Missing,
    Other,
}

/// Read each component below the selected scope without following symlinks or
/// Windows junctions. Configs linked elsewhere are deliberately left alone.
fn file_below(root: &Path, file: &Path) -> io::Result<Entry> {
    let relative = file.strip_prefix(root).expect("fixed path below scope");
    let mut current = root.to_owned();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        current.push(part);
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Entry::Missing),
            Err(error) => return Err(error),
        };
        if is_link(&metadata) {
            return Ok(Entry::Other);
        }
        if parts.peek().is_none() {
            return Ok(if metadata.is_file() {
                Entry::File(metadata)
            } else {
                Entry::Other
            });
        }
        if !metadata.is_dir() {
            return Ok(Entry::Other);
        }
    }
    Ok(Entry::Missing)
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT includes directory junctions.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}
