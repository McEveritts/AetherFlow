//! Writes a `.br` sidecar next to every compressible asset in a built `dist` tree.
//!
//! `AF_BROTLI_QUALITY` (0-11, default 11) trades sidecar size for speed. The output
//! depends only on the input and the quality, never on the number of CPUs.
use brotli::enc::{
    compress_multi, BrotliEncoderMaxCompressedSizeMulti, BrotliEncoderParams, Owned, SendAlloc,
    StandardAlloc, UnionHasher,
};
use std::{
    cmp::Reverse,
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

const DEFAULT_QUALITY: u32 = 11;
const WINDOW_BITS: u32 = 22;
const BUFFER_SIZE: usize = 64 * 1024;
/// Files above this size are encoded in parallel segments of at most this size.
/// Each segment still refers back to the data before it, so the application
/// module comes out no larger than from a single pass.
const SEGMENT_SIZE: usize = 3 * 1024 * 1024;
/// The encoder's own limit.
const MAX_SEGMENTS: usize = 16;

struct Report {
    path: PathBuf,
    raw: usize,
    compressed: usize,
}

fn at_path(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

fn quality() -> io::Result<u32> {
    let Some(value) = env::var_os("AF_BROTLI_QUALITY") else {
        return Ok(DEFAULT_QUALITY);
    };
    (0..=11)
        .find(|quality| value.to_str() == Some(quality.to_string().as_str()))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("AF_BROTLI_QUALITY must be an integer from 0 to 11, got {value:?}"),
            )
        })
}

fn collect_assets(directory: &Path, assets: &mut Vec<(u64, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(directory).map_err(|error| at_path(directory, error))? {
        let path = entry?.path();
        let metadata = fs::metadata(&path).map_err(|error| at_path(&path, error))?;
        if metadata.is_dir() {
            collect_assets(&path, assets)?;
        } else if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("wasm" | "js" | "css" | "json" | "svg")
        ) {
            assets.push((metadata.len(), path));
        }
    }
    Ok(())
}

struct Input(Vec<u8>);

impl brotli::SliceWrapper<u8> for Input {
    fn slice(&self) -> &[u8] {
        &self.0
    }
}

fn compress_segments(input: &[u8], quality: u32) -> io::Result<Vec<u8>> {
    let segments = input.len().div_ceil(SEGMENT_SIZE).min(MAX_SEGMENTS);
    let params = BrotliEncoderParams {
        quality: quality as i32,
        lgwin: WINDOW_BITS as i32,
        size_hint: input.len(),
        ..Default::default()
    };
    let mut allocators: Vec<_> = (0..segments)
        .map(|_| SendAlloc::new(StandardAlloc::default(), UnionHasher::Uninit))
        .collect();
    let mut compressed = vec![0; BrotliEncoderMaxCompressedSizeMulti(input.len(), segments)];
    let size = compress_multi(
        &params,
        &mut Owned::new(Input(input.to_vec())),
        &mut compressed,
        &mut allocators,
    )
    .map_err(|error| io::Error::other(format!("Brotli encoder failed: {error:?}")))?;
    compressed.truncate(size);
    // Joining segments is the unusual path, so prove that the stream decodes.
    let mut decoded = Vec::with_capacity(input.len());
    brotli::Decompressor::new(compressed.as_slice(), BUFFER_SIZE).read_to_end(&mut decoded)?;
    if decoded != input {
        return Err(io::Error::other("Brotli round trip changed the asset"));
    }
    Ok(compressed)
}

fn compress(input: &[u8], quality: u32) -> io::Result<Vec<u8>> {
    if input.len() > SEGMENT_SIZE {
        return compress_segments(input, quality);
    }
    let mut compressed = Vec::new();
    brotli::CompressorWriter::new(&mut compressed, BUFFER_SIZE, quality, WINDOW_BITS)
        .write_all(input)?;
    Ok(compressed)
}

fn compress_asset(path: &Path, quality: u32) -> io::Result<Report> {
    let input = fs::read(path)?;
    let compressed = compress(&input, quality)?;
    let sidecar = PathBuf::from(format!("{}.br", path.display()));
    if compressed.len() < input.len() {
        fs::write(&sidecar, &compressed)?;
    } else if let Err(error) = fs::remove_file(&sidecar) {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    Ok(Report {
        path: path.to_owned(),
        raw: input.len(),
        compressed: compressed.len(),
    })
}

/// Largest first: the application module takes longer than everything else
/// together, so it has to start before the small files.
fn compress_all(mut assets: Vec<(u64, PathBuf)>, quality: u32) -> io::Result<Vec<Report>> {
    assets.sort_by(|(a_size, a_path), (b_size, b_path)| {
        (Reverse(a_size), a_path).cmp(&(Reverse(b_size), b_path))
    });
    let next = AtomicUsize::new(0);
    let worker = || -> io::Result<Vec<Report>> {
        let mut reports = Vec::new();
        while let Some((_, path)) = assets.get(next.fetch_add(1, Ordering::Relaxed)) {
            match compress_asset(path, quality) {
                Ok(report) => reports.push(report),
                Err(error) => {
                    // Leave nothing for the other workers to pick up.
                    next.store(assets.len(), Ordering::Relaxed);
                    return Err(at_path(path, error));
                }
            }
        }
        Ok(reports)
    };
    let threads = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(assets.len());
    let mut reports = Vec::with_capacity(assets.len());
    thread::scope(|scope| -> io::Result<()> {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(worker)).collect();
        for worker in workers {
            reports.extend(worker.join().expect("compression worker panicked")?);
        }
        Ok(())
    })?;
    reports.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(reports)
}

fn run() -> io::Result<()> {
    let dist = env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("usage: compress-assets DIST"))?;
    let quality = quality()?;
    let mut assets = Vec::new();
    collect_assets(Path::new(&dist), &mut assets)?;
    let mut stdout = io::stdout().lock();
    for report in compress_all(assets, quality)? {
        writeln!(
            stdout,
            "{} {} bytes -> {} bytes Brotli",
            report.path.display(),
            report.raw,
            report.compressed
        )?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("compress-assets: {error}");
            ExitCode::FAILURE
        }
    }
}
