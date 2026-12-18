//! Pure request planning shared by the native backends.
//!
//! The arithmetic lives here, independent of any platform API, so it is
//! tested on every host - including hosts that cannot run the native backend.

/// One bounded native request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounded {
    pub offset: u64,
    pub length: u64,
}

/// An aligned clone prefix divided into bounded requests, plus the unaligned
/// remainder that block cloning cannot share and the caller copies normally.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClonePlan {
    pub requests: Vec<Bounded>,
    /// Start of the remainder. Equals the end of the last request.
    pub tail_offset: u64,
    pub tail_length: u64,
}

/// Plan a clone of `total` bytes with `alignment` granularity and at most
/// `max_request` bytes per native call.
///
/// Returns `None` when the parameters cannot describe a valid native request:
/// a zero or non-power-of-two alignment, a zero maximum, or an alignment
/// larger than the maximum. A file shorter than one alignment unit yields no
/// requests and a tail covering the whole file.
pub fn clone_plan(total: u64, alignment: u64, max_request: u64) -> Option<ClonePlan> {
    if alignment == 0 || !alignment.is_power_of_two() || max_request == 0 || alignment > max_request
    {
        return None;
    }
    // Every request stays a multiple of the alignment, so the plan never asks
    // the kernel to clone a partial cluster.
    let aligned = total / alignment * alignment;
    let mut requests = Vec::new();
    let mut offset = 0;
    while offset < aligned {
        let length = (aligned - offset).min(max_request);
        requests.push(Bounded { offset, length });
        offset += length;
    }
    Some(ClonePlan {
        requests,
        tail_offset: aligned,
        tail_length: total - aligned,
    })
}

#[cfg(test)]
#[path = "common_tests.rs"]
mod tests;
