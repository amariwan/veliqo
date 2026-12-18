use super::*;

#[test]
fn reference_counts_only_unshared_cross_file_blocks() -> io::Result<()> {
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let path = std::env::temp_dir().join(format!(
        "veliqo-reference-{}-{}",
        std::process::id(),
        stamp.as_nanos()
    ));
    fs::create_dir(&path)?;
    let _fixture = Fixture(path.clone());
    let mut files = Vec::new();
    for (index, values) in [[1u8, 1, 2], [1, 2, 3], [1, 3, 2]].iter().enumerate() {
        let file = path.join(index.to_string());
        let contents: Vec<_> = values.iter().flat_map(|&value| [value; 4096]).collect();
        fs::write(&file, contents)?;
        files.push(File::open(file)?);
    }
    let full = StorageExtent {
        offset: 0,
        length: 12288,
        shared: false,
    };
    let layouts = vec![
        vec![full],
        vec![
            StorageExtent {
                offset: 0,
                length: 4096,
                shared: true,
            },
            StorageExtent {
                offset: 4096,
                length: 8192,
                shared: false,
            },
        ],
        vec![full],
    ];
    assert_eq!(reference_for_layouts(&files, &layouts, 4096)?, 4 * 4096);
    Ok(())
}
