//! Exercise descriptor identity and persistence on the temporary filesystem.
#![cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

use std::{fs, io};
use veliqo::domain::filesystem::FilesystemBackend;
use veliqo::{
    AccessRecorder, OptimizeConfig,
    domain::access::AccessKind,
    persistence::{ChunkIndex, IndexConfig},
    system::NativeBackend,
};

#[test]
fn descriptor_observations_survive_reopen_and_match_volume() -> io::Result<()> {
    let sandbox = sandbox::Sandbox::new()?;
    let path = sandbox.path().join("document.txt");
    let index_path = sandbox.path().join("index.sqlite");
    fs::write(&path, b"native document")?;
    let file = fs::File::open(&path)?;
    let observation = AccessRecorder::observation(&file, AccessKind::SequentialRead, 15)?;
    let identity = NativeBackend.file_volume_id(&file)?;
    assert_eq!(identity, NativeBackend.volume_id(&path)?);
    let config = OptimizeConfig {
        index_path: Some(index_path.clone()),
        ..Default::default()
    };
    {
        let recorder = AccessRecorder::open(&config)?;
        assert!(recorder.record_file(&file, AccessKind::SequentialRead, 15)?);
    }
    let index = ChunkIndex::open(
        &IndexConfig::new(index_path),
        veliqo::core::chunking::Params::default().fingerprint(),
    )?;
    let profiles = index.load_access_profiles(&[observation.file])?;
    let profile = profiles[0].ok_or_else(|| io::Error::other("missing profile"))?;
    assert_eq!(profile.reads, 1);
    assert_eq!(profile.sequential_reads, 1);
    assert_eq!(profile.read_bytes, 15);
    fs::write(&path, b"changed document contents")?;
    let changed = AccessRecorder::observation(&file, AccessKind::Read, 1)?;
    assert!(index.load_access_profiles(&[changed.file])?[0].is_none());
    Ok(())
}
