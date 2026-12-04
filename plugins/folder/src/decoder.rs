use std::{fs, path::Path};

use anyhow::Result;
use glimpse_core::{
    CancelToken, Decoder, DirectoryEntry, FileProbe, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes, priority,
};

const MAX_LISTED_ENTRIES: usize = 200;
const MAX_SUBDIR_COUNT_SCAN: usize = 10_000;

/// Counts direct child directories and files inside `dir` using `DirEntry::file_type()`
/// (avoids extra per-entry `stat()` syscalls on Windows/macOS/Linux).
fn count_direct_children(dir: &Path, cancel: &CancelToken) -> (Option<u64>, Option<u64>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return (None, None);
    };
    let mut dirs = 0u64;
    let mut files = 0u64;
    for item in read_dir.take(MAX_SUBDIR_COUNT_SCAN) {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(child) = item else {
            continue;
        };
        let is_dir = child
            .file_type()
            .map(|ft| ft.is_dir())
            .unwrap_or_else(|_| child.metadata().is_ok_and(|m| m.is_dir()));
        if is_dir {
            dirs += 1;
        } else {
            files += 1;
        }
    }
    (Some(dirs), Some(files))
}

pub struct FolderDecoder;

impl Decoder for FolderDecoder {
    fn id(&self) -> &'static str {
        "dev.glimpse.folder"
    }

    fn priority(&self) -> i32 {
        priority::FOLDER
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        probe.is_dir
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        let mut entries = Vec::new();
        let mut file_count = 0u64;
        let mut dir_count = 0u64;
        let mut total_bytes = 0u64;
        let mut truncated = false;

        for entry in fs::read_dir(&probe.path)? {
            if cancel.is_cancelled() {
                anyhow::bail!("folder scan cancelled");
            }
            let entry = entry?;
            let meta = entry.metadata().ok();
            let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
            let size = if is_dir {
                0
            } else {
                meta.as_ref().map_or(0, |m| m.len())
            };

            if is_dir {
                dir_count += 1;
            } else {
                file_count += 1;
                total_bytes = total_bytes.saturating_add(size);
            }

            if entries.len() < MAX_LISTED_ENTRIES {
                let (child_dirs, child_files) = if is_dir {
                    count_direct_children(&entry.path(), cancel)
                } else {
                    (None, None)
                };
                let modified_epoch = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs());
                entries.push(DirectoryEntry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    is_dir,
                    size,
                    child_dirs,
                    child_files,
                    modified_epoch,
                });
            } else {
                truncated = true;
            }
        }

        // Directories first, then alphabetical case-insensitive.
        entries.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        });

        let subtitle = Some(format!(
            "{dir_count} folders · {file_count} files · {}",
            format_bytes(total_bytes)
        ));

        let properties = vec![
            PropertyItem::new("Type", "Folder"),
            PropertyItem::new("Folders", dir_count.to_string()),
            PropertyItem::new("Files", file_count.to_string()),
            PropertyItem::new("Direct Size", format_bytes(total_bytes)),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Folder {
                file_count,
                dir_count,
                total_bytes,
                entries,
                truncated,
            },
            properties,
            actions: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_empty_folders_and_subfolder_direct_child_counts() {
        let root = std::env::temp_dir().join(format!("glimpse-folder-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let empty_sub = root.join("empty-sub");
        let populated_sub = root.join("populated");
        let nested_sub = populated_sub.join("nested");
        fs::create_dir_all(&empty_sub).unwrap();
        fs::create_dir_all(&nested_sub).unwrap();
        fs::write(populated_sub.join("a.txt"), b"hello").unwrap();
        fs::write(populated_sub.join("b.json"), b"{}").unwrap();
        fs::write(root.join("readme.md"), b"# hi").unwrap();

        let probe = FileProbe::from_path(&root).unwrap();
        let doc = FolderDecoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Folder {
                dir_count,
                file_count,
                entries,
                ..
            } => {
                assert_eq!(dir_count, 2);
                assert_eq!(file_count, 1);
                assert_eq!(entries.len(), 3);
                assert!(entries.iter().all(|e| e.modified_epoch.is_some()));
                assert_eq!(entries[0].name, "empty-sub");
                assert_eq!(entries[0].child_dirs, Some(0));
                assert_eq!(entries[0].child_files, Some(0));
                assert_eq!(entries[1].name, "populated");
                assert_eq!(entries[1].child_dirs, Some(1));
                assert_eq!(entries[1].child_files, Some(2));
                assert_eq!(entries[2].name, "readme.md");
                assert_eq!(entries[2].child_dirs, None);
                assert_eq!(entries[2].child_files, None);
            }
            other => panic!("expected Folder body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&root);
    }
}
