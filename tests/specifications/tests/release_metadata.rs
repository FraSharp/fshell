//! What the workspace must satisfy to publish to crates.io as a family of
//! crates that move in lockstep.

use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item};

fn manifest_path(member: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(member)
        .join("Cargo.toml")
}

fn read_manifest(member: &str) -> DocumentMut {
    std::fs::read_to_string(manifest_path(member))
        .unwrap_or_else(|error| unreachable!("{member}/Cargo.toml could not be read: {error}"))
        .parse()
        .unwrap_or_else(|error| unreachable!("{member}/Cargo.toml is malformed: {error}"))
}

fn inherits_workspace(item: &Item) -> bool {
    item.as_table_like()
        .and_then(|table| table.get("workspace"))
        .and_then(|value| value.as_bool())
        == Some(true)
}

/// Every intra-workspace dependency carries the `[workspace.package]`
/// version, so a release never publishes crates that depend on an older
/// published version of their siblings.
#[test]
fn dependency_versions_match_the_workspace_version() {
    let root = read_manifest(".");
    let version = root["workspace"]["package"]["version"]
        .as_str()
        .expect("[workspace.package] declares a version");
    let dependencies = root["workspace"]["dependencies"]
        .as_table()
        .expect("[workspace.dependencies] is a table");
    for (name, item) in dependencies {
        let Some(spec) = item.as_table_like() else {
            continue;
        };
        if spec.get("path").is_none() {
            continue;
        }
        let declared = spec.get("version").and_then(|value| value.as_str());
        assert_eq!(
            declared,
            Some(version),
            "`{name}` is a path dependency that must track the [workspace.package] version"
        );
    }
}

/// The root package's `include` patterns are anchored to its root: a
/// pattern without a leading `/` matches at any depth.
#[test]
fn root_package_include_patterns_are_anchored() {
    let root = read_manifest(".");
    let include = root["package"]["include"]
        .as_array()
        .expect("[package] declares an include list");
    for pattern in include {
        let pattern = pattern.as_str().expect("include patterns are strings");
        assert!(
            pattern.starts_with('/'),
            "include pattern `{pattern}` must start with `/`"
        );
    }
}

/// The root package and every workspace member that publishes, with its
/// manifest.
fn published_members() -> Vec<(String, DocumentMut)> {
    let root = read_manifest(".");
    let mut members = vec![".".to_string()];
    if let Some(array) = root["workspace"]["members"].as_array() {
        members.extend(
            array
                .iter()
                .filter_map(|member| member.as_str().map(str::to_string)),
        );
    }
    members
        .into_iter()
        .map(|member| {
            let manifest = read_manifest(&member);
            (member, manifest)
        })
        .filter(|(_, manifest)| {
            manifest["package"]
                .get("publish")
                .and_then(|item| item.as_bool())
                != Some(false)
        })
        .collect()
}

/// A published crate names a sibling through `[workspace.dependencies]`,
/// never by a bare path: a path alone carries no version, so the crate could
/// not be packaged.
#[test]
fn published_crates_depend_on_siblings_through_the_workspace() {
    for (member, manifest) in published_members() {
        for section in ["dependencies", "build-dependencies"] {
            let Some(dependencies) = manifest.get(section).and_then(Item::as_table_like) else {
                continue;
            };
            for (name, item) in dependencies.iter() {
                let bare_path = item
                    .as_table_like()
                    .is_some_and(|spec| spec.get("path").is_some());
                assert!(
                    !bare_path,
                    "{member}/Cargo.toml [{section}] `{name}` must be `{{ workspace = true }}`"
                );
            }
        }
    }
}

/// Every published crate inherits the workspace version and MSRV, and ships
/// the license text alongside its source.
#[test]
fn published_crates_inherit_workspace_metadata_and_ship_the_license() {
    for (member, manifest) in published_members() {
        for field in ["version", "rust-version"] {
            assert!(
                inherits_workspace(&manifest["package"][field]),
                "{member}/Cargo.toml must inherit `{field}` from the workspace"
            );
        }
        assert!(
            manifest_path(&member).with_file_name("LICENSE").exists(),
            "{member}/LICENSE must exist so published tarballs carry the license"
        );
    }
}
