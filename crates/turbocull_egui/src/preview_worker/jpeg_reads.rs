use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use turbocull_core::discovery::CameraMetadata;
use turbocull_core::jobs::CancellationToken;
use turbocull_core::preview::EmbeddedPreview;

use crate::types::PreviewKey;

pub(super) type Source = Arc<(EmbeddedPreview, CameraMetadata)>;
type Flight = Arc<(Mutex<Option<Option<Source>>>, Condvar)>;

const HANDOFF_SLOTS: usize = 10;

#[derive(Default)]
struct State {
    budget: u64,
    ready: VecDeque<(PreviewKey, Source, u64)>,
    reading: HashMap<PreviewKey, Flight>,
}

impl State {
    fn trim(&mut self) {
        let mut bytes: u64 = self.ready.iter().map(|(_, _, bytes)| *bytes).sum();
        while bytes > self.budget || self.ready.len() > HANDOFF_SLOTS {
            if let Some((_, _, removed)) = self.ready.pop_front() {
                bytes -= removed;
            }
        }
    }
}

#[derive(Default)]
pub(super) struct JpegReads(Mutex<State>);

impl JpegReads {
    pub(super) fn set_budget(&self, spare: Option<u64>) {
        let mut state = self.0.lock().unwrap();
        state.budget = (spare.unwrap_or(0) / 32).min(64 << 20);
        state.trim();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turbocull_core::review::PhotoRecordKey;

    #[test]
    fn grid_and_viewer_share_one_read_until_the_version_or_budget_changes() {
        let reads = JpegReads::default();
        reads.set_budget(Some(32 << 20));
        let key = (
            PhotoRecordKey {
                relative_path: "photo.jpg".into(),
                metadata_hash: "photo".into(),
            },
            vec![1],
        );
        let token = CancellationToken::default();
        let count = std::cell::Cell::new(0);
        let read = || {
            count.set(count.get() + 1);
            Ok((
                EmbeddedPreview {
                    jpeg: vec![0; 128],
                    width: 40,
                    height: 20,
                    orientation: 6,
                    orientation_ignored: false,
                    icc_profile: Some(vec![1, 2, 3]),
                    source_srgb: false,
                    pixels: None,
                    skipped: None,
                    medium: None,
                    largest: None,
                },
                CameraMetadata::default(),
            ))
        };
        let grid = reads.load(key.clone(), &token, || Ok(()), read).unwrap();
        let viewer = reads.load(key.clone(), &token, || Ok(()), read).unwrap();
        assert!(Arc::ptr_eq(&grid, &viewer));
        assert_eq!(count.get(), 1);
        assert!(
            reads
                .load(key.clone(), &token, || Err("changed".into()), read)
                .is_err()
        );
        assert_eq!(count.get(), 1);
        let mut next = key.clone();
        next.1 = vec![2];
        reads.load(next, &token, || Ok(()), read).unwrap();
        assert_eq!(count.get(), 2);
        reads.set_budget(None);
        reads.load(key, &token, || Ok(()), read).unwrap();
        assert_eq!(count.get(), 3);
    }
}

impl JpegReads {
    pub(super) fn load(
        &self,
        key: PreviewKey,
        cancellation: &CancellationToken,
        verify: impl Fn() -> Result<(), String>,
        read: impl FnOnce() -> Result<(EmbeddedPreview, CameraMetadata), String>,
    ) -> Result<Source, String> {
        loop {
            if cancellation.is_cancelled() {
                return Err("preview cancelled".into());
            }
            let mut state = self.0.lock().unwrap();
            if let Some(index) = state.ready.iter().position(|(id, _, _)| *id == key)
                && let Some(entry) = state.ready.remove(index)
            {
                let source = entry.1.clone();
                state.ready.push_back(entry);
                drop(state);
                verify()?;
                return Ok(source);
            }
            if let Some(flight) = state.reading.get(&key).cloned() {
                drop(state);
                let (result, complete) = &*flight;
                let mut result = result.lock().unwrap();
                while result.is_none() && !cancellation.is_cancelled() {
                    result = complete
                        .wait_timeout(result, Duration::from_millis(25))
                        .unwrap()
                        .0;
                }
                if let Some(Some(source)) = &*result {
                    let source = source.clone();
                    drop(result);
                    verify()?;
                    return Ok(source);
                }
                continue;
            }
            let flight: Flight = Arc::default();
            state.reading.insert(key.clone(), flight.clone());
            drop(state);

            let result = read().map(Arc::new);
            let mut state = self.0.lock().unwrap();
            if let Ok(source) = &result {
                let preview = &source.0;
                let bytes = preview.jpeg.capacity() as u64
                    + preview
                        .icc_profile
                        .as_ref()
                        .map_or(0, |icc| icc.capacity() as u64);
                if bytes <= state.budget {
                    state.ready.push_back((key.clone(), source.clone(), bytes));
                    state.trim();
                }
            }
            *flight.0.lock().unwrap() = Some(result.as_ref().ok().cloned());
            state.reading.remove(&key);
            flight.1.notify_all();
            return result;
        }
    }
}
