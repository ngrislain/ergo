use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, DirBuilder},
    path::{Path, PathBuf},
};

const WORKSPACE_FILE: &str = "construction.ergo.json";

fn user_root(variable: &str, fallback: &str) -> Result<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::home_dir()
                .filter(|home| home.is_absolute())
                .map(|home| home.join(fallback))
        })
        .with_context(|| format!("Set {variable} or HOME to an absolute user directory"))
}

fn key(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn workspace(path: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = path {
        return Ok(path);
    }
    let project = fs::canonicalize(env::current_dir()?).context("Resolve the project directory")?;
    Ok(user_root("XDG_STATE_HOME", ".local/state")?
        .join("ergo/mcp/workspaces")
        .join(key(project.as_os_str().as_encoded_bytes()))
        .join(WORKSPACE_FILE))
}

pub fn assets(origin: &str) -> Result<PathBuf> {
    if let Some(path) = env::var_os("ERGO_MCP_ASSET_DIR") {
        return Ok(path.into());
    }
    // The offline library pointer belongs to the origin, not to the project.
    let origin = reqwest::Url::parse(origin).context("Invalid part library origin")?;
    Ok(user_root("XDG_CACHE_HOME", ".cache")?
        .join("ergo/mcp/assets")
        .join(key(origin.origin().ascii_serialization().as_bytes())))
}

pub fn create_private_dir(path: &Path) -> Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .with_context(|| format!("Create Ergo MCP directory {}", path.display()))
}
