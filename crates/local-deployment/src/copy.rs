use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::anyhow;
use globwalk::GlobWalkerBuilder;
use services::services::container::ContainerError;

/// Normalize pattern for cross-platform glob matching (convert backslashes to forward slashes)
fn normalize_pattern(pattern: &str) -> String {
    pattern.replace('\\', "/")
}

/// Copy project files from source to target directory based on glob patterns.
/// Skips files that already exist at the target.
pub(crate) fn copy_project_files_impl(
    source_dir: &Path,
    target_dir: &Path,
    copy_files: &str,
) -> Result<(), ContainerError> {
    let patterns: Vec<&str> = copy_files
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();

    // Track files to avoid duplicates
    let mut seen = HashSet::new();

    for pattern in patterns {
        let pattern = normalize_pattern(pattern);
        let pattern_path = source_dir.join(&pattern);

        if pattern_path.is_file() {
            if let Err(e) = copy_single_file(&pattern_path, source_dir, target_dir, &mut seen) {
                tracing::warn!(
                    "Failed to copy file {} (from {}): {}",
                    pattern,
                    pattern_path.display(),
                    e
                );
            }
            continue;
        }

        let glob_pattern = if pattern_path.is_dir() {
            // For directories, append /** to match all contents recursively
            format!("{pattern}/**")
        } else {
            pattern.clone()
        };

        let walker = match GlobWalkerBuilder::from_patterns(source_dir, &[&glob_pattern])
            .file_type(globwalk::FileType::FILE)
            .build()
        {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!("Invalid glob pattern '{glob_pattern}': {e}");
                continue;
            }
        };

        for entry in walker.flatten() {
            if let Err(e) = copy_single_file(entry.path(), source_dir, target_dir, &mut seen) {
                tracing::warn!("Failed to copy file {:?}: {e}", entry.path());
            }
        }
    }

    Ok(())
}

fn copy_single_file(
    source_file: &Path,
    source_root: &Path,
    target_root: &Path,
    seen: &mut HashSet<PathBuf>,
) -> Result<bool, ContainerError> {
    let canonical_source = source_root.canonicalize()?;
    let canonical_file = source_file.canonicalize()?;
    // Validate path is within source_dir
    if !canonical_file.starts_with(canonical_source) {
        return Err(ContainerError::Other(anyhow!(
            "File {source_file:?} is outside project directory"
        )));
    }

    if !seen.insert(canonical_file.clone()) {
        return Ok(false);
    }

    let relative_path = source_file.strip_prefix(source_root).map_err(|e| {
        ContainerError::Other(anyhow!(
            "Failed to get relative path for {source_file:?}: {e}"
        ))
    })?;

    let target_file = target_root.join(relative_path);

    if target_file.exists() {
        return Ok(false);
    }

    if let Some(parent) = target_file.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent)?;
    }
    // Keep the direct path for small config files. Large, untracked assets
    // can exhaust the workspace setup timeout when copied byte by byte.
    const CLONE_THRESHOLD: u64 = 1024 * 1024;
    if canonical_file.metadata()?.len() >= CLONE_THRESHOLD {
        return Ok(clone_asset(&canonical_file, &target_file)?);
    }
    fs::copy(source_file, &target_file)?;

    Ok(true)
}

