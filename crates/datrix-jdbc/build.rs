//! Compiles the Java sidecar into a jar when a JDK is on the build machine, so users only need a
//! Java *runtime*. Without a JDK the plugin still builds and falls back to launching the source
//! file, which needs a full JDK at run time. An empty `sidecar.jar` means "not built".

use std::path::{Path, PathBuf};
use std::process::Command;

fn tool(name: &str) -> PathBuf {
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        let p = Path::new(&home).join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if p.exists() {
            return p;
        }
    }
    PathBuf::from(name)
}

fn run(cmd: &mut Command) -> bool {
    cmd.status().is_ok_and(|s| s.success())
}

fn main() {
    println!("cargo:rerun-if-changed=sidecar/Sidecar.java");
    println!("cargo:rerun-if-env-changed=JAVA_HOME");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let (classes, jar) = (out.join("classes"), out.join("sidecar.jar"));
    let _ = std::fs::remove_dir_all(&classes);
    let _ = std::fs::write(&jar, b"");
    // A sidecar jar compiled elsewhere (e.g. in a JDK container) for machines with only a Java runtime.
    println!("cargo:rerun-if-env-changed=DATRIX_SIDECAR_JAR");
    if let Some(pre) = std::env::var_os("DATRIX_SIDECAR_JAR") {
        println!("cargo:rerun-if-changed={}", Path::new(&pre).display());
        let n = std::fs::copy(&pre, &jar).expect("DATRIX_SIDECAR_JAR must point at a readable sidecar jar");
        // An empty jar means "not built" to the plugin, which would then quietly need a full JDK.
        assert!(n > 0, "DATRIX_SIDECAR_JAR points at an empty file");
        let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        if modified(Path::new(&pre)) < modified(Path::new("sidecar/Sidecar.java")) {
            println!("cargo:warning=DATRIX_SIDECAR_JAR is older than sidecar/Sidecar.java: rebuild it or the plugin ships a stale sidecar");
        }
        return;
    }
    let built = std::fs::create_dir_all(&classes).is_ok()
        && run(Command::new(tool("javac")).args(["--release", "11", "-d"]).arg(&classes).arg("sidecar/Sidecar.java"))
        && run(Command::new(tool("jar")).args(["--create", "--file"]).arg(&jar).arg("-C").arg(&classes).arg("."));
    println!("cargo:rerun-if-env-changed=DATRIX_REQUIRE_SIDECAR_JAR");
    if !built {
        // Release builds set this so a missing JDK fails loudly instead of shipping a plugin that needs one.
        assert!(std::env::var_os("DATRIX_REQUIRE_SIDECAR_JAR").is_none(), "DATRIX_REQUIRE_SIDECAR_JAR is set but the sidecar could not be compiled (is a JDK 11+ installed?)");
        let _ = std::fs::write(&jar, b"");
        println!("cargo:warning=no JDK found: the JDBC sidecar is not precompiled, so users will need a full JDK (not just a JRE)");
    }
}
