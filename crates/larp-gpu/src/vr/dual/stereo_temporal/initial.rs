//! Small, owned creation inputs for the second physical view.
//! Never seed a new buffer from the first eye's *rendered* state.
use std::sync::Arc;
use windows_sys::Win32::System::{
    Diagnostics::Debug::ReadProcessMemory, Threading::GetCurrentProcess,
};

const MAX_BYTES: usize = 4096;

#[repr(C)]
struct Descriptor {
    data: usize,
    bytes: usize,
    existing_mem: usize,
    reserved: [usize; 2],
}

#[derive(Clone, Default)]
pub(super) enum Initial {
    #[default]
    None,
    Zero(usize),
    Data(Arc<[u8]>),
}

// The descriptor and its contents can both be transient. Only accept complete
// reads in this process, before the original CreateBuf takes ownership.
fn read_exact(src: usize, dst: &mut [u8]) -> bool {
    if src < 0x10000 || src.checked_add(dst.len()).is_none() {
        return false;
    }
    let mut read = 0;
    // SAFETY: dst is uniquely writable, and the OS checks the source range.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            src as _,
            dst.as_mut_ptr().cast(),
            dst.len(),
            &mut read,
        )
    };
    ok != 0 && read == dst.len()
}

impl Initial {
    pub(super) fn capture(count: i32, stride: i32, desc: usize) -> Self {
        if desc < 0x10000 || count <= 0 || stride <= 0 {
            return Self::None;
        }
        let bytes = (count as usize).saturating_mul(stride as usize);
        // Keep the original counter fallback for unknown descriptor shapes.
        let fallback = if count == 1 && bytes <= 64 {
            Self::Zero(bytes)
        } else {
            Self::None
        };
        if bytes > MAX_BYTES {
            return fallback;
        }
        // Only the plain upload layout. Do not copy/alias backing allocations.
        let mut header = [0u8; 24];
        if !read_exact(desc, &mut header) {
            return fallback;
        }
        let word = |i| usize::from_ne_bytes(header[i..i + 8].try_into().unwrap());
        let upload = word(8);
        if upload == 0 || upload > bytes || word(16) != 0 || word(0) < 0x10000 {
            return fallback;
        }
        let mut data = vec![0; upload];
        if !read_exact(word(0), &mut data) {
            return fallback;
        }
        Self::Data(data.into())
    }

    #[cfg(test)]
    fn inspect(&self) -> Option<(bool, bool)> {
        let Self::Data(data) = self else { return None };
        let nonzero = data.iter().any(|&v| v != 0);
        let unit_yz = data.len() == 32
            && data
                .chunks_exact(4)
                .zip([0u32, 1, 1, 0, 0, 0, 0, 0])
                .all(|(word, expected)| word == expected.to_ne_bytes());
        Some((nonzero, unit_yz))
    }

    pub(super) fn create<R>(&self, f: impl FnOnce(usize) -> R) -> R {
        let zeros = [0u8; 64];
        let data = match self {
            Self::None => return f(0),
            Self::Zero(len) => &zeros[..*len],
            Self::Data(bytes) => bytes.as_ref(),
        };
        let desc = Descriptor {
            data: data.as_ptr() as usize,
            bytes: data.len(),
            existing_mem: 0,
            reserved: [0; 2],
        };
        f((&raw const desc) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(words: &[u32]) -> Descriptor {
        Descriptor {
            data: words.as_ptr() as usize,
            bytes: std::mem::size_of_val(words),
            existing_mem: 0,
            reserved: [0; 2],
        }
    }

    fn replay(input: &Initial) -> Vec<u8> {
        input.create(|ptr| {
            if ptr == 0 {
                return vec![];
            }
            // SAFETY: create keeps the descriptor and upload alive for this call.
            let desc = unsafe { &*(ptr as *const Descriptor) };
            assert_eq!(desc.existing_mem, 0);
            assert_eq!(desc.reserved, [0; 2]);
            let mut out = vec![0u8; desc.bytes];
            assert!(read_exact(desc.data, &mut out));
            out
        })
    }

    #[test]
    fn replay_preserves_initial_arguments_after_original_storage_changes() {
        let mut words = [0u32, 1, 1, 0, 962, 1, 1, 0];
        let desc = source(&words);
        let expected: Vec<u8> = words.iter().flat_map(|x| x.to_ne_bytes()).collect();
        let input = Initial::capture(8, 4, (&raw const desc) as usize);
        words.fill(42);
        assert_eq!(input.inspect(), Some((true, false)));
        assert_eq!(replay(&input), expected);
        assert_eq!(replay(&input.clone()), expected);
        assert_eq!(words[0], 42);
    }

    #[test]
    fn replay_does_not_zero_nonzero_counters_or_seed_uninitialized_buffers() {
        for value in [0u32, 7, u32::MAX] {
            let words = [value];
            let desc = source(&words);
            let input = Initial::capture(1, 4, (&raw const desc) as usize);
            assert_eq!(input.inspect(), Some((value != 0, false)));
            assert_eq!(replay(&input), value.to_ne_bytes());
        }
        assert!(replay(&Initial::capture(1, 4, 0)).is_empty());
    }

    #[test]
    fn shadow_dispatch_keeps_unit_axes_when_gpu_replaces_only_the_count() {
        let template = [0u32, 1, 1, 0, 0, 0, 0, 0];
        let desc = source(&template);
        let seed = Initial::capture(8, 4, (&raw const desc) as usize);
        assert_eq!(seed.inspect(), Some((true, true)));
        // Counts observed in the left and right eye of pair 4320.
        for n in [0u32, 39, 40] {
            let mut args = replay(&seed);
            args[..4].copy_from_slice(&n.to_ne_bytes());
            assert_eq!(args[4..12], [1, 0, 0, 0, 1, 0, 0, 0]);
            assert!(args[12..].iter().all(|&x| x == 0));
        }
    }

    #[test]
    fn partial_input_stays_partial() {
        let words = [5u32, 1, 1];
        let desc = source(&words);
        let input = Initial::capture(192, 4, (&raw const desc) as usize);
        assert_eq!(
            replay(&input),
            words
                .into_iter()
                .flat_map(u32::to_ne_bytes)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn unsupported_inputs_retain_the_legacy_fallback() {
        let mut desc = source(&[1, 2, 3]);
        let addr = (&raw const desc) as usize;
        assert!(replay(&Initial::capture(2, 4, addr)).is_empty());
        assert_eq!(replay(&Initial::capture(1, 4, addr)), [0; 4]);
        desc.existing_mem = 1;
        assert!(replay(&Initial::capture(3, 4, addr)).is_empty());
        desc.existing_mem = 0;
        desc.data = usize::MAX;
        assert!(replay(&Initial::capture(3, 4, addr)).is_empty());
        assert!(replay(&Initial::capture(i32::MAX, i32::MAX, addr)).is_empty());
        assert!(replay(&Initial::capture(-1, 4, addr)).is_empty());
        assert!(replay(&Initial::capture(3, 4, usize::MAX)).is_empty());
    }
}
