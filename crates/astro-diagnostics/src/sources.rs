//! Read and parse sources on the caller's Rayon pool.

use std::{io, sync::Mutex};

use rayon::prelude::*;

use crate::{
    profile::{FileClock, FileTiming, Recorder},
    repo::WorkspaceFile,
};

// Each reader waits for one window of parses before reading more. Large
// inputs are parsed inline, so queued buffers stay bounded in bytes too.
const WINDOW: usize = 32;
const MAX_QUEUED_FILE_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy)]
pub(crate) enum Batch<'a, K> {
    Fresh,
    Compare(&'a (dyn Fn(K, &[u8]) -> bool + Sync)),
}

fn reader_limit(len: usize, workers: usize, fresh: bool, configured: Option<usize>) -> usize {
    // On Apple Silicon, simultaneous file opens can saturate before
    // the pool does. Fresh checks always have parsing to overlap, while
    // a refresh often spends nearly all its time reading unchanged files.
    let default =
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) && len >= 128 && workers > 4 {
            workers.div_ceil(2).max(4) - usize::from(fresh)
        } else {
            workers
        };
    configured
        .filter(|&n| n > 0)
        .unwrap_or(default)
        .min(workers)
        .min(len)
}

/// One output per input, in order. Reused sources keep an empty slot and
/// never enqueue a parse. A failed read still produces a diagnostic.
pub(crate) fn process<'a, K: Copy + Send + Sync, T: Send>(
    items: &[K],
    r: &mut Recorder<'_>,
    batch: Batch<'_, K>,
    file_for: impl Fn(K) -> &'a WorkspaceFile + Sync,
    parse: impl Fn(K, &WorkspaceFile, io::Result<Vec<u8>>, &mut FileClock<'_>) -> T + Sync,
) -> Vec<Option<T>> {
    let read = |key, clock: &mut FileClock<'_>| {
        let file = file_for(key);
        let input = clock.read(file);
        if let Batch::Compare(can_reuse) = batch {
            let unchanged = clock.time(
                |t| &mut t.compare_ns,
                || input.as_deref().is_ok_and(|bytes| can_reuse(key, bytes)),
            );
            if unchanged {
                clock.reused();
                return None;
            }
        }
        Some((file, input))
    };
    let run = |&key: &K, timing: Option<&mut FileTiming>| {
        let mut clock = FileClock(timing);
        let (file, input) = read(key, &mut clock)?;
        Some(clock.extract(|timer| parse(key, file, input, timer)))
    };
    // Most watcher requests need at most one read. No pool or reader
    // configuration can increase the parallelism in that case.
    if items.len() <= 1 {
        return r.files(items.len(), items.len(), |timings| match items {
            [key] => vec![run(key, timings.and_then(|slots| slots.first_mut()))],
            _ => Vec::new(),
        });
    }

    let workers = rayon::current_num_threads();
    let configured = std::env::var("ASTRO_DIAGNOSTICS_MAX_READERS")
        .ok()
        .and_then(|s| s.parse().ok());
    let readers = reader_limit(
        items.len(),
        workers,
        matches!(batch, Batch::Fresh),
        configured,
    );
    r.files(items.len(), readers, |timings| {
        if readers == items.len().min(workers) {
            return match timings {
                Some(slots) => items
                    .par_iter()
                    .zip(slots)
                    .map(|(k, t)| run(k, Some(t)))
                    .collect(),
                None => items.par_iter().map(|k| run(k, None)).collect(),
            };
        }

        let mut output = Vec::with_capacity(items.len());
        output.resize_with(items.len(), || None);
        let size = WINDOW.min(items.len() / readers);
        let mut times = timings.unwrap_or_default().chunks_mut(size);
        // Readers claim disjoint windows. Hold the lock only to take the
        // next slice, never across I/O or a Rayon scheduling point.
        let windows = Mutex::new(
            items
                .chunks(size)
                .zip(output.chunks_mut(size))
                .map(|(keys, slots)| (keys, slots, times.next())),
        );
        let parse = &parse;
        (0..readers).into_par_iter().for_each(|_| loop {
            let window = windows.lock().unwrap().next();
            let Some((keys, slots, timings)) = window else {
                break;
            };
            let mut times = timings.unwrap_or_default().iter_mut();
            rayon::scope(|scope| {
                for (&key, slot) in keys.iter().zip(slots) {
                    let mut clock = FileClock(times.next());
                    let Some((file, input)) = read(key, &mut clock) else {
                        continue;
                    };
                    let inline = input
                        .as_ref()
                        .is_ok_and(|bytes| bytes.len() > MAX_QUEUED_FILE_BYTES);
                    let extract = move || {
                        *slot = Some(clock.extract(|timer| parse(key, file, input, timer)));
                    };
                    if inline {
                        extract();
                    } else {
                        scope.spawn(move |_| extract());
                    }
                }
            });
        });
        output
    })
}

#[cfg(test)]
mod tests {
    use super::reader_limit;

    #[test]
    fn reader_limits_respect_small_batches_and_the_callers_pool() {
        assert_eq!(reader_limit(0, 8, true, None), 0);
        assert_eq!(reader_limit(1, 8, false, Some(4)), 1);
        assert_eq!(reader_limit(127, 8, true, None), 8);
        assert_eq!(reader_limit(128, 1, false, Some(8)), 1);
        assert_eq!(reader_limit(128, 4, true, None), 4);
        assert_eq!(reader_limit(128, 8, true, Some(2)), 2);
        assert_eq!(reader_limit(128, 8, false, Some(99)), 8);
        let automatic = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            (3, 4)
        } else {
            (8, 8)
        };
        assert_eq!(reader_limit(128, 8, true, None), automatic.0);
        assert_eq!(reader_limit(128, 8, false, Some(0)), automatic.1);
    }
}
