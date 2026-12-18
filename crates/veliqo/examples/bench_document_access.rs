//! Measure native Quick Look and Spotlight on a disposable PDF before and after
//! APFS compression. Run with:
//! cargo run --release -p veliqo --example bench_document_access --locked

#[cfg(target_os = "macos")]
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

#[cfg(target_os = "macos")]
mod macos {
    use std::{fs, io, path::Path, process::Command, time::Instant};
    use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

    // A valid, uncompressed PDF with a text layer and a complete cross-reference table.
    fn pdf() -> Vec<u8> {
        const PAGES: usize = 24;
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!(
                "<< /Type /Pages /Count {PAGES} /Kids [{}] >>",
                (0..PAGES)
                    .map(|page| format!("{} 0 R", 4 + 2 * page))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        for page in 0..PAGES {
            let stream_id = 5 + 2 * page;
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {stream_id} 0 R >>"
            ));
            let mut stream = "BT /F1 12 Tf 36 750 Td\n".to_owned();
            for line in 0..48 {
                stream.push_str(&format!(
                    "(Veliqo searchable document page {page} line {line}: native storage access.) Tj 0 -14 Td\n"
                ));
            }
            stream.push_str("ET\n");
            objects.push(format!(
                "<< /Length {} >>\nstream\n{stream}endstream",
                stream.len()
            ));
        }
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
        );
        for offset in offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        bytes
    }

    fn quick_look(path: &Path, output: &Path) -> io::Result<u128> {
        fs::create_dir(output)?;
        let start = Instant::now();
        let result = Command::new("/usr/bin/qlmanage")
            .args(["-t", "-s", "256", "-o"])
            .arg(output)
            .arg(path)
            .output()?;
        let elapsed = start.elapsed().as_nanos();
        let thumbnail = output.join("document.pdf.png");
        if !result.status.success() || !fs::metadata(&thumbnail).is_ok_and(|m| m.len() > 0) {
            return Err(io::Error::other(format!(
                "Quick Look failed: {} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            )));
        }
        fs::remove_dir_all(output)?;
        Ok(elapsed)
    }

    fn spotlight(path: &Path) -> io::Result<u128> {
        // Test mode runs the importer without adding the file to the Spotlight index.
        let start = Instant::now();
        let result = Command::new("/usr/bin/mdimport")
            .args(["-t", "-d", "3"])
            .arg(path)
            .output()?;
        let elapsed = start.elapsed().as_nanos();
        let output = [result.stdout, result.stderr].concat();
        if !result.status.success()
            || !String::from_utf8_lossy(&output).contains("Veliqo searchable document")
        {
            return Err(io::Error::other(
                "Spotlight test did not extract the PDF text",
            ));
        }
        Ok(elapsed)
    }

    fn percentile(sorted_samples: &[u128], p: usize) -> f64 {
        // Nearest rank, including the slowest sample for p99 at this sample size.
        sorted_samples[(sorted_samples.len() * p).div_ceil(100) - 1] as f64 / 1_000_000.0
    }

    fn distribution(label: &str, operation: &str, samples: &mut [u128]) {
        samples.sort_unstable();
        println!(
            "{label} {operation} process wall time: p50={:.2}ms p95={:.2}ms p99={:.2}ms",
            percentile(samples, 50),
            percentile(samples, 95),
            percentile(samples, 99)
        );
    }

    pub fn run(root: &Path) -> io::Result<()> {
        let data = pdf();
        let directory = root.join("data");
        let control_dir = root.join("control");
        fs::create_dir(&directory)?;
        fs::create_dir(&control_dir)?;
        let path = directory.join("document.pdf");
        let control = control_dir.join("document.pdf");
        for file in [&path, &control] {
            fs::write(file, &data)?;
            fs::File::open(file)?.sync_all()?;
        }
        let config = OptimizeConfig {
            paths: vec![directory],
            dedupe: false,
            compress: true,
            min_size: 1,
            durable: true,
            use_cache: false,
            ..Default::default()
        };
        let report = Optimizer::new().optimize(&config, &CancellationToken::new())?;
        if report.actions.compressed_files != 1 || fs::read(&path)? != data {
            return Err(io::Error::other(format!(
                "PDF was not compressed intact: {:?}",
                report.skipped
            )));
        }
        let mut compressed_look = Vec::new();
        let mut control_look = Vec::new();
        let mut compressed_spotlight = Vec::new();
        let mut control_spotlight = Vec::new();
        for round in 0..40 {
            let output = root.join(format!("thumbnail-{round}"));
            // Alternate both file order and operation order across paired rounds.
            let measure = |file: &Path| -> io::Result<(u128, u128)> {
                if round % 4 < 2 {
                    let look = quick_look(file, &output)?;
                    Ok((look, spotlight(file)?))
                } else {
                    let search = spotlight(file)?;
                    Ok((quick_look(file, &output)?, search))
                }
            };
            let (compressed, plain) = if round % 2 == 0 {
                (measure(&path)?, measure(&control)?)
            } else {
                let plain = measure(&control)?;
                (measure(&path)?, plain)
            };
            compressed_look.push(compressed.0);
            control_look.push(plain.0);
            compressed_spotlight.push(compressed.1);
            control_spotlight.push(plain.1);
        }
        if fs::read(&path)? != data || fs::read(&control)? != data {
            return Err(io::Error::other("PDF contents changed during measurement"));
        }
        distribution("compressed", "Quick Look", &mut compressed_look);
        distribution("control", "Quick Look", &mut control_look);
        distribution(
            "compressed",
            "Spotlight extraction",
            &mut compressed_spotlight,
        );
        distribution("control", "Spotlight extraction", &mut control_spotlight);
        println!("PDF contents and Spotlight text extraction verified");
        Ok(())
    }

    #[cfg(test)]
    #[path = "bench_document_access_tests.rs"]
    mod tests;
}

#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    if let Some(root) = std::env::args_os().nth(1) {
        return macos::run(std::path::Path::new(&root));
    }
    let sandbox = sandbox::Sandbox::new()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg(sandbox.path())
        .env("HOME", sandbox.path().join("home"))
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "document benchmark failed: {status}"
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This benchmark requires macOS and APFS.");
}
