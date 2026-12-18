//! Versioned, bounded encoding for disposable performance observations.
use super::PerformanceRun;
use std::io;
use veliqo_domain::{
    access::PredictionSummary,
    filesystem::{Capabilities, Support},
};

const VERSION: u8 = 1;
const MAX_STRING: usize = 128;
const CHECKSUM: usize = 16;
pub(super) const MAX_BYTES: usize = 512;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn support_byte(value: Support) -> u8 {
    match value {
        Support::Unsupported => 0,
        Support::Conditional => 1,
        Support::Native => 2,
    }
}

fn support(value: u8) -> io::Result<Support> {
    match value {
        0 => Ok(Support::Unsupported),
        1 => Ok(Support::Conditional),
        2 => Ok(Support::Native),
        _ => Err(invalid("invalid capability")),
    }
}

/// Stack buffer; lengths are checked before copying or allocating.
pub(super) struct Encoded {
    bytes: [u8; MAX_BYTES],
    len: usize,
}

impl Encoded {
    pub(super) fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

pub(super) fn encode(run: &PerformanceRun) -> io::Result<Encoded> {
    let filesystem = run.capabilities.filesystem.as_bytes();
    let architecture = run.architecture.as_bytes();
    if filesystem.len() > MAX_STRING
        || architecture.len() > MAX_STRING
        || run.observed_unix_seconds < 0
    {
        return Err(invalid("invalid performance record"));
    }
    let mut output = Encoded {
        bytes: [0; MAX_BYTES],
        len: 0,
    };
    let mut push = |data: &[u8]| {
        let end = output.len + data.len();
        output.bytes[output.len..end].copy_from_slice(data);
        output.len = end;
    };
    push(&[
        VERSION,
        support_byte(run.capabilities.deduplication),
        support_byte(run.capabilities.compression),
    ]);
    for number in [
        run.observed_unix_seconds as u64,
        run.predictions.hot,
        run.predictions.warm,
        run.predictions.cold,
        run.predictions.write_intensive,
        run.predictions.unknown,
        run.predictions.confidence_sum,
        run.logical_bytes,
        run.elapsed_ms,
        run.estimated_freed_bytes,
        run.cloned_files,
        run.range_shared_files,
        run.compressed_files,
        run.compressed_before_bytes,
        run.compressed_after_bytes,
        run.incompressible_files,
        run.deoptimized_files,
    ] {
        push(&number.to_le_bytes());
    }
    for string in [filesystem, architecture] {
        push(&(string.len() as u16).to_le_bytes());
        push(string);
    }
    let digest = blake3::hash(output.as_slice());
    let end = output.len + CHECKSUM;
    output.bytes[output.len..end].copy_from_slice(&digest.as_bytes()[..CHECKSUM]);
    output.len = end;
    Ok(output)
}

pub(super) fn decode(bytes: &[u8]) -> io::Result<PerformanceRun> {
    if bytes.len() < 3 + 17 * 8 + 4 + CHECKSUM || bytes.len() > MAX_BYTES {
        return Err(invalid("invalid performance payload size"));
    }
    let (body, checksum) = bytes.split_at(bytes.len() - CHECKSUM);
    if &blake3::hash(body).as_bytes()[..CHECKSUM] != checksum || body[0] != VERSION {
        return Err(invalid("invalid performance payload version or checksum"));
    }
    let deduplication = support(body[1])?;
    let compression = support(body[2])?;
    let mut offset = 3;
    let mut numbers = [0_u64; 17];
    for number in &mut numbers {
        let part: [u8; 8] = body[offset..offset + 8]
            .try_into()
            .map_err(|_| invalid("invalid number"))?;
        *number = u64::from_le_bytes(part);
        offset += 8;
    }
    let mut string = || -> io::Result<String> {
        let length_bytes = body
            .get(offset..offset + 2)
            .ok_or_else(|| invalid("missing string length"))?;
        let length = usize::from(u16::from_le_bytes([length_bytes[0], length_bytes[1]]));
        offset += 2;
        if length > MAX_STRING {
            return Err(invalid("performance string too large"));
        }
        let text = body
            .get(offset..offset + length)
            .ok_or_else(|| invalid("truncated string"))?;
        offset += length;
        std::str::from_utf8(text)
            .map(str::to_owned)
            .map_err(|_| invalid("invalid UTF-8"))
    };
    let filesystem = string()?;
    let architecture = string()?;
    if offset != body.len() || numbers[0] > i64::MAX as u64 {
        return Err(invalid("invalid performance payload"));
    }
    Ok(PerformanceRun {
        observed_unix_seconds: numbers[0] as i64,
        capabilities: Capabilities {
            filesystem,
            deduplication,
            compression,
        },
        architecture,
        predictions: PredictionSummary {
            hot: numbers[1],
            warm: numbers[2],
            cold: numbers[3],
            write_intensive: numbers[4],
            unknown: numbers[5],
            confidence_sum: numbers[6],
        },
        logical_bytes: numbers[7],
        elapsed_ms: numbers[8],
        estimated_freed_bytes: numbers[9],
        cloned_files: numbers[10],
        range_shared_files: numbers[11],
        compressed_files: numbers[12],
        compressed_before_bytes: numbers[13],
        compressed_after_bytes: numbers[14],
        incompressible_files: numbers[15],
        deoptimized_files: numbers[16],
    })
}
