use anyhow::Result;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;

const REPO: &str = "pszymkowiak/enigma";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Determine the release target triple and archive extension for the current platform.
pub fn current_target_asset() -> Result<(&'static str, &'static str)> {
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => ("x86_64-unknown-linux-gnu", "tar.gz"),
        ("linux", "aarch64") => ("aarch64-unknown-linux-gnu", "tar.gz"),
        ("macos", "x86_64") => ("x86_64-apple-darwin", "tar.gz"),
        ("macos", "aarch64") => ("aarch64-apple-darwin", "tar.gz"),
        ("windows", "x86_64") => ("x86_64-pc-windows-msvc", "zip"),
        (os, arch) => anyhow::bail!("Unsupported platform for self-update: {os}/{arch}"),
    };
    Ok(target)
}

/// Extract the expected SHA-256 hex digest for `asset_name` from a `checksums.txt` body.
pub fn parse_expected_sha256(checksums: &str, asset_name: &str) -> Result<String> {
    for line in checksums.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        let normalized_name = name.trim_start_matches('*');
        if normalized_name == asset_name && hash.len() == 64 {
            return Ok(hash.to_ascii_lowercase());
        }
    }
    anyhow::bail!("Checksum for '{asset_name}' not found in checksums.txt")
}

/// Compute lowercase hex SHA-256 of a file.
pub fn file_sha256(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    Ok(hex::encode(digest))
}

/// Atomically replace `target` with `new_bin`, keeping a `.bak` copy for rollback on failure.
pub fn atomic_replace(target: &Path, new_bin: &Path) -> Result<()> {
    let backup = target.with_extension("bak");
    if backup.exists() {
        let _ = std::fs::remove_file(&backup);
    }

    if target.exists() {
        std::fs::rename(target, &backup)?;
    }

    if let Err(err) = std::fs::copy(new_bin, target) {
        // Roll back previous binary immediately
        if backup.exists() {
            let _ = std::fs::rename(&backup, target);
        }
        return Err(err.into());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(target, perms)?;
    }

    let _ = std::fs::remove_file(&backup);
    Ok(())
}

fn fetch_latest_tag() -> Result<String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let output = Command::new("curl")
        .args(["-fsSL", "-H", "Accept: application/vnd.github+json", &url])
        .output()
        .map_err(|e| anyhow::anyhow!("Failed to run curl (required for update check): {e}"))?;
    if !output.status.success() {
        anyhow::bail!(
            "Failed to query latest release: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let tag = json["tag_name"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing tag_name in GitHub release response"))?;
    Ok(tag.to_string())
}

fn download_file(url: &str, dest: &Path) -> Result<()> {
    let output = Command::new("curl")
        .args(["-fsSL", "-o", &dest.display().to_string(), url])
        .output()
        .map_err(|e| anyhow::anyhow!("Failed to run curl: {e}"))?;
    if !output.status.success() {
        anyhow::bail!(
            "Download failed for {url}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

pub async fn run(check_only: bool, version: Option<&str>) -> Result<()> {
    let (target, ext) = current_target_asset()?;
    let tag = match version {
        Some(v) => {
            if v.starts_with('v') {
                v.to_string()
            } else {
                format!("v{v}")
            }
        }
        None => fetch_latest_tag()?,
    };

    let remote_ver = tag.trim_start_matches('v');
    println!("Current version: v{CURRENT_VERSION}");
    println!("Target release:  {tag} ({target})");

    if remote_ver == CURRENT_VERSION {
        println!("Already up to date.");
        return Ok(());
    }

    if check_only {
        println!("Update available: v{CURRENT_VERSION} -> {tag}");
        println!("Run `enigma update` to install.");
        return Ok(());
    }

    let asset_name = format!("enigma-{target}.{ext}");
    let base_url = format!("https://github.com/{REPO}/releases/download/{tag}");

    let tmp_dir = std::env::temp_dir().join(format!("enigma-update-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&tmp_dir)?;

    let archive_path = tmp_dir.join(&asset_name);
    let checksums_path = tmp_dir.join("checksums.txt");

    println!("Downloading {asset_name}...");
    download_file(&format!("{base_url}/{asset_name}"), &archive_path)?;
    download_file(&format!("{base_url}/checksums.txt"), &checksums_path)?;

    let checksums_txt = std::fs::read_to_string(&checksums_path)?;
    let expected = parse_expected_sha256(&checksums_txt, &asset_name)?;
    let actual = file_sha256(&archive_path)?;
    if expected != actual {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        anyhow::bail!(
            "SHA-256 verification FAILED for {asset_name}!\n  expected: {expected}\n  actual:   {actual}"
        );
    }
    println!("SHA-256 verified: {actual}");

    let extract_dir = tmp_dir.join("extract");
    std::fs::create_dir_all(&extract_dir)?;

    if ext == "tar.gz" {
        let status = Command::new("tar")
            .args([
                "-xzf",
                &archive_path.display().to_string(),
                "-C",
                &extract_dir.display().to_string(),
            ])
            .status()?;
        if !status.success() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            anyhow::bail!("Failed to extract {asset_name}");
        }
    } else {
        #[cfg(windows)]
        {
            let status = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                        archive_path.display(),
                        extract_dir.display()
                    ),
                ])
                .status()?;
            if !status.success() {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                anyhow::bail!("Failed to extract {asset_name}");
            }
        }
        #[cfg(not(windows))]
        {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            anyhow::bail!("Unexpected zip archive on non-Windows platform");
        }
    }

    let bin_name = if cfg!(windows) {
        "enigma.exe"
    } else {
        "enigma"
    };
    let current_exe = std::env::current_exe()?;
    let new_bin = extract_dir.join(bin_name);
    if !new_bin.exists() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        anyhow::bail!("Extracted archive does not contain {bin_name}");
    }

    atomic_replace(&current_exe, &new_bin)?;
    let _ = std::fs::remove_dir_all(&tmp_dir);

    println!("Successfully updated enigma to {tag}!");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_checksum_line() {
        let sample = "\
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  enigma-x86_64-unknown-linux-gnu.tar.gz
fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210 *enigma-x86_64-pc-windows-msvc.zip
";
        assert_eq!(
            parse_expected_sha256(sample, "enigma-x86_64-unknown-linux-gnu.tar.gz").unwrap(),
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        );
        assert_eq!(
            parse_expected_sha256(sample, "enigma-x86_64-pc-windows-msvc.zip").unwrap(),
            "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
        );
        assert!(parse_expected_sha256(sample, "missing.tar.gz").is_err());
    }
}
