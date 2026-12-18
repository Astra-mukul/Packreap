use std::path::Path;

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};

/// A compiled set of path globs that can match either a relative path or a
/// single file/directory name. Compile once per scan, not per entry.
pub struct GlobMatcher {
    set: GlobSet,
}

impl GlobMatcher {
    pub fn new(patterns: &[String]) -> Result<Option<Self>> {
        if patterns.is_empty() {
            return Ok(None);
        }

        let mut builder = GlobSetBuilder::new();
        for pattern in patterns {
            let normalized = pattern.replace('\\', "/");
            let glob = Glob::new(&normalized)
                .with_context(|| format!("invalid glob pattern `{pattern}`"))?;
            builder.add(glob);
        }
        let set = builder.build().context("building glob matcher")?;
        Ok(Some(Self { set }))
    }

    pub fn is_match(&self, rel_path: &str, name: &str) -> bool {
        self.set.is_match(rel_path) || self.set.is_match(name)
    }
}

/// Convert a path relative to `root` into a forward-slash path for matching.
pub fn relative_slash_path(path: &Path, root: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let text = rel.to_string_lossy();
    if text.contains('\\') {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}
