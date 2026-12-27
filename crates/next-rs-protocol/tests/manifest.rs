//! BLD-4 and SEC-4: a manifest of another version, or one that leaves the build, is refused.

use std::fs;
use std::path::PathBuf;

use next_rs_protocol::{Manifest, ManifestError, Output, SCHEMA_VERSION};

fn build(name: &str, version: u32, file: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("files")).expect("dir");
    fs::write(dir.join("files/a.txt"), "a").expect("file");
    fs::write(dir.join("secret.txt"), "s").expect("file");
    let manifest = format!(
        r#"{{"schemaVersion":{version},"nextVersion":"16.5.3","buildId":"b","projectDir":"app","distDir":".next","basePath":"","poweredByHeader":true,"compress":true,"validateRsc":true,"etags":true,"notFound":{{"type":"function","kind":"pages","run":"a.txt"}},
        "routing":{{}},"outputs":{{"/a":{{"type":"static","file":"{file}","contentType":"text/plain","immutable":false}},
        "/p":{{"type":"prerender","kind":"pages","readOnly":true,"bypassFor":[],"run":"a.txt"}}}}}}"#
    );
    fs::write(dir.join("next-rs-manifest.json"), manifest).expect("manifest");
    dir
}

#[test]
fn bld_4_a_manifest_of_another_version_is_refused_with_what_to_do() {
    let error = Manifest::load(&build("version", 99, "a.txt")).expect_err("refused");
    assert!(matches!(error, ManifestError::Version(99)));
    assert!(error.to_string().contains("Build the app again"));
}

#[test]
fn sec_4_files_outside_the_build_are_refused() {
    let ok = Manifest::load(&build("inside", SCHEMA_VERSION, "a.txt")).expect("loads");
    assert!(matches!(&ok.outputs["/a"], Output::Static { file, .. } if file.is_absolute()));
    assert!(matches!(
        &ok.outputs["/p"],
        Output::Prerender { page: None, .. }
    ));

    for (name, file) in [
        ("up", "../secret.txt"),
        ("absolute", "/etc/hostname"),
        ("gone", "b.txt"),
    ] {
        let error = Manifest::load(&build(name, SCHEMA_VERSION, file)).expect_err(file);
        assert!(
            matches!(error, ManifestError::BadFile { .. }),
            "{file}: {error}"
        );
    }
    // Where the server removes what is old.
    for (name, folder, value) in [
        ("up-project", "projectDir", "../../out"),
        ("absolute-dist", "distDir", "/etc"),
        ("up-dist", "distDir", "../../.."),
        ("all", "distDir", ".."),
    ] {
        let dir = build(name, SCHEMA_VERSION, "a.txt");
        fs::create_dir_all(dir.join("files/app/.next")).expect("folder");
        let path = dir.join("next-rs-manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("read")).expect("JSON");
        assert!(Manifest::load(&dir).is_ok());
        manifest[folder] = value.into();
        fs::write(&path, manifest.to_string()).expect("written");
        let error = Manifest::load(&dir).expect_err(value);
        assert!(error.to_string().contains("distDir"), "{error}");
    }
    // Where a worker will write a page is not there yet.
    for (name, newer, is_ok) in [
        ("newer", "app/1.html", true),
        ("newer-up", "app/../../x", false),
        ("newer-root", "/etc/hostname", false),
    ] {
        let dir = build(name, SCHEMA_VERSION, "a.txt");
        let path = dir.join("next-rs-manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).expect("read")).expect("JSON");
        manifest["outputs"]["/p"]["page"] =
            serde_json::json!({ "file": "a.txt", "newer": newer, "status": 404, "headers": {} });
        fs::write(&path, manifest.to_string()).expect("written");
        assert_eq!(Manifest::load(&dir).is_ok(), is_ok, "{newer}");
    }
    let dir = build("link", SCHEMA_VERSION, "link.txt");
    std::os::unix::fs::symlink("../secret.txt", dir.join("files/link.txt")).expect("link");
    assert!(
        Manifest::load(&dir).is_err(),
        "a link that leaves the build"
    );
}
