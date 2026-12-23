//! Collect licenses from the locked crate sources without publishing local paths.
use crate::Result;
use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for p in [root.to_owned(), root.join("assets")] {
        if !p.is_dir() {
            continue;
        }
        for f in fs::read_dir(p)? {
            let f = f?;
            let name = f.file_name().to_string_lossy().to_ascii_lowercase();
            if f.file_type()?.is_file()
                && (name.contains("license")
                    || name.starts_with("licence")
                    || name.starts_with("copying")
                    || name.starts_with("notice")
                    || name.starts_with("copyright"))
            {
                found.push(f.path());
            }
        }
    }
    found.sort();
    Ok(found)
}

pub fn write(target: &Path) -> Result {
    let metadata = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version=1"])
        .output()?;
    if !metadata.status.success() {
        return Err("cargo metadata failed while collecting licenses".into());
    }
    let parsed: serde_json::Value = serde_json::from_slice(&metadata.stdout)?;
    let packages = parsed["packages"]
        .as_array()
        .ok_or("invalid cargo metadata")?;
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut out = String::from(
        "Merge Lab third-party licenses\n\nResolved packages, including development and target-specific dependencies.\nSee also LICENSE, NOTICE and the Liberation fonts license in assets/fonts/OFL.txt.\n\n",
    );
    for package in packages.iter().filter(|p| !p["source"].is_null()) {
        let name = package["name"].as_str().ok_or("package name missing")?;
        let version = package["version"]
            .as_str()
            .ok_or("package version missing")?;
        let license = package["license"]
            .as_str()
            .ok_or("package license missing")?;
        let root = Path::new(
            package["manifest_path"]
                .as_str()
                .ok_or("manifest path missing")?,
        )
        .parent()
        .ok_or("crate path missing")?;
        let id = format!("{name} {version}");
        writeln!(out, "{id}   {license}")?;
        let mut license_files = files(root)?;
        if license_files.is_empty() {
            match name {
                // alloc-stdlib is a second package in Dropbox's alloc-no-stdlib repository.
                "alloc-stdlib" => {
                    let sibling = packages
                        .iter()
                        .find(|p| p["name"] == "alloc-no-stdlib")
                        .and_then(|p| p["manifest_path"].as_str())
                        .ok_or("alloc-no-stdlib missing")?;
                    license_files.push(Path::new(sibling).with_file_name("LICENSE"));
                }
                // Elect Apache-2.0 for these dual-licensed packages whose
                // crates do not include a separate copy of the license.
                "wasm-encoder" | "wasmparser" | "r-efi" if license.contains("Apache-2.0") => {
                    license_files.push("LICENSE".into())
                }
                _ => return Err(format!("Review missing license text for {id}").into()),
            }
        }
        for path in license_files {
            let text = fs::read_to_string(&path)?.replace("\r\n", "\n");
            if text.trim().is_empty() {
                return Err(format!("Empty license for {id}").into());
            }
            grouped.entry(text).or_default().push(id.clone());
        }
    }
    for (content, mut packages) in grouped {
        packages.sort();
        packages.dedup();
        writeln!(
            out,
            "\n{}\n{}\n\n{content}",
            "=".repeat(72),
            packages.join(", ")
        )?;
    }
    fs::create_dir_all(target)?;
    fs::write(target.join("THIRD-PARTY-NOTICES.txt"), out)?;
    Ok(())
}