fn clone_asset(source: &Path, target: &Path) -> std::io::Result<bool> {
    // clone_file replaces its destination, so stage on the same filesystem
    // and publish without clobbering a file created during workspace setup.
    let staging = tempfile::tempdir_in(target.parent().unwrap_or(Path::new(".")))?;
    let staged = tempfile::TempPath::try_from_path(staging.path().join("asset"))?;
    throng_engine::fastcopy::clone_file(source, &staged)?;
    match staged.persist_noclobber(target) {
        Ok(()) => Ok(true),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e.error),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    #[test]
    fn test_copy_project_files_mixed_patterns() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        fs::write(source_dir.path().join(".env"), "secret").unwrap();
        fs::write(source_dir.path().join("config.json"), "{}").unwrap();

        let src_dir = source_dir.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        fs::write(src_dir.join("main.rs"), "code").unwrap();
        fs::write(src_dir.join("lib.rs"), "lib").unwrap();

        let config_dir = source_dir.path().join("config");
        fs::create_dir(&config_dir).unwrap();
        fs::write(config_dir.join("app.toml"), "config").unwrap();

        copy_project_files_impl(
            source_dir.path(),
            target_dir.path(),
            ".env, *.json, src, config",
        )
        .unwrap();

        assert!(target_dir.path().join(".env").exists());
        assert!(target_dir.path().join("config.json").exists());
        assert!(target_dir.path().join("src/main.rs").exists());
        assert!(target_dir.path().join("src/lib.rs").exists());
        assert!(target_dir.path().join("config/app.toml").exists());
    }

    #[test]
    fn test_copy_project_files_nonexistent_pattern_ok() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        let result =
            copy_project_files_impl(source_dir.path(), target_dir.path(), "nonexistent.txt");

        assert!(result.is_ok());
        assert!(!target_dir.path().join("nonexistent.txt").exists());
    }

    #[test]
    fn test_copy_project_files_empty_pattern_ok() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        let result = copy_project_files_impl(source_dir.path(), target_dir.path(), "");

        assert!(result.is_ok());
        assert_eq!(fs::read_dir(target_dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn test_copy_project_files_whitespace_handling() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        fs::write(source_dir.path().join("test.txt"), "content").unwrap();

        copy_project_files_impl(source_dir.path(), target_dir.path(), "  test.txt  ,  ").unwrap();

        assert!(target_dir.path().join("test.txt").exists());
    }

    #[test]
    fn test_copy_project_files_nested_directory() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        let config_dir = source_dir.path().join("config");
        fs::create_dir(&config_dir).unwrap();
        fs::write(config_dir.join("app.json"), "{}").unwrap();

        let nested_dir = config_dir.join("nested");
        fs::create_dir(&nested_dir).unwrap();
        fs::write(nested_dir.join("deep.txt"), "deep").unwrap();

        copy_project_files_impl(source_dir.path(), target_dir.path(), "config").unwrap();

        assert!(target_dir.path().join("config/app.json").exists());
        assert!(target_dir.path().join("config/nested/deep.txt").exists());
    }

    #[test]
    fn test_copy_project_files_outside_source_skips_without_copying() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        // Create file outside of source directory (one level up)
        let parent_dir = source_dir.path().parent().unwrap().to_path_buf();
        let outside_file = parent_dir.join("secret.txt");
        fs::write(&outside_file, "secret").unwrap();

        // Pattern referencing parent directory should resolve to outside_file and be rejected
        let result = copy_project_files_impl(source_dir.path(), target_dir.path(), "../secret.txt");

        assert!(result.is_ok());
        assert_eq!(fs::read_dir(target_dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn test_copy_project_files_recursive_glob_extension_filter() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        // Create nested directory structure with YAML files
        let config_dir = source_dir.path().join("config");
        fs::create_dir(&config_dir).unwrap();
        fs::write(config_dir.join("app.yml"), "app: config").unwrap();
        fs::write(config_dir.join("db.json"), "{}").unwrap();

        let nested_dir = config_dir.join("nested");
        fs::create_dir(&nested_dir).unwrap();
        fs::write(nested_dir.join("settings.yml"), "settings: value").unwrap();
        fs::write(nested_dir.join("other.txt"), "text").unwrap();

        let deep_dir = nested_dir.join("deep");
        fs::create_dir(&deep_dir).unwrap();
        fs::write(deep_dir.join("deep.yml"), "deep: config").unwrap();

        // Copy all YAML files recursively
        copy_project_files_impl(source_dir.path(), target_dir.path(), "config/**/*.yml").unwrap();

        // Verify only YAML files are copied
        assert!(target_dir.path().join("config/app.yml").exists());
        assert!(
            target_dir
                .path()
                .join("config/nested/settings.yml")
                .exists()
        );
        assert!(
            target_dir
                .path()
                .join("config/nested/deep/deep.yml")
                .exists()
        );

        // Verify non-YAML files are not copied
        assert!(!target_dir.path().join("config/db.json").exists());
        assert!(!target_dir.path().join("config/nested/other.txt").exists());
    }

    #[test]
    fn test_copy_project_files_duplicate_patterns_ok() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        // Create source files
        let src_dir = source_dir.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        fs::write(src_dir.join("lib.rs"), "lib code").unwrap();
        fs::write(src_dir.join("main.rs"), "main code").unwrap();

        // Copy with overlapping patterns: glob and specific file
        copy_project_files_impl(source_dir.path(), target_dir.path(), "src/*.rs, src/lib.rs")
            .unwrap();

        // Verify file exists once (deduplication works)
        let target_file = target_dir.path().join("src/lib.rs");
        assert!(target_file.exists());
        assert_eq!(fs::read_to_string(target_file).unwrap(), "lib code");

        // Verify other file from glob is also copied
        assert!(target_dir.path().join("src/main.rs").exists());
    }

    #[test]
    fn test_copy_project_files_single_file_path() {
        let source_dir = TempDir::new().unwrap();
        let target_dir = TempDir::new().unwrap();

        // Create source file
        let src_dir = source_dir.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        fs::write(src_dir.join("lib.rs"), "library code").unwrap();

        // Copy single file by exact path (exercises fast path)
        copy_project_files_impl(source_dir.path(), target_dir.path(), "src/lib.rs").unwrap();

        // Verify file is copied
        let target_file = target_dir.path().join("src/lib.rs");
        assert!(target_file.exists());
        assert_eq!(fs::read_to_string(target_file).unwrap(), "library code");
    }

    #[test]
    fn large_assets_are_independent_and_leave_no_staging_files() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let bytes = vec![42; 1024 * 1024];
        let original = src.path().join("fixture.bin");
        let copy = dst.path().join("fixture.bin");
        fs::write(&original, &bytes).unwrap();

        copy_project_files_impl(src.path(), dst.path(), "*.bin").unwrap();

        assert_eq!(fs::read(&copy).unwrap(), bytes);
        fs::write(&copy, "edited").unwrap();
        assert_eq!(fs::read(&original).unwrap(), bytes);
        assert_eq!(fs::read_dir(dst.path()).unwrap().count(), 1);
    }

    #[test]
    fn publishing_an_asset_preserves_an_existing_destination() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("original");
        let dst = dir.path().join("existing");
        fs::write(&src, "source").unwrap();
        fs::write(&dst, "keep me").unwrap();

        assert!(!clone_asset(&src, &dst).unwrap());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "keep me");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn test_symlink_loop_is_skipped() {
        use std::os::unix::fs::symlink;
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        let loop_dir = src.path().join("loop");
        std::fs::create_dir(&loop_dir).unwrap();
        symlink(".", loop_dir.join("self")).unwrap(); // loop/self -> loop

        copy_project_files_impl(src.path(), dst.path(), "loop").unwrap();

        assert_eq!(std::fs::read_dir(dst.path()).unwrap().count(), 0);
    }
}
