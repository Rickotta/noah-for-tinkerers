fn git(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn main() {
    println!("cargo::rerun-if-env-changed=NOAH_BUILD_COMMIT");
    let commit = std::env::var("NOAH_BUILD_COMMIT").ok().or_else(|| {
        for reference in ["HEAD".to_owned(), "packed-refs".to_owned()]
            .into_iter()
            .chain(git(&["symbolic-ref", "-q", "HEAD"]))
        {
            if let Some(path) = git(&["rev-parse", "--git-path", &reference])
                .filter(|path| std::path::Path::new(path).exists())
            {
                println!("cargo::rerun-if-changed={path}");
            }
        }
        git(&["rev-parse", "HEAD"])
    });
    if let Some(commit) = commit
        .filter(|commit| commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        println!("cargo::rustc-env=NOAH_BUILD_COMMIT={commit}");
    }

    tauri_build::build();

    // Re-run if the authoring guide changes (used via include_str! in prompts.rs).
    let guide = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("playbook-authoring-guide.md");
    println!("cargo::rerun-if-changed={}", guide.display());
}
