//! Provenance must be written atomically and left verifiable.

use std::fs;

use tempfile::TempDir;
use witdiff_core::provenance::{append, Chain};

#[test]
fn appends_leave_no_temporary_files_and_a_valid_chain() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();

    append(root, "digest-one").expect("append one");
    append(root, "digest-two").expect("append two");

    let chain_path = Chain::path_for(root);
    let chain = Chain::load(&chain_path).expect("load");
    assert_eq!(chain.entries.len(), 2);
    assert_eq!(chain.defect(), None);
    assert_eq!(
        witdiff_core::provenance::verify(&chain_path, Some("digest-two")).unwrap(),
        Vec::<String>::new()
    );

    // The atomic temp file must not survive a successful rename.
    let leftovers: Vec<_> = fs::read_dir(root.join(".witdiff"))
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temporary files left behind: {leftovers:?}"
    );
}

#[test]
fn a_broken_chain_is_reported() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    append(root, "digest-one").expect("append one");
    append(root, "digest-two").expect("append two");

    let chain_path = Chain::path_for(root);
    let mut chain = Chain::load(&chain_path).unwrap();
    chain.entries[0].receipt_digest = "tampered".to_owned();
    fs::write(&chain_path, serde_json::to_vec_pretty(&chain).unwrap()).unwrap();

    let problems = witdiff_core::provenance::verify(&chain_path, Some("digest-two")).unwrap();
    assert!(
        !problems.is_empty(),
        "a tampered entry must be reported, not accepted"
    );
}
