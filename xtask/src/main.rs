//! Local build entry point. Keep shell-specific setup out of the public commands.
mod notices;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const WEB_TARGET: &str = "wasm32-unknown-unknown";

fn cargo(args: &[&str]) -> Result {
    eprintln!("  cargo {}", args.join(" "));
    let status = Command::new(env!("CARGO")).args(args).status()?;
    if !status.success() {
        return Err(format!("cargo {} failed ({status})", args[0]).into());
    }
    Ok(())
}

fn build_web(target: &Path) -> Result<PathBuf> {
    cargo(&[
        "build",
        "--release",
        "--locked",
        "-p",
        "paperrun-playground",
        "--target",
        WEB_TARGET,
    ])?;
    let assets = target.join("playground");
    fs::create_dir_all(&assets)?;
    for name in ["index.html", "style.css"] {
        fs::copy(Path::new("playground").join(name), assets.join(name))?;
    }
    wasm_bindgen_cli_support::Bindgen::new()
        .input_path(
            target
                .join(WEB_TARGET)
                .join("release/paperrun_playground.wasm"),
        )
        .web(true)?
        .omit_default_module_path(false)
        .typescript(false)
        .generate(&assets)?;
    fs::write(
        assets.join("start.js"),
        "import init from './paperrun_playground.js';\nawait init();\n",
    )?;
    Ok(assets)
}

fn verify(target: &Path) -> Result {
    cargo(&["fmt", "--all", "--", "--check"])?;
    cargo(&[
        "clippy",
        "--workspace",
        "--all-targets",
        "--locked",
        "--",
        "-D",
        "warnings",
    ])?;
    cargo(&[
        "clippy",
        "-p",
        "paperrun-playground",
        "--locked",
        "--target",
        WEB_TARGET,
        "--",
        "-D",
        "warnings",
    ])?;
    let proofs = target.join("proofs");
    fs::create_dir_all(&proofs)?;
    eprintln!("  cargo test --workspace --locked");
    if !Command::new(env!("CARGO"))
        .env("MERGE_TEST_PROOFS", proofs.canonicalize()?)
        .args(["test", "--workspace", "--locked"])
        .status()?
        .success()
    {
        return Err("cargo test failed".into());
    }
    eprintln!("  View the tested examples in {}", proofs.display());
    if !Command::new(env!("CARGO"))
        .env("RUSTDOCFLAGS", "-D warnings")
        .args(["doc", "--workspace", "--no-deps", "--locked"])
        .status()?
        .success()
    {
        return Err("rustdoc failed".into());
    }
    Ok(())
}

fn main() -> Result {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| io::Error::other("workspace root missing"))?;
    env::set_current_dir(root)?;
    let target = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("verify") => {
            verify(&target)?;
            notices::write(&target)?;
            build_web(&target)?;
        }
        Some("notices") => notices::write(&target)?,
        Some("web") => {
            build_web(&target)?;
        }
        Some("play") => {
            let assets = build_web(&target)?;
            cargo(&["build", "--release", "--locked", "-p", "paperrun"])?;
            let mut server = Command::new(
                target
                    .join("release")
                    .join(format!("paperrun{}", env::consts::EXE_SUFFIX)),
            );
            server.args(["serve", "--web-root"]).arg(assets).args(args);
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                return Err(server.exec().into());
            }
            #[cfg(not(unix))]
            if !server.status()?.success() {
                return Err("server exited with an error".into());
            }
        }
        _ => return Err("use cargo play, cargo web or cargo verify".into()),
    }
    Ok(())
}
